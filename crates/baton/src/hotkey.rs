//! Hotkey parsing and matching. Works on evdev key and button codes.

use crate::keys::{self, Modifier};
use std::collections::HashSet;
use std::fmt;

pub const BTN_LEFT: u16 = 0x110;
pub const BTN_RIGHT: u16 = 0x111;
pub const BTN_MIDDLE: u16 = 0x112;
pub const BTN_SIDE: u16 = 0x113;
pub const BTN_EXTRA: u16 = 0x114;
pub const BTN_FORWARD: u16 = 0x115;
pub const BTN_BACK: u16 = 0x116;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ModSpec {
    Any(Modifier),
    Exact(u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hotkey {
    mods: Vec<ModSpec>,
    pub key: u16,
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyAction {
    SwitchNext,
    SwitchTo(String),
    Emergency,
    TogglePause,
}

fn generic_modifier(token: &str) -> Option<Modifier> {
    match token.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(Modifier::Ctrl),
        "shift" => Some(Modifier::Shift),
        "alt" | "option" | "opt" => Some(Modifier::Alt),
        "super" | "meta" | "win" | "cmd" | "command" | "logo" => Some(Modifier::Meta),
        _ => None,
    }
}

fn button_code(token: &str) -> Option<u16> {
    match token.to_ascii_lowercase().replace(['_', '-'], "").as_str() {
        "mouse1" | "btnleft" => Some(BTN_LEFT),
        "mouse2" | "btnright" => Some(BTN_RIGHT),
        "mouse3" | "btnmiddle" => Some(BTN_MIDDLE),
        "mouse4" | "btnside" | "mouseback" => Some(BTN_SIDE),
        "mouse5" | "btnextra" | "mouseforward" => Some(BTN_EXTRA),
        _ => None,
    }
}

impl Hotkey {
    pub fn parse(s: &str) -> Result<Self, String> {
        let tokens: Vec<&str> = s.split('+').map(str::trim).filter(|t| !t.is_empty()).collect();
        let Some((last, rest)) = tokens.split_last() else {
            return Err("empty hotkey".into());
        };
        let key = button_code(last)
            .or_else(|| keys::code_from_name(last))
            .ok_or_else(|| format!("unknown key '{last}' in hotkey '{s}'"))?;
        let mut mods = Vec::new();
        for t in rest {
            if let Some(m) = generic_modifier(t) {
                mods.push(ModSpec::Any(m));
            } else if let Some(c) = keys::code_from_name(t) {
                mods.push(ModSpec::Exact(c));
            } else {
                return Err(format!("unknown modifier '{t}' in hotkey '{s}'"));
            }
        }
        if mods.is_empty() && key < 0x100 && keys::modifier_of(key).is_none() && !(183..=190).contains(&key) {
            return Err(format!("hotkey '{s}' needs a modifier (bare keys would be swallowed while typing)"));
        }
        Ok(Hotkey { mods, key, text: s.to_string() })
    }

    /// Called on a key/button press. `held` contains every key currently down, excluding `code`.
    pub fn matches(&self, code: u16, held: &HashSet<u16>) -> bool {
        if code != self.key {
            return false;
        }
        for m in &self.mods {
            let ok = match m {
                ModSpec::Exact(c) => held.contains(c),
                ModSpec::Any(m) => held.iter().any(|c| keys::modifier_of(*c) == Some(*m)),
            };
            if !ok {
                return false;
            }
        }
        // No extra modifiers allowed: Ctrl+Alt+Space must not fire for Ctrl+Alt+Shift+Space.
        for c in held {
            if let Some(m) = keys::modifier_of(*c) {
                let wanted = self.mods.iter().any(|s| match s {
                    ModSpec::Any(x) => *x == m,
                    ModSpec::Exact(x) => x == c,
                });
                if !wanted {
                    return false;
                }
            }
        }
        true
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// A set of hotkeys plus the press/release bookkeeping needed to swallow them cleanly.
#[derive(Debug, Clone, Default)]
pub struct HotkeySet {
    pub bindings: Vec<(Hotkey, HotkeyAction)>,
}

impl HotkeySet {
    pub fn find(&self, code: u16, held: &HashSet<u16>) -> Option<&HotkeyAction> {
        // Emergency wins over everything else.
        let mut found = None;
        for (hk, action) in &self.bindings {
            if hk.matches(code, held) {
                if *action == HotkeyAction::Emergency {
                    return Some(action);
                }
                found.get_or_insert(action);
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::*;

    fn held(codes: &[u16]) -> HashSet<u16> {
        codes.iter().copied().collect()
    }

    #[test]
    fn parse_and_match() {
        let hk = Hotkey::parse("Ctrl+Alt+Space").unwrap();
        assert!(hk.matches(57, &held(&[KEY_LEFTCTRL, KEY_RIGHTALT])));
        assert!(!hk.matches(57, &held(&[KEY_LEFTCTRL])));
        assert!(!hk.matches(57, &held(&[KEY_LEFTCTRL, KEY_LEFTALT, KEY_LEFTSHIFT])));
        assert!(!hk.matches(30, &held(&[KEY_LEFTCTRL, KEY_LEFTALT])));
    }

    #[test]
    fn exact_sides() {
        let hk = Hotkey::parse("LeftShift+RightShift+Escape").unwrap();
        assert!(hk.matches(1, &held(&[KEY_LEFTSHIFT, KEY_RIGHTSHIFT])));
        assert!(!hk.matches(1, &held(&[KEY_LEFTSHIFT])));
    }

    #[test]
    fn mouse_and_bare_keys() {
        assert_eq!(Hotkey::parse("Mouse4").unwrap().key, BTN_SIDE);
        assert!(Hotkey::parse("F13").is_ok());
        assert!(Hotkey::parse("A").is_err());
        assert!(Hotkey::parse("Ctrl+Nope").is_err());
    }

    #[test]
    fn emergency_has_priority() {
        let set = HotkeySet {
            bindings: vec![
                (Hotkey::parse("Ctrl+Alt+Escape").unwrap(), HotkeyAction::SwitchNext),
                (Hotkey::parse("Ctrl+Alt+Escape").unwrap(), HotkeyAction::Emergency),
            ],
        };
        assert_eq!(set.find(1, &held(&[KEY_LEFTCTRL, KEY_LEFTALT])), Some(&HotkeyAction::Emergency));
    }
}
