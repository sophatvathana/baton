//! Key codes. Linux evdev codes are the canonical wire format; other platforms map to and from them.

/// (name, evdev code, macOS virtual key code)
pub const KEYS: &[(&str, u16, Option<u16>)] = &[
    ("ESC", 1, Some(0x35)),
    ("1", 2, Some(0x12)),
    ("2", 3, Some(0x13)),
    ("3", 4, Some(0x14)),
    ("4", 5, Some(0x15)),
    ("5", 6, Some(0x17)),
    ("6", 7, Some(0x16)),
    ("7", 8, Some(0x1A)),
    ("8", 9, Some(0x1C)),
    ("9", 10, Some(0x19)),
    ("0", 11, Some(0x1D)),
    ("MINUS", 12, Some(0x1B)),
    ("EQUAL", 13, Some(0x18)),
    ("BACKSPACE", 14, Some(0x33)),
    ("TAB", 15, Some(0x30)),
    ("Q", 16, Some(0x0C)),
    ("W", 17, Some(0x0D)),
    ("E", 18, Some(0x0E)),
    ("R", 19, Some(0x0F)),
    ("T", 20, Some(0x11)),
    ("Y", 21, Some(0x10)),
    ("U", 22, Some(0x20)),
    ("I", 23, Some(0x22)),
    ("O", 24, Some(0x1F)),
    ("P", 25, Some(0x23)),
    ("LEFTBRACE", 26, Some(0x21)),
    ("RIGHTBRACE", 27, Some(0x1E)),
    ("ENTER", 28, Some(0x24)),
    ("LEFTCTRL", 29, Some(0x3B)),
    ("A", 30, Some(0x00)),
    ("S", 31, Some(0x01)),
    ("D", 32, Some(0x02)),
    ("F", 33, Some(0x03)),
    ("G", 34, Some(0x05)),
    ("H", 35, Some(0x04)),
    ("J", 36, Some(0x26)),
    ("K", 37, Some(0x28)),
    ("L", 38, Some(0x25)),
    ("SEMICOLON", 39, Some(0x29)),
    ("APOSTROPHE", 40, Some(0x27)),
    ("GRAVE", 41, Some(0x32)),
    ("LEFTSHIFT", 42, Some(0x38)),
    ("BACKSLASH", 43, Some(0x2A)),
    ("Z", 44, Some(0x06)),
    ("X", 45, Some(0x07)),
    ("C", 46, Some(0x08)),
    ("V", 47, Some(0x09)),
    ("B", 48, Some(0x0B)),
    ("N", 49, Some(0x2D)),
    ("M", 50, Some(0x2E)),
    ("COMMA", 51, Some(0x2B)),
    ("DOT", 52, Some(0x2F)),
    ("SLASH", 53, Some(0x2C)),
    ("RIGHTSHIFT", 54, Some(0x3C)),
    ("KPASTERISK", 55, Some(0x43)),
    ("LEFTALT", 56, Some(0x3A)),
    ("SPACE", 57, Some(0x31)),
    ("CAPSLOCK", 58, Some(0x39)),
    ("F1", 59, Some(0x7A)),
    ("F2", 60, Some(0x78)),
    ("F3", 61, Some(0x63)),
    ("F4", 62, Some(0x76)),
    ("F5", 63, Some(0x60)),
    ("F6", 64, Some(0x61)),
    ("F7", 65, Some(0x62)),
    ("F8", 66, Some(0x64)),
    ("F9", 67, Some(0x65)),
    ("F10", 68, Some(0x6D)),
    ("NUMLOCK", 69, Some(0x47)),
    ("SCROLLLOCK", 70, None),
    ("KP7", 71, Some(0x59)),
    ("KP8", 72, Some(0x5B)),
    ("KP9", 73, Some(0x5C)),
    ("KPMINUS", 74, Some(0x4E)),
    ("KP4", 75, Some(0x56)),
    ("KP5", 76, Some(0x57)),
    ("KP6", 77, Some(0x58)),
    ("KPPLUS", 78, Some(0x45)),
    ("KP1", 79, Some(0x53)),
    ("KP2", 80, Some(0x54)),
    ("KP3", 81, Some(0x55)),
    ("KP0", 82, Some(0x52)),
    ("KPDOT", 83, Some(0x41)),
    ("102ND", 86, Some(0x0A)),
    ("F11", 87, Some(0x67)),
    ("F12", 88, Some(0x6F)),
    ("KPENTER", 96, Some(0x4C)),
    ("RIGHTCTRL", 97, Some(0x3E)),
    ("KPSLASH", 98, Some(0x4B)),
    ("SYSRQ", 99, Some(0x69)),
    ("RIGHTALT", 100, Some(0x3D)),
    ("HOME", 102, Some(0x73)),
    ("UP", 103, Some(0x7E)),
    ("PAGEUP", 104, Some(0x74)),
    ("LEFT", 105, Some(0x7B)),
    ("RIGHT", 106, Some(0x7C)),
    ("END", 107, Some(0x77)),
    ("DOWN", 108, Some(0x7D)),
    ("PAGEDOWN", 109, Some(0x79)),
    ("INSERT", 110, Some(0x72)),
    ("DELETE", 111, Some(0x75)),
    ("MUTE", 113, Some(0x4A)),
    ("VOLUMEDOWN", 114, Some(0x49)),
    ("VOLUMEUP", 115, Some(0x48)),
    ("KPEQUAL", 117, Some(0x51)),
    ("PAUSE", 119, Some(0x71)),
    ("LEFTMETA", 125, Some(0x37)),
    ("RIGHTMETA", 126, Some(0x36)),
    ("COMPOSE", 127, Some(0x6E)),
    ("F13", 183, Some(0x69)),
    ("F14", 184, Some(0x6B)),
    ("F15", 185, Some(0x71)),
    ("F16", 186, Some(0x6A)),
    ("F17", 187, Some(0x40)),
    ("F18", 188, Some(0x4F)),
    ("F19", 189, Some(0x50)),
    ("F20", 190, Some(0x5A)),
];

