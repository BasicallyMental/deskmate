//! Global hotkeys: parsing, display and conflict detection.
//!
//! Registration with Windows (`RegisterHotKey`) happens in `deskmate-platform`;
//! this module only deals with what a hotkey *is* and which action owns it.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Modifier keys, using the same bit values as Win32 `MOD_*` flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Modifiers(u32);

impl Modifiers {
    pub const NONE: Self = Self(0);
    pub const ALT: Self = Self(0x0001);
    pub const CTRL: Self = Self(0x0002);
    pub const SHIFT: Self = Self(0x0004);
    pub const WIN: Self = Self(0x0008);

    /// The raw `MOD_*` bits, for `RegisterHotKey`.
    pub fn bits(self) -> u32 {
        self.0
    }
    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for Modifiers {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// A non-modifier key, identified by its Win32 virtual-key code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(u32);

impl Key {
    /// The Win32 virtual-key code.
    pub fn vk(self) -> u32 {
        self.0
    }

    fn from_name(name: &str) -> Option<Self> {
        let upper = name.to_ascii_uppercase();
        let vk = match upper.as_str() {
            s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => s.as_bytes()[0] as u32,
            "SPACE" => 0x20,
            "ENTER" | "RETURN" => 0x0D,
            "TAB" => 0x09,
            "ESC" | "ESCAPE" => 0x1B,
            "BACKSPACE" => 0x08,
            "INSERT" | "INS" => 0x2D,
            "DELETE" | "DEL" => 0x2E,
            "HOME" => 0x24,
            "END" => 0x23,
            "PAGEUP" | "PGUP" => 0x21,
            "PAGEDOWN" | "PGDN" => 0x22,
            "LEFT" => 0x25,
            "UP" => 0x26,
            "RIGHT" => 0x27,
            "DOWN" => 0x28,
            "`" | "BACKTICK" => 0xC0,
            "-" | "MINUS" => 0xBD,
            "=" | "PLUS" => 0xBB,
            "[" => 0xDB,
            "]" => 0xDD,
            ";" => 0xBA,
            "'" => 0xDE,
            "," | "COMMA" => 0xBC,
            "." | "PERIOD" => 0xBE,
            "/" | "SLASH" => 0xBF,
            "\\" | "BACKSLASH" => 0xDC,
            s if s.starts_with("NUM") && s.len() == 4 && s.as_bytes()[3].is_ascii_digit() => {
                0x60 + (s.as_bytes()[3] - b'0') as u32
            }
            s if s.starts_with('F') => match s[1..].parse::<u32>() {
                Ok(n @ 1..=24) => 0x6F + n,
                _ => return None,
            },
            _ => return None,
        };
        Some(Self(vk))
    }

    fn name(self) -> String {
        match self.0 {
            0x30..=0x39 | 0x41..=0x5A => char::from(self.0 as u8).to_string(),
            0x20 => "Space".into(),
            0x0D => "Enter".into(),
            0x09 => "Tab".into(),
            0x1B => "Esc".into(),
            0x08 => "Backspace".into(),
            0x2D => "Insert".into(),
            0x2E => "Delete".into(),
            0x24 => "Home".into(),
            0x23 => "End".into(),
            0x21 => "PageUp".into(),
            0x22 => "PageDown".into(),
            0x25 => "Left".into(),
            0x26 => "Up".into(),
            0x27 => "Right".into(),
            0x28 => "Down".into(),
            0xC0 => "`".into(),
            0xBD => "-".into(),
            0xBB => "=".into(),
            0xDB => "[".into(),
            0xDD => "]".into(),
            0xBA => ";".into(),
            0xDE => "'".into(),
            0xBC => ",".into(),
            0xBE => ".".into(),
            0xBF => "/".into(),
            0xDC => "\\".into(),
            0x60..=0x69 => format!("Num{}", self.0 - 0x60),
            0x70..=0x87 => format!("F{}", self.0 - 0x6F),
            other => format!("VK{other:#04X}"),
        }
    }
}

/// A key combination such as `Ctrl+Shift+V`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Hotkey {
    pub modifiers: Modifiers,
    pub key: Key,
}

impl Hotkey {
    pub fn new(modifiers: Modifiers, key: Key) -> Self {
        Self { modifiers, key }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseHotkeyError {
    #[error("hotkey is empty")]
    Empty,
    #[error("unknown key or modifier \"{0}\"")]
    UnknownKey(String),
    #[error("hotkey has no key, only modifiers")]
    NoKey,
    #[error("hotkey has more than one key (\"{0}\" and \"{1}\")")]
    TwoKeys(String, String),
    #[error(
        "hotkey needs at least one modifier (Ctrl, Alt, Shift or Win), unless the key is F13–F24"
    )]
    NoModifier,
}

impl FromStr for Hotkey {
    type Err = ParseHotkeyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.trim().is_empty() {
            return Err(ParseHotkeyError::Empty);
        }
        let mut modifiers = Modifiers::NONE;
        let mut key: Option<(Key, String)> = None;
        // "Ctrl++" means Ctrl and the plus key, so split carefully.
        let parts: Vec<&str> = if let Some(rest) = s.strip_suffix("++") {
            let mut p: Vec<&str> = rest.split('+').collect();
            p.push("+");
            p
        } else {
            s.split('+').collect()
        };
        for raw in parts {
            let part = raw.trim();
            let modifier = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => Some(Modifiers::CTRL),
                "alt" => Some(Modifiers::ALT),
                "shift" => Some(Modifiers::SHIFT),
                "win" | "windows" | "super" | "meta" => Some(Modifiers::WIN),
                _ => None,
            };
            if let Some(m) = modifier {
                modifiers = modifiers | m;
                continue;
            }
            let k = Key::from_name(if part == "+" { "=" } else { part })
                .ok_or_else(|| ParseHotkeyError::UnknownKey(part.to_string()))?;
            if let Some((_, first)) = &key {
                return Err(ParseHotkeyError::TwoKeys(first.clone(), part.to_string()));
            }
            key = Some((k, part.to_string()));
        }
        let (key, _) = key.ok_or(ParseHotkeyError::NoKey)?;
        let is_f13_plus = (0x7C..=0x87).contains(&key.vk());
        if modifiers.is_empty() && !is_f13_plus {
            return Err(ParseHotkeyError::NoModifier);
        }
        Ok(Self { modifiers, key })
    }
}

