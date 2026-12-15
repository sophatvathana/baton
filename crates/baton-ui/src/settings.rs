//! Settings window. Edits config.toml and tells batond to reload.

use crate::theme::{self, *};
use baton::config::{Config, DdcSender, DisplayConfig, Paths};
use baton::hotkey::Hotkey;
use baton::ipc::{self, PairPrompt, Request, Response, Status};
use eframe::egui::{self, Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, RichText, Sense, Stroke, Vec2};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(PartialEq, Clone, Copy)]
enum Page {
    Machines,
    Hotkeys,
    Monitor,
    Input,
    Clipboard,
    Advanced,
    About,
}

const PAGES: &[(Page, &str, &str)] = &[
    (Page::Machines, "💻", "Machines"),
    (Page::Hotkeys, "⌨", "Hotkeys"),
    (Page::Monitor, "🖥", "Monitor"),
    (Page::Input, "🖱", "Keyboard & Mouse"),
    (Page::Clipboard, "📋", "Clipboard"),
    (Page::Advanced, "⚙", "Advanced"),
    (Page::About, "ℹ", "About"),
];

const INPUTS: &[(u16, &str)] = &[
    (0x11, "HDMI 1"),
    (0x12, "HDMI 2"),
    (0x0f, "DisplayPort 1"),
    (0x10, "DisplayPort 2"),
    (0x1b, "USB-C"),
    (0x03, "DVI"),
    (0x01, "VGA"),
];

fn input_label(code: u16) -> String {
    INPUTS
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(c, n)| format!("{n}  ·  0x{c:02x}"))
        .unwrap_or_else(|| format!("Custom  ·  0x{code:02x}"))
}

struct Toast {
    text: String,
    error: bool,
    at: Instant,
}

#[derive(Default)]
struct Shared {
    status: Option<Status>,
    prompts: Vec<PairPrompt>,
    toasts: Vec<Toast>,
    detected_input: Option<(String, u16)>,
}

impl Shared {
    fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.toasts.push(Toast { text: text.into(), error, at: Instant::now() });
    }
}

struct App {
    paths: Paths,
    cfg: Config,
    saved: Config,
    page: Page,
    shared: Arc<Mutex<Shared>>,
    recording: Option<String>,
    pair_address: String,
    new_remap: (String, String),
    brightness: u16,
}

