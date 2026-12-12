//! baton-ui: tray / menu-bar icon with the quick menu, and the settings window.
//!
//!   baton-ui            tray icon (Linux: StatusNotifierItem, macOS: menu bar)
//!   baton-ui settings   settings window

mod common;
mod settings;
mod theme;
#[cfg(target_os = "linux")]
mod tray_linux;
#[cfg(target_os = "macos")]
mod tray_macos;

fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("settings") => settings::run(),
        Some("-h") | Some("--help") => {
            println!("baton-ui            tray icon with quick menu\nbaton-ui settings   settings window");
            Ok(())
        }
        _ => tray(),
    }
}

#[cfg(target_os = "linux")]
fn tray() -> anyhow::Result<()> {
    tray_linux::run()
}

#[cfg(target_os = "macos")]
fn tray() -> anyhow::Result<()> {
    tray_macos::run()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn tray() -> anyhow::Result<()> {
    settings::run()
}
