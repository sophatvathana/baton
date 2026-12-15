//! evdev capture and uinput injection.
//!
//! Capture grabs every keyboard and mouse exclusively and re-emits local input through a
//! virtual "Baton" device. That gives Baton full control: hotkeys are swallowed, releases
//! always go where their presses went, and if batond dies the kernel drops the grab so the
//! real devices work again immediately.

use super::super::*;
use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, Device, EventType, InputEvent, KeyCode, RelativeAxisCode};
use std::collections::HashMap;
use std::sync::mpsc as std_mpsc;
use std::time::Duration;

const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_HWHEEL: u16 = 0x06;
const REL_WHEEL: u16 = 0x08;
const REL_WHEEL_HI_RES: u16 = 0x0b;
const REL_HWHEEL_HI_RES: u16 = 0x0c;

fn keyboard_device(name: &str) -> Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for c in 1..256u16 {
        keys.insert(KeyCode::new(c));
    }
    Ok(VirtualDevice::builder()?.name(name).with_keys(&keys)?.build()?)
}

fn pointer_device(name: &str) -> Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for c in 0x110..=0x117u16 {
        keys.insert(KeyCode::new(c));
    }
    let mut rel = AttributeSet::<RelativeAxisCode>::new();
    for a in [REL_X, REL_Y, REL_HWHEEL, REL_WHEEL, REL_WHEEL_HI_RES, REL_HWHEEL_HI_RES] {
        rel.insert(RelativeAxisCode(a));
    }
    Ok(VirtualDevice::builder()?.name(name).with_keys(&keys)?.with_relative_axes(&rel)?.build()?)
}

fn is_input_device(dev: &Device, exclude: &[String]) -> Option<&'static str> {
    let name = dev.name().unwrap_or("");
    if name.starts_with("Baton") || exclude.iter().any(|e| !e.is_empty() && name.contains(e.as_str())) {
        return None;
    }
    // Leave touchpads, tablets and touchscreens alone (absolute axes).
    if dev.supported_absolute_axes().map(|a| a.iter().next().is_some()).unwrap_or(false) {
        return None;
    }
    let keys = dev.supported_keys();
    let has = |k: KeyCode| keys.map(|s| s.contains(k)).unwrap_or(false);
    if has(KeyCode::KEY_A) && has(KeyCode::KEY_SPACE) {
        return Some("keyboard");
    }
    let rel = dev.supported_relative_axes();
    if has(KeyCode::BTN_LEFT) && rel.map(|r| r.contains(RelativeAxisCode::REL_X)).unwrap_or(false) {
        return Some("mouse");
    }
    None
}

type Batch = Vec<InputEvent>;