fn request_async(shared: &Arc<Mutex<Shared>>, ctx: &egui::Context, req: Request, ok_text: &'static str) {
    let shared = shared.clone();
    let ctx = ctx.clone();
    let socket = Paths::resolve().socket;
    let display = match &req {
        Request::DdcGet { display } => display.clone(),
        _ => None,
    };
    std::thread::spawn(move || {
        let r = ipc::request(&socket, &req);
        let mut s = shared.lock().unwrap();
        match r {
            Ok(Response::Value { value }) => {
                s.detected_input = Some((display.unwrap_or_default(), value));
                s.toast(format!("Detected {}", input_label(value)), false);
            }
            Ok(_) if !ok_text.is_empty() => s.toast(ok_text, false),
            Ok(_) => {}
            Err(e) => s.toast(format!("{e:#}"), true),
        }
        ctx.request_repaint();
    });
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        theme::install(&cc.egui_ctx);
        let paths = Paths::resolve();
        let cfg = Config::load(&paths.config_file()).unwrap_or_default();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (sh, ctx) = (shared.clone(), cc.egui_ctx.clone());
        let socket = paths.socket.clone();
        std::thread::spawn(move || loop {
            let _ = ipc::subscribe(&socket, |ev| {
                let mut s = sh.lock().unwrap();
                match ev {
                    ipc::Event::Status(st) => {
                        s.prompts = st.pending_pairs.clone();
                        s.status = Some(st);
                    }
                    ipc::Event::PairPrompt(p) => {
                        if !s.prompts.iter().any(|x| x.fingerprint == p.fingerprint) {
                            s.prompts.push(p);
                        }
                    }
                    ipc::Event::PairDone { name, accepted } => {
                        s.prompts.clear();
                        if accepted {
                            s.toast(format!("Paired with {name}"), false);
                        } else {
                            s.toast(format!("{name} declined pairing"), true);
                        }
                    }
                    ipc::Event::Notice { text } => s.toast(text, false),
                }
                ctx.request_repaint();
                true
            });
            sh.lock().unwrap().status = None;
            ctx.request_repaint();
            std::thread::sleep(Duration::from_secs(2));
        });
        App {
            paths,
            saved: cfg.clone(),
            cfg,
            page: std::env::args()
                .nth(2)
                .and_then(|a| PAGES.iter().find(|(_, _, l)| l.to_lowercase().starts_with(&a.to_lowercase())).map(|p| p.0))
                .unwrap_or(Page::Machines),
            shared,
            recording: None,
            pair_address: String::new(),
            new_remap: (String::new(), String::new()),
            brightness: 75,
        }
    }

    fn status(&self) -> Option<Status> {
        self.shared.lock().unwrap().status.clone()
    }

    fn toast(&self, text: impl Into<String>, error: bool) {
        self.shared.lock().unwrap().toast(text, error);
    }

    fn machines(&self) -> Vec<String> {
        let mut m = vec![self.cfg.name.clone()];
        m.extend(self.cfg.peers.iter().map(|p| p.name.clone()));
        m
    }

    fn save(&mut self, ctx: &egui::Context) {
        // Pairing may have added peers since this window loaded the file: keep them.
        if let Ok(on_disk) = Config::load(&self.paths.config_file()) {
            for p in on_disk.peers {
                let known = self.cfg.peers.iter().chain(self.saved.peers.iter()).any(|x| x.fingerprint == p.fingerprint);
                if !known {
                    self.cfg.peers.push(p);
                }
            }
        }
        match self.cfg.save(&self.paths.config_file()) {
            Ok(()) => {
                self.saved = self.cfg.clone();
                request_async(&self.shared, ctx, Request::Reload, "Settings saved");
            }
            Err(e) => self.toast(format!("Couldn't save: {e:#}"), true),
        }
    }

    // ---------------------------------------------------------------- chrome

    fn sidebar(&mut self, ctx: &egui::Context) {
        let status = self.status();
        egui::SidePanel::left("nav")
            .exact_width(224.0)
            .resizable(false)
            .frame(egui::Frame::new().fill(SIDEBAR).inner_margin(Margin::symmetric(14, 18)).stroke(Stroke::new(1.0_f32, BORDER)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    logo(ui, 30.0);
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.add_space(1.0);
                        ui.label(heading("Baton").size(17.0));
                        ui.add_space(-6.0);
                        ui.label(RichText::new(format!("Version {}", baton::VERSION)).size(11.5).color(FAINT));
                    });
                });
                ui.add_space(22.0);
                for (page, icon, label) in PAGES {
                    if nav_item(ui, self.page == *page, icon, label).clicked() {
                        self.page = *page;
                        self.recording = None;
                    }
                    ui.add_space(2.0);
                }
                {
                    ui.add_space((ui.available_height() - 104.0).max(12.0));
                    egui::Frame::new()
                        .fill(SURFACE)
                        .stroke(Stroke::new(1.0_f32, BORDER))
                        .corner_radius(CornerRadius::same(9))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.vertical(|ui| match &status {
                                None => {
                                    status_dot(ui, RED, "Service not running");
                                    if ui.button("Start").clicked() {
                                        std::thread::spawn(crate::common::start_daemon);
                                    }
                                }
                                Some(s) => {
                                    let connected: Vec<_> = s.peers.iter().filter(|p| p.connected).collect();
                                    if s.paused {
                                        status_dot(ui, ORANGE, "Paused");
                                    } else if connected.is_empty() {
                                        status_dot(ui, FAINT, "Not connected");
                                    } else {
                                        status_dot(ui, GREEN, &format!("Connected to {}", connected[0].name));
                                    }
                                    ui.label(muted(format!("Active: {}", s.active)).size(11.5));
                                    if !s.warnings.is_empty() {
                                        let n = s.warnings.len();
                                        let t = if n == 1 { "1 issue · see About".to_string() } else { format!("{n} issues · see About") };
                                        ui.label(RichText::new(t).size(11.5).color(ORANGE));
                                    }
                                }
                            });
                        });
                }
            });
    }

    fn save_bar(&mut self, ctx: &egui::Context) {
        let dirty = self.cfg != self.saved;
        if !dirty {
            return;
        }
        let invalid = self.cfg.validate().err().map(|e| format!("{e:#}"));
        egui::TopBottomPanel::bottom("save")
            .frame(egui::Frame::new().fill(SURFACE).inner_margin(Margin::symmetric(24, 12)).stroke(Stroke::new(1.0_f32, BORDER)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    match &invalid {
                        Some(e) => ui.label(RichText::new(format!("⚠ {e}")).color(RED)),
                        None => ui.label(RichText::new("You have unsaved changes").color(MUTED)),
                    };
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let save = ui.add_enabled_ui(invalid.is_none(), |ui| primary_button(ui, "Save changes")).inner;
                        if save.clicked() {
                            self.save(ctx);
                        }
                        if ghost_button(ui, "Discard").clicked() {
                            self.cfg = self.saved.clone();
                        }
                    });
                });
            });
    }

    fn toasts(&self, ctx: &egui::Context) {
        let mut s = self.shared.lock().unwrap();
        s.toasts.retain(|t| t.at.elapsed() < Duration::from_secs(5));
        let Some(t) = s.toasts.last() else { return };
        let color = if t.error { RED } else { GREEN };
        let text = t.text.clone();
        drop(s);
        egui::Area::new("toast".into())
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(112.0, -72.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(SURFACE_HI)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .corner_radius(CornerRadius::same(9))
                    .inner_margin(Margin::symmetric(14, 9))
                    .shadow(egui::epaint::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(90) })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                            ui.painter().circle_filled(rect.center(), 4.0, color);
                            ui.label(RichText::new(text).color(TEXT));
                        });
                    });
            });
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    // ---------------------------------------------------------------- pages

    fn page_machines(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let status = self.status();
        let prompts = self.shared.lock().unwrap().prompts.clone();
        page_header(ui, "Machines", "Pair computers that share your monitor, and see which one is in front.");

        for p in &prompts {
            callout(ui, ACCENT, |ui| {
                ui.label(heading(&format!("Pair with “{}”?", p.name)).size(16.0));
                ui.label(muted(format!("Request from {}. Accept only if the other screen shows the same code.", p.address)));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    for group in p.code.split(' ') {
                        egui::Frame::new()
                            .fill(FIELD)
                            .stroke(Stroke::new(1.0_f32, BORDER))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(14, 6))
                            .show(ui, |ui| {
                                ui.label(RichText::new(group).size(26.0).monospace().color(TEXT).extra_letter_spacing(6.0));
                            });
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if primary_button(ui, "Accept").clicked() {
                            request_async(&self.shared, ctx, Request::PairRespond { fingerprint: p.fingerprint.clone(), accept: true }, "Waiting for the other machine to accept…");
                        }
                        if ghost_button(ui, "Decline").clicked() {
                            request_async(&self.shared, ctx, Request::PairRespond { fingerprint: p.fingerprint.clone(), accept: false }, "");
                            self.shared.lock().unwrap().prompts.retain(|x| x.fingerprint != p.fingerprint);
                        }
                    });
                });
            });
            ui.add_space(12.0);
        }

        // Overview: machine tiles.
        card(ui, |ui| {
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let os = status.as_ref().map(|s| os_name(&s.os)).unwrap_or("This machine");
                let active = status.as_ref().map(|s| s.active.clone()).unwrap_or_default();
                machine_tile(ui, &self.cfg.name, &format!("This machine · {os}"), GREEN, active == self.cfg.name);
                if self.cfg.peers.is_empty() {
                    link_glyph(ui, false);
                    placeholder_tile(ui);
                }
                for p in &self.cfg.peers {
                    let live = status.as_ref().and_then(|s| s.peers.iter().find(|x| x.fingerprint == p.fingerprint));
                    let connected = live.map(|l| l.connected).unwrap_or(false);
                    link_glyph(ui, connected);
                    let sub = match live {
                        Some(l) if l.connected => format!(
                            "{} · {}",
                            l.os.as_deref().map(os_name).unwrap_or("Connected"),
                            l.rtt_ms.map(|r| format!("{r:.1} ms")).unwrap_or_default()
                        ),
                        _ => "Not connected".into(),
                    };
                    machine_tile(ui, &p.name, &sub, if connected { GREEN } else { FAINT }, active == p.name);
                }
            });
            ui.add_space(14.0);
        });

        section(ui, "This machine");
        rows_card(ui, |r| {
            r.row("Name", "Shown to the other machines and in hotkeys.", |ui| {
                ui.add(egui::TextEdit::singleline(&mut self.cfg.name).desired_width(200.0));
            });
            if let Some(s) = &status {
                let fp = s.fingerprint.clone();
                r.row("Identity", "Certificate fingerprint. Pairing pins it.", |ui| {
                    if ghost_button(ui, "Copy").clicked() {
                        ui.ctx().copy_text(fp.clone());
                    }
                    value(ui, &format!("{}…", &fp[..16.min(fp.len())]));
                });
            }
        });

        section(ui, "Paired machines");
        let mut forget = None;
        rows_card(ui, |r| {
            if self.cfg.peers.is_empty() {
                r.row("No machines yet", "Pair one below to start switching.", |_| {});
            }
            for p in &self.cfg.peers {
                let live = status.as_ref().and_then(|s| s.peers.iter().find(|x| x.fingerprint == p.fingerprint));
                let addr = live.and_then(|l| l.address.clone()).or(p.address.clone()).unwrap_or_else(|| "Found automatically on the network".into());
                r.row(&p.name, &addr, |ui| {
                    if danger_button(ui, "Forget").clicked() {
                        forget = Some(p.name.clone());
                    }
                });
            }
        });
        if let Some(name) = forget {
            self.cfg.peers.retain(|p| p.name != name);
            self.saved.peers.retain(|p| p.name != name);
            request_async(&self.shared, ctx, Request::Unpair { name }, "Machine forgotten");
        }

        section(ui, "Pair a new machine");
        let pairing = status.as_ref().map(|s| s.pairing).unwrap_or(false);
        card(ui, |ui| {
            ui.add_space(12.0);
            if pairing {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Waiting for the other machine…").color(TEXT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ghost_button(ui, "Cancel").clicked() {
                            request_async(&self.shared, ctx, Request::PairCancel, "");
                        }
                    });
                });
                ui.label(muted("On the other machine, open Baton Settings on the Machines page, or run `baton pair`. Both screens will show a code."));
            } else {
                ui.label(muted("Start pairing on both machines. They find each other on your network; enter an address only if they don't."));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.pair_address)
                            .hint_text("Address (optional), e.g. 192.168.100.20")
                            .desired_width(300.0),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if primary_button(ui, "Start pairing").clicked() {
                            let address = Some(self.pair_address.trim().to_string()).filter(|a| !a.is_empty());
                            request_async(&self.shared, ctx, Request::PairStart { address }, "");
                        }
                    });
                });
            }
            ui.add_space(12.0);
        });
    }

    fn page_hotkeys(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.capture_recording(ctx);
        page_header(ui, "Hotkeys", "Shortcuts work on the machine whose keyboard you're using.");
        let machines = self.machines();
        let mut entries: Vec<(String, String, String, String)> = vec![(
            "next".into(),
            "Switch to next machine".into(),
            "Cycles through connected machines.".into(),
            self.cfg.hotkeys.switch_next.clone(),
        )];
        for m in &machines {
            entries.push((format!("to:{m}"), format!("Switch to {m}"), String::new(), self.cfg.hotkeys.switch_to.get(m).cloned().unwrap_or_default()));
        }
        section(ui, "Switching");
        let mut changes: Vec<(String, String)> = vec![];
        rows_card(ui, |r| {
            for (id, title, desc, value) in &entries {
                self.hotkey_row(r, id, title, desc, value, &mut changes);
            }
        });
        section(ui, "Control");
        let extra = vec![
            ("pause".to_string(), "Pause or resume".to_string(), "Keeps everything on this machine until resumed.".to_string(), self.cfg.hotkeys.pause.clone()),
            (
                "emergency".to_string(),
                "Emergency: take control back".to_string(),
                "Returns control to this machine, always.".to_string(),
                self.cfg.hotkeys.emergency.clone(),
            ),
        ];
        rows_card(ui, |r| {
            for (id, title, desc, value) in &extra {
                self.hotkey_row(r, id, title, desc, value, &mut changes);
            }
        });
        for (id, v) in changes {
            self.set_hotkey(&id, v);
        }
        ui.add_space(8.0);
        ui.label(muted("Tip: combinations such as LeftShift+RightShift+Escape or Mouse4 can also be written in config.toml."));
    }

    fn hotkey_row(&self, r: &mut Rows, id: &str, title: &str, desc: &str, value: &str, changes: &mut Vec<(String, String)>) {
        let recording = self.recording.as_deref() == Some(id);
        let err = if value.is_empty() { None } else { Hotkey::parse(value).err() };
        let desc = err.as_deref().unwrap_or(desc);
        let mut start = false;
        r.row(title, desc, |ui| {
            if !value.is_empty() && !recording && ghost_button(ui, "Clear").clicked() {
                changes.push((id.to_string(), String::new()));
            }
            if ui.button(if recording { "Cancel" } else { "Change" }).clicked() {
                start = true;
            }
            ui.add_space(6.0);
            if recording {
                badge(ui, "Press a key combination…", ACCENT);
            } else {
                keycaps(ui, value, false);
            }
        });
        if start {
            // Interior mutability is avoided by recording intent through `changes`.
            changes.push((format!("__record:{id}"), String::new()));
        }
    }

    fn set_hotkey(&mut self, id: &str, v: String) {
        if let Some(rec) = id.strip_prefix("__record:") {
            self.recording = if self.recording.as_deref() == Some(rec) { None } else { Some(rec.to_string()) };
            return;
        }
        let h = &mut self.cfg.hotkeys;
        match id {
            "next" => h.switch_next = v,
            "emergency" => h.emergency = v,
            "pause" => h.pause = v,
            m => {
                let m = m.trim_start_matches("to:").to_string();
                if v.is_empty() {
                    h.switch_to.remove(&m);
                } else {
                    h.switch_to.insert(m, v);
                }
            }
        }
    }

    fn capture_recording(&mut self, ctx: &egui::Context) {
        let Some(id) = self.recording.clone() else { return };
        let pressed = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                _ => None,
            })
        });
        let Some((key, m)) = pressed else { return };
        if key == egui::Key::Escape && m.is_none() {
            self.recording = None;
            return;
        }
        let mut parts = vec![];
        if m.ctrl {
            parts.push("Ctrl".to_string());
        }
        if m.alt {
            parts.push("Alt".to_string());
        }
        if m.shift {
            parts.push("Shift".to_string());
        }
        if m.mac_cmd || (m.command && !m.ctrl) {
            parts.push("Super".to_string());
        }
        parts.push(key.name().to_string());
        self.recording = None;
        self.set_hotkey(&id, parts.join("+"));
    }

    fn page_monitor(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        page_header(ui, "Monitor", "Baton switches your monitor's input over DDC/CI each time you switch machines.");
        if let Some((name, v)) = self.shared.lock().unwrap().detected_input.take() {
            if let Some(d) = self.cfg.displays.iter_mut().find(|d| name.is_empty() || d.name == name) {
                d.input = Some(v);
            }
        }
        let machines = self.machines();
        let mut remove = None;
        let multi = self.cfg.displays.len() > 1;
        for (i, d) in self.cfg.displays.iter_mut().enumerate() {
            section(ui, &if multi { format!("Display {}", i + 1) } else { "Display".to_string() });
            let shared = self.shared.clone();
            rows_card(ui, |r| {
                r.row("Switch this display", "Turn off if this monitor should never change input.", |ui| {
                    toggle(ui, &mut d.enabled);
                });
                r.row("Name", "Must match on every machine.", |ui| {
                    ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(160.0));
                });
                r.row("This machine's input", "Detect while this machine is on screen.", |ui| {
                    if ui.button("Detect").clicked() {
                        request_async(&shared, ctx, Request::DdcGet { display: Some(d.name.clone()) }, "");
                    }
                    let current = d.input.map(input_label).unwrap_or_else(|| "Not set".into());
                    egui::ComboBox::from_id_salt(("input", i)).selected_text(current).width(190.0).show_ui(ui, |ui| {
                        for (code, _) in INPUTS {
                            ui.selectable_value(&mut d.input, Some(*code), input_label(*code));
                        }
                    });
                });
                r.row(
                    if cfg!(target_os = "macos") { "Display number" } else { "I2C bus" },
                    "Leave empty to use the first monitor found.",
                    |ui| {
                        let mut bus = d.bus.map(|b| b.to_string()).unwrap_or_default();
                        if ui.add(egui::TextEdit::singleline(&mut bus).hint_text("Auto").desired_width(70.0)).changed() {
                            d.bus = bus.trim().parse().ok();
                        }
                    },
                );
                r.row("Switch command sent by", "“Machine on screen” works with almost every monitor.", |ui| {
                    let label = |s: DdcSender| match s {
                        DdcSender::Source => "Machine on screen",
                        DdcSender::Target => "Machine switched to",
                        DdcSender::Initiator => "Machine with the hotkey",
                        DdcSender::None => "Nobody (manual)",
                    };
                    egui::ComboBox::from_id_salt(("sender", i)).selected_text(label(d.sender)).width(190.0).show_ui(ui, |ui| {
                        for s in [DdcSender::Source, DdcSender::Target, DdcSender::Initiator, DdcSender::None] {
                            ui.selectable_value(&mut d.sender, s, label(s));
                        }
                    });
                });
                r.row("Test", "Switches only the monitor; keyboard and mouse stay here.", |ui| {
                    for m in machines.iter().rev() {
                        if ui.button(format!("Show {m}")).clicked() {
                            request_async(&shared, ctx, Request::MonitorOnly { machine: m.clone() }, "");
                        }
                    }
                });
                if multi {
                    r.row("Remove display", "", |ui| {
                        if danger_button(ui, "Remove").clicked() {
                            remove = Some(i);
                        }
                    });
                }
            });
        }
        if let Some(i) = remove {
            self.cfg.displays.remove(i);
        }
        ui.add_space(8.0);
        if ghost_button(ui, "+ Add another display").clicked() {
            self.cfg.displays.push(DisplayConfig { name: format!("display{}", self.cfg.displays.len() + 1), ..Default::default() });
        }
        section(ui, "Picture");
        rows_card(ui, |r| {
            r.row("Brightness", "Applied to every enabled display.", |ui| {
                let resp = ui.add(egui::Slider::new(&mut self.brightness, 0..=100).suffix("%"));
                if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                    request_async(&self.shared, ctx, Request::Brightness { value: self.brightness }, "");
                }
            });
        });
    }

    fn page_input(&mut self, ui: &mut egui::Ui) {
        page_header(ui, "Keyboard & Mouse", "How this machine shares its devices, and how it behaves when controlled remotely.");
        section(ui, "This machine's devices");
        let mut exclude = self.cfg.input.exclude_devices.join(", ");
        rows_card(ui, |r| {
            r.row("Share keyboard and mouse", "Turn on for the machine you physically type on.", |ui| {
                toggle(ui, &mut self.cfg.input.capture);
            });
            r.row("Ignore devices", "Comma-separated name fragments, e.g. “Yubikey”.", |ui| {
                ui.add(egui::TextEdit::singleline(&mut exclude).hint_text("None").desired_width(220.0));
            });
        });
        self.cfg.input.exclude_devices = exclude.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();

        section(ui, "When controlled from another machine");
        rows_card(ui, |r| {
            r.row("Pointer speed", "", |ui| {
                ui.add(egui::Slider::new(&mut self.cfg.pointer.speed, 0.2..=4.0).fixed_decimals(1).suffix("×"));
            });
            r.row("Pointer acceleration", "Recommended on macOS.", |ui| {
                toggle(ui, &mut self.cfg.pointer.acceleration);
            });
            r.row("Reverse scrolling", "", |ui| {
                toggle(ui, &mut self.cfg.pointer.invert_scroll);
            });
        });

        section(ui, "Key remapping");
        let mut remove = None;
        let mut add = false;
        let mut preset = false;
        rows_card(ui, |r| {
            if self.cfg.remap.is_empty() {
                r.row("No remapped keys", "Keys arrive exactly as pressed.", |ui| {
                    if ghost_button(ui, "Use PC keyboard on Mac preset").clicked() {
                        preset = true;
                    }
                });
            }
            for (from, to) in &self.cfg.remap {
                r.custom(|ui| {
                    ui.horizontal(|ui| {
                        keycaps(ui, &pretty_code(from), false);
                        arrow(ui);
                        keycaps(ui, &pretty_code(to), false);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ghost_button(ui, "Remove").clicked() {
                                remove = Some(from.clone());
                            }
                        });
                    });
                });
            }
            r.custom(|ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.new_remap.0).hint_text("From, e.g. LEFTCTRL").desired_width(170.0));
                    arrow(ui);
                    ui.add(egui::TextEdit::singleline(&mut self.new_remap.1).hint_text("To, e.g. LEFTMETA").desired_width(170.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Add").clicked() {
                            add = true;
                        }
                    });
                });
            });
        });
        if let Some(k) = remove {
            self.cfg.remap.remove(&k);
        }
        if preset {
            self.cfg.remap.insert("LEFTCTRL".into(), "LEFTMETA".into());
            self.cfg.remap.insert("LEFTMETA".into(), "LEFTCTRL".into());
        }
        if add {
            let (f, t) = (self.new_remap.0.trim().to_uppercase(), self.new_remap.1.trim().to_uppercase());
            if baton::keys::code_from_name(&f).is_some() && baton::keys::code_from_name(&t).is_some() {
                self.cfg.remap.insert(f, t);
                self.new_remap = Default::default();
            } else {
                self.toast("Unknown key name. Use names like LEFTCTRL, LEFTMETA, CAPSLOCK", true);
            }
        }
    }

    fn page_clipboard(&mut self, ui: &mut egui::Ui) {
        page_header(ui, "Clipboard", "Copy on one machine, paste on the other.");
        let c = &mut self.cfg.clipboard;
        section(ui, "Sync");
        rows_card(ui, |r| {
            r.row("Share clipboard", "Sends what you copy to your other machines.", |ui| {
                toggle(ui, &mut c.enabled);
            });
        });
        ui.add_enabled_ui(c.enabled, |ui| {
            section(ui, "What to share");
            rows_card(ui, |r| {
                r.row("Text", "", |ui| {
                    toggle(ui, &mut c.text);
                });
                r.row("Rich text", "Formatting from browsers and documents.", |ui| {
                    toggle(ui, &mut c.html);
                });
                r.row("Images", "Screenshots and copied pictures.", |ui| {
                    toggle(ui, &mut c.images);
                });
                r.row("Files and folders", "Copied into a cache folder on the other machine.", |ui| {
                    toggle(ui, &mut c.files);
                });
            });
            section(ui, "Privacy and limits");
            rows_card(ui, |r| {
                r.row("Skip passwords", "Items marked secret by password managers never leave this machine.", |ui| {
                    toggle(ui, &mut c.skip_secrets);
                });
                r.row("Largest item", "", |ui| {
                    ui.add(egui::Slider::new(&mut c.max_size_mb, 1..=1024).logarithmic(true).suffix(" MB"));
                });
                r.row("History", "Kept in memory only; shown in the tray menu.", |ui| {
                    ui.add(egui::Slider::new(&mut c.history, 0..=200).suffix(" items"));
                });
            });
        });
    }

    fn page_advanced(&mut self, ui: &mut egui::Ui) {
        page_header(ui, "Advanced", "Network, notifications and automation.");
        section(ui, "Network");
        rows_card(ui, |r| {
            r.row("Listen address", "Use your Tailscale IP to accept only tailnet connections.", |ui| {
                ui.add(egui::TextEdit::singleline(&mut self.cfg.listen).desired_width(200.0));
            });
            r.row("Find machines automatically", "Announces this machine on the local network (mDNS).", |ui| {
                toggle(ui, &mut self.cfg.discovery);
            });
        });
        section(ui, "Notifications");
        rows_card(ui, |r| {
            r.row("On-screen notice", "Briefly shows the machine name after switching.", |ui| {
                toggle(ui, &mut self.cfg.osd.enabled);
            });
        });
        section(ui, "Automation");
        rows_card(ui, |r| {
            for (title, desc, v) in [
                ("When this machine becomes active", "Shell command.", &mut self.cfg.hooks.on_activate),
                ("When it stops being active", "Shell command.", &mut self.cfg.hooks.on_deactivate),
                ("On every switch", "Gets BATON_ACTIVE, BATON_PREVIOUS, BATON_SELF.", &mut self.cfg.hooks.on_switch),
            ] {
                r.row(title, desc, |ui| {
                    let mut s = v.clone().unwrap_or_default();
                    if ui.add(egui::TextEdit::singleline(&mut s).hint_text("None").desired_width(240.0)).changed() {
                        *v = Some(s).filter(|s| !s.trim().is_empty());
                    }
                });
            }
        });
        section(ui, "Files");
        let (cfg_path, log_path) = (self.paths.config_file().display().to_string(), self.paths.log_file().display().to_string());
        rows_card(ui, |r| {
            r.row("Configuration", &cfg_path, |ui| {
                if ui.button("Open").clicked() {
                    crate::common::open(&cfg_path);
                }
            });
            r.row("Log", &log_path, |ui| {
                if ui.button("Open").clicked() {
                    crate::common::open(&log_path);
                }
            });
        });
    }

    fn page_about(&mut self, ui: &mut egui::Ui) {
        let status = self.status();
        ui.add_space(28.0);
        card(ui, |ui| {
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                logo(ui, 52.0);
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(heading("Baton").size(22.0));
                    ui.label(muted(format!("Version {} · One desk, two machines, one key.", baton::VERSION)));
                });
            });
            ui.add_space(18.0);
        });
        section(ui, "Health");
        rows_card(ui, |r| match &status {
            None => {
                r.row("Service", "batond is not running.", |ui| badge(ui, "Stopped", RED));
            }
            Some(s) => {
                r.row("Service", &format!("Running as “{}” on {}.", s.name, os_name(&s.os)), |ui| badge(ui, "Running", GREEN));
                if s.warnings.is_empty() {
                    r.row("Permissions and devices", "Everything Baton needs is available.", |ui| badge(ui, "OK", GREEN));
                }
                for w in &s.warnings {
                    r.row("Needs attention", w, |ui| badge(ui, "Action", ORANGE));
                }
            }
        });
        if let Some(s) = &status {
            section(ui, "Activity");
            let s = s.clone();
            rows_card(ui, |r| {
                r.row("Uptime", "", |ui| {
                    value(ui, &human_duration(s.uptime_secs));
                });
                r.row("Switches", "", |ui| {
                    value(ui, &s.switches.to_string());
                });
                if let Some(ms) = s.last_switch_ms {
                    r.row("Last monitor switch", "Time the DDC command took.", |ui| {
                        value(ui, &format!("{ms:.0} ms"));
                    });
                }
                r.row("Diagnostics", "Copies the full status as JSON for a bug report.", |ui| {
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(serde_json::to_string_pretty(&s).unwrap_or_default());
                    }
                });
            });
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.sidebar(ctx);
        self.save_bar(ctx);
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG)).show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let avail = ui.available_width();
                let width = (avail - 64.0).min(CONTENT_WIDTH);
                let pad = ((avail - width) / 2.0).max(32.0);
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        match self.page {
                            Page::Machines => self.page_machines(ui, ctx),
                            Page::Hotkeys => self.page_hotkeys(ui, ctx),
                            Page::Monitor => self.page_monitor(ui, ctx),
                            Page::Input => self.page_input(ui),
                            Page::Clipboard => self.page_clipboard(ui),
                            Page::Advanced => self.page_advanced(ui),
                            Page::About => self.page_about(ui),
                        }
                        ui.add_space(40.0);
                    });
                });
            });
        });
        self.toasts(ctx);
    }
}

