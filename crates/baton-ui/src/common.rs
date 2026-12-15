//! Platform-neutral tray model: icon drawing, menu structure and actions.

use baton::clip::HistoryEntry;
use baton::config::Paths;
use baton::ipc::{self, Request, Status};

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Switch(String),
    MonitorOnly(String),
    Restore(u64),
    ClearHistory,
    ToggleClipboard,
    TogglePause,
    Brightness(u16),
    /// Open the settings window, optionally on a page.
    Settings(Option<&'static str>),
    OpenLog,
    StartDaemon,
    StopDaemon,
    Quit,
}

#[derive(Debug, Clone)]
pub enum Entry {
    Label(String),
    Item { label: String, action: Action, enabled: bool },
    Check { label: String, action: Action, checked: bool },
    Radio { label: String, action: Action, selected: bool },
    Sub { label: String, items: Vec<Entry> },
    Separator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconState {
    Down,
    Disconnected,
    Local,
    Remote,
    Paused,
}

pub fn icon_state(s: Option<&Status>) -> IconState {
    match s {
        None => IconState::Down,
        Some(s) if s.paused => IconState::Paused,
        Some(s) if s.forwarding_to.is_some() || s.receiving_from.is_some() || s.active != s.name => IconState::Remote,
        Some(s) if s.peers.iter().any(|p| p.connected) => IconState::Local,
        Some(_) => IconState::Disconnected,
    }
}

/// 32×32 RGBA monitor glyph, colored by state, with an orange badge for warnings.
pub fn icon_rgba(state: IconState, warning: bool) -> (Vec<u8>, u32, u32) {
    const N: usize = 32;
    let color: [u8; 3] = match state {
        IconState::Down => [110, 110, 110],
        IconState::Disconnected => [160, 160, 160],
        IconState::Local => [235, 235, 235],
        IconState::Remote => [78, 161, 255],
        IconState::Paused => [240, 160, 48],
    };
    let mut px = vec![0u8; N * N * 4];
    let mut put = |x: usize, y: usize, c: [u8; 3], a: u8| {
        if x < N && y < N {
            let i = (y * N + x) * 4;
            px[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], a]);
        }
    };
    for y in 5..23 {
        for x in 3..29 {
            let edge = !(8..=19).contains(&y) || !(6..=25).contains(&x);
            let corner = (y == 5 || y == 22) && (x == 3 || x == 28);
            if corner {
                continue;
            }
            if edge {
                put(x, y, color, 255);
            } else if state == IconState::Remote {
                put(x, y, color, 90);
            }
        }
    }
    for y in 23..26 {
        for x in 14..18 {
            put(x, y, color, 255);
        }
    }
    for y in 26..28 {
        for x in 9..23 {
            put(x, y, color, 255);
        }
    }
    if warning {
        for y in 0..10 {
            for x in 22..32 {
                let (dx, dy) = (x as i32 - 27, y as i32 - 5);
                if dx * dx + dy * dy <= 20 {
                    put(x, y, [255, 140, 0], 255);
                }
            }
        }
    }
    (px, N as u32, N as u32)
}

pub fn tooltip(s: Option<&Status>) -> String {
    match s {
        None => "Baton: service not running".into(),
        Some(s) => {
            let mut t = format!("Baton: {} active", s.active);
            if s.paused {
                t.push_str(" (paused)");
            }
            for p in &s.peers {
                t.push_str(&format!("\n{} {}", if p.connected { "●" } else { "○" }, p.name));
            }
            t
        }
    }
}

fn hotkey_for(s: &Status, machine: &str) -> Option<String> {
    s.hotkeys.iter().find(|(w, _)| w == &format!("switch_to:{machine}")).map(|(_, k)| k.clone())
}

