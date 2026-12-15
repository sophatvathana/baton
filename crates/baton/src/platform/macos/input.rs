//! CGEventTap capture and CGEventPost injection.

use super::super::*;
use crate::keys;
use core_foundation::runloop::{kCFRunLoopCommonModes, kCFRunLoopDefaultMode, CFRunLoop};
use core_graphics::display::CGDisplay;
use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
    CGMouseButton, CallbackResult, EventField, ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use core_foundation::base::TCFType;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGAssociateMouseAndMouseCursorPosition(connected: u32) -> i32;
    fn CGEventTapIsEnabled(tap: core_foundation::mach_port::CFMachPortRef) -> bool;
}

const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_SIDE: u16 = 0x113;
const BTN_EXTRA: u16 = 0x114;

/// Device-dependent modifier bits (IOKit NX_DEVICE*KEYMASK) plus the generic mask for each modifier key.
fn modifier_bits(code: u16) -> Option<u64> {
    let shift = CGEventFlags::CGEventFlagShift.bits();
    let ctrl = CGEventFlags::CGEventFlagControl.bits();
    let alt = CGEventFlags::CGEventFlagAlternate.bits();
    let cmd = CGEventFlags::CGEventFlagCommand.bits();
    Some(match code {
        keys::KEY_LEFTCTRL => ctrl | 0x0000_0001,
        keys::KEY_LEFTSHIFT => shift | 0x0000_0002,
        keys::KEY_RIGHTSHIFT => shift | 0x0000_0004,
        keys::KEY_LEFTMETA => cmd | 0x0000_0008,
        keys::KEY_RIGHTMETA => cmd | 0x0000_0010,
        keys::KEY_LEFTALT => alt | 0x0000_0020,
        keys::KEY_RIGHTALT => alt | 0x0000_0040,
        keys::KEY_RIGHTCTRL => ctrl | 0x0000_2000,
        _ => return None,
    })
}

/// Only the device-dependent bit, used to tell left/right modifier presses apart in FlagsChanged.
fn device_bit(code: u16) -> Option<u64> {
    modifier_bits(code).map(|b| b & 0xffff)
}

// ------------------------------------------------------------------ capture

struct TapState {
    router: Router,
    handle: CaptureHandle,
    frozen: bool,
}

impl TapState {
    fn sync_cursor(&mut self) {
        let remote = self.handle.is_remote();
        if remote != self.frozen {
            self.frozen = remote;
            // Keep the local cursor still while input goes elsewhere.
            unsafe { CGAssociateMouseAndMouseCursorPosition(if remote { 0 } else { 1 }) };
        }
    }

    fn on_event(&mut self, etype: CGEventType, ev: &CGEvent) -> CallbackResult {
        self.sync_cursor();
        let keep = |r: Route| if r == Route::Local { CallbackResult::Keep } else { CallbackResult::Drop };
        match etype {
            CGEventType::KeyDown | CGEventType::KeyUp => {
                let vk = ev.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
                let Some(code) = keys::mac_to_evdev(vk) else {
                    return if self.handle.is_remote() { CallbackResult::Drop } else { CallbackResult::Keep };
                };
                let state = if matches!(etype, CGEventType::KeyUp) {
                    KeyState::Up
                } else if ev.get_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT) != 0 {
                    KeyState::Repeat
                } else {
                    KeyState::Down
                };
                keep(self.router.key(code, state))
            }
            CGEventType::FlagsChanged => {
                let vk = ev.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
                let Some(code) = keys::mac_to_evdev(vk) else { return CallbackResult::Keep };
                let flags = ev.get_flags().bits();
                if code == keys::KEY_CAPSLOCK {
                    // Caps Lock reports a toggle, not press/release: forward it as a tap.
                    let r = self.router.key(code, KeyState::Down);
                    self.router.key(code, KeyState::Up);
                    return keep(r);
                }
                let Some(bit) = device_bit(code) else { return CallbackResult::Keep };
                let state = if flags & bit != 0 { KeyState::Down } else { KeyState::Up };
                keep(self.router.key(code, state))
            }
            CGEventType::MouseMoved
            | CGEventType::LeftMouseDragged
            | CGEventType::RightMouseDragged
            | CGEventType::OtherMouseDragged => {
                let dx = ev.get_integer_value_field(EventField::MOUSE_EVENT_DELTA_X) as i32;
                let dy = ev.get_integer_value_field(EventField::MOUSE_EVENT_DELTA_Y) as i32;
                keep(self.router.motion(dx, dy))
            }
            CGEventType::LeftMouseDown => keep(self.router.key(BTN_LEFT, KeyState::Down)),
            CGEventType::LeftMouseUp => keep(self.router.key(BTN_LEFT, KeyState::Up)),
            CGEventType::RightMouseDown => keep(self.router.key(BTN_RIGHT, KeyState::Down)),
            CGEventType::RightMouseUp => keep(self.router.key(BTN_RIGHT, KeyState::Up)),
            CGEventType::OtherMouseDown | CGEventType::OtherMouseUp => {
                let code = match ev.get_integer_value_field(EventField::MOUSE_EVENT_BUTTON_NUMBER) {
                    2 => BTN_MIDDLE,
                    3 => BTN_SIDE,
                    4 => BTN_EXTRA,
                    _ => return CallbackResult::Keep,
                };
                let st = if matches!(etype, CGEventType::OtherMouseDown) { KeyState::Down } else { KeyState::Up };
                keep(self.router.key(code, st))
            }
            CGEventType::ScrollWheel => {
                let continuous = ev.get_integer_value_field(EventField::SCROLL_WHEEL_EVENT_IS_CONTINUOUS) != 0;
                let (v, h) = if continuous {
                    // Trackpad: pixels; ~10 px per notch.
                    (
                        ev.get_integer_value_field(EventField::SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS_1) as i32 * 12,
                        -(ev.get_integer_value_field(EventField::SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS_2) as i32) * 12,
                    )
                } else {
                    (
                        ev.get_integer_value_field(EventField::SCROLL_WHEEL_EVENT_DELTA_AXIS_1) as i32 * 120,
                        -(ev.get_integer_value_field(EventField::SCROLL_WHEEL_EVENT_DELTA_AXIS_2) as i32) * 120,
                    )
                };
                keep(self.router.scroll(v, h))
            }
            _ => CallbackResult::Keep,
        }
    }
}