// ---------------------------------------------------------------- pieces

fn os_name(os: &str) -> &'static str {
    match os {
        "linux" => "Linux",
        "macos" => "macOS",
        "fake" => "Test mode",
        _ => "Computer",
    }
}

fn human_duration(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min", s / 60),
        s if s < 86_400 => format!("{} h {} min", s / 3600, (s % 3600) / 60),
        s => format!("{} days", s / 86_400),
    }
}

fn pretty_code(name: &str) -> String {
    let n = name.to_uppercase();
    let side = |rest: &str, side: &str| format!("{side} {}", theme::pretty_key(rest));
    if let Some(r) = n.strip_prefix("LEFT") {
        side(r, "Left")
    } else if let Some(r) = n.strip_prefix("RIGHT") {
        side(r, "Right")
    } else {
        theme::pretty_key(&n)
    }
}

/// App mark: rounded square with a monitor glyph.
fn logo(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, size * 0.24, ACCENT);
    let s = size / 30.0;
    let screen = egui::Rect::from_center_size(rect.center() - Vec2::new(0.0, 2.0 * s), Vec2::new(18.0 * s, 12.0 * s));
    p.rect_stroke(screen, 2.5 * s, Stroke::new(2.0 * s, Color32::WHITE), egui::StrokeKind::Middle);
    p.line_segment([egui::pos2(rect.center().x, screen.bottom()), egui::pos2(rect.center().x, screen.bottom() + 3.5 * s)], Stroke::new(2.0 * s, Color32::WHITE));
    p.line_segment(
        [egui::pos2(rect.center().x - 5.0 * s, screen.bottom() + 4.0 * s), egui::pos2(rect.center().x + 5.0 * s, screen.bottom() + 4.0 * s)],
        Stroke::new(2.0 * s, Color32::WHITE),
    );
}

