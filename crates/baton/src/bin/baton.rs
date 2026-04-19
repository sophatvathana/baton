//! baton: command-line control for batond.

use anyhow::{bail, Result};
use baton::config::{Config, DisplayConfig, Paths};
use baton::ipc::{self, Event, Request, Response, Status};
use clap::{Parser, Subcommand};
use std::io::Write;

#[derive(Parser)]
#[command(name = "baton", version, about = "One desk, two machines, one key.")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Show which machine is active, peers and warnings.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Switch to a machine (or the next one).
    Switch { machine: Option<String> },
    /// Stop forwarding input (keeps everything local) until resumed.
    Pause,
    Resume,
    /// Clipboard sync controls.
    #[command(subcommand)]
    Clip(ClipCmd),
    /// Pair with another machine. Run on both machines; compare the codes.
    Pair {
        /// Address of the other machine if mDNS can't find it (e.g. 192.168.100.20 or a Tailscale IP).
        #[arg(long)]
        address: Option<String>,
    },
    /// Forget a paired machine.
    Unpair { name: String },
    /// Switch only the monitor to a machine's input.
    Monitor { machine: String },
    /// Talk to the monitor directly.
    #[command(subcommand)]
    Ddc(DdcCmd),
    /// Set monitor brightness (0-100).
    Brightness { value: u16 },
    /// Re-read the config file.
    Reload,
    /// Stop batond.
    Stop,
    /// Print events as they happen.
    Watch,
    /// Waybar custom module: prints one JSON line per change.
    Waybar,
    /// Create a config file with this machine's monitor settings detected.
    Init {
        #[arg(long)]
        force: bool,
        /// Machine name shown to peers (default: hostname).
        #[arg(long)]
        name: Option<String>,
    },
    /// Check permissions, tools and configuration.
    Doctor,
    /// Print the config file path.
    ConfigPath,
}

#[derive(Subcommand)]
enum ClipCmd {
    Pause,
    Resume,
    History,
    /// Put a history entry back on the clipboard (and sync it).
    Restore { id: u64 },
    Clear,
}

#[derive(Subcommand)]
enum DdcCmd {
    /// List monitors.
    Detect,
    /// Read the current input code.
    Get {
        #[arg(long)]
        display: Option<String>,
    },
    /// Set the input code (hex like 0x11 or decimal).
    Set {
        input: String,
        #[arg(long)]
        display: Option<String>,
    },
}

fn main() {
    if let Err(e) = run(Cli::parse()) {
        eprintln!("baton: {e:#}");
        std::process::exit(1);
    }
}

fn send(req: Request) -> Result<Response> {
    ipc::request(&Paths::resolve().socket, &req)
}

fn ok(req: Request) -> Result<()> {
    send(req)?;
    Ok(())
}

fn status() -> Result<Status> {
    match send(Request::Status)? {
        Response::Status(s) => Ok(s),
        other => bail!("unexpected response: {other:?}"),
    }
}

fn parse_code(s: &str) -> Result<u16> {
    let s = s.trim();
    Ok(match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u16::from_str_radix(h, 16)?,
        None => s.parse()?,
    })
}

fn run(cli: Cli) -> Result<()> {
    match cli.cmd {
        Cmd::Status { json } => {
            let s = status()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&s)?);
            } else {
                print_status(&s);
            }
        }
        Cmd::Switch { machine } => ok(Request::Switch { machine })?,
        Cmd::Pause => ok(Request::Pause { on: Some(true) })?,
        Cmd::Resume => ok(Request::Pause { on: Some(false) })?,
        Cmd::Clip(c) => match c {
            ClipCmd::Pause => ok(Request::ClipboardPause { on: Some(true) })?,
            ClipCmd::Resume => ok(Request::ClipboardPause { on: Some(false) })?,
            ClipCmd::Clear => ok(Request::ClipboardClear)?,
            ClipCmd::Restore { id } => ok(Request::ClipboardRestore { id })?,
            ClipCmd::History => {
                if let Response::History { entries } = send(Request::ClipboardHistory)? {
                    if entries.is_empty() {
                        println!("(empty)");
                    }
                    for e in entries {
                        println!("{:>4}  {:<8} {:<9} {}", e.id, e.origin, e.kind, e.preview);
                    }
                }
            }
        },
        Cmd::Pair { address } => pair(address)?,
        Cmd::Unpair { name } => ok(Request::Unpair { name })?,
        Cmd::Monitor { machine } => ok(Request::MonitorOnly { machine })?,
        Cmd::Ddc(d) => match d {
            DdcCmd::Detect => {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
                print!("{}", rt.block_on(baton::display::detect())?);
            }
            DdcCmd::Get { display } => {
                if let Response::Value { value } = send(Request::DdcGet { display })? {
                    println!("0x{value:02x} ({})", baton::display::input_name(value));
                }
            }
            DdcCmd::Set { input, display } => ok(Request::DdcSet { display, input: parse_code(&input)? })?,
        },
        Cmd::Brightness { value } => ok(Request::Brightness { value })?,
        Cmd::Reload => ok(Request::Reload)?,
        Cmd::Stop => ok(Request::Shutdown)?,
        Cmd::Watch => ipc::subscribe(&Paths::resolve().socket, |ev| {
            match ev {
                Event::Status(s) => println!("status: active={} forwarding={:?} receiving={:?}", s.active, s.forwarding_to, s.receiving_from),
                Event::Notice { text } => println!("notice: {text}"),
                Event::PairPrompt(p) => println!("pair request from {} ({}), code {}", p.name, p.address, p.code),
                Event::PairDone { name, accepted } => println!("pairing with {name}: {}", if accepted { "done" } else { "rejected" }),
            }
            true
        })?,
        Cmd::Waybar => waybar()?,
        Cmd::Init { force, name } => init(force, name)?,
        Cmd::Doctor => doctor()?,
        Cmd::ConfigPath => println!("{}", Paths::resolve().config_file().display()),
    }
    Ok(())
}

