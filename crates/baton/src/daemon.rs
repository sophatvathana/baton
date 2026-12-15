//! batond: one actor that owns all state. Network links, capture threads, the clipboard watcher,
//! the IPC socket and a 1 s ticker all feed messages into it.

use crate::actions;
use crate::clip::{ClipItem, History};
use crate::config::{Config, DdcSender, Paths, PeerConfig};
use crate::discovery::{Discovery, Found};
use crate::display;
use crate::hotkey::HotkeyAction;
use crate::ipc::{Event, PairPrompt, PeerStatus, Request, Response, Status};
use crate::net::{self, Identity, Link, LinkEvent};
use crate::platform::{CaptureEvent, CaptureHandle, Clipboard, ClipboardOptions, Injector, Platform};
use crate::proto::{self, Caps, ClipPayload, Control, DisplayInput, Input};
use anyhow::{anyhow, bail, Context, Result};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

pub struct Options {
    pub paths: Paths,
    pub platform: Arc<dyn Platform>,
    /// Overrides `listen` from the config (tests).
    pub listen: Option<SocketAddr>,
    /// Force mDNS off (tests).
    pub no_discovery: bool,
}

/// How often the watchdog checks the machine we control.
const WATCH_EVERY: Duration = Duration::from_millis(200);
/// Silence from the controlled machine after which control comes home.
const UNRESPONSIVE_AFTER: Duration = Duration::from_millis(1000);

enum Msg {
    Link(usize, LinkEvent),
    Linked { link: Link, dialer: bool },
    DialDone(String),
    /// Fast liveness check of the machine receiving our input.
    Watch,
    Capture(CaptureEvent),
    Clip(ClipItem),
    Found(Found),
    Ipc(Request, oneshot::Sender<Response>),
    Subscribe(mpsc::UnboundedSender<Event>),
    DdcFailed { display: String, input: u16, error: String, fallback: Option<String> },
    DdcDone { started: Instant },
    InputDetected { display: String, input: u16 },
    Tick,
}

struct Conn {
    link: Link,
    /// Fingerprint of whichever side dialed; used to break ties between duplicate connections.
    dialer_fp: String,
    since: Instant,
    trusted: bool,
    hello: Option<Control>,
    name: Option<String>,
    os: Option<String>,
    caps: Option<Caps>,
    inputs: Vec<DisplayInput>,
    pair: Option<PairState>,
}

#[derive(Default)]
struct PairState {
    local_ok: bool,
    remote_ok: bool,
    prompted: bool,
}

pub struct Daemon {
    paths: Paths,
    cfg: Config,
    id: Arc<Identity>,
    platform: Arc<dyn Platform>,
    endpoint: quinn::Endpoint,
    tx: mpsc::UnboundedSender<Msg>,
    no_discovery: bool,

    conns: HashMap<usize, Conn>,
    pending_events: HashMap<usize, Vec<LinkEvent>>,
    active: String,
    seq: u64,
    paused: bool,
    clip_paused: bool,
    capture: Option<CaptureHandle>,
    injector: Option<Arc<dyn Injector>>,
    clipboard: Option<Arc<dyn Clipboard>>,
    history: History,
    last_hash: u64,
    last_remote_set: Option<Instant>,
    next_clip_id: u64,
    forwarding_to: Option<String>,
    /// Received-packet count of the forwarding link and when it last grew.
    fwd_alive: Option<(u64, Instant)>,
    receiving_from: Option<String>,
    accum: (f64, f64),
    /// Sender stamp of the last timed motion received, for real pointer speed.
    last_motion_us: Option<u32>,
    remap: BTreeMap<u16, u16>,
    subscribers: Vec<mpsc::UnboundedSender<Event>>,
    pairing_until: Option<Instant>,
    discovery: Option<Discovery>,
    found: HashMap<String, Found>,
    dialing: HashSet<String>,
    last_dial: HashMap<String, Instant>,
    platform_warnings: Vec<String>,
    other_warnings: Vec<String>,
    started: Instant,
    ticks: u64,
    switches: u64,
    last_switch_ms: Option<f64>,
    shown_since: Option<Instant>,
    detected: HashMap<String, u16>,
    detecting: bool,
    quit: bool,
    /// Quit only to re-exec: a setting changed that running threads can't pick up.
    restart: bool,
    /// Config file mtime and size last seen, to apply edits without a restart.
    cfg_stamp: Option<(std::time::SystemTime, u64)>,
    /// Last config parse error reported, so a half-saved file is reported once.
    cfg_error: Option<String>,
}

impl Daemon {
    fn me(&self) -> &str {
        &self.cfg.name
    }

    fn max_clip(&self) -> usize {
        (self.cfg.clipboard.max_size_mb as usize).saturating_mul(1 << 20)
    }

    fn trusted(&self) -> impl Iterator<Item = &Conn> {
        self.conns.values().filter(|c| c.trusted && c.name.is_some())
    }

    fn conn_by_name(&self, name: &str) -> Option<&Conn> {
        self.trusted().find(|c| c.name.as_deref() == Some(name))
    }

    fn link_by_name(&self, name: &str) -> Option<Link> {
        self.conn_by_name(name).map(|c| c.link.clone())
    }

    fn connected_fp(&self, fp: &str) -> bool {
        self.conns.values().any(|c| c.link.fingerprint == fp)
    }

    fn broadcast(&self, msg: Control) {
        for c in self.trusted() {
            c.link.send(msg.clone());
        }
    }

    fn emit(&mut self, ev: Event) {
        self.subscribers.retain(|s| s.send(ev.clone()).is_ok());
    }

    fn emit_status(&mut self) {
        let s = self.status();
        self.emit(Event::Status(s));
    }

    fn notice(&mut self, text: impl Into<String>) {
        let text = text.into();
        tracing::info!("{text}");
        self.emit(Event::Notice { text });
    }

    fn own_inputs(&self) -> Vec<DisplayInput> {
        self.cfg
            .displays
            .iter()
            .filter(|d| d.enabled)
            .filter_map(|d| {
                d.input
                    .or_else(|| self.detected.get(&d.name).copied())
                    .map(|input| DisplayInput { display: d.name.clone(), input })
            })
            .collect()
    }

    fn caps(&self) -> Caps {
        Caps {
            capture: self.capture.is_some(),
            inject: self.injector.is_some(),
            clipboard: self.clipboard.is_some(),
            ddc: self.cfg.displays.iter().any(|d| d.enabled),
        }
    }

    fn hello(&self) -> Control {
        Control::Hello {
            version: proto::PROTOCOL_VERSION,
            name: self.cfg.name.clone(),
            os: self.platform.os().into(),
            caps: self.caps(),
            inputs: self.own_inputs(),
            active: self.active.clone(),
            seq: self.seq,
        }
    }

    fn machines(&self) -> Vec<String> {
        let mut m: Vec<String> = self.trusted().filter_map(|c| c.name.clone()).collect();
        m.sort();
        m.dedup();
        m.insert(0, self.cfg.name.clone());
        m
    }