pub const KEY_LEFTCTRL: u16 = 29;
pub const KEY_RIGHTCTRL: u16 = 97;
pub const KEY_LEFTSHIFT: u16 = 42;
pub const KEY_RIGHTSHIFT: u16 = 54;
pub const KEY_LEFTALT: u16 = 56;
pub const KEY_RIGHTALT: u16 = 100;
pub const KEY_LEFTMETA: u16 = 125;
pub const KEY_RIGHTMETA: u16 = 126;
pub const KEY_CAPSLOCK: u16 = 58;

/// Aliases accepted in hotkeys and remap tables.
const ALIASES: &[(&str, &str)] = &[
    ("ESCAPE", "ESC"),
    ("RETURN", "ENTER"),
    ("PERIOD", "DOT"),
    ("BACKTICK", "GRAVE"),
    ("QUOTE", "APOSTROPHE"),
    ("PGUP", "PAGEUP"),
    ("PGDN", "PAGEDOWN"),
    ("DEL", "DELETE"),
    ("INS", "INSERT"),
    ("CAPS", "CAPSLOCK"),
    ("LCTRL", "LEFTCTRL"),
    ("RCTRL", "RIGHTCTRL"),
    ("LSHIFT", "LEFTSHIFT"),
    ("RSHIFT", "RIGHTSHIFT"),
    ("LALT", "LEFTALT"),
    ("RALT", "RIGHTALT"),
    ("LOPTION", "LEFTALT"),
    ("ROPTION", "RIGHTALT"),
    ("LSUPER", "LEFTMETA"),
    ("RSUPER", "RIGHTMETA"),
    ("LCMD", "LEFTMETA"),
    ("RCMD", "RIGHTMETA"),
    ("LEFTSUPER", "LEFTMETA"),
    ("RIGHTSUPER", "RIGHTMETA"),
    ("LEFTCMD", "LEFTMETA"),
    ("RIGHTCMD", "RIGHTMETA"),
    ("ARROWUP", "UP"),
    ("ARROWDOWN", "DOWN"),
    ("ARROWLEFT", "LEFT"),
    ("ARROWRIGHT", "RIGHT"),
];

fn normalize(name: &str) -> String {
    let up = name.trim().to_ascii_uppercase().replace(['_', '-', ' '], "");
    let up = up.strip_prefix("KEY").map(str::to_string).filter(|s| !s.is_empty()).unwrap_or(up);
    ALIASES
        .iter()
        .find(|(a, _)| *a == up)
        .map(|(_, t)| t.to_string())
        .unwrap_or(up)
}

pub fn code_from_name(name: &str) -> Option<u16> {
    let n = normalize(name);
    KEYS.iter().find(|(k, _, _)| *k == n).map(|(_, c, _)| *c)
}

pub fn name_from_code(code: u16) -> String {
    KEYS.iter()
        .find(|(_, c, _)| *c == code)
        .map(|(k, _, _)| k.to_string())
        .unwrap_or_else(|| format!("KEY_{code}"))
}

pub fn evdev_to_mac(code: u16) -> Option<u16> {
    KEYS.iter().find(|(_, c, _)| *c == code).and_then(|(_, _, m)| *m)
}

pub fn mac_to_evdev(vk: u16) -> Option<u16> {
    KEYS.iter().find(|(_, _, m)| *m == Some(vk)).map(|(_, c, _)| *c)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Modifier {
    Ctrl,
    Shift,
    Alt,
    Meta,
}

pub fn modifier_of(code: u16) -> Option<Modifier> {
    match code {
        KEY_LEFTCTRL | KEY_RIGHTCTRL => Some(Modifier::Ctrl),
        KEY_LEFTSHIFT | KEY_RIGHTSHIFT => Some(Modifier::Shift),
        KEY_LEFTALT | KEY_RIGHTALT => Some(Modifier::Alt),
        KEY_LEFTMETA | KEY_RIGHTMETA => Some(Modifier::Meta),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for (name, code, _) in KEYS {
            assert_eq!(code_from_name(name), Some(*code), "{name}");
            assert_eq!(name_from_code(*code), *name);
        }
    }

    #[test]
    fn aliases() {
        assert_eq!(code_from_name("Escape"), Some(1));
        assert_eq!(code_from_name("key_a"), Some(30));
        assert_eq!(code_from_name("Left Ctrl"), Some(KEY_LEFTCTRL));
        assert_eq!(code_from_name("cmd"), None); // generic modifiers are handled by hotkey parsing
    }

    #[test]
    fn mac_mapping_is_injective_for_letters() {
        for c in 16..=50u16 {
            if let Some(vk) = evdev_to_mac(c) {
                assert_eq!(mac_to_evdev(vk), Some(c));
            }
        }
    }
}