fn print_status(s: &Status) {
    let state = if s.paused {
        "paused".to_string()
    } else if let Some(t) = &s.forwarding_to {
        format!("keyboard & mouse → {t}")
    } else if let Some(f) = &s.receiving_from {
        format!("controlled by {f}")
    } else {
        "local".to_string()
    };
    println!("{} ({}, baton {})", s.name, s.os, s.version);
    println!("  active:     {}", s.active);
    println!("  input:      {state}");
    println!(
        "  clipboard:  {}",
        if !s.clipboard_enabled { "off" } else if s.clipboard_paused { "paused" } else { "syncing" }
    );
    if let Some(ms) = s.last_switch_ms {
        println!("  last switch {ms:.0} ms (monitor command)");
    }
    println!("  peers:");
    if s.peers.is_empty() {
        println!("    none: run `baton pair` on both machines");
    }
    for p in &s.peers {
        let rtt = p.rtt_ms.map(|r| format!(" · {r:.1} ms")).unwrap_or_default();
        println!(
            "    {} {}  {}{}",
            if p.connected { "●" } else { "○" },
            p.name,
            p.address.clone().unwrap_or_else(|| "searching…".into()),
            rtt
        );
    }
    println!("  hotkeys:");
    for (what, key) in &s.hotkeys {
        println!("    {key:<28} {what}");
    }
    for w in &s.warnings {
        println!("  ⚠ {w}");
    }
}

fn pair(address: Option<String>) -> Result<()> {
    let socket = Paths::resolve().socket;
    ipc::request(&socket, &Request::PairStart { address })?;
    println!("Waiting for the other machine (run `baton pair` there too)… Ctrl+C to cancel.");
    let mut result = Ok(());
    ipc::subscribe(&socket, |ev| match ev {
        Event::PairPrompt(p) => {
            println!("\nPair with '{}' at {}?", p.name, p.address);
            println!("  Code: {}   (must match the code on the other machine)", p.code);
            print!("Accept? [y/N] ");
            let _ = std::io::stdout().flush();
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            let accept = line.trim().eq_ignore_ascii_case("y");
            if let Err(e) = ipc::request(&socket, &Request::PairRespond { fingerprint: p.fingerprint, accept }) {
                result = Err(e);
                return false;
            }
            if !accept {
                println!("Rejected.");
                return false;
            }
            println!("Waiting for the other machine to confirm…");
            true
        }
        Event::PairDone { name, accepted } => {
            println!("{}", if accepted { format!("✓ Paired with {name}") } else { format!("✗ {name} rejected pairing") });
            false
        }
        Event::Notice { text } if text.contains("timed out") => {
            println!("{text}");
            false
        }
        _ => true,
    })?;
    result
}

