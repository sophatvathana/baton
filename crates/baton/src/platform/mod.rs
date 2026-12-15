//! Platform backends (input capture, input injection, clipboard) and the shared input router.

use crate::clip::ClipItem;
use crate::hotkey::{HotkeyAction, HotkeySet};
use crate::proto::{Input, KeyState};
use anyhow::Result;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::mpsc;

pub mod fake;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;

#[derive(Debug, Clone, PartialEq)]
pub enum CaptureEvent {
    /// Input to forward to the active remote machine.
    Input(Input),
    Hotkey(HotkeyAction),
    /// The emergency hotkey already returned input to this machine.
    Emergency,
    Warning(String),
}

/// State shared between the daemon and capture threads. The capture side never blocks on the daemon,
/// so local typing keeps working even if the daemon stalls.
#[derive(Default)]
pub struct CaptureShared {
    remote: AtomicBool,
    generation: AtomicU64,
    hotkeys: RwLock<HotkeySet>,
    pub devices: Mutex<Vec<String>>,
}

#[derive(Clone)]
pub struct CaptureHandle {
    pub shared: Arc<CaptureShared>,
}

impl CaptureHandle {
    pub fn new(hotkeys: HotkeySet) -> Self {
        let shared = CaptureShared { hotkeys: RwLock::new(hotkeys), ..Default::default() };
        CaptureHandle { shared: Arc::new(shared) }
    }