pub fn build_menu(s: Option<&Status>, history: &[HistoryEntry]) -> Vec<Entry> {
    let Some(s) = s else {
        return vec![
            Entry::Label("Baton is not running".into()),
            Entry::Item { label: "Start Baton".into(), action: Action::StartDaemon, enabled: true },
            Entry::Separator,
            Entry::Item { label: "Open Settings…".into(), action: Action::Settings(None), enabled: true },
            Entry::Item { label: "Quit Baton".into(), action: Action::Quit, enabled: true },
        ];
    };
    let mut m = Vec::new();
    let connected: Vec<_> = s.peers.iter().filter(|p| p.connected).collect();
    m.push(Entry::Label(match connected.as_slice() {
        _ if s.paused => "Paused".into(),
        [] if s.peers.is_empty() => "No paired machines".into(),
        [] => "Not connected".into(),
        [p] => format!("Connected to {}{}", p.name, p.rtt_ms.map(|r| format!(" · {r:.1} ms")).unwrap_or_default()),
        ps => format!("Connected to {} machines", ps.len()),
    }));
    for p in &s.pending_pairs {
        m.push(Entry::Item { label: format!("Pair request from {} · code {}", p.name, p.code), action: Action::Settings(Some("machines")), enabled: true });
    }
    if !s.warnings.is_empty() {
        let n = s.warnings.len();
        let label = if n == 1 { "1 issue needs attention…".to_string() } else { format!("{n} issues need attention…") };
        m.push(Entry::Item { label, action: Action::Settings(Some("about")), enabled: true });
    }
    m.push(Entry::Separator);
    for machine in &s.machines {
        let mut label = machine.clone();
        if *machine == s.name {
            label.push_str(" (this machine)");
        }
        if let Some(k) = hotkey_for(s, machine) {
            label.push_str(&format!("    {k}"));
        }
        m.push(Entry::Radio { label, action: Action::Switch(machine.clone()), selected: *machine == s.active });
    }
    if s.peers.is_empty() {
        m.push(Entry::Item { label: "Pair a Machine…".into(), action: Action::Settings(Some("machines")), enabled: true });
    }
    m.push(Entry::Separator);

    let mut clip = Vec::new();
    if history.is_empty() {
        clip.push(Entry::Label("Nothing copied yet".into()));
    }
    for h in history.iter().take(10) {
        clip.push(Entry::Item { label: format!("{}   — {}", h.preview, h.origin), action: Action::Restore(h.id), enabled: true });
    }
    clip.push(Entry::Separator);
    clip.push(Entry::Check { label: "Sync Clipboard".into(), action: Action::ToggleClipboard, checked: s.clipboard_enabled && !s.clipboard_paused });
    clip.push(Entry::Item { label: "Clear History".into(), action: Action::ClearHistory, enabled: !history.is_empty() });
    m.push(Entry::Sub { label: "Clipboard".into(), items: clip });

    let mut mon = Vec::new();
    for machine in &s.machines {
        mon.push(Entry::Item { label: format!("Show {machine}"), action: Action::MonitorOnly(machine.clone()), enabled: true });
    }
    mon.push(Entry::Separator);
    mon.push(Entry::Sub {
        label: "Brightness".into(),
        items: [10, 25, 50, 75, 100]
            .into_iter()
            .map(|v| Entry::Item { label: format!("{v}%"), action: Action::Brightness(v), enabled: true })
            .collect(),
    });
    m.push(Entry::Sub { label: "Monitor Only".into(), items: mon });
    m.push(Entry::Separator);
    m.push(Entry::Check { label: "Pause Baton".into(), action: Action::TogglePause, checked: s.paused });
    m.push(Entry::Item { label: "Settings…".into(), action: Action::Settings(None), enabled: true });
    m.push(Entry::Sub {
        label: "More".into(),
        items: vec![
            Entry::Item { label: "Open Log".into(), action: Action::OpenLog, enabled: true },
            Entry::Item { label: "Stop Background Service".into(), action: Action::StopDaemon, enabled: true },
        ],
    });
    m.push(Entry::Separator);
    m.push(Entry::Item { label: "Quit Baton".into(), action: Action::Quit, enabled: true });
    m
}

pub fn open(path: &str) {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let _ = std::process::Command::new(opener).arg(path).spawn();
}

pub fn open_settings(page: Option<&str>) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("settings").args(page).spawn();
    }
}