impl fmt::Display for Hotkey {
    /// Windows order: `Win+Ctrl+Alt+Shift+Key`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (m, name) in [
            (Modifiers::WIN, "Win"),
            (Modifiers::CTRL, "Ctrl"),
            (Modifiers::ALT, "Alt"),
            (Modifiers::SHIFT, "Shift"),
        ] {
            if self.modifiers.contains(m) {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(&self.key.name())
    }
}

impl Serialize for Hotkey {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Hotkey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// Something a hotkey can trigger.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HotkeyAction {
    ClipboardPopup,
    PastePlainText,
    PasteNext,
    /// Restore the named layout.
    RestoreLayout(String),
}

impl fmt::Display for HotkeyAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClipboardPopup => f.write_str("Open clipboard history"),
            Self::PastePlainText => f.write_str("Paste as plain text"),
            Self::PasteNext => f.write_str("Paste next queued item"),
            Self::RestoreLayout(name) => write!(f, "Restore layout \"{name}\""),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{hotkey} is already used for \"{existing}\"")]
pub struct HotkeyConflict {
    pub hotkey: Hotkey,
    pub existing: HotkeyAction,
}

/// The single list of which action owns which hotkey, shared by all modules.
/// It catches conflicts *inside* Deskmate; conflicts with other apps are reported
/// by Windows when the hotkey is registered.
#[derive(Debug, Default)]
pub struct HotkeyRegistry {
    by_hotkey: BTreeMap<Hotkey, HotkeyAction>,
}