fn waybar() -> Result<()> {
    let socket = Paths::resolve().socket;
    let print = |s: Option<&Status>| {
        let (text, class, tooltip) = match s {
            None => ("󰍹 –".to_string(), "down", "batond is not running".to_string()),
            Some(s) => {
                let class = if s.paused {
                    "paused"
                } else if s.forwarding_to.is_some() || s.receiving_from.is_some() {
                    "remote"
                } else if s.peers.iter().any(|p| p.connected) {
                    "local"
                } else {
                    "disconnected"
                };
                let peers: Vec<String> = s
                    .peers
                    .iter()
                    .map(|p| format!("{} {}", if p.connected { "●" } else { "○" }, p.name))
                    .collect();
                let tip = format!("Active: {}\n{}{}", s.active, peers.join("\n"), if s.warnings.is_empty() { "" } else { "\n⚠ check `baton doctor`" });
                (format!("󰍹 {}", s.active), class, tip)
            }
        };
        println!("{}", serde_json::json!({ "text": text, "class": class, "tooltip": tooltip, "alt": class }));
        let _ = std::io::stdout().flush();
    };
    loop {
        let r = ipc::subscribe(&socket, |ev| {
            if let Event::Status(s) = ev {
                print(Some(&s));
            }
            true
        });
        if r.is_err() {
            print(None);
        }
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
}

fn init(force: bool, name: Option<String>) -> Result<()> {
    let paths = Paths::resolve();
    let path = paths.config_file();
    if path.exists() && !force {
        println!("Config already exists: {} (use --force to overwrite)", path.display());
        return Ok(());
    }
    let mut cfg = Config::default();
    if let Some(n) = name {
        cfg.name = n;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let mut display = DisplayConfig::default();
    if cfg!(target_os = "linux") {
        if let Ok(out) = rt.block_on(baton::display::detect()) {
            // "   I2C bus:  /dev/i2c-5"
            display.bus = out
                .lines()
                .find_map(|l| l.trim().strip_prefix("I2C bus:"))
                .and_then(|b| b.trim().strip_prefix("/dev/i2c-"))
                .and_then(|n| n.parse().ok());
        }
    }
    match rt.block_on(baton::display::get_input(&display)) {
        Ok(code) => {
            println!("Monitor input for this machine: 0x{code:02x} ({})", baton::display::input_name(code));
            display.input = Some(code);
        }
        Err(e) => println!("Could not read the monitor input ({e:#}); set [[display]] input later."),
    }
    cfg.displays = vec![display];
    cfg.hotkeys.switch_to.insert(cfg.name.clone(), "Ctrl+Alt+1".into());
    cfg.save(&path)?;
    println!("Wrote {}", path.display());
    println!("Next: start batond, then run `baton pair` here and on the other machine.");
    Ok(())
}

fn doctor() -> Result<()> {
    let paths = Paths::resolve();
    let mut problems = 0;
    let mut check = |ok: bool, good: &str, bad: &str| {
        if ok {
            println!("✓ {good}");
        } else {
            problems += 1;
            println!("✗ {bad}");
        }
    };
    let which = |p: &str| {
        std::env::var_os("PATH").map(|ps| std::env::split_paths(&ps).any(|d| d.join(p).is_file())).unwrap_or(false)
    };
    match Config::load(&paths.config_file()) {
        Ok(cfg) => {
            check(true, &format!("config OK ({})", paths.config_file().display()), "");
            for d in &cfg.displays {
                check(
                    d.input.is_some(),
                    &format!("display '{}' input 0x{:02x}", d.name, d.input.unwrap_or(0)),
                    &format!("display '{}' has no input code: run `baton init --force` while this machine is on screen", d.name),
                );
            }
        }
        Err(e) => check(false, "", &format!("config invalid: {e:#}")),
    }
    if cfg!(target_os = "linux") {
        check(which("ddcutil"), "ddcutil installed", "ddcutil missing: sudo pacman -S ddcutil");
        let readable = std::fs::read_dir("/dev/input").map(|d| d.flatten().any(|e| std::fs::File::open(e.path()).is_ok())).unwrap_or(false);
        check(readable, "can read input devices", "cannot read /dev/input: sudo usermod -aG input $USER, then log out and in");
        check(
            std::fs::OpenOptions::new().write(true).open("/dev/uinput").is_ok(),
            "can write /dev/uinput",
            "cannot write /dev/uinput: install packaging/linux/60-baton.rules",
        );
        let i2c = std::fs::read_dir("/dev").map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().starts_with("i2c-"))).unwrap_or(false);
        check(i2c, "i2c-dev loaded", "i2c-dev not loaded: sudo modprobe i2c-dev (and add to /etc/modules-load.d)");
        check(std::env::var_os("WAYLAND_DISPLAY").is_some(), "Wayland session", "WAYLAND_DISPLAY not set (clipboard needs it)");
    }
    if cfg!(target_os = "macos") {
        check(which("m1ddc"), "m1ddc installed", "m1ddc missing: brew install m1ddc");
    }
    match ipc::request(&paths.socket, &Request::Status) {
        Ok(Response::Status(s)) => {
            check(true, &format!("batond running as '{}'", s.name), "");
            for w in &s.warnings {
                check(false, "", w);
            }
            for p in &s.peers {
                check(p.connected, &format!("connected to {}", p.name), &format!("{} not connected", p.name));
            }
            if s.peers.is_empty() {
                check(false, "", "no paired machines: run `baton pair` on both machines");
            }
        }
        _ => check(false, "", "batond is not running"),
    }
    if problems > 0 {
        println!("\n{problems} problem(s) found.");
    } else {
        println!("\nAll good.");
    }
    println!("Log: {}", paths.log_file().display());
    Ok(())
}