fn nav_item(ui: &mut egui::Ui, selected: bool, icon: &str, label: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), Sense::click());
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, 8.0, SURFACE_HI);
        p.rect_filled(egui::Rect::from_min_size(rect.left_top() + Vec2::new(0.0, 9.0), Vec2::new(3.0, 18.0)), 2.0, ACCENT);
    } else if resp.hovered() {
        p.rect_filled(rect, 8.0, SURFACE);
    }
    let color = if selected { TEXT } else { MUTED };
    p.text(rect.left_center() + Vec2::new(16.0, 0.0), Align2::LEFT_CENTER, icon, FontId::proportional(15.0), if selected { ACCENT } else { FAINT });
    p.text(rect.left_center() + Vec2::new(42.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(14.0), color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn arrow(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(22.0, 16.0), Sense::hover());
    let (l, r, y) = (rect.left() + 3.0, rect.right() - 3.0, rect.center().y);
    let st = Stroke::new(1.5_f32, FAINT);
    ui.painter().line_segment([egui::pos2(l, y), egui::pos2(r, y)], st);
    ui.painter().line_segment([egui::pos2(r - 5.0, y - 4.0), egui::pos2(r, y)], st);
    ui.painter().line_segment([egui::pos2(r - 5.0, y + 4.0), egui::pos2(r, y)], st);
}

fn machine_tile(ui: &mut egui::Ui, name: &str, sub: &str, dot: Color32, active: bool) {
    egui::Frame::new()
        .fill(if active { ACCENT.gamma_multiply(0.10) } else { SURFACE_HI })
        .stroke(Stroke::new(1.0_f32, if active { ACCENT.gamma_multiply(0.7) } else { BORDER }))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(180.0);
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("💻").size(22.0).color(if active { ACCENT } else { MUTED }));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if active {
                            badge(ui, "In front", ACCENT);
                        }
                    });
                });
                ui.add_space(2.0);
                ui.label(heading(name).size(15.0));
                status_dot(ui, dot, sub);
            });
        });
}