    pub fn status(&self) -> Status {
        let mut peers: Vec<PeerStatus> = self
            .cfg
            .peers
            .iter()
            .map(|p| {
                let c = self.conns.values().find(|c| c.trusted && c.link.fingerprint == p.fingerprint);
                PeerStatus {
                    name: c.and_then(|c| c.name.clone()).unwrap_or_else(|| p.name.clone()),
                    fingerprint: p.fingerprint.clone(),
                    connected: c.is_some(),
                    os: c.and_then(|c| c.os.clone()),
                    address: c.map(|c| c.link.addr.to_string()).or_else(|| p.address.clone()),
                    rtt_ms: c.map(|c| c.link.rtt_ms()),
                }
            })
            .collect();
        peers.sort_by(|a, b| a.name.cmp(&b.name));
        let mut warnings = self.platform_warnings.clone();
        warnings.extend(self.other_warnings.iter().cloned());
        let mut hotkeys = vec![];
        let h = &self.cfg.hotkeys;
        if !h.switch_next.is_empty() {
            hotkeys.push(("switch_next".into(), h.switch_next.clone()));
        }
        for (m, k) in &h.switch_to {
            hotkeys.push((format!("switch_to:{m}"), k.clone()));
        }
        if !h.pause.is_empty() {
            hotkeys.push(("pause".into(), h.pause.clone()));
        }
        hotkeys.push(("emergency".into(), h.emergency.clone()));
        Status {
            name: self.cfg.name.clone(),
            os: self.platform.os().into(),
            version: crate::VERSION.into(),
            fingerprint: self.id.fingerprint.clone(),
            active: self.active.clone(),
            paused: self.paused,
            clipboard_paused: self.clip_paused,
            clipboard_enabled: self.cfg.clipboard.enabled && self.clipboard.is_some(),
            capture: self.capture.is_some(),
            forwarding_to: self.forwarding_to.clone(),
            receiving_from: self.receiving_from.clone(),
            machines: self.machines(),
            peers,
            warnings,
            pairing: self.pairing_until.is_some(),
            pending_pairs: self.pending_prompts(),
            hotkeys,
            uptime_secs: self.started.elapsed().as_secs(),
            switches: self.switches,
            last_switch_ms: self.last_switch_ms,
            config_path: self.paths.config_file().display().to_string(),
            log_path: self.paths.log_file().display().to_string(),
        }
    }

    fn pending_prompts(&self) -> Vec<PairPrompt> {
        self.conns
            .values()
            .filter(|c| c.pair.as_ref().map(|p| p.prompted && !p.local_ok).unwrap_or(false))
            .map(|c| self.prompt_for(c))
            .collect()
    }

    fn prompt_for(&self, c: &Conn) -> PairPrompt {
        PairPrompt {
            name: c.name.clone().unwrap_or_else(|| "?".into()),
            fingerprint: c.link.fingerprint.clone(),
            address: c.link.addr.to_string(),
            code: net::pairing_code(&self.id.fingerprint, &c.link.fingerprint),
        }
    }

    // ---------------------------------------------------------------- startup

    async fn new(opts: Options, tx: mpsc::UnboundedSender<Msg>) -> Result<Self> {
        let paths = opts.paths;
        let cfg_path = paths.config_file();
        let cfg = Config::load(&cfg_path)?;
        if !cfg_path.exists() {
            cfg.save(&cfg_path)?;
            tracing::info!("wrote default config to {}", cfg_path.display());
        }
        let id = Arc::new(Identity::load_or_create(&paths.config_dir)?);
        let listen: SocketAddr = match opts.listen {
            Some(l) => l,
            None => cfg.listen.parse().with_context(|| format!("invalid listen address '{}'", cfg.listen))?,
        };
        let endpoint = net::make_endpoint(&id, listen)?;
        tracing::info!("{} listening on {} (fingerprint {})", cfg.name, endpoint.local_addr()?, &id.fingerprint[..16]);
        let remap = cfg.remap_table().map_err(|e| anyhow!(e))?;
        Ok(Daemon {
            active: cfg.name.clone(),
            history: History::new(cfg.clipboard.history),
            paths,
            remap,
            cfg,
            id,
            platform: opts.platform,
            endpoint,
            tx,
            no_discovery: opts.no_discovery,
            conns: HashMap::new(),
            pending_events: HashMap::new(),
            seq: 0,
            paused: false,
            clip_paused: false,
            capture: None,
            injector: None,
            clipboard: None,
            last_hash: 0,
            last_remote_set: None,
            next_clip_id: 1,
            forwarding_to: None,
            fwd_alive: None,
            receiving_from: None,
            accum: (0.0, 0.0),
            last_motion_us: None,
            subscribers: vec![],
            pairing_until: None,
            discovery: None,
            found: HashMap::new(),
            dialing: HashSet::new(),
            last_dial: HashMap::new(),
            platform_warnings: vec![],
            other_warnings: vec![],
            started: Instant::now(),
            ticks: 0,
            switches: 0,
            last_switch_ms: None,
            shown_since: None,
            detected: HashMap::new(),
            detecting: false,
            quit: false,
            restart: false,
            cfg_stamp: config_stamp(&cfg_path),
            cfg_error: None,
        })
    }

