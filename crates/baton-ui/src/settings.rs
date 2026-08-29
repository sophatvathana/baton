//! Settings window (egui). Edits config.toml and tells batond to reload.

use baton::config::{Config, DdcSender, DisplayConfig, Paths};
use baton::hotkey::Hotkey;
use baton::ipc::{self, PairPrompt, Request, Response, Status};
use eframe::egui::{self, Color32, RichText};
use std::sync::{Arc, Mutex};

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Machines,
    Hotkeys,
    Monitor,
    Input,
    Clipboard,
    Advanced,
    About,
}

#[derive(Default)]
struct Shared {
    status: Option<Status>,
    prompts: Vec<PairPrompt>,
    messages: Vec<(String, bool)>,
    detected_input: Option<u16>,
}

struct App {
    paths: Paths,
    cfg: Config,
    saved: Config,
    tab: Tab,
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
    std::thread::spawn(move || {
        let r = ipc::request(&socket, &req);
        let mut s = shared.lock().unwrap();
        match r {
            Ok(Response::Value { value }) => s.detected_input = Some(value),
            Ok(_) if !ok_text.is_empty() => s.messages.push((ok_text.to_string(), false)),
            Ok(_) => {}
            Err(e) => s.messages.push((format!("{e:#}"), true)),
        }
        ctx.request_repaint();
    });
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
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
                        s.messages.push((if accepted { format!("Paired with {name}") } else { format!("{name} rejected pairing") }, !accepted));
                    }
                    ipc::Event::Notice { text } => s.messages.push((text, false)),
                }
                ctx.request_repaint();
                true
            });
            sh.lock().unwrap().status = None;
            ctx.request_repaint();
            std::thread::sleep(std::time::Duration::from_secs(2));
        });
        App {
            paths,
            saved: cfg.clone(),
            cfg,
            tab: Tab::Machines,
            shared,
            recording: None,
            pair_address: String::new(),
            new_remap: (String::new(), String::new()),
            brightness: 75,
        }
    }

    fn machines(&self) -> Vec<String> {
        let mut m = vec![self.cfg.name.clone()];
        m.extend(self.cfg.peers.iter().map(|p| p.name.clone()));
        m
    }

    fn validation(&self) -> Option<String> {
        self.cfg.validate().err().map(|e| format!("{e:#}"))
    }

    fn save(&mut self, ctx: &egui::Context) {
        // Pairing may have added peers since we loaded: keep the daemon's list.
        if let Ok(on_disk) = Config::load(&self.paths.config_file()) {
            for p in on_disk.peers {
                if !self.cfg.peers.iter().any(|x| x.fingerprint == p.fingerprint) && self.saved.peers.iter().all(|x| x.fingerprint != p.fingerprint) {
                    self.cfg.peers.push(p);
                }
            }
        }
        match self.cfg.save(&self.paths.config_file()) {
            Ok(()) => {
                self.saved = self.cfg.clone();
                request_async(&self.shared, ctx, Request::Reload, "Saved and applied");
            }
            Err(e) => self.shared.lock().unwrap().messages.push((format!("Save failed: {e:#}"), true)),
        }
    }

    // ------------------------------------------------------------------ tabs

    fn tab_machines(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let (status, prompts) = {
            let s = self.shared.lock().unwrap();
            (s.status.clone(), s.prompts.clone())
        };
        if self.cfg.peers.is_empty() {
            ui.group(|ui| {
                ui.heading("Get started");
                ui.label("1. Install Baton on the other machine and start it.");
                ui.label("2. Press “Pair new machine” here and run `baton pair` (or this button) there.");
                ui.label("3. Check that both show the same code, then accept on both.");
                ui.label("4. Monitor tab: detect each machine's input, then test switching.");
            });
            ui.add_space(8.0);
        }
        ui.heading("This machine");
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.text_edit_singleline(&mut self.cfg.name);
        });
        if let Some(s) = &status {
            ui.label(RichText::new(format!("Fingerprint {}", &s.fingerprint[..32.min(s.fingerprint.len())])).small().weak());
        } else {
            ui.colored_label(Color32::LIGHT_RED, "batond is not running");
        }
        ui.add_space(8.0);
        ui.heading("Paired machines");
        if self.cfg.peers.is_empty() {
            ui.label("None yet.");
        }
        let mut forget = None;
        egui::Grid::new("peers").striped(true).num_columns(4).show(ui, |ui| {
            for p in &self.cfg.peers {
                let live = status.as_ref().and_then(|s| s.peers.iter().find(|x| x.fingerprint == p.fingerprint));
                let connected = live.map(|l| l.connected).unwrap_or(false);
                ui.label(if connected { RichText::new("●").color(Color32::GREEN) } else { RichText::new("○").weak() });
                ui.label(&p.name);
                ui.label(live.and_then(|l| l.address.clone()).or(p.address.clone()).unwrap_or_else(|| "searching…".into()));
                ui.horizontal(|ui| {
                    if let Some(r) = live.and_then(|l| l.rtt_ms) {
                        ui.label(format!("{r:.1} ms"));
                    }
                    if ui.button("Forget").clicked() {
                        forget = Some(p.name.clone());
                    }
                });
                ui.end_row();
            }
        });
        if let Some(name) = forget {
            self.cfg.peers.retain(|p| p.name != name);
            self.saved.peers.retain(|p| p.name != name);
            request_async(&self.shared, ctx, Request::Unpair { name }, "Forgotten");
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("➕ Pair new machine").clicked() {
                let address = Some(self.pair_address.trim().to_string()).filter(|a| !a.is_empty());
                request_async(&self.shared, ctx, Request::PairStart { address }, "Pairing for 2 minutes: start pairing on the other machine too");
            }
            ui.label("Address (optional):");
            ui.add(egui::TextEdit::singleline(&mut self.pair_address).hint_text("192.168.100.20 or Tailscale IP").desired_width(220.0));
        });
        for p in prompts {
            ui.group(|ui| {
                ui.label(RichText::new(format!("Pair with “{}” at {}?", p.name, p.address)).strong());
                ui.label(RichText::new(format!("Code: {}", p.code)).size(22.0).monospace());
                ui.label("Accept only if the other machine shows the same code.");
                ui.horizontal(|ui| {
                    if ui.button("✔ Accept").clicked() {
                        request_async(&self.shared, ctx, Request::PairRespond { fingerprint: p.fingerprint.clone(), accept: true }, "Waiting for the other machine…");
                    }
                    if ui.button("✖ Reject").clicked() {
                        request_async(&self.shared, ctx, Request::PairRespond { fingerprint: p.fingerprint.clone(), accept: false }, "");
                        self.shared.lock().unwrap().prompts.retain(|x| x.fingerprint != p.fingerprint);
                    }
                });
            });
        }
    }

    fn hotkey_row(&mut self, ui: &mut egui::Ui, label: &str, id: &str, value: &mut String) {
        ui.label(label);
        let recording = self.recording.as_deref() == Some(id);
        let text = if recording { "Press keys…".to_string() } else if value.is_empty() { "—".into() } else { value.clone() };
        ui.label(RichText::new(text).monospace());
        ui.horizontal(|ui| {
            if ui.button(if recording { "Cancel" } else { "Record" }).clicked() {
                self.recording = if recording { None } else { Some(id.to_string()) };
            }
            if ui.button("Clear").clicked() {
                value.clear();
            }
        });
        if !value.is_empty() {
            if let Err(e) = Hotkey::parse(value) {
                ui.colored_label(Color32::LIGHT_RED, e);
            }
        }
        ui.end_row();
    }

    fn tab_hotkeys(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // Record: take the next key press with its modifiers.
        if let Some(id) = self.recording.clone() {
            let pressed = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                    _ => None,
                })
            });
            if let Some((key, m)) = pressed {
                let mut parts = vec![];
                if m.ctrl {
                    parts.push("Ctrl");
                }
                if m.alt {
                    parts.push("Alt");
                }
                if m.shift {
                    parts.push("Shift");
                }
                if m.mac_cmd || (m.command && !m.ctrl) {
                    parts.push("Super");
                }
                let name = key.name().to_string();
                let combo = format!("{}{}{}", parts.join("+"), if parts.is_empty() { "" } else { "+" }, name);
                let h = &mut self.cfg.hotkeys;
                match id.as_str() {
                    "next" => h.switch_next = combo,
                    "emergency" => h.emergency = combo,
                    "pause" => h.pause = combo,
                    m => {
                        h.switch_to.insert(m.trim_start_matches("to:").to_string(), combo);
                    }
                }
                self.recording = None;
            }
        }
        ui.label("Hotkeys work on the machine whose keyboard you are using. The emergency key always gives control back to it.");
        ui.add_space(6.0);
        egui::Grid::new("hotkeys").num_columns(4).spacing([16.0, 8.0]).show(ui, |ui| {
            let mut v = self.cfg.hotkeys.switch_next.clone();
            self.hotkey_row(ui, "Switch to next machine", "next", &mut v);
            self.cfg.hotkeys.switch_next = v;
            for m in self.machines() {
                let mut v = self.cfg.hotkeys.switch_to.get(&m).cloned().unwrap_or_default();
                self.hotkey_row(ui, &format!("Switch to {m}"), &format!("to:{m}"), &mut v);
                if v.is_empty() {
                    self.cfg.hotkeys.switch_to.remove(&m);
                } else {
                    self.cfg.hotkeys.switch_to.insert(m, v);
                }
            }
            let mut v = self.cfg.hotkeys.pause.clone();
            self.hotkey_row(ui, "Pause / resume", "pause", &mut v);
            self.cfg.hotkeys.pause = v;
            let mut v = self.cfg.hotkeys.emergency.clone();
            self.hotkey_row(ui, "Emergency: take control back", "emergency", &mut v);
            self.cfg.hotkeys.emergency = v;
        });
        ui.add_space(6.0);
        ui.label(RichText::new("You can also type combos such as LeftShift+RightShift+Escape or Mouse4 into config.toml.").small().weak());
    }

    fn tab_monitor(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let detected = self.shared.lock().unwrap().detected_input.take();
        ui.label("Baton switches the monitor input over DDC/CI. Each machine stores its own input code; they share them when connected.");
        ui.add_space(6.0);
        let machines = self.machines();
        let mut remove = None;
        for (i, d) in self.cfg.displays.iter_mut().enumerate() {
            if let Some(v) = detected {
                if i == 0 {
                    d.input = Some(v);
                }
            }
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut d.enabled, "");
                    ui.label("Display");
                    ui.text_edit_singleline(&mut d.name);
                    if ui.button("Remove").clicked() {
                        remove = Some(i);
                    }
                });
                egui::Grid::new(format!("disp{i}")).num_columns(2).show(ui, |ui| {
                    ui.label(if cfg!(target_os = "macos") { "m1ddc display #" } else { "I2C bus" });
                    let mut bus = d.bus.map(|b| b.to_string()).unwrap_or_default();
                    if ui.add(egui::TextEdit::singleline(&mut bus).hint_text("auto").desired_width(60.0)).changed() {
                        d.bus = bus.trim().parse().ok();
                    }
                    ui.end_row();
                    ui.label("This machine's input");
                    ui.horizontal(|ui| {
                        let mut code = d.input.map(|c| format!("0x{c:02x}")).unwrap_or_default();
                        if ui.add(egui::TextEdit::singleline(&mut code).hint_text("0x11").desired_width(60.0)).changed() {
                            d.input = u16::from_str_radix(code.trim().trim_start_matches("0x"), 16).ok();
                        }
                        if let Some(c) = d.input {
                            ui.label(baton::display::input_name(c));
                        }
                        if ui.button("Detect").on_hover_text("Reads the monitor's current input. Use while this machine is on screen.").clicked() {
                            request_async(&self.shared, ctx, Request::DdcGet { display: Some(d.name.clone()) }, "");
                        }
                    });
                    ui.end_row();
                    ui.label("Who sends the switch");
                    egui::ComboBox::from_id_salt(format!("sender{i}"))
                        .selected_text(format!("{:?}", d.sender))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut d.sender, DdcSender::Source, "Source: machine on screen (most reliable)");
                            ui.selectable_value(&mut d.sender, DdcSender::Target, "Target: machine being switched to");
                            ui.selectable_value(&mut d.sender, DdcSender::Initiator, "Initiator: machine where the hotkey was pressed");
                            ui.selectable_value(&mut d.sender, DdcSender::None, "None: don't touch the monitor");
                        });
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    ui.label("Test:");
                    for m in &machines {
                        if ui.button(format!("Show {m}")).clicked() {
                            request_async(&self.shared, ctx, Request::MonitorOnly { machine: m.clone() }, "");
                        }
                    }
                });
            });
        }
        if let Some(i) = remove {
            self.cfg.displays.remove(i);
        }
        if ui.button("➕ Add display").clicked() {
            self.cfg.displays.push(DisplayConfig { name: format!("display{}", self.cfg.displays.len() + 1), ..Default::default() });
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label("Brightness");
            let r = ui.add(egui::Slider::new(&mut self.brightness, 0..=100).suffix("%"));
            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                request_async(&self.shared, ctx, Request::Brightness { value: self.brightness }, "");
            }
        });
    }

    fn tab_input(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.cfg.input.capture, "Capture this machine's keyboard and mouse (it is the one you type on)");
        ui.horizontal(|ui| {
            ui.label("Never grab devices named:");
            let mut s = self.cfg.input.exclude_devices.join(", ");
            if ui.text_edit_singleline(&mut s).changed() {
                self.cfg.input.exclude_devices = s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
            }
        });
        ui.separator();
        ui.label(RichText::new("When this machine is controlled from another one").strong());
        ui.add(egui::Slider::new(&mut self.cfg.pointer.speed, 0.2..=4.0).text("Pointer speed"));
        ui.checkbox(&mut self.cfg.pointer.acceleration, "Pointer acceleration (recommended on macOS)");
        ui.checkbox(&mut self.cfg.pointer.invert_scroll, "Reverse scroll direction");
        ui.separator();
        ui.label(RichText::new("Key remapping (applied to keys this machine receives)").strong());
        let mut remove = None;
        egui::Grid::new("remap").num_columns(3).show(ui, |ui| {
            for (from, to) in &self.cfg.remap {
                ui.label(RichText::new(from).monospace());
                ui.label(RichText::new(format!("→ {to}")).monospace());
                if ui.button("✖").clicked() {
                    remove = Some(from.clone());
                }
                ui.end_row();
            }
        });
        if let Some(k) = remove {
            self.cfg.remap.remove(&k);
        }
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.new_remap.0).hint_text("LEFTCTRL").desired_width(110.0));
            ui.label("→");
            ui.add(egui::TextEdit::singleline(&mut self.new_remap.1).hint_text("LEFTMETA").desired_width(110.0));
            if ui.button("Add").clicked() {
                let (f, t) = (self.new_remap.0.trim().to_uppercase(), self.new_remap.1.trim().to_uppercase());
                if baton::keys::code_from_name(&f).is_some() && baton::keys::code_from_name(&t).is_some() {
                    self.cfg.remap.insert(f, t);
                    self.new_remap = Default::default();
                } else {
                    self.shared.lock().unwrap().messages.push(("Unknown key name".into(), true));
                }
            }
        });
        if ui.button("Preset: swap Ctrl ↔ Cmd (PC keyboard on a Mac)").clicked() {
            self.cfg.remap.insert("LEFTCTRL".into(), "LEFTMETA".into());
            self.cfg.remap.insert("LEFTMETA".into(), "LEFTCTRL".into());
        }
    }

    fn tab_clipboard(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.cfg.clipboard;
        ui.checkbox(&mut c.enabled, "Sync the clipboard between machines");
        ui.add_enabled_ui(c.enabled, |ui| {
            ui.checkbox(&mut c.text, "Text");
            ui.checkbox(&mut c.html, "Rich text (HTML)");
            ui.checkbox(&mut c.images, "Images");
            ui.checkbox(&mut c.files, "Files and folders");
            ui.add(egui::Slider::new(&mut c.max_size_mb, 1..=1024).text("Max size (MB)"));
            ui.add(egui::Slider::new(&mut c.history, 0..=200).text("History entries (memory only)"));
            ui.checkbox(&mut c.skip_secrets, "Never sync passwords from password managers");
        });
    }

    fn tab_advanced(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("adv").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Listen address");
            ui.text_edit_singleline(&mut self.cfg.listen);
            ui.end_row();
            ui.label("");
            ui.label(RichText::new("Use your Tailscale IP to accept connections only from your tailnet.").small().weak());
            ui.end_row();
            ui.label("LAN discovery (mDNS)");
            ui.checkbox(&mut self.cfg.discovery, "");
            ui.end_row();
            ui.label("On-screen notice");
            ui.checkbox(&mut self.cfg.osd.enabled, "");
            ui.end_row();
            for (label, v) in [
                ("Run when this machine becomes active", &mut self.cfg.hooks.on_activate),
                ("Run when it stops being active", &mut self.cfg.hooks.on_deactivate),
                ("Run on every switch", &mut self.cfg.hooks.on_switch),
            ] {
                ui.label(label);
                let mut s = v.clone().unwrap_or_default();
                if ui.add(egui::TextEdit::singleline(&mut s).hint_text("shell command").desired_width(320.0)).changed() {
                    *v = Some(s).filter(|s| !s.trim().is_empty());
                }
                ui.end_row();
            }
        });
        ui.label(RichText::new("Hooks get BATON_ACTIVE, BATON_PREVIOUS and BATON_SELF. Example: switch audio output with wpctl or SwitchAudioSource.").small().weak());
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Open config file").clicked() {
                crate::common::open(&self.paths.config_file().display().to_string());
            }
            if ui.button("Open log").clicked() {
                crate::common::open(&self.paths.log_file().display().to_string());
            }
        });
    }

    fn tab_about(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let status = self.shared.lock().unwrap().status.clone();
        ui.heading(format!("Baton {}", baton::VERSION));
        ui.label("One desk, two machines, one key.");
        ui.add_space(8.0);
        match &status {
            Some(s) => {
                ui.label(format!("Running as {} on {} · up {} min · {} switches", s.name, s.os, s.uptime_secs / 60, s.switches));
                if let Some(ms) = s.last_switch_ms {
                    ui.label(format!("Last monitor switch command took {ms:.0} ms"));
                }
                if s.warnings.is_empty() {
                    ui.colored_label(Color32::GREEN, "✔ No problems found");
                }
                for w in &s.warnings {
                    ui.colored_label(Color32::from_rgb(255, 160, 0), format!("⚠ {w}"));
                }
                if ui.button("Copy diagnostics").clicked() {
                    ctx.copy_text(serde_json::to_string_pretty(s).unwrap_or_default());
                }
            }
            None => {
                ui.colored_label(Color32::LIGHT_RED, "batond is not running");
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::TopBottomPanel::top("tabs").show(ctx, |ui| {
            ui.horizontal(|ui| {
                for (t, name) in [
                    (Tab::Machines, "Machines"),
                    (Tab::Hotkeys, "Hotkeys"),
                    (Tab::Monitor, "Monitor"),
                    (Tab::Input, "Keyboard & Mouse"),
                    (Tab::Clipboard, "Clipboard"),
                    (Tab::Advanced, "Advanced"),
                    (Tab::About, "About"),
                ] {
                    ui.selectable_value(&mut self.tab, t, name);
                }
            });
        });
        egui::TopBottomPanel::bottom("actions").show(ctx, |ui| {
            let messages: Vec<(String, bool)> = {
                let mut s = self.shared.lock().unwrap();
                let n = s.messages.len();
                if n > 3 {
                    s.messages.drain(..n - 3);
                }
                s.messages.clone()
            };
            for (m, err) in messages.iter().rev().take(1) {
                ui.colored_label(if *err { Color32::LIGHT_RED } else { Color32::GRAY }, m);
            }
            ui.horizontal(|ui| {
                let dirty = self.cfg != self.saved;
                let invalid = self.validation();
                if let Some(e) = &invalid {
                    ui.colored_label(Color32::LIGHT_RED, e);
                }
                if ui.add_enabled(dirty && invalid.is_none(), egui::Button::new("💾 Save")).clicked() {
                    self.save(ctx);
                }
                if ui.add_enabled(dirty, egui::Button::new("Revert")).clicked() {
                    self.cfg = self.saved.clone();
                }
                if dirty {
                    ui.label(RichText::new("Unsaved changes").weak());
                }
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                Tab::Machines => self.tab_machines(ui, ctx),
                Tab::Hotkeys => self.tab_hotkeys(ui, ctx),
                Tab::Monitor => self.tab_monitor(ui, ctx),
                Tab::Input => self.tab_input(ui),
                Tab::Clipboard => self.tab_clipboard(ui),
                Tab::Advanced => self.tab_advanced(ui),
                Tab::About => self.tab_about(ui, ctx),
            });
        });
    }
}

pub fn run() -> anyhow::Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Baton Settings")
            .with_app_id("baton-settings")
            .with_inner_size([760.0, 560.0])
            .with_min_inner_size([560.0, 400.0]),
        ..Default::default()
    };
    eframe::run_native("Baton Settings", opts, Box::new(|cc| Ok(Box::new(App::new(cc)))))
        .map_err(|e| anyhow::anyhow!("{e}"))
}