pub fn start_capture(handle: CaptureHandle, exclude: Vec<String>, tx: mpsc::UnboundedSender<CaptureEvent>) -> Result<()> {
    let mut kbd = keyboard_device("Baton Keyboard")?;
    let mut ptr = pointer_device("Baton Pointer")?;
    let (batch_tx, batch_rx) = std_mpsc::channel::<Batch>();
    let open: Arc<Mutex<HashMap<std::path::PathBuf, String>>> = Arc::default();

    // Router thread: owns the passthrough devices.
    let mut router = Router::new(&handle, tx.clone());
    std::thread::Builder::new().name("baton-router".into()).spawn(move || {
        while let Ok(batch) = batch_rx.recv() {
            route_batch(&mut router, &batch, &mut kbd, &mut ptr);
        }
    })?;

    // Scanner thread: grabs new devices as they appear (hotplug).
    let shared = handle.shared.clone();
    std::thread::Builder::new().name("baton-scan".into()).spawn(move || {
        let mut warned = false;
        loop {
            let mut any_readable = false;
            for (path, dev) in evdev::enumerate() {
                any_readable = true;
                if open.lock().unwrap().contains_key(&path) {
                    continue;
                }
                let Some(kind) = is_input_device(&dev, &exclude) else { continue };
                let name = format!("{} ({kind})", dev.name().unwrap_or("unknown"));
                open.lock().unwrap().insert(path.clone(), name.clone());
                *shared.devices.lock().unwrap() = open.lock().unwrap().values().cloned().collect();
                let open = open.clone();
                let shared = shared.clone();
                let btx = batch_tx.clone();
                let tx = tx.clone();
                let _ = std::thread::Builder::new().name("baton-dev".into()).spawn(move || {
                    if let Err(e) = device_loop(dev, &name, btx) {
                        tracing::info!("device {name} stopped: {e}");
                    }
                    let _ = tx; // keep sender alive for the thread's lifetime
                    open.lock().unwrap().remove(&path);
                    *shared.devices.lock().unwrap() = open.lock().unwrap().values().cloned().collect();
                });
            }
            if !any_readable && !warned {
                warned = true;
                let _ = tx.send(CaptureEvent::Warning(
                    "No readable input devices: install the udev rule (packaging/linux/60-baton.rules)".into(),
                ));
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    })?;
    Ok(())
}

fn device_loop(mut dev: Device, name: &str, out: std_mpsc::Sender<Batch>) -> Result<()> {
    // Grabbing while a key is down would leave it stuck in the compositor; wait for a quiet moment.
    for _ in 0..100 {
        if dev.get_key_state()?.iter().next().is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    dev.grab()?;
    tracing::info!("grabbed {name}");
    let mut batch = Vec::with_capacity(8);
    loop {
        for ev in dev.fetch_events()? {
            if ev.event_type() == EventType::SYNCHRONIZATION {
                if ev.code() == 0 && !batch.is_empty()
                    && out.send(std::mem::take(&mut batch)).is_err() {
                        return Ok(());
                    }
            } else {
                batch.push(ev);
            }
        }
    }
}

fn route_batch(router: &mut Router, batch: &[InputEvent], kbd: &mut VirtualDevice, ptr: &mut VirtualDevice) {
    let mut kbd_out = Vec::new();
    let mut ptr_out = Vec::new();
    let (mut dx, mut dy) = (0i32, 0i32);
    let (mut wheel, mut hwheel, mut wheel_hi, mut hwheel_hi) = (0i32, 0i32, None::<i32>, None::<i32>);
    let mut rel_events = Vec::new();
    for ev in batch {
        match ev.event_type() {
            EventType::KEY => {
                let state = match ev.value() {
                    0 => KeyState::Up,
                    1 => KeyState::Down,
                    _ => KeyState::Repeat,
                };
                if router.key(ev.code(), state) == Route::Local && state != KeyState::Repeat {
                    if ev.code() >= 0x100 {
                        ptr_out.push(*ev);
                    } else {
                        kbd_out.push(*ev);
                    }
                }
            }
            EventType::RELATIVE => {
                rel_events.push(*ev);
                match ev.code() {
                    REL_X => dx += ev.value(),
                    REL_Y => dy += ev.value(),
                    REL_WHEEL => wheel += ev.value(),
                    REL_HWHEEL => hwheel += ev.value(),
                    REL_WHEEL_HI_RES => *wheel_hi.get_or_insert(0) += ev.value(),
                    REL_HWHEEL_HI_RES => *hwheel_hi.get_or_insert(0) += ev.value(),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if !rel_events.is_empty() {
        let mut local = false;
        if dx != 0 || dy != 0 {
            local |= router.motion(dx, dy) == Route::Local;
        }
        let v = wheel_hi.unwrap_or(wheel * 120);
        let h = hwheel_hi.unwrap_or(hwheel * 120);
        if v != 0 || h != 0 {
            local |= router.scroll(v, h) == Route::Local;
        }
        if local {
            ptr_out.extend(rel_events);
        }
    }
    if !kbd_out.is_empty() {
        let _ = kbd.emit(&kbd_out);
    }
    if !ptr_out.is_empty() {
        let _ = ptr.emit(&ptr_out);
    }
}

/// Injects remote input through virtual devices.
pub struct UinputInjector {
    tx: Mutex<std_mpsc::Sender<Input>>,
}

impl UinputInjector {
    pub fn start() -> Result<Self> {
        let mut kbd = keyboard_device("Baton Remote Keyboard")?;
        let mut ptr = pointer_device("Baton Remote Pointer")?;
        let (tx, rx) = std_mpsc::channel::<Input>();
        std::thread::Builder::new().name("baton-inject".into()).spawn(move || {
            let mut held: HashSet<u16> = HashSet::new();
            let (mut acc_v, mut acc_h) = (0i32, 0i32);
            let key = |code: u16, v: i32| InputEvent::new(EventType::KEY.0, code, v);
            let rel = |code: u16, v: i32| InputEvent::new(EventType::RELATIVE.0, code, v);
            while let Ok(ev) = rx.recv() {
                let _ = match ev {
                    Input::Key { state: KeyState::Repeat, .. } => Ok(()), // compositor repeats on its own
                    Input::Key { code, state } => {
                        let down = state == KeyState::Down;
                        if down { held.insert(code) } else { held.remove(&code) };
                        kbd.emit(&[key(code, down as i32)])
                    }
                    Input::Button { code, down } => {
                        if down { held.insert(code) } else { held.remove(&code) };
                        ptr.emit(&[key(code, down as i32)])
                    }
                    Input::Motion { dx, dy } => ptr.emit(&[rel(REL_X, dx), rel(REL_Y, dy)]),
                    Input::MotionAt { dx, dy, .. } => ptr.emit(&[rel(REL_X, dx), rel(REL_Y, dy)]),
                    Input::Scroll { v, h } => {
                        let mut evs = Vec::new();
                        if v != 0 {
                            evs.push(rel(REL_WHEEL_HI_RES, v));
                            acc_v += v;
                            let notches = acc_v / 120;
                            if notches != 0 {
                                evs.push(rel(REL_WHEEL, notches));
                                acc_v -= notches * 120;
                            }
                        }
                        if h != 0 {
                            evs.push(rel(REL_HWHEEL_HI_RES, h));
                            acc_h += h;
                            let notches = acc_h / 120;
                            if notches != 0 {
                                evs.push(rel(REL_HWHEEL, notches));
                                acc_h -= notches * 120;
                            }
                        }
                        ptr.emit(&evs)
                    }
                    Input::ReleaseAll => {
                        let (k, p): (Vec<u16>, Vec<u16>) = held.drain().partition(|c| *c < 0x100);
                        let _ = kbd.emit(&k.into_iter().map(|c| key(c, 0)).collect::<Vec<_>>());
                        ptr.emit(&p.into_iter().map(|c| key(c, 0)).collect::<Vec<_>>())
                    }
                };
            }
        })?;
        Ok(UinputInjector { tx: Mutex::new(tx) })
    }
}

impl Injector for UinputInjector {
    fn send(&self, ev: Input) {
        let _ = self.tx.lock().unwrap().send(ev);
    }
}