    fn start_services(&mut self) -> Result<()> {
        // Injector: always on, so this machine can be controlled.
        match self.platform.start_injector() {
            Ok(i) => self.injector = Some(i),
            Err(e) => self.other_warnings.push(format!("Cannot inject input: {e:#}")),
        }

        // Capture.
        if self.cfg.input.capture {
            let hk = self.cfg.hotkey_set().map_err(|e| anyhow!(e))?;
            let handle = CaptureHandle::new(hk);
            let (ctx, mut crx) = mpsc::unbounded_channel();
            match self.platform.start_capture(handle.clone(), self.cfg.input.exclude_devices.clone(), ctx) {
                Ok(()) => {
                    self.capture = Some(handle);
                    let tx = self.tx.clone();
                    tokio::spawn(async move {
                        while let Some(ev) = crx.recv().await {
                            if tx.send(Msg::Capture(ev)).is_err() {
                                break;
                            }
                        }
                    });
                }
                Err(e) => self.other_warnings.push(format!("Cannot capture input: {e:#}")),
            }
        }

        // Clipboard.
        if self.cfg.clipboard.enabled {
            let (ctx, mut crx) = mpsc::unbounded_channel();
            let opts = ClipboardOptions {
                max_size: self.max_clip(),
                files_dir: self.paths.cache_dir.join("files"),
                read_files: self.cfg.clipboard.files,
            };
            match self.platform.start_clipboard(opts, ctx) {
                Ok(c) => {
                    self.clipboard = Some(c);
                    let tx = self.tx.clone();
                    tokio::spawn(async move {
                        while let Some(item) = crx.recv().await {
                            if tx.send(Msg::Clip(item)).is_err() {
                                break;
                            }
                        }
                    });
                }
                Err(e) => self.other_warnings.push(format!("Clipboard unavailable: {e:#}")),
            }
        }

        // Discovery.
        if self.cfg.discovery && !self.no_discovery {
            let (ftx, mut frx) = mpsc::unbounded_channel();
            let port = self.endpoint.local_addr()?.port();
            match Discovery::start(&self.cfg.name, &self.id.fingerprint, port, ftx) {
                Ok(d) => {
                    self.discovery = Some(d);
                    let tx = self.tx.clone();
                    tokio::spawn(async move {
                        while let Some(f) = frx.recv().await {
                            if tx.send(Msg::Found(f)).is_err() {
                                break;
                            }
                        }
                    });
                }
                Err(e) => self.other_warnings.push(format!("mDNS discovery unavailable: {e:#}")),
            }
        }

        // Incoming connections.
        let ep = self.endpoint.clone();
        let tx = self.tx.clone();
        let max_clip = self.max_clip();
        tokio::spawn(async move {
            while let Some(incoming) = ep.accept().await {
                let tx = tx.clone();
                tokio::spawn(async move {
                    match incoming.await {
                        Ok(conn) => link_up(conn, false, max_clip, tx).await,
                        Err(e) => tracing::debug!("incoming handshake failed: {e}"),
                    }
                });
            }
        });

        // IPC.
        let sock = self.paths.socket.clone();
        if let Some(dir) = sock.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if sock.exists() {
            if std::os::unix::net::UnixStream::connect(&sock).is_ok() {
                bail!("another batond is already running ({})", sock.display());
            }
            std::fs::remove_file(&sock)?;
        }
        let listener = tokio::net::UnixListener::bind(&sock)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600))?;
        }
        let tx = self.tx.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve_ipc(stream, tx.clone()));
            }
        });

        // Ticker.
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_secs(1));
            loop {
                iv.tick().await;
                if tx.send(Msg::Tick).is_err() {
                    break;
                }
            }
        });

        // Watchdog for the machine we control: much quicker than the QUIC idle timeout.
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(WATCH_EVERY);
            iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                iv.tick().await;
                if tx.send(Msg::Watch).is_err() {
                    break;
                }
            }
        });

        self.platform_warnings = self.platform.warnings();
        Ok(())
    }

    // ---------------------------------------------------------------- main loop

    async fn run_loop(&mut self, mut rx: mpsc::UnboundedReceiver<Msg>) {
        while let Some(msg) = rx.recv().await {
            self.handle(msg);
            if self.quit {
                break;
            }
        }
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(t) = self.forwarding_to.take() {
            if let Some(l) = self.link_by_name(&t) {
                l.send(Control::Leave);
            }
        }
        if let Some(c) = &self.capture {
            c.set_remote(false);
        }
        for c in self.conns.values() {
            c.link.close("shutdown");
        }
        let _ = std::fs::remove_file(&self.paths.socket);
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Linked { link, dialer } => self.on_linked(link, dialer),
            Msg::Link(id, ev) => {
                if self.conns.contains_key(&id) {
                    self.on_link_event(id, ev);
                } else if matches!(ev, LinkEvent::Closed(_)) {
                    self.pending_events.remove(&id);
                } else {
                    self.pending_events.entry(id).or_default().push(ev);
                }
            }
            Msg::DialDone(fp) => {
                self.dialing.remove(&fp);
            }
            Msg::Capture(ev) => self.on_capture(ev),
            Msg::Clip(item) => self.on_local_clip(item),
            Msg::Found(f) => {
                let pairing = f.pairing;
                let fp = f.fingerprint.clone();
                self.found.insert(fp.clone(), f);
                if pairing && self.pairing_until.is_some() {
                    self.maybe_dial(&fp);
                }
            }
            Msg::Ipc(req, reply) => self.on_ipc(req, reply),
            Msg::Subscribe(s) => {
                let _ = s.send(Event::Status(self.status()));
                self.subscribers.push(s);
            }
            Msg::DdcFailed { display, input, error, fallback } => {
                let d = &display;
                tracing::warn!("DDC on {d} failed: {error}");
                match fallback.and_then(|f| self.link_by_name(&f)) {
                    Some(l) => l.send(Control::DdcRequest { display, input }),
                    None => self.notice(format!("Monitor switch failed: {error}")),
                }
            }
            Msg::DdcDone { started } => {
                self.last_switch_ms = Some(started.elapsed().as_secs_f64() * 1000.0);
            }
            Msg::InputDetected { display, input } => {
                self.detecting = false;
                let d = &display;
                tracing::info!("detected this machine's input on {d}: 0x{input:02x}");
                self.detected.insert(display.clone(), input);
                if let Some(d) = self.cfg.displays.iter_mut().find(|d| d.name == display) {
                    d.input = Some(input);
                    let _ = self.cfg.save(&self.paths.config_file());
                }
                self.broadcast(self.hello());
                self.emit_status();
            }
            Msg::Tick => self.on_tick(),
            Msg::Watch => self.on_watch(),
        }
    }

    // ---------------------------------------------------------------- connections

    fn on_linked(&mut self, link: Link, dialer: bool) {
        let fp = link.fingerprint.clone();
        let paired = self.cfg.peer_by_fingerprint(&fp).is_some();
        if !paired && self.pairing_until.is_none() {
            tracing::info!("rejecting unpaired machine {} ({})", link.addr, &fp[..16]);
            link.close("not paired");
            return;
        }
        let dialer_fp = if dialer { self.id.fingerprint.clone() } else { fp.clone() };
        // Duplicate connection to the same peer: keep the one dialed by the lower fingerprint.
        if let Some((&old_id, old)) = self.conns.iter().find(|(_, c)| c.link.fingerprint == fp) {
            if old.dialer_fp <= dialer_fp {
                link.close("duplicate");
                return;
            }
            old.link.close("duplicate");
            self.conns.remove(&old_id);
        }
        tracing::info!("connected to {} ({}){}", link.addr, &fp[..16], if paired { "" } else { " for pairing" });
        let id = link.id;
        link.send(self.hello());
        self.conns.insert(
            id,
            Conn {
                link,
                dialer_fp,
                since: Instant::now(),
                trusted: paired,
                hello: None,
                name: None,
                os: None,
                caps: None,
                inputs: vec![],
                pair: if paired { None } else { Some(PairState::default()) },
            },
        );
        for ev in self.pending_events.remove(&id).unwrap_or_default() {
            self.on_link_event(id, ev);
        }
    }

    fn on_link_event(&mut self, id: usize, ev: LinkEvent) {
        match ev {
            LinkEvent::Closed(reason) => self.on_disconnected(id, &reason),
            LinkEvent::Control(msg) => self.on_control(id, msg),
            LinkEvent::Input(input) => {
                let Some(c) = self.conns.get(&id) else { return };
                if c.trusted && c.name.is_some() && self.receiving_from == c.name {
                    self.inject(input);
                }
            }
            LinkEvent::Clip(payload) => {
                if self.conns.get(&id).map(|c| c.trusted).unwrap_or(false) {
                    self.on_remote_clip(payload);
                }
            }
        }
    }

    fn on_disconnected(&mut self, id: usize, reason: &str) {
        self.pending_events.remove(&id);
        let Some(c) = self.conns.remove(&id) else { return };
        let Some(name) = c.name.clone() else { return };
        if !c.trusted {
            return;
        }
        tracing::info!("disconnected from {name}: {reason}");
        if self.receiving_from.as_deref() == Some(name.as_str()) {
            self.receiving_from = None;
            if let Some(i) = &self.injector {
                i.send(Input::ReleaseAll);
            }
        }
        if self.forwarding_to.as_deref() == Some(name.as_str()) {
            // Fail safe: input comes home immediately.
            self.forwarding_to = None;
            if let Some(cap) = &self.capture {
                cap.set_remote(false);
            }
        }
        if self.active == name && self.capture.is_some() {
            let me = self.me().to_string();
            self.notice(format!("Lost connection to {name}: control returned to {me}"));
            let _ = self.switch_to(&me);
        }
        self.emit_status();
    }

    fn on_control(&mut self, id: usize, msg: Control) {
        let trusted = self.conns.get(&id).map(|c| c.trusted).unwrap_or(false);
        match msg {
            Control::Hello { .. } => {
                if let Some(c) = self.conns.get_mut(&id) {
                    c.hello = Some(msg.clone());
                }
                if trusted {
                    self.on_hello(id, msg);
                } else {
                    self.on_pair_hello(id, msg);
                }
            }
            Control::PairAccept { name } => {
                if let Some(p) = self.conns.get_mut(&id).and_then(|c| c.pair.as_mut()) {
                    p.remote_ok = true;
                    tracing::info!("{name} accepted pairing");
                }
                self.try_finish_pairing(id);
            }
            Control::PairReject => {
                if let Some(c) = self.conns.remove(&id) {
                    c.link.close("pairing rejected");
                    let name = c.name.unwrap_or_default();
                    self.emit(Event::PairDone { name, accepted: false });
                }
            }
            _ if !trusted => {}
            Control::Active { machine, previous, seq, origin } => {
                let newer = seq > self.seq || (seq == self.seq && machine > self.active);
                if newer && machine != self.active {
                    self.seq = seq;
                    self.active = machine;
                    self.on_active_changed(&previous, &origin);
                } else if newer {
                    self.seq = seq;
                }
            }
            Control::SwitchRequest { machine } => {
                let target = machine.unwrap_or_else(|| self.next_machine());
                if let Err(e) = self.switch_to(&target) {
                    self.notice(e.to_string());
                }
            }
            Control::Enter => {
                let name = self.conns.get(&id).and_then(|c| c.name.clone());
                if let (Some(old), Some(i)) = (&self.receiving_from, &self.injector) {
                    if Some(old) != name.as_ref() {
                        i.send(Input::ReleaseAll);
                    }
                }
                self.receiving_from = name;
                self.accum = (0.0, 0.0);
                self.last_motion_us = None;
                self.emit_status();
            }
            Control::Leave => {
                let name = self.conns.get(&id).and_then(|c| c.name.clone());
                if self.receiving_from.is_some() && self.receiving_from == name {
                    self.receiving_from = None;
                    if let Some(i) = &self.injector {
                        i.send(Input::ReleaseAll);
                    }
                    self.emit_status();
                }
            }
            Control::DdcRequest { display, input } => {
                if let Some(d) = self.cfg.displays.iter().find(|d| d.name == display && d.enabled).cloned() {
                    let tx = self.tx.clone();
                    let started = Instant::now();
                    tokio::spawn(async move {
                        match display::set_input(&d, input).await {
                            Ok(()) => {
                                let _ = tx.send(Msg::DdcDone { started });
                            }
                            Err(e) => {
                                let _ = tx.send(Msg::DdcFailed { display, input, error: format!("{e:#}"), fallback: None });
                            }
                        }
                    });
                }
            }
            Control::Notice { text } => self.notice(text),
        }
    }

    fn on_hello(&mut self, id: usize, msg: Control) {
        let Control::Hello { version, name, os, caps, inputs, active, seq } = msg else { return };
        if let Some(c) = self.conns.get(&id) {
            c.link.set_peer_version(version);
        }
        if version != proto::PROTOCOL_VERSION {
            self.notice(format!("{name} runs protocol v{version}, this machine v{}: update both", proto::PROTOCOL_VERSION));
        }
        if name == self.cfg.name {
            self.other_warnings.push(format!("A peer uses the same name as this machine ({name}); rename one"));
        }
        let fp = self.conns[&id].link.fingerprint.clone();
        // Keep the stored peer name in sync with what the machine calls itself.
        if let Some(p) = self.cfg.peers.iter_mut().find(|p| p.fingerprint == fp) {
            if p.name != name {
                p.name = name.clone();
                let _ = self.cfg.save(&self.paths.config_file());
            }
        }
        let peer_capture = caps.capture;
        if let Some(c) = self.conns.get_mut(&id) {
            c.name = Some(name.clone());
            c.os = Some(os);
            c.caps = Some(caps);
            c.inputs = inputs;
        }
        // Converge on who is active.
        let adopt = if seq != self.seq {
            seq > self.seq
        } else if seq == 0 {
            // Fresh start on both sides: the machine with the keyboard and mouse decides.
            self.capture.is_none() && peer_capture && active != self.active
        } else {
            active > self.active
        };
        if adopt {
            self.seq = seq;
            if active != self.active {
                self.active = active;
                // Quiet adoption: route input, but don't touch the monitor or run hooks.
                self.apply_routing();
            }
        }
        self.apply_routing();
        self.emit_status();
    }

    fn on_pair_hello(&mut self, id: usize, msg: Control) {
        let Control::Hello { name, .. } = msg else { return };
        let Some(c) = self.conns.get_mut(&id) else { return };
        c.name = Some(name);
        if let Some(p) = c.pair.as_mut() {
            p.prompted = true;
        }
        let prompt = self.prompt_for(&self.conns[&id]);
        tracing::info!("pairing request from {} — code {}", prompt.name, prompt.code);
        self.emit(Event::PairPrompt(prompt));
        self.emit_status();
    }

    fn try_finish_pairing(&mut self, id: usize) {
        let Some(c) = self.conns.get_mut(&id) else { return };
        let Some(p) = &c.pair else { return };
        if !(p.local_ok && p.remote_ok) {
            return;
        }
        c.pair = None;
        c.trusted = true;
        let name = c.name.clone().unwrap_or_else(|| "peer".into());
        let fp = c.link.fingerprint.clone();
        let hello = c.hello.clone();
        self.cfg.peers.retain(|p| p.fingerprint != fp);
        self.cfg.peers.push(PeerConfig { name: name.clone(), fingerprint: fp, address: None });
        if let Err(e) = self.cfg.save(&self.paths.config_file()) {
            self.notice(format!("Could not save config: {e:#}"));
        }
        self.end_pairing();
        self.notice(format!("Paired with {name}"));
        self.emit(Event::PairDone { name, accepted: true });
        if let Some(h) = hello {
            self.on_hello(id, h);
        }
    }

    fn end_pairing(&mut self) {
        self.pairing_until = None;
        if let Some(d) = self.discovery.as_mut() {
            let _ = d.announce(false);
        }
        let stale: Vec<usize> = self.conns.iter().filter(|(_, c)| !c.trusted && c.pair.is_some()).map(|(id, _)| *id).collect();
        // Leave in-progress prompts alone for a moment; they close when pairing times out.
        if self.pending_prompts().is_empty() {
            for id in stale {
                if let Some(c) = self.conns.remove(&id) {
                    c.link.close("pairing ended");
                }
            }
        }
    }

    fn peer_addresses(&self, fp: &str) -> Vec<SocketAddr> {
        let mut out = Vec::new();
        if let Some(p) = self.cfg.peer_by_fingerprint(fp) {
            if let Some(a) = &p.address {
                if let Some(sa) = parse_addr(a) {
                    out.push(sa);
                }
            }
        }
        if let Some(f) = self.found.get(fp) {
            out.extend(f.addrs.iter().copied());
        }
        out
    }

    fn maybe_dial(&mut self, fp: &str) {
        if self.connected_fp(fp) || self.dialing.contains(fp) {
            return;
        }
        // Lower fingerprint dials; the other side waits, then dials too if nothing arrives.
        let preferred = self.id.fingerprint.as_str() < fp;
        let waited = self.started.elapsed() > Duration::from_secs(6);
        let recently = self.last_dial.get(fp).map(|t| t.elapsed() < Duration::from_secs(3)).unwrap_or(false);
        if recently || !(preferred || waited) {
            return;
        }
        let addrs = self.peer_addresses(fp);
        if addrs.is_empty() {
            return;
        }
        self.dial(fp.to_string(), addrs);
    }

    fn dial(&mut self, key: String, addrs: Vec<SocketAddr>) {
        self.dialing.insert(key.clone());
        self.last_dial.insert(key.clone(), Instant::now());
        let ep = self.endpoint.clone();
        let tx = self.tx.clone();
        let max_clip = self.max_clip();
        tokio::spawn(async move {
            for addr in addrs {
                let attempt = async {
                    let conn = ep.connect(addr, "baton")?.await?;
                    anyhow::Ok(conn)
                };
                match tokio::time::timeout(Duration::from_secs(3), attempt).await {
                    Ok(Ok(conn)) => {
                        link_up(conn, true, max_clip, tx.clone()).await;
                        break;
                    }
                    Ok(Err(e)) => tracing::debug!("dial {addr} failed: {e:#}"),
                    Err(_) => tracing::debug!("dial {addr} timed out"),
                }
            }
            let _ = tx.send(Msg::DialDone(key));
        });
    }

    // ---------------------------------------------------------------- switching

    fn next_machine(&self) -> String {
        let m = self.machines();
        let i = m.iter().position(|x| *x == self.active).unwrap_or(0);
        m[(i + 1) % m.len()].clone()
    }

    pub fn switch_to(&mut self, target: &str) -> Result<()> {
        let me = self.me().to_string();
        if target != me && self.conn_by_name(target).is_none() {
            bail!("{target} is offline");
        }
        if self.paused && target != me {
            bail!("Baton is paused");
        }
        if target == self.active {
            // Already there: just re-sync the monitor (handy if someone pressed its buttons).
            let prev = self.active.clone();
            self.run_ddc(&prev, &me, true);
            return Ok(());
        }
        self.seq += 1;
        let previous = std::mem::replace(&mut self.active, target.to_string());
        self.broadcast(Control::Active { machine: target.to_string(), previous: previous.clone(), seq: self.seq, origin: me.clone() });
        self.on_active_changed(&previous, &me);
        Ok(())
    }

    fn on_active_changed(&mut self, previous: &str, origin: &str) {
        let me = self.me().to_string();
        self.switches += 1;
        tracing::info!("active: {previous} → {} (by {origin})", self.active);
        self.apply_routing();
        self.run_ddc(previous, origin, false);
        if self.active == me {
            self.shown_since = Some(Instant::now());
            actions::osd(&self.cfg.osd, &format!("→ {me}"));
        } else {
            self.shown_since = None;
        }
        actions::hooks(&self.cfg.hooks, &me, &self.active.clone(), previous);
        self.emit_status();
    }

    /// Point captured input at the active machine (or keep it local).
    fn apply_routing(&mut self) {
        let me = self.me().to_string();
        let want = if self.paused || self.capture.is_none() || self.active == me {
            None
        } else {
            self.conn_by_name(&self.active)
                .filter(|c| c.caps.as_ref().map(|c| c.inject).unwrap_or(false))
                .and_then(|c| c.name.clone())
        };
        if want == self.forwarding_to {
            return;
        }
        if let Some(old) = self.forwarding_to.take() {
            if let Some(l) = self.link_by_name(&old) {
                l.send(Control::Leave);
            }
        }
        if let Some(new) = &want {
            if let Some(l) = self.link_by_name(new) {
                l.send(Control::Enter);
            }
        }
        self.forwarding_to = want;
        self.fwd_alive = None;
        if let Some(c) = &self.capture {
            c.set_remote(self.forwarding_to.is_some());
        }
    }

    fn input_code(&self, display: &str, machine: &str) -> Option<u16> {
        if machine == self.me() {
            let d = self.cfg.displays.iter().find(|d| d.name == display)?;
            return d.input.or_else(|| self.detected.get(display).copied());
        }
        self.conn_by_name(machine)?.inputs.iter().find(|i| i.display == display).map(|i| i.input)
    }

    /// Send DDC for a switch if this machine is the designated sender.
    fn run_ddc(&mut self, previous: &str, origin: &str, force: bool) {
        let me = self.me().to_string();
        let target = self.active.clone();
        for d in self.cfg.displays.clone().into_iter().filter(|d| d.enabled) {
            let sender = match d.sender {
                DdcSender::Source => previous,
                DdcSender::Target => target.as_str(),
                DdcSender::Initiator => origin,
                DdcSender::None => continue,
            };
            let sender_alive = sender == me || self.conn_by_name(sender).is_some();
            let i_send = force || sender == me || (!sender_alive && origin == me);
            if !i_send {
                continue;
            }
            let Some(code) = self.input_code(&d.name, &target) else {
                let w = format!("Unknown input code for {target} on display '{}': set [[display]] input in {target}'s config", d.name);
                if !self.other_warnings.contains(&w) {
                    self.other_warnings.push(w.clone());
                }
                self.notice(w);
                continue;
            };
            let fallback = if target != me { Some(target.clone()) } else if previous != me { Some(previous.to_string()) } else { None };
            let tx = self.tx.clone();
            let started = Instant::now();
            tokio::spawn(async move {
                match display::set_input(&d, code).await {
                    Ok(()) => {
                        let _ = tx.send(Msg::DdcDone { started });
                    }
                    Err(e) => {
                        let _ = tx.send(Msg::DdcFailed { display: d.name.clone(), input: code, error: format!("{e:#}"), fallback });
                    }
                }
            });
        }
    }

    fn set_paused(&mut self, on: bool) {
        self.paused = on;
        let me = self.me().to_string();
        if on && self.active != me {
            let _ = self.switch_to(&me);
        }
        self.apply_routing();
        actions::osd(&self.cfg.osd, if on { "Baton paused" } else { "Baton resumed" });
        self.emit_status();
    }

    // ---------------------------------------------------------------- input

    fn on_capture(&mut self, ev: CaptureEvent) {
        match ev {
            CaptureEvent::Input(input) => {
                if let Some(t) = &self.forwarding_to {
                    if let Some(c) = self.conn_by_name(t) {
                        c.link.send_input(input);
                    }
                }
            }
            CaptureEvent::Hotkey(action) => {
                let res = match action {
                    HotkeyAction::SwitchNext => {
                        let n = self.next_machine();
                        self.switch_to(&n)
                    }
                    HotkeyAction::SwitchTo(m) => self.switch_to(&m),
                    HotkeyAction::TogglePause => {
                        self.set_paused(!self.paused);
                        Ok(())
                    }
                    HotkeyAction::Emergency => Ok(()),
                };
                if let Err(e) = res {
                    actions::osd(&self.cfg.osd, &e.to_string());
                    self.notice(e.to_string());
                }
            }
            CaptureEvent::Emergency => {
                let me = self.me().to_string();
                self.notice("Emergency key: control returned to this machine");
                let _ = self.switch_to(&me);
                self.apply_routing();
                self.emit_status();
            }
            CaptureEvent::Warning(w) => {
                if !self.other_warnings.contains(&w) {
                    self.other_warnings.push(w);
                    self.emit_status();
                }
            }
        }
    }

    fn inject(&mut self, input: Input) {
        let Some(inj) = self.injector.clone() else { return };
        let ev = match input {
            Input::Key { code, state } => Input::Key { code: *self.remap.get(&code).unwrap_or(&code), state },
            Input::Motion { .. } | Input::MotionAt { .. } => {
                let (dx, dy, dt_ms) = match input {
                    Input::MotionAt { dx, dy, t_us } => {
                        // Span since the previous stamp; after a pause (or the first event) assume
                        // one 125 Hz report, which keeps the start of a movement unaccelerated.
                        let dt = self.last_motion_us.map(|p| t_us.wrapping_sub(p)).filter(|d| *d <= 100_000);
                        self.last_motion_us = Some(t_us);
                        (dx, dy, Some(dt.map_or(8.0, |d| d as f64 / 1000.0)))
                    }
                    Input::Motion { dx, dy } => (dx, dy, None),
                    _ => unreachable!(),
                };
                let p = &self.cfg.pointer;
                let dist = ((dx as f64).powi(2) + (dy as f64).powi(2)).sqrt();
                let f = crate::platform::pointer_gain(p.speed, p.acceleration, dist, dt_ms);
                if inj.motion(dx as f64 * f, dy as f64 * f) {
                    return;
                }
                self.accum.0 += dx as f64 * f;
                self.accum.1 += dy as f64 * f;
                let (ox, oy) = (self.accum.0.trunc(), self.accum.1.trunc());
                self.accum.0 -= ox;
                self.accum.1 -= oy;
                if ox == 0.0 && oy == 0.0 {
                    return;
                }
                Input::Motion { dx: ox as i32, dy: oy as i32 }
            }
            Input::Scroll { v, h } if self.cfg.pointer.invert_scroll => Input::Scroll { v: -v, h: -h },
            other => other,
        };
        inj.send(ev);
    }

    // ---------------------------------------------------------------- clipboard

    fn clip_active(&self) -> bool {
        self.cfg.clipboard.enabled && !self.clip_paused && self.clipboard.is_some()
    }

    fn on_local_clip(&mut self, item: ClipItem) {
        if !self.clip_active() {
            return;
        }
        if item.secret {
            tracing::debug!("clipboard: secret item not synced");
            return;
        }
        let item = item.filtered(&self.cfg.clipboard);
        if item.is_empty() {
            return;
        }
        let h = item.hash();
        // The first change after we wrote a remote item is normally our own write echoing back.
        // If it was re-encoded on the way (different hash) but arrives right away, still treat it as the echo.
        if let Some(t) = self.last_remote_set.take() {
            if h != self.last_hash && t.elapsed() < Duration::from_millis(300) {
                self.last_hash = h;
                return;
            }
        }
        if h == self.last_hash {
            return;
        }
        self.last_hash = h;
        if item.size() > self.max_clip() {
            self.notice(format!("Clipboard item too large to sync ({} MB)", item.size() >> 20));
            return;
        }
        let id = self.next_clip_id;
        self.next_clip_id += 1;
        let me = self.me().to_string();
        self.history.push(id, &me, &item);
        let payload = ClipPayload { id, origin: me, hash: h, formats: item.formats };
        for c in self.trusted() {
            if c.caps.as_ref().map(|c| c.clipboard).unwrap_or(false) {
                c.link.send_clip(payload.clone());
            }
        }
        self.emit_status();
    }

    fn on_remote_clip(&mut self, p: ClipPayload) {
        if !self.clip_active() {
            return;
        }
        let item = ClipItem { formats: p.formats, secret: false }.filtered(&self.cfg.clipboard);
        if item.is_empty() || item.size() > self.max_clip() {
            return;
        }
        self.last_hash = item.hash();
        self.last_remote_set = Some(Instant::now());
        let id = self.next_clip_id;
        self.next_clip_id += 1;
        self.history.push(id, &p.origin, &item);
        self.set_clipboard(item);
        self.emit_status();
    }

    fn set_clipboard(&self, item: ClipItem) {
        if let Some(c) = self.clipboard.clone() {
            tokio::task::spawn_blocking(move || {
                if let Err(e) = c.set(item) {
                    tracing::warn!("setting clipboard failed: {e:#}");
                }
            });
        }
    }

    // ---------------------------------------------------------------- ticks

    fn on_tick(&mut self) {
        self.ticks += 1;
        self.watch_config();
        // Pairing timeout.
        if let Some(t) = self.pairing_until {
            if Instant::now() > t {
                self.notice("Pairing timed out");
                self.pairing_until = None;
                self.end_pairing();
                let stale: Vec<usize> = self.conns.iter().filter(|(_, c)| !c.trusted).map(|(id, _)| *id).collect();
                for id in stale {
                    if let Some(c) = self.conns.remove(&id) {
                        c.link.close("pairing timed out");
                    }
                }
                self.emit_status();
            }
        }
        // Drop untrusted connections that never got anywhere.
        let stale: Vec<usize> = self
            .conns
            .iter()
            .filter(|(_, c)| !c.trusted && c.since.elapsed() > Duration::from_secs(150))
            .map(|(id, _)| *id)
            .collect();
        for id in stale {
            if let Some(c) = self.conns.remove(&id) {
                c.link.close("timeout");
            }
        }
        // Dial paired peers.
        let fps: Vec<String> = self.cfg.peers.iter().map(|p| p.fingerprint.clone()).collect();
        for fp in fps {
            self.maybe_dial(&fp);
        }
        // Learn this machine's input code once we are surely on screen.
        if !self.detecting
            && self.shown_since.map(|t| t.elapsed() > Duration::from_secs(3)).unwrap_or(false)
        {
            if let Some(d) = self
                .cfg
                .displays
                .iter()
                .find(|d| d.enabled && d.input.is_none() && !self.detected.contains_key(&d.name))
                .cloned()
            {
                self.detecting = true;
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    match display::get_input(&d).await {
                        Ok(input) => {
                            let _ = tx.send(Msg::InputDetected { display: d.name, input });
                        }
                        Err(e) => tracing::debug!("input detection failed: {e:#}"),
                    }
                });
            }
        }
        if self.ticks.is_multiple_of(10) {
            self.platform_warnings = self.platform.warnings();
        }
        if self.ticks.is_multiple_of(5) && !self.subscribers.is_empty() {
            self.emit_status();
        }
    }

    /// While our input goes to another machine, it must keep answering: with keep-alives every
    /// 300 ms something arrives several times a second. Silence means it went to sleep or lost
    /// the network, so control comes home now instead of after the 2 s idle timeout, with the
    /// keyboard grabbed and typing into nothing.
    fn on_watch(&mut self) {
        let Some(name) = self.forwarding_to.clone() else {
            self.fwd_alive = None;
            return;
        };
        let Some((id, rx)) = self.conns.iter().find(|(_, c)| c.name.as_deref() == Some(&name)).map(|(id, c)| (*id, c.link.rx_packets())) else {
            return;
        };
        match self.fwd_alive {
            Some((n, _)) if n == rx => {}
            _ => {
                self.fwd_alive = Some((rx, Instant::now()));
                return;
            }
        }
        let silent = self.fwd_alive.map(|(_, t)| t.elapsed()).unwrap_or_default();
        if silent < UNRESPONSIVE_AFTER {
            return;
        }
        self.fwd_alive = None;
        tracing::info!("{name} silent for {} ms while in control", silent.as_millis());
        if let Some(c) = self.conns.get(&id) {
            c.link.close("not responding");
        }
        self.on_disconnected(id, "not responding");
    }

    // ---------------------------------------------------------------- IPC

    fn on_ipc(&mut self, req: Request, reply: oneshot::Sender<Response>) {
        let me = self.me().to_string();
        let resp = match req {
            Request::Status => Response::Status(self.status()),
            Request::Switch { machine } => {
                let target = machine.unwrap_or_else(|| self.next_machine());
                match self.switch_to(&target) {
                    Ok(()) => Response::Ok,
                    Err(e) => Response::err(e),
                }
            }
            Request::Pause { on } => {
                self.set_paused(on.unwrap_or(!self.paused));
                Response::Ok
            }
            Request::ClipboardPause { on } => {
                self.clip_paused = on.unwrap_or(!self.clip_paused);
                self.emit_status();
                Response::Ok
            }
            Request::ClipboardHistory => Response::History { entries: self.history.entries() },
            Request::ClipboardRestore { id } => match self.history.get(id).cloned() {
                Some(item) => {
                    self.set_clipboard(item);
                    Response::Ok
                }
                None => Response::err("no such clipboard entry"),
            },
            Request::ClipboardClear => {
                self.history.clear();
                self.emit_status();
                Response::Ok
            }
            Request::Reload => match self.reload() {
                Ok(()) => Response::Ok,
                Err(e) => Response::err(format!("{e:#}")),
            },
            Request::PairStart { address } => {
                self.pairing_until = Some(Instant::now() + Duration::from_secs(120));
                if let Some(d) = self.discovery.as_mut() {
                    let _ = d.announce(true);
                }
                let fps: Vec<String> = self.found.iter().filter(|(_, f)| f.pairing).map(|(fp, _)| fp.clone()).collect();
                for fp in fps {
                    self.maybe_dial(&fp);
                }
                let r = match address.map(|a| parse_addr(&a).ok_or(a)) {
                    Some(Ok(addr)) => {
                        self.dial(format!("manual:{addr}"), vec![addr]);
                        Response::Ok
                    }
                    Some(Err(a)) => Response::err(format!("invalid address '{a}'")),
                    None => Response::Ok,
                };
                self.emit_status();
                r
            }
            Request::PairRespond { fingerprint, accept } => {
                let id = self.conns.iter().find(|(_, c)| c.pair.is_some() && c.link.fingerprint == fingerprint).map(|(id, _)| *id);
                match id {
                    None => Response::err("no pending pairing request with that fingerprint"),
                    Some(id) if accept => {
                        if let Some(c) = self.conns.get_mut(&id) {
                            if let Some(p) = c.pair.as_mut() {
                                p.local_ok = true;
                            }
                            c.link.send(Control::PairAccept { name: me });
                        }
                        self.try_finish_pairing(id);
                        self.emit_status();
                        Response::Ok
                    }
                    Some(id) => {
                        if let Some(c) = self.conns.remove(&id) {
                            c.link.send(Control::PairReject);
                            let link = c.link.clone();
                            tokio::spawn(async move {
                                tokio::time::sleep(Duration::from_millis(300)).await;
                                link.close("pairing rejected");
                            });
                        }
                        self.emit_status();
                        Response::Ok
                    }
                }
            }
            Request::PairCancel => {
                self.end_pairing();
                let stale: Vec<usize> = self.conns.iter().filter(|(_, c)| !c.trusted).map(|(id, _)| *id).collect();
                for id in stale {
                    if let Some(c) = self.conns.remove(&id) {
                        c.link.close("pairing cancelled");
                    }
                }
                self.emit_status();
                Response::Ok
            }
            Request::Unpair { name } => {
                let fp = self.cfg.peers.iter().find(|p| p.name == name).map(|p| p.fingerprint.clone());
                match fp {
                    None => Response::err(format!("no paired machine named {name}")),
                    Some(fp) => {
                        self.cfg.peers.retain(|p| p.fingerprint != fp);
                        let _ = self.cfg.save(&self.paths.config_file());
                        let ids: Vec<usize> = self.conns.iter().filter(|(_, c)| c.link.fingerprint == fp).map(|(id, _)| *id).collect();
                        for id in ids {
                            self.on_disconnected(id, "unpaired");
                            if let Some(c) = self.conns.remove(&id) {
                                c.link.close("unpaired");
                            }
                        }
                        self.emit_status();
                        Response::Ok
                    }
                }
            }
            Request::MonitorOnly { machine } => {
                let mut errs = vec![];
                for d in self.cfg.displays.clone().into_iter().filter(|d| d.enabled) {
                    match self.input_code(&d.name, &machine) {
                        Some(code) => {
                            tokio::spawn(async move {
                                if let Err(e) = display::set_input(&d, code).await {
                                    tracing::warn!("monitor switch failed: {e:#}");
                                }
                            });
                        }
                        None => errs.push(format!("unknown input code for {machine} on {}", d.name)),
                    }
                }
                if errs.is_empty() { Response::Ok } else { Response::err(errs.join("; ")) }
            }
            Request::DdcGet { display: name } => {
                let d = self.find_display(name.as_deref());
                tokio::spawn(async move {
                    let r = match d {
                        Some(d) => match display::get_input(&d).await {
                            Ok(v) => Response::Value { value: v },
                            Err(e) => Response::err(format!("{e:#}")),
                        },
                        None => Response::err("no such display"),
                    };
                    let _ = reply.send(r);
                });
                return;
            }
            Request::DdcSet { display: name, input } => {
                let d = self.find_display(name.as_deref());
                tokio::spawn(async move {
                    let r = match d {
                        Some(d) => match display::set_input(&d, input).await {
                            Ok(()) => Response::Ok,
                            Err(e) => Response::err(format!("{e:#}")),
                        },
                        None => Response::err("no such display"),
                    };
                    let _ = reply.send(r);
                });
                return;
            }
            Request::Brightness { value } => {
                let ds: Vec<_> = self.cfg.displays.iter().filter(|d| d.enabled).cloned().collect();
                tokio::spawn(async move {
                    let mut r = Response::Ok;
                    for d in ds {
                        if let Err(e) = display::set_vcp(&d, display::VCP_BRIGHTNESS, value.min(100)).await {
                            r = Response::err(format!("{e:#}"));
                        }
                    }
                    let _ = reply.send(r);
                });
                return;
            }
            Request::Subscribe => Response::err("subscribe is handled by the socket server"),
            Request::Shutdown => {
                self.quit = true;
                Response::Ok
            }
        };
        let _ = reply.send(resp);
    }

    fn find_display(&self, name: Option<&str>) -> Option<crate::config::DisplayConfig> {
        match name {
            Some(n) => self.cfg.displays.iter().find(|d| d.name == n).cloned(),
            None => self.cfg.displays.iter().find(|d| d.enabled).cloned(),
        }
    }

    /// Apply edits to the config file (by hand or by another tool) within a second.
    fn watch_config(&mut self) {
        let stamp = config_stamp(&self.paths.config_file());
        if stamp.is_none() || stamp == self.cfg_stamp {
            return;
        }
        self.cfg_stamp = stamp;
        match self.reload() {
            Ok(()) => self.cfg_error = None,
            Err(e) => {
                let msg = format!("Config not applied: {e:#}");
                if self.cfg_error.as_deref() != Some(msg.as_str()) {
                    self.notice(msg.clone());
                    self.cfg_error = Some(msg);
                }
            }
        }
    }

    fn reload(&mut self) -> Result<()> {
        let new = Config::load(&self.paths.config_file())?;
        if new == self.cfg {
            return Ok(());
        }
        let restart_needed = new.listen != self.cfg.listen
            || new.input.capture != self.cfg.input.capture
            || new.clipboard.enabled != self.cfg.clipboard.enabled
            || new.name != self.cfg.name;
        if let Some(c) = &self.capture {
            c.set_hotkeys(new.hotkey_set().map_err(|e| anyhow!(e))?);
        }
        self.remap = new.remap_table().map_err(|e| anyhow!(e))?;
        self.history.set_cap(new.clipboard.history);
        // Peers removed from the file are disconnected.
        let keep: HashSet<String> = new.peers.iter().map(|p| p.fingerprint.clone()).collect();
        let drop_ids: Vec<usize> =
            self.conns.iter().filter(|(_, c)| c.trusted && !keep.contains(&c.link.fingerprint)).map(|(id, _)| *id).collect();
        let name = self.cfg.name.clone();
        self.cfg = Config { name, ..new.clone() };
        for id in drop_ids {
            self.on_disconnected(id, "removed from config");
        }
        self.other_warnings.clear();
        self.broadcast(self.hello());
        if restart_needed {
            // Capture threads, the listener and the clipboard watcher can't be swapped live:
            // stop cleanly and re-exec in place (same pid, so systemd/launchd don't notice).
            self.notice("Applying settings: restarting the service");
            self.restart = true;
            self.quit = true;
        }
        self.emit_status();
        Ok(())
    }
}