pub fn start_capture(handle: CaptureHandle, tx: mpsc::UnboundedSender<CaptureEvent>) -> Result<()> {
    let (ready_tx, ready_rx) = std_mpsc::channel::<Result<(), String>>();
    std::thread::Builder::new().name("baton-tap".into()).spawn(move || {
        let state = Mutex::new(TapState { router: Router::new(&handle, tx), handle: handle.clone(), frozen: false });
        let events = vec![
            CGEventType::KeyDown,
            CGEventType::KeyUp,
            CGEventType::FlagsChanged,
            CGEventType::MouseMoved,
            CGEventType::LeftMouseDown,
            CGEventType::LeftMouseUp,
            CGEventType::RightMouseDown,
            CGEventType::RightMouseUp,
            CGEventType::OtherMouseDown,
            CGEventType::OtherMouseUp,
            CGEventType::LeftMouseDragged,
            CGEventType::RightMouseDragged,
            CGEventType::OtherMouseDragged,
            CGEventType::ScrollWheel,
        ];
        let tap = CGEventTap::new(
            CGEventTapLocation::HID,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            events,
            move |_proxy, etype, ev| match state.lock() {
                Ok(mut s) => s.on_event(etype, ev),
                Err(_) => CallbackResult::Keep,
            },
        );
        let tap = match tap {
            Ok(t) => t,
            Err(()) => {
                let _ = ready_tx.send(Err(
                    "cannot create event tap: grant Input Monitoring and Accessibility to batond, then restart it".into(),
                ));
                return;
            }
        };
        let Ok(source) = tap.mach_port().create_runloop_source(0) else {
            let _ = ready_tx.send(Err("cannot create run loop source".into()));
            return;
        };
        CFRunLoop::get_current().add_source(&source, unsafe { kCFRunLoopCommonModes });
        tap.enable();
        handle.shared.devices.lock().unwrap().push("macOS event tap".into());
        let _ = ready_tx.send(Ok(()));
        loop {
            CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, Duration::from_millis(500), false);
            // macOS disables slow taps; turn it back on.
            if !unsafe { CGEventTapIsEnabled(tap.mach_port().as_concrete_TypeRef()) } {
                tracing::warn!("event tap was disabled by the system; re-enabling");
                tap.enable();
            }
            // Unfreeze the cursor when the daemon routes back locally without any new event.
            if !handle.is_remote() {
                unsafe { CGAssociateMouseAndMouseCursorPosition(1) };
            }
        }
    })?;
    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(anyhow::anyhow!(e)),
        Err(_) => Err(anyhow::anyhow!("event tap did not start")),
    }
}

// ------------------------------------------------------------------ injection

pub struct CgInjector {
    tx: Mutex<std_mpsc::Sender<Msg>>,
}

enum Msg {
    Input(Input),
    /// Scaled, accelerated motion in points (fractional).
    Move(f64, f64),
}

/// After this long without posting, re-read the real cursor (the Mac's own trackpad may have
/// moved it); within it, trust our own position, which the window server may not have caught
/// up with yet.
const POS_FRESH: Duration = Duration::from_millis(150);
const DISPLAYS_FRESH: Duration = Duration::from_secs(2);

