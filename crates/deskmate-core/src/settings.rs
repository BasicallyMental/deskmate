//! User settings, stored as human-readable JSON in `settings.json`.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::fsutil::{unix_seconds, write_atomic};
use crate::hotkey::Hotkey;
use crate::module::ModuleId;

/// The settings file format version. Bump it when a change needs migrating.
pub const SETTINGS_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub version: u32,
    /// Start Deskmate when the user signs in (HKCU Run entry).
    pub start_at_login: bool,
    pub modules: ModuleToggles,
    pub clipboard: ClipboardSettings,
    pub layouts: LayoutSettings,
    pub startup: StartupSettings,
    /// Light, dark, or follow Windows.
    pub appearance: Appearance,
    /// Whether to offer, after a crash, to report it on GitHub. Reports are
    /// only ever saved on this PC; sending one is always the user's own click.
    /// `None` means the user hasn't been asked yet (they are offered).
    pub crash_reports: Option<bool>,
    pub updates: UpdateSettings,
    /// The welcome guide has been finished (or skipped).
    pub onboarded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdateSettings {
    /// Check GitHub for a new version once a day and download it in the
    /// background. It's installed the next time Deskmate starts.
    pub check_automatically: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            check_automatically: true,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            start_at_login: true,
            modules: ModuleToggles::default(),
            clipboard: ClipboardSettings::default(),
            layouts: LayoutSettings::default(),
            startup: StartupSettings::default(),
            appearance: Appearance::default(),
            crash_reports: None,
            updates: UpdateSettings::default(),
            onboarded: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Appearance {
    /// Follow the Windows light/dark setting.
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::System, Appearance::Light, Appearance::Dark];

    /// Position in the UI's segmented control.
    pub fn index(self) -> i32 {
        Self::ALL.iter().position(|a| *a == self).unwrap_or(0) as i32
    }

    pub fn from_index(i: i32) -> Self {
        usize::try_from(i)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModuleToggles {
    pub clipboard: bool,
    pub layouts: bool,
    pub startup: bool,
}

impl Default for ModuleToggles {
    fn default() -> Self {
        Self {
            clipboard: true,
            layouts: true,
            startup: true,
        }
    }
}

impl ModuleToggles {
    pub fn is_enabled(&self, id: ModuleId) -> bool {
        match id {
            ModuleId::Clipboard => self.clipboard,
            ModuleId::Layouts => self.layouts,
            ModuleId::Startup => self.startup,
        }
    }

    pub fn set(&mut self, id: ModuleId, enabled: bool) {
        match id {
            ModuleId::Clipboard => self.clipboard = enabled,
            ModuleId::Layouts => self.layouts = enabled,
            ModuleId::Startup => self.startup = enabled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ClipboardSettings {
    /// Opens the history popup. Ignored while `replace_win_v` is on.
    pub popup_hotkey: Hotkey,
    /// "Replace Windows clipboard (Win+V)": the popup opens on Win+V instead.
    pub replace_win_v: bool,
    /// Pastes the next item of the paste queue.
    pub paste_next_hotkey: Hotkey,
    /// Optional global "paste as plain text" hotkey (Shift+Enter in the popup always works).
    pub plain_text_hotkey: Option<Hotkey>,
    /// Keep at most this many unpinned items.
    pub max_items: u32,
    /// Delete unpinned items older than this many days, if set.
    pub max_age_days: Option<u32>,
    /// Don't store images larger than this (MB).
    pub max_image_mb: u32,
    /// Keep "looks like a secret" copies from browsers in memory only and drop them after 30 s.
    pub secret_rule: bool,
    /// Read the text in copied pictures (on this PC, with Windows' OCR), for
    /// search and for pasting a picture's text.
    pub read_picture_text: bool,
    /// Copies from these apps are never recorded. Each entry is an exe name
    /// (`KeePass.exe`), a full path, or a packaged app's AppUserModelID.
    pub excluded_apps: Vec<String>,
}

impl ClipboardSettings {
    /// The hotkey that opens the popup right now, taking Win+V takeover into account.
    pub fn effective_popup_hotkey(&self) -> Hotkey {
        if self.replace_win_v {
            win_v()
        } else {
            self.popup_hotkey
        }
    }
}

fn win_v() -> Hotkey {
    "Win+V".parse().expect("valid built-in hotkey")
}

impl Default for ClipboardSettings {
    fn default() -> Self {
        Self {
            popup_hotkey: "Ctrl+Shift+V".parse().expect("valid built-in hotkey"),
            replace_win_v: false,
            paste_next_hotkey: "Ctrl+Alt+Shift+V".parse().expect("valid built-in hotkey"),
            plain_text_hotkey: None,
            max_items: 1000,
            max_age_days: None,
            max_image_mb: 20,
            secret_rule: true,
            read_picture_text: true,
            // Password managers' desktop apps normally mark their copies as private
            // (and Deskmate honours that); listing them too is a second safeguard.
            excluded_apps: [
                "1Password.exe",
                "Bitwarden.exe",
                "KeePass.exe",
                "KeePassXC.exe",
                "Dashlane.exe",
                "NordPass.exe",
                "Enpass.exe",
            ]
            .map(String::from)
            .to_vec(),
        }
    }
}

/// Layouts settings. The layouts themselves live in the `layouts` folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LayoutSettings {
    /// Put windows back where they were when a known set of monitors returns.
    pub auto_restore: bool,
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self { auto_restore: true }
    }
}

/// Startup & Background settings. The rest lives in the `startup` folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StartupSettings {
    /// Notice which apps the user brings to the front, to tell them which
    /// startup apps they never use. Kept on this PC only.
    pub track_usage: bool,
}

impl Default for StartupSettings {
    fn default() -> Self {
        Self { track_usage: true }
    }
}

/// What happened when loading settings, so the app can tell the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadOutcome {
    Loaded,
    /// No settings file yet: first run.
    Created,
    /// The file couldn't be read; it was renamed to this backup and defaults are used.
    ResetFromCorrupt {
        backup: std::path::PathBuf,
        error: String,
    },
}

impl Settings {
    /// Loads settings from `path`. A missing file gives defaults; an unreadable one
    /// is kept as a `.bad-<time>` backup (never silently deleted) and defaults are used.
    pub fn load(path: &Path) -> io::Result<(Self, LoadOutcome)> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok((Self::default(), LoadOutcome::Created));
            }
            Err(e) => return Err(e),
        };
        match serde_json::from_slice::<Settings>(&bytes) {
            Ok(mut s) => {
                s.migrate();
                Ok((s, LoadOutcome::Loaded))
            }
            Err(err) => {
                let mut name = path.file_name().unwrap_or_default().to_os_string();
                name.push(format!(".bad-{}", unix_seconds()));
                let backup = path.with_file_name(name);
                std::fs::rename(path, &backup)?;
                Ok((
                    Self::default(),
                    LoadOutcome::ResetFromCorrupt {
                        backup,
                        error: err.to_string(),
                    },
                ))
            }
        }
    }

    /// Saves settings atomically.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        json.push(b'\n');
        write_atomic(path, &json)
    }

    fn migrate(&mut self) {
        // Version 1 is the first format; future migrations go here.
        self.version = SETTINGS_VERSION;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let (s, outcome) = Settings::load(&dir.path().join("settings.json")).unwrap();
        assert_eq!(s, Settings::default());
        assert_eq!(outcome, LoadOutcome::Created);
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut s = Settings {
            start_at_login: false,
            ..Default::default()
        };
        s.modules.set(ModuleId::Layouts, false);
        s.clipboard.replace_win_v = true;
        s.clipboard.plain_text_hotkey = Some("Ctrl+Alt+V".parse().unwrap());
        s.appearance = Appearance::Dark;
        s.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"popupHotkey\": \"Ctrl+Shift+V\""), "{text}");
        assert!(text.contains("\"appearance\": \"dark\""), "{text}");
        let (back, outcome) = Settings::load(&path).unwrap();
        assert_eq!(outcome, LoadOutcome::Loaded);
        assert_eq!(back, s);
        assert_eq!(back.clipboard.effective_popup_hotkey().to_string(), "Win+V");
    }

    #[test]
    fn partial_file_fills_in_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{ "clipboard": { "maxItems": 50 } }"#).unwrap();
        let (s, _) = Settings::load(&path).unwrap();
        assert_eq!(s.clipboard.max_items, 50);
        assert_eq!(s.clipboard.popup_hotkey.to_string(), "Ctrl+Shift+V");
        assert!(s.modules.clipboard);
        assert_eq!(s.version, SETTINGS_VERSION);
    }

    #[test]
    fn corrupt_file_is_backed_up_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{ not json").unwrap();
        let (s, outcome) = Settings::load(&path).unwrap();
        assert_eq!(s, Settings::default());
        let LoadOutcome::ResetFromCorrupt { backup, .. } = outcome else {
            panic!("expected reset, got {outcome:?}");
        };
        assert_eq!(std::fs::read_to_string(backup).unwrap(), "{ not json");
        assert!(!path.exists());
    }

    #[test]
    fn default_hotkeys_do_not_clash() {
        let c = ClipboardSettings::default();
        assert_ne!(c.popup_hotkey, c.paste_next_hotkey);
    }
}
