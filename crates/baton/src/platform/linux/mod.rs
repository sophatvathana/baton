//! Linux backend: evdev capture with exclusive grab + uinput passthrough, uinput injection,
//! and the Wayland clipboard via the data-control protocol (Hyprland, Sway, KDE...).

mod clipboard;
mod input;

use super::*;

pub struct Linux;

impl Platform for Linux {
    fn os(&self) -> &'static str {
        "linux"
    }

    fn start_capture(&self, handle: CaptureHandle, exclude: Vec<String>, tx: mpsc::UnboundedSender<CaptureEvent>) -> Result<()> {
        input::start_capture(handle, exclude, tx)
    }

    fn start_injector(&self) -> Result<Arc<dyn Injector>> {
        Ok(Arc::new(input::UinputInjector::start()?))
    }

    fn start_clipboard(&self, opts: ClipboardOptions, tx: mpsc::UnboundedSender<ClipItem>) -> Result<Arc<dyn Clipboard>> {
        clipboard::start(opts, tx)
    }

    fn warnings(&self) -> Vec<String> {
        let mut w = Vec::new();
        let readable = std::fs::read_dir("/dev/input").map(|d| d.flatten().any(|e| std::fs::File::open(e.path()).is_ok())).unwrap_or(false);
        if !readable {
            w.push("Cannot read /dev/input: run `sudo usermod -aG input $USER` and log in again".into());
        }
        if std::fs::OpenOptions::new().write(true).open("/dev/uinput").is_err() {
            w.push("Cannot write /dev/uinput: install packaging/linux/60-baton.rules".into());
        }
        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            w.push("WAYLAND_DISPLAY is not set: clipboard sync is off (start batond from your session)".into());
        }
        w
    }
}