/// Run an action without blocking the menu.
pub fn run_action(a: Action, status: Option<&Status>) {
    let socket = Paths::resolve().socket;
    let req = match &a {
        Action::Switch(m) => Some(Request::Switch { machine: Some(m.clone()) }),
        Action::MonitorOnly(m) => Some(Request::MonitorOnly { machine: m.clone() }),
        Action::Restore(id) => Some(Request::ClipboardRestore { id: *id }),
        Action::ClearHistory => Some(Request::ClipboardClear),
        Action::ToggleClipboard => Some(Request::ClipboardPause { on: None }),
        Action::TogglePause => Some(Request::Pause { on: None }),
        Action::Brightness(v) => Some(Request::Brightness { value: *v }),
        Action::StopDaemon => Some(Request::Shutdown),
        Action::StartDaemon => {
            std::thread::spawn(start_daemon);
            None
        }
        Action::Settings(page) => {
            open_settings(*page);
            None
        }
        Action::OpenLog => {
            let p = status.map(|s| s.log_path.clone()).unwrap_or_else(|| Paths::resolve().log_file().display().to_string());
            open(&p);
            None
        }
        Action::Quit => std::process::exit(0),
    };
    if let Some(req) = req {
        std::thread::spawn(move || {
            if let Err(e) = ipc::request(&socket, &req) {
                eprintln!("baton-ui: {e:#}");
            }
        });
    }
}

/// Start batond through the service manager, so it keeps running after the UI exits and is
/// restarted if it crashes; if the service is not installed, run the binary next to this one.
/// Harmless when batond is already running: a second copy refuses to start.
pub fn start_daemon() {
    use std::process::{Command, Stdio};
    let ok = |c: &mut Command| c.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    #[cfg(target_os = "linux")]
    if ok(Command::new("systemctl").args(["--user", "start", "batond.service"])) {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        let uid = unsafe { libc::getuid() };
        let target = format!("gui/{uid}/dev.baton.batond");
        if ok(Command::new("launchctl").args(["kickstart", &target])) {
            return;
        }
        // Agent installed but not loaded (booted out, or loaded before a login item change).
        if let Some(home) = std::env::var_os("HOME") {
            let plist = std::path::Path::new(&home).join("Library/LaunchAgents/dev.baton.batond.plist");
            if plist.exists()
                && ok(Command::new("launchctl").arg("bootstrap").arg(format!("gui/{uid}")).arg(&plist))
            {
                return;
            }
        }
    }
    let Some(exe) = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("batond"))) else { return };
    let mut cmd = Command::new(exe);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    if let Err(e) = cmd.spawn() {
        eprintln!("baton-ui: cannot start batond: {e}");
    }
}

/// Follow the daemon: calls `f` with every status update (None while it is down). Never returns.
/// If batond is not running when the UI starts, start it once; after that a stopped daemon stays
/// stopped (the user may have chosen "Stop Background Service") until started from the menu.
pub fn follow(mut f: impl FnMut(Option<Status>, Vec<HistoryEntry>)) -> ! {
    let socket = Paths::resolve().socket;
    if ipc::request(&socket, &Request::Status).is_err() {
        start_daemon();
        for _ in 0..20 {
            if socket.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }
    loop {
        let r = ipc::subscribe(&socket, |ev| {
            if let ipc::Event::Status(s) = ev {
                let history = match ipc::request(&socket, &Request::ClipboardHistory) {
                    Ok(ipc::Response::History { entries }) => entries,
                    _ => vec![],
                };
                f(Some(s), history);
            }
            true
        });
        let _ = r;
        f(None, vec![]);
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_without_daemon() {
        let m = build_menu(None, &[]);
        assert!(matches!(m[0], Entry::Label(_)));
    }

    #[test]
    fn menu_marks_active_machine() {
        let s = Status {
            name: "pc".into(),
            active: "mac".into(),
            machines: vec!["pc".into(), "mac".into()],
            hotkeys: vec![("switch_to:mac".into(), "Ctrl+Alt+2".into())],
            ..Default::default()
        };
        let m = build_menu(Some(&s), &[]);
        let radios: Vec<_> = m
            .iter()
            .filter_map(|e| match e {
                Entry::Radio { label, selected, .. } => Some((label.clone(), *selected)),
                _ => None,
            })
            .collect();
        assert_eq!(radios[0], ("pc (this machine)".into(), false));
        assert_eq!(radios[1], ("mac    Ctrl+Alt+2".into(), true));
        assert_eq!(icon_state(Some(&s)), IconState::Remote);
    }

    #[test]
    fn icon_has_pixels() {
        let (px, w, h) = icon_rgba(IconState::Local, true);
        assert_eq!(px.len() as u32, w * h * 4);
        assert!(px.chunks(4).any(|p| p[3] == 255));
    }
}