struct InjectState {
    source: CGEventSource,
    held: HashSet<u16>,
    buttons: HashSet<u16>,
    last_click: Option<(u16, Instant, CGPoint, i64)>,
    scroll_acc: (i32, i32),
    /// Where we last put the cursor, with sub-point precision.
    pos: Option<(CGPoint, Instant)>,
    /// Display bounds, cached: querying them for every motion event costs a window-server trip.
    displays: (Vec<core_graphics::geometry::CGRect>, Option<Instant>),
}

impl InjectState {
    fn flags(&self) -> CGEventFlags {
        let mut bits = CGEventFlags::CGEventFlagNonCoalesced.bits();
        for c in &self.held {
            if let Some(b) = modifier_bits(*c) {
                bits |= b;
            }
        }
        CGEventFlags::from_bits_retain(bits)
    }

    fn location(&self) -> CGPoint {
        CGEvent::new(self.source.clone()).map(|e| e.location()).unwrap_or(CGPoint::new(0.0, 0.0))
    }

    fn cursor(&self) -> CGPoint {
        match self.pos {
            Some((p, t)) if t.elapsed() < POS_FRESH => p,
            _ => self.location(),
        }
    }

    fn display_rects(&mut self) -> Vec<core_graphics::geometry::CGRect> {
        if self.displays.1.is_none_or(|t| t.elapsed() > DISPLAYS_FRESH) {
            let ids = CGDisplay::active_displays().unwrap_or_default();
            self.displays = (ids.iter().map(|id| CGDisplay::new(*id).bounds()).collect(), Some(Instant::now()));
        }
        self.displays.0.clone()
    }

    fn clamp(rects: &[core_graphics::geometry::CGRect], p: CGPoint, from: CGPoint) -> CGPoint {
        let inside = |p: &CGPoint, r: &core_graphics::geometry::CGRect| {
            p.x >= r.origin.x && p.y >= r.origin.y && p.x < r.origin.x + r.size.width && p.y < r.origin.y + r.size.height
        };
        if rects.iter().any(|r| inside(&p, r)) {
            return p;
        }
        // Slide along the edge of the display the cursor is on.
        let r = rects.iter().find(|r| inside(&from, r)).or(rects.first());
        match r {
            Some(r) => CGPoint::new(
                p.x.clamp(r.origin.x, r.origin.x + r.size.width - 1.0),
                p.y.clamp(r.origin.y, r.origin.y + r.size.height - 1.0),
            ),
            None => p,
        }
    }

