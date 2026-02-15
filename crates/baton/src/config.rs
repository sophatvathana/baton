//! Configuration file (`~/.config/baton/config.toml`) and well-known paths.

use crate::hotkey::{Hotkey, HotkeyAction, HotkeySet};
use crate::keys;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// This machine's name, shown to peers.
    pub name: String,
    /// QUIC listen address. Use a Tailscale IP to restrict to your tailnet.
    pub listen: String,
    /// Announce and find peers on the LAN with mDNS.
    pub discovery: bool,
    pub input: InputConfig,
    pub pointer: PointerConfig,
    /// Key remapping applied to input this machine *receives*: "LEFTCTRL" = "LEFTMETA".
    pub remap: BTreeMap<String, String>,
    pub hotkeys: HotkeyConfig,
    #[serde(rename = "display")]
    pub displays: Vec<DisplayConfig>,
    pub clipboard: ClipboardConfig,
    pub osd: OsdConfig,
    pub hooks: HooksConfig,
    #[serde(rename = "peer")]
    pub peers: Vec<PeerConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct InputConfig {
    /// Grab this machine's keyboards and mice and forward them while another machine is active.
    pub capture: bool,
    /// Device names containing any of these strings are never grabbed (Linux).
    pub exclude_devices: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PointerConfig {
    /// Multiplier for received motion.
    pub speed: f64,
    /// Apply Baton's own acceleration curve (useful on macOS, where injected motion is not accelerated).
    pub acceleration: bool,
    /// Reverse received scroll direction.
    pub invert_scroll: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct HotkeyConfig {
    pub switch_next: String,
    pub emergency: String,
    pub pause: String,
    /// Machine name -> hotkey.
    pub switch_to: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum DdcSender {
    /// The machine being switched away from sends the command (its input is live, so the monitor listens).
    #[default]
    Source,
    /// The machine being switched to sends it.
    Target,
    /// Whichever machine started the switch.
    Initiator,
    /// Never send DDC (monitor switched by hand or by its own KVM).
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DisplayConfig {
    /// Shared name used to match displays across machines.
    pub name: String,
    pub enabled: bool,
    /// Linux: I2C bus number (from `ddcutil detect`). macOS: display index for m1ddc (1-based).
    pub bus: Option<u32>,
    /// This machine's input code on this display (e.g. 0x11 HDMI-1, 0x0f DP-1, 0x1b USB-C). Auto-detected when empty.
    pub input: Option<u16>,
    pub sender: DdcSender,
    /// Override the command used to switch input. Placeholders: {code} {code_hex} {bus}.
    pub set_command: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ClipboardConfig {
    pub enabled: bool,
    pub text: bool,
    pub html: bool,
    pub images: bool,
    pub files: bool,
    pub max_size_mb: u64,
    /// Number of entries kept in memory for the tray history. 0 disables history.
    pub history: usize,
    /// Never sync items marked secret by password managers.
    pub skip_secrets: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct OsdConfig {
    pub enabled: bool,
    /// Optional command; {text} is replaced. Defaults to swayosd-client / notify-send / osascript.
    pub command: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct HooksConfig {
    /// Runs when this machine becomes active. Env: BATON_ACTIVE, BATON_PREVIOUS.
    pub on_activate: Option<String>,
    /// Runs when this machine stops being active.
    pub on_deactivate: Option<String>,
    /// Runs on every switch on every machine.
    pub on_switch: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PeerConfig {
    pub name: String,
    /// SHA-256 of the peer's certificate (hex). Set by pairing.
    pub fingerprint: String,
    /// Optional fixed address ("192.168.100.20:24801" or a Tailscale IP); otherwise mDNS.
    #[serde(default)]
    pub address: Option<String>,
}

fn default_name() -> String {
    hostname::get()
        .ok()
        .and_then(|h| h.into_string().ok())
        .map(|h| h.split('.').next().unwrap_or("machine").to_lowercase())
        .unwrap_or_else(|| "machine".into())
}

impl Default for Config {
    fn default() -> Self {
        Config {
            name: default_name(),
            listen: format!("0.0.0.0:{}", crate::proto::DEFAULT_PORT),
            discovery: true,
            input: InputConfig::default(),
            pointer: PointerConfig::default(),
            remap: BTreeMap::new(),
            hotkeys: HotkeyConfig::default(),
            displays: vec![DisplayConfig::default()],
            clipboard: ClipboardConfig::default(),
            osd: OsdConfig::default(),
            hooks: HooksConfig::default(),
            peers: vec![],
        }
    }
}

impl Default for InputConfig {
    fn default() -> Self {
        InputConfig { capture: cfg!(target_os = "linux"), exclude_devices: vec![] }
    }
}

impl Default for PointerConfig {
    fn default() -> Self {
        PointerConfig { speed: 1.0, acceleration: cfg!(target_os = "macos"), invert_scroll: false }
    }
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        HotkeyConfig {
            switch_next: "Ctrl+Alt+Space".into(),
            emergency: "LeftShift+RightShift+Escape".into(),
            pause: String::new(),
            switch_to: BTreeMap::new(),
        }
    }
}

impl Default for DisplayConfig {
    fn default() -> Self {
        DisplayConfig {
            name: "main".into(),
            enabled: true,
            bus: None,
            input: None,
            sender: DdcSender::Source,
            set_command: None,
        }
    }
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        ClipboardConfig {
            enabled: true,
            text: true,
            html: true,
            images: true,
            files: true,
            max_size_mb: 64,
            history: 30,
            skip_secrets: true,
        }
    }
}

impl Default for OsdConfig {
    fn default() -> Self {
        OsdConfig { enabled: true, command: None }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Config::default());
        }
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let cfg: Config = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        self.hotkey_set().map_err(|e| anyhow::anyhow!(e))?;
        self.remap_table().map_err(|e| anyhow::anyhow!(e))?;
        if self.name.trim().is_empty() {
            anyhow::bail!("name must not be empty");
        }
        Ok(())
    }

    pub fn hotkey_set(&self) -> Result<HotkeySet, String> {
        let mut bindings = Vec::new();
        let mut add = |s: &str, a: HotkeyAction| -> Result<(), String> {
            if !s.trim().is_empty() {
                bindings.push((Hotkey::parse(s)?, a));
            }
            Ok(())
        };
        add(&self.hotkeys.emergency, HotkeyAction::Emergency)?;
        add(&self.hotkeys.switch_next, HotkeyAction::SwitchNext)?;
        add(&self.hotkeys.pause, HotkeyAction::TogglePause)?;
        for (machine, hk) in &self.hotkeys.switch_to {
            add(hk, HotkeyAction::SwitchTo(machine.clone()))?;
        }
        Ok(HotkeySet { bindings })
    }

    /// evdev code -> evdev code.
    pub fn remap_table(&self) -> Result<BTreeMap<u16, u16>, String> {
        let mut out = BTreeMap::new();
        for (from, to) in &self.remap {
            let f = keys::code_from_name(from).ok_or_else(|| format!("remap: unknown key '{from}'"))?;
            let t = keys::code_from_name(to).ok_or_else(|| format!("remap: unknown key '{to}'"))?;
            out.insert(f, t);
        }
        Ok(out)
    }

    pub fn peer_by_fingerprint(&self, fp: &str) -> Option<&PeerConfig> {
        self.peers.iter().find(|p| p.fingerprint.eq_ignore_ascii_case(fp))
    }
}

/// Well-known locations. `BATON_HOME` overrides everything (used by tests and for running two instances).
#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub socket: PathBuf,
}

impl Paths {
    pub fn resolve() -> Self {
        if let Ok(home) = std::env::var("BATON_HOME") {
            return Self::under(PathBuf::from(home));
        }
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let xdg = |var: &str, default: &str| {
            std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| home.join(default))
        };
        let config_dir = xdg("XDG_CONFIG_HOME", ".config").join("baton");
        let state_dir = xdg("XDG_STATE_HOME", ".local/state").join("baton");
        let cache_dir = xdg("XDG_CACHE_HOME", ".cache").join("baton");
        let socket = match std::env::var_os("XDG_RUNTIME_DIR") {
            Some(d) => PathBuf::from(d).join("baton.sock"),
            None => state_dir.join("baton.sock"),
        };
        Paths { config_dir, state_dir, cache_dir, socket }
    }

    pub fn under(root: PathBuf) -> Self {
        Paths {
            config_dir: root.join("config"),
            state_dir: root.join("state"),
            cache_dir: root.join("cache"),
            socket: root.join("baton.sock"),
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn log_file(&self) -> PathBuf {
        self.state_dir.join("batond.log")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_round_trips() {
        let cfg = Config::default();
        let text = toml::to_string_pretty(&cfg).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(cfg, back);
        cfg.validate().unwrap();
    }

    #[test]
    fn partial_file_uses_defaults() {
        let cfg: Config = toml::from_str(
            r#"
            name = "pc"
            [hotkeys.switch_to]
            mac = "Ctrl+Alt+2"
            [remap]
            LEFTCTRL = "LEFTMETA"
            [[display]]
            name = "main"
            bus = 5
            input = 0x11
            [[peer]]
            name = "mac"
            fingerprint = "ab"
            "#,
        )
        .unwrap();
        assert_eq!(cfg.displays[0].bus, Some(5));
        assert_eq!(cfg.displays[0].input, Some(0x11));
        assert_eq!(cfg.remap_table().unwrap().get(&29), Some(&125));
        assert_eq!(cfg.hotkey_set().unwrap().bindings.len(), 3);
        assert!(cfg.clipboard.enabled);
    }

    #[test]
    fn bad_hotkey_rejected() {
        let mut cfg = Config::default();
        cfg.hotkeys.switch_next = "Ctrl+Bogus".into();
        assert!(cfg.validate().is_err());
    }
}