    /// Route input to the remote machine (true) or keep it local (false).
    /// Every call starts a new routing generation, so keys held for an earlier target are not sent to a new one.
    pub fn set_remote(&self, remote: bool) {
        self.shared.remote.store(remote, Ordering::SeqCst);
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn is_remote(&self) -> bool {
        self.shared.remote.load(Ordering::SeqCst)
    }

    pub fn set_hotkeys(&self, hk: HotkeySet) {
        *self.shared.hotkeys.write().unwrap() = hk;
    }

    pub fn devices(&self) -> Vec<String> {
        self.shared.devices.lock().unwrap().clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Deliver to the local desktop.
    Local,
    /// Already forwarded to the remote machine; do not deliver locally.
    Remote,
    /// Swallow (hotkey).
    Drop,
}

/// Decides where each physical event goes. One per capture thread; platform-neutral.
pub struct Router {
    shared: Arc<CaptureShared>,
    tx: mpsc::UnboundedSender<CaptureEvent>,
    physical: HashSet<u16>,
    held_local: HashSet<u16>,
    held_remote: HashSet<u16>,
    swallowed: HashSet<u16>,
    generation: u64,
}

impl Router {
    pub fn new(handle: &CaptureHandle, tx: mpsc::UnboundedSender<CaptureEvent>) -> Self {
        Router {
            shared: handle.shared.clone(),
            tx,
            physical: HashSet::new(),
            held_local: HashSet::new(),
            held_remote: HashSet::new(),
            swallowed: HashSet::new(),
            generation: handle.shared.generation.load(Ordering::SeqCst),
        }
    }

    fn sync(&mut self) -> bool {
        let g = self.shared.generation.load(Ordering::SeqCst);
        if g != self.generation {
            self.generation = g;
            // The daemon sends Leave to the old target, which releases everything there.
            self.held_remote.clear();
        }
        self.shared.remote.load(Ordering::SeqCst)
    }

    fn forward(&self, ev: Input) {
        let _ = self.tx.send(CaptureEvent::Input(ev));
    }

    fn to_input(code: u16, state: KeyState) -> Input {
        if (0x110..0x120).contains(&code) {
            Input::Button { code, down: state != KeyState::Up }
        } else {
            Input::Key { code, state }
        }
    }

    /// Key or mouse button (evdev code).
    pub fn key(&mut self, code: u16, state: KeyState) -> Route {
        let remote = self.sync();
        match state {
            KeyState::Down => {
                let held: HashSet<u16> = self.physical.iter().copied().filter(|c| *c != code).collect();
                self.physical.insert(code);
                let action = self.shared.hotkeys.read().unwrap().find(code, &held).cloned();
                if let Some(action) = action {
                    self.swallowed.insert(code);
                    if action == HotkeyAction::Emergency {
                        self.shared.remote.store(false, Ordering::SeqCst);
                        self.shared.generation.fetch_add(1, Ordering::SeqCst);
                        let _ = self.tx.send(CaptureEvent::Emergency);
                    } else {
                        let _ = self.tx.send(CaptureEvent::Hotkey(action));
                    }
                    return Route::Drop;
                }
                if remote {
                    self.held_remote.insert(code);
                    self.forward(Self::to_input(code, state));
                    Route::Remote
                } else {
                    self.held_local.insert(code);
                    Route::Local
                }
            }
            KeyState::Repeat => {
                if self.swallowed.contains(&code) {
                    Route::Drop
                } else if self.held_remote.contains(&code) {
                    if code < 0x100 {
                        self.forward(Input::Key { code, state });
                    }
                    Route::Remote
                } else if self.held_local.contains(&code) {
                    Route::Local
                } else {
                    Route::Drop
                }
            }
            KeyState::Up => {
                self.physical.remove(&code);
                // A release always goes where its press went, so nothing gets stuck on either side.
                if self.swallowed.remove(&code) {
                    Route::Drop
                } else if self.held_remote.remove(&code) {
                    self.forward(Self::to_input(code, state));
                    Route::Remote
                } else if self.held_local.remove(&code) {
                    Route::Local
                } else {
                    Route::Drop
                }
            }
        }
    }

    pub fn motion(&mut self, dx: i32, dy: i32) -> Route {
        if self.sync() {
            if dx != 0 || dy != 0 {
                self.forward(Input::MotionAt { dx, dy, t_us: crate::proto::capture_clock_us() });
            }
            Route::Remote
        } else {
            Route::Local
        }
    }

    pub fn scroll(&mut self, v: i32, h: i32) -> Route {
        if self.sync() {
            if v != 0 || h != 0 {
                self.forward(Input::Scroll { v, h });
            }
            Route::Remote
        } else {
            Route::Local
        }
    }

    pub fn warn(&self, msg: impl Into<String>) {
        let _ = self.tx.send(CaptureEvent::Warning(msg.into()));
    }
}

/// Injects input received from another machine. Implementations own a worker thread; `send` never blocks.
pub trait Injector: Send + Sync {
    fn send(&self, ev: Input);
    /// Sub-pixel motion, already scaled and accelerated. Injectors that can place the cursor
    /// precisely (macOS) take it and return true; others get whole units through `send`.
    fn motion(&self, _dx: f64, _dy: f64) -> bool {
        false
    }
}

/// Pointer gain for a movement of `dist` device units. With `dt_ms` (from sender stamps) the
/// curve follows real speed in units/ms, so it no longer depends on the mouse's polling rate or
/// on bursts after a network stall; without it, the per-event size stands in for speed.
pub fn pointer_gain(speed: f64, acceleration: bool, dist: f64, dt_ms: Option<f64>) -> f64 {
    if !acceleration {
        return speed;
    }
    let v = match dt_ms {
        Some(dt) => dist / dt.max(0.25),
        None => dist,
    };
    speed * (1.0 + (v.min(40.0) / 40.0) * 1.5)
}

pub trait Clipboard: Send + Sync {
    /// Put an item on the local clipboard.
    fn set(&self, item: ClipItem) -> Result<()>;
}

pub struct ClipboardOptions {
    pub max_size: usize,
    /// Where received files are written.
    pub files_dir: PathBuf,
    pub read_files: bool,
}

pub trait Platform: Send + Sync {
    fn os(&self) -> &'static str;
    fn start_capture(
        &self,
        handle: CaptureHandle,
        exclude: Vec<String>,
        tx: mpsc::UnboundedSender<CaptureEvent>,
    ) -> Result<()>;
    fn start_injector(&self) -> Result<Arc<dyn Injector>>;
    fn start_clipboard(&self, opts: ClipboardOptions, tx: mpsc::UnboundedSender<ClipItem>) -> Result<Arc<dyn Clipboard>>;
    /// Things the user must fix (permissions etc.). Called periodically.
    fn warnings(&self) -> Vec<String> {
        vec![]
    }
}

/// (readable, total) evdev nodes in /dev/input. Baton needs all of them (granted by the udev rule on Linux).
/// Baton's own virtual devices are left out: just after batond creates them, udev may not have
/// applied their permissions yet, and Baton never reads them anyway.
pub fn input_access() -> (usize, usize) {
    let Ok(dir) = std::fs::read_dir("/dev/input") else { return (0, 0) };
    let is_baton = |node: &std::ffi::OsStr| {
        std::fs::read_to_string(std::path::Path::new("/sys/class/input").join(node).join("device/name"))
            .is_ok_and(|n| n.starts_with("Baton "))
    };
    let nodes: Vec<_> = dir
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("event") && !is_baton(&e.file_name()))
        .collect();
    let readable = nodes.iter().filter(|e| std::fs::File::open(e.path()).is_ok()).count();
    (readable, nodes.len())
}

pub fn native() -> Arc<dyn Platform> {
    #[cfg(target_os = "linux")]
    {
        Arc::new(linux::Linux)
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacOs)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        Arc::new(fake::Fake::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::Hotkey;
    use crate::keys::*;

    #[test]
    fn gain_follows_speed_not_polling_rate() {
        // Same hand speed (4 units/ms) from a 1000 Hz and a 125 Hz mouse: same gain.
        let fast_poll = pointer_gain(1.0, true, 4.0, Some(1.0));
        let slow_poll = pointer_gain(1.0, true, 32.0, Some(8.0));
        assert!((fast_poll - slow_poll).abs() < 1e-9);
        // A burst after a stall (90 ms of motion arriving at once) is not treated as a flick.
        assert!(pointer_gain(1.0, true, 360.0, Some(90.0)) < 1.2);
        assert_eq!(pointer_gain(0.8, false, 100.0, Some(1.0)), 0.8);
    }

    fn setup() -> (CaptureHandle, Router, mpsc::UnboundedReceiver<CaptureEvent>) {
        let hk = HotkeySet {
            bindings: vec![
                (Hotkey::parse("Ctrl+Alt+Space").unwrap(), HotkeyAction::SwitchNext),
                (Hotkey::parse("LeftShift+RightShift+Escape").unwrap(), HotkeyAction::Emergency),
            ],
        };
        let h = CaptureHandle::new(hk);
        let (tx, rx) = mpsc::unbounded_channel();
        let r = Router::new(&h, tx);
        (h, r, rx)
    }

    #[test]
    fn hotkey_is_swallowed_and_modifiers_release_locally() {
        let (h, mut r, mut rx) = setup();
        assert_eq!(r.key(KEY_LEFTCTRL, KeyState::Down), Route::Local);
        assert_eq!(r.key(KEY_LEFTALT, KeyState::Down), Route::Local);
        assert_eq!(r.key(57, KeyState::Down), Route::Drop);
        assert_eq!(rx.try_recv().unwrap(), CaptureEvent::Hotkey(HotkeyAction::SwitchNext));
        h.set_remote(true);
        assert_eq!(r.key(57, KeyState::Up), Route::Drop);
        // Modifiers were pressed locally, so they are released locally even though we are now remote.
        assert_eq!(r.key(KEY_LEFTALT, KeyState::Up), Route::Local);
        assert_eq!(r.key(KEY_LEFTCTRL, KeyState::Up), Route::Local);
        assert!(rx.try_recv().is_err());
        // New keys go remote.
        assert_eq!(r.key(30, KeyState::Down), Route::Remote);
        assert_eq!(rx.try_recv().unwrap(), CaptureEvent::Input(Input::Key { code: 30, state: KeyState::Down }));
    }

    #[test]
    fn remote_keys_dropped_after_retarget() {
        let (h, mut r, mut rx) = setup();
        h.set_remote(true);
        assert_eq!(r.key(30, KeyState::Down), Route::Remote);
        let _ = rx.try_recv();
        h.set_remote(false); // e.g. connection lost: Leave releases it remotely
        assert_eq!(r.key(30, KeyState::Up), Route::Drop);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn emergency_forces_local() {
        let (h, mut r, mut rx) = setup();
        h.set_remote(true);
        r.key(KEY_LEFTSHIFT, KeyState::Down);
        r.key(KEY_RIGHTSHIFT, KeyState::Down);
        while rx.try_recv().is_ok() {}
        assert_eq!(r.key(1, KeyState::Down), Route::Drop);
        assert_eq!(rx.try_recv().unwrap(), CaptureEvent::Emergency);
        assert!(!h.is_remote());
        assert_eq!(r.motion(1, 1), Route::Local);
    }

    #[test]
    fn buttons_become_button_events() {
        let (h, mut r, mut rx) = setup();
        h.set_remote(true);
        r.key(0x110, KeyState::Down);
        assert_eq!(rx.try_recv().unwrap(), CaptureEvent::Input(Input::Button { code: 0x110, down: true }));
    }
}