impl HotkeyRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Gives `hotkey` to `action`, replacing any hotkey the action had before.
    pub fn assign(&mut self, action: HotkeyAction, hotkey: Hotkey) -> Result<(), HotkeyConflict> {
        if let Some(existing) = self.by_hotkey.get(&hotkey) {
            if *existing == action {
                return Ok(());
            }
            return Err(HotkeyConflict {
                hotkey,
                existing: existing.clone(),
            });
        }
        self.remove(&action);
        self.by_hotkey.insert(hotkey, action);
        Ok(())
    }

    /// Removes the action's hotkey, returning it.
    pub fn remove(&mut self, action: &HotkeyAction) -> Option<Hotkey> {
        let hotkey = self.hotkey_for(action)?;
        self.by_hotkey.remove(&hotkey);
        Some(hotkey)
    }

    pub fn hotkey_for(&self, action: &HotkeyAction) -> Option<Hotkey> {
        self.by_hotkey
            .iter()
            .find(|(_, a)| *a == action)
            .map(|(h, _)| *h)
    }

    pub fn action_for(&self, hotkey: &Hotkey) -> Option<&HotkeyAction> {
        self.by_hotkey.get(hotkey)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Hotkey, &HotkeyAction)> {
        self.by_hotkey.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hk(s: &str) -> Hotkey {
        s.parse().unwrap()
    }

    #[test]
    fn parses_and_displays_in_windows_order() {
        let h = hk("shift+ctrl+v");
        assert_eq!(h.modifiers, Modifiers::CTRL | Modifiers::SHIFT);
        assert_eq!(h.key.vk(), 0x56);
        assert_eq!(h.to_string(), "Ctrl+Shift+V");
        assert_eq!(hk("Win+V").to_string(), "Win+V");
        assert_eq!(
            hk("Alt+Shift+Ctrl+Win+F5").to_string(),
            "Win+Ctrl+Alt+Shift+F5"
        );
        assert_eq!(hk("Ctrl+Num7").key.vk(), 0x67);
        assert_eq!(hk("Ctrl++").key.vk(), 0xBB);
    }

    #[test]
    fn round_trips_through_display() {
        for s in [
            "Ctrl+Shift+V",
            "Win+V",
            "Ctrl+Alt+Shift+V",
            "Ctrl+Space",
            "Alt+F4",
            "Ctrl+/",
            "F13",
        ] {
            assert_eq!(hk(s).to_string(), s);
        }
    }

    #[test]
    fn rejects_bad_hotkeys() {
        assert_eq!("".parse::<Hotkey>(), Err(ParseHotkeyError::Empty));
        assert_eq!("Ctrl+Shift".parse::<Hotkey>(), Err(ParseHotkeyError::NoKey));
        assert_eq!("V".parse::<Hotkey>(), Err(ParseHotkeyError::NoModifier));
        assert!(matches!(
            "Ctrl+Banana".parse::<Hotkey>(),
            Err(ParseHotkeyError::UnknownKey(_))
        ));
        assert!(matches!(
            "Ctrl+A+B".parse::<Hotkey>(),
            Err(ParseHotkeyError::TwoKeys(..))
        ));
        assert!(matches!(
            "Ctrl+F25".parse::<Hotkey>(),
            Err(ParseHotkeyError::UnknownKey(_))
        ));
    }

    #[test]
    fn serde_uses_strings() {
        let json = serde_json::to_string(&hk("Ctrl+Shift+V")).unwrap();
        assert_eq!(json, "\"Ctrl+Shift+V\"");
        let back: Hotkey = serde_json::from_str(&json).unwrap();
        assert_eq!(back, hk("Ctrl+Shift+V"));
        assert!(serde_json::from_str::<Hotkey>("\"nope\"").is_err());
    }

    #[test]
    fn registry_detects_conflicts_and_reassigns() {
        let mut reg = HotkeyRegistry::new();
        reg.assign(HotkeyAction::ClipboardPopup, hk("Ctrl+Shift+V"))
            .unwrap();
        // Same action, same hotkey: fine.
        reg.assign(HotkeyAction::ClipboardPopup, hk("Ctrl+Shift+V"))
            .unwrap();
        let err = reg
            .assign(HotkeyAction::PasteNext, hk("Ctrl+Shift+V"))
            .unwrap_err();
        assert_eq!(err.existing, HotkeyAction::ClipboardPopup);
        // Moving the popup to Win+V frees Ctrl+Shift+V.
        reg.assign(HotkeyAction::ClipboardPopup, hk("Win+V"))
            .unwrap();
        assert_eq!(reg.action_for(&hk("Ctrl+Shift+V")), None);
        reg.assign(HotkeyAction::PasteNext, hk("Ctrl+Shift+V"))
            .unwrap();
        assert_eq!(
            reg.hotkey_for(&HotkeyAction::ClipboardPopup),
            Some(hk("Win+V"))
        );
        assert_eq!(
            reg.remove(&HotkeyAction::PasteNext),
            Some(hk("Ctrl+Shift+V"))
        );
        assert_eq!(reg.iter().count(), 1);
    }
}