fn parse_addr(s: &str) -> Option<SocketAddr> {
    use std::net::ToSocketAddrs;
    let s = s.trim();
    if let Ok(a) = s.parse::<SocketAddr>() {
        return Some(a);
    }
    if let Ok(ip) = s.parse::<std::net::IpAddr>() {
        return Some(SocketAddr::new(ip, proto::DEFAULT_PORT));
    }
    let with_port = if s.contains(':') { s.to_string() } else { format!("{s}:{}", proto::DEFAULT_PORT) };
    with_port.to_socket_addrs().ok()?.next()
}

async fn link_up(conn: quinn::Connection, dialer: bool, max_clip: usize, tx: mpsc::UnboundedSender<Msg>) {
    let (etx, mut erx) = mpsc::unbounded_channel();
    match net::start_link(conn, dialer, max_clip, etx).await {
        Ok(link) => {
            let _ = tx.send(Msg::Linked { link, dialer });
            tokio::spawn(async move {
                while let Some((id, ev)) = erx.recv().await {
                    if tx.send(Msg::Link(id, ev)).is_err() {
                        break;
                    }
                }
            });
        }
        Err(e) => tracing::debug!("link setup failed: {e:#}"),
    }
}

async fn serve_ipc(stream: tokio::net::UnixStream, tx: mpsc::UnboundedSender<Msg>) {
    let (r, mut w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let req = match serde_json::from_str::<Request>(&line) {
            Ok(r) => r,
            Err(e) => {
                let _ = write_json(&mut w, &Response::err(format!("bad request: {e}"))).await;
                continue;
            }
        };
        if req == Request::Subscribe {
            let (etx, mut erx) = mpsc::unbounded_channel();
            if tx.send(Msg::Subscribe(etx)).is_err() {
                return;
            }
            while let Some(ev) = erx.recv().await {
                if write_json(&mut w, &Response::Event(ev)).await.is_err() {
                    return;
                }
            }
            return;
        }
        let (otx, orx) = oneshot::channel();
        if tx.send(Msg::Ipc(req, otx)).is_err() {
            return;
        }
        let resp = orx.await.unwrap_or_else(|_| Response::err("daemon stopped"));
        if write_json(&mut w, &resp).await.is_err() {
            return;
        }
    }
}

async fn write_json(w: &mut tokio::net::unix::OwnedWriteHalf, r: &Response) -> std::io::Result<()> {
    let mut s = serde_json::to_string(r).unwrap_or_else(|_| "{}".into());
    s.push('\n');
    w.write_all(s.as_bytes()).await
}

/// Run the daemon until it is asked to shut down.
/// Why the daemon stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Quit,
    /// A setting changed that needs a fresh process; the caller should re-exec.
    Restart,
}

fn config_stamp(path: &std::path::Path) -> Option<(std::time::SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

pub async fn run(opts: Options) -> Result<Exit> {
    let (tx, rx) = mpsc::unbounded_channel();
    let mut d = Daemon::new(opts, tx).await?;
    d.start_services()?;
    d.run_loop(rx).await;
    Ok(if d.restart { Exit::Restart } else { Exit::Quit })
}
