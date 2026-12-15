//! macOS backend: CGEventTap capture, CGEventPost injection, NSPasteboard clipboard.
//!
//! Needs Accessibility (to post events) and Input Monitoring (to capture) permissions for batond.

mod clipboard;
mod input;

use super::*;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

pub struct MacOs;

impl Platform for MacOs {
    fn os(&self) -> &'static str {
        "macos"
    }

    fn start_capture(&self, handle: CaptureHandle, _exclude: Vec<String>, tx: mpsc::UnboundedSender<CaptureEvent>) -> Result<()> {
        unsafe {
            if !CGPreflightListenEventAccess() {
                CGRequestListenEventAccess();
            }
        }
        input::start_capture(handle, tx)
    }

    fn start_injector(&self) -> Result<Arc<dyn Injector>> {
        // Launched by launchd, batond is its own TCC client (not Baton.app): ask once so macOS
        // lists it under Accessibility and the user only has to switch it on.
        unsafe {
            if !CGPreflightPostEventAccess() {
                CGRequestPostEventAccess();
            }
        }
        Ok(Arc::new(input::CgInjector::start()?))
    }

    fn start_clipboard(&self, opts: ClipboardOptions, tx: mpsc::UnboundedSender<ClipItem>) -> Result<Arc<dyn Clipboard>> {
        clipboard::start(opts, tx)
    }

    fn warnings(&self) -> Vec<String> {
        let mut w = Vec::new();
        unsafe {
            if !AXIsProcessTrusted() {
                w.push("Grant Accessibility to batond (not only Baton): System Settings → Privacy & Security → Accessibility, then restart batond".into());
            }
            if IsSecureEventInputEnabled() != 0 {
                w.push("Secure input is on (a password field is focused): keys can't be captured right now".into());
            }
        }
        w
    }
}