fn placeholder_tile(ui: &mut egui::Ui) {
    egui::Frame::new()
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(180.0);
            ui.vertical(|ui| {
                ui.label(RichText::new("💻").size(22.0).color(BORDER));
                ui.add_space(2.0);
                ui.label(RichText::new("No other machine").size(15.0).color(MUTED));
                ui.label(muted("Pair one below"));
            });
        });
}

/// Connection line between two machine tiles: solid when connected, dashed otherwise.
fn link_glyph(ui: &mut egui::Ui, connected: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(56.0, 40.0), Sense::hover());
    let y = rect.center().y;
    let color = if connected { GREEN } else { FAINT };
    let (a, b) = (rect.left() + 6.0, rect.right() - 6.0);
    if connected {
        ui.painter().line_segment([egui::pos2(a, y), egui::pos2(b, y)], Stroke::new(2.0_f32, color));
    } else {
        let mut x = a;
        while x < b {
            ui.painter().line_segment([egui::pos2(x, y), egui::pos2((x + 4.0).min(b), y)], Stroke::new(2.0_f32, color));
            x += 8.0;
        }
    }
    ui.painter().circle_filled(egui::pos2(a, y), 3.5, color);
    ui.painter().circle_filled(egui::pos2(b, y), 3.5, color);
}

pub fn run() -> anyhow::Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Baton Settings")
            .with_app_id("baton-settings")
            .with_inner_size([980.0, 720.0])
            .with_min_inner_size([760.0, 520.0]),
        ..Default::default()
    };
    eframe::run_native("Baton Settings", opts, Box::new(|cc| Ok(Box::new(App::new(cc))))).map_err(|e| anyhow::anyhow!("{e}"))
}