    fn post_key(&mut self, code: u16, down: bool, repeat: bool) {
        let Some(vk) = keys::evdev_to_mac(code) else { return };
        if down {
            self.held.insert(code);
        } else {
            self.held.remove(&code);
        }
        if let Ok(ev) = CGEvent::new_keyboard_event(self.source.clone(), vk, down) {
            ev.set_flags(self.flags());
            if repeat {
                ev.set_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT, 1);
            }
            ev.post(CGEventTapLocation::HID);
        }
    }

    fn post_button(&mut self, code: u16, down: bool) {
        let pos = self.cursor();
        let (etype, button, number) = match (code, down) {
            (BTN_LEFT, true) => (CGEventType::LeftMouseDown, CGMouseButton::Left, 0),
            (BTN_LEFT, false) => (CGEventType::LeftMouseUp, CGMouseButton::Left, 0),
            (BTN_RIGHT, true) => (CGEventType::RightMouseDown, CGMouseButton::Right, 1),
            (BTN_RIGHT, false) => (CGEventType::RightMouseUp, CGMouseButton::Right, 1),
            (c, d) => {
                let n = match c {
                    BTN_MIDDLE => 2,
                    BTN_SIDE => 3,
                    BTN_EXTRA => 4,
                    _ => return,
                };
                (if d { CGEventType::OtherMouseDown } else { CGEventType::OtherMouseUp }, CGMouseButton::Center, n)
            }
        };
        if down {
            self.buttons.insert(code);
        } else {
            self.buttons.remove(&code);
        }
        // Double/triple click detection, as the system would do for real clicks.
        let clicks = if down {
            let n = match self.last_click {
                Some((b, t, p, n))
                    if b == code
                        && t.elapsed() < Duration::from_millis(450)
                        && (p.x - pos.x).abs() < 5.0
                        && (p.y - pos.y).abs() < 5.0 =>
                {
                    n + 1
                }
                _ => 1,
            };
            self.last_click = Some((code, Instant::now(), pos, n));
            n
        } else {
            self.last_click.map(|(_, _, _, n)| n).unwrap_or(1)
        };
        if let Ok(ev) = CGEvent::new_mouse_event(self.source.clone(), etype, pos, button) {
            ev.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, clicks);
            ev.set_integer_value_field(EventField::MOUSE_EVENT_BUTTON_NUMBER, number);
            ev.set_flags(self.flags());
            ev.post(CGEventTapLocation::HID);
        }
    }

    fn post_motion(&mut self, dx: f64, dy: f64) {
        let from = self.cursor();
        let rects = self.display_rects();
        let to = Self::clamp(&rects, CGPoint::new(from.x + dx, from.y + dy), from);
        self.pos = Some((to, Instant::now()));
        let (etype, button) = if self.buttons.contains(&BTN_LEFT) {
            (CGEventType::LeftMouseDragged, CGMouseButton::Left)
        } else if self.buttons.contains(&BTN_RIGHT) {
            (CGEventType::RightMouseDragged, CGMouseButton::Right)
        } else if !self.buttons.is_empty() {
            (CGEventType::OtherMouseDragged, CGMouseButton::Center)
        } else {
            (CGEventType::MouseMoved, CGMouseButton::Left)
        };
        if let Ok(ev) = CGEvent::new_mouse_event(self.source.clone(), etype, to, button) {
            // Apps reading deltas (games, 3D views) see the real movement, rounded.
            ev.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_X, (to.x - from.x).round() as i64);
            ev.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_Y, (to.y - from.y).round() as i64);
            ev.set_flags(self.flags());
            ev.post(CGEventTapLocation::HID);
        }
    }

    fn post_scroll(&mut self, v: i32, h: i32) {
        self.scroll_acc.0 += v;
        self.scroll_acc.1 += h;
        let lines_v = self.scroll_acc.0 / 120;
        let lines_h = self.scroll_acc.1 / 120;
        if lines_v == 0 && lines_h == 0 {
            return;
        }
        self.scroll_acc.0 -= lines_v * 120;
        self.scroll_acc.1 -= lines_h * 120;
        // macOS: positive horizontal = left.
        if let Ok(ev) = CGEvent::new_scroll_event(self.source.clone(), ScrollEventUnit::LINE, 2, lines_v, -lines_h, 0) {
            ev.set_flags(self.flags());
            ev.post(CGEventTapLocation::HID);
        }
    }

    fn release_all(&mut self) {
        let keys: Vec<u16> = self.held.iter().copied().collect();
        for k in keys {
            self.post_key(k, false, false);
        }
        let buttons: Vec<u16> = self.buttons.iter().copied().collect();
        for b in buttons {
            self.post_button(b, false);
        }
        self.scroll_acc = (0, 0);
    }
}

impl CgInjector {
    pub fn start() -> Result<Self> {
        let (tx, rx) = std_mpsc::channel::<Msg>();
        std::thread::Builder::new().name("baton-inject".into()).spawn(move || {
            let Ok(source) = CGEventSource::new(CGEventSourceStateID::HIDSystemState) else {
                tracing::error!("cannot create CGEventSource");
                return;
            };
            let mut s = InjectState {
                source,
                held: HashSet::new(),
                buttons: HashSet::new(),
                last_click: None,
                scroll_acc: (0, 0),
                pos: None,
                displays: (Vec::new(), None),
            };
            // Lookahead so motion that piled up while posting is merged into one event.
            let mut next: Option<Msg> = None;
            loop {
                let msg = match next.take() {
                    Some(m) => m,
                    None => match rx.recv() {
                        Ok(m) => m,
                        Err(_) => break,
                    },
                };
                match msg {
                    Msg::Move(mut dx, mut dy) => {
                        while let Ok(more) = rx.try_recv() {
                            match more {
                                Msg::Move(x, y) => {
                                    dx += x;
                                    dy += y;
                                }
                                other => {
                                    next = Some(other);
                                    break;
                                }
                            }
                        }
                        s.post_motion(dx, dy);
                    }
                    Msg::Input(ev) => match ev {
                        Input::Key { code, state } => s.post_key(code, state != KeyState::Up, state == KeyState::Repeat),
                        Input::Button { code, down } => s.post_button(code, down),
                        Input::Motion { dx, dy } | Input::MotionAt { dx, dy, .. } => s.post_motion(dx as f64, dy as f64),
                        Input::Scroll { v, h } => s.post_scroll(v, h),
                        Input::ReleaseAll => s.release_all(),
                    },
                }
            }
        })?;
        Ok(CgInjector { tx: Mutex::new(tx) })
    }
}

impl Injector for CgInjector {
    fn send(&self, ev: Input) {
        let _ = self.tx.lock().unwrap().send(Msg::Input(ev));
    }

    fn motion(&self, dx: f64, dy: f64) -> bool {
        let _ = self.tx.lock().unwrap().send(Msg::Move(dx, dy));
        true
    }
}
