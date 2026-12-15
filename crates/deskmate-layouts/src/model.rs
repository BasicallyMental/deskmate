//! The data Layouts works with: monitors, windows and saved layouts.
//!
//! All coordinates are physical screen pixels (Deskmate is Per-Monitor-V2 DPI
//! aware), so they mean the same thing whatever each monitor's scaling.

use deskmate_core::hotkey::Hotkey;
use serde::{Deserialize, Serialize};

/// A rectangle in physical screen pixels. `right` and `bottom` are exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub fn is_empty(&self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    pub fn center(&self) -> (i32, i32) {
        (self.left + self.width() / 2, self.top + self.height() / 2)
    }

    pub fn contains(&self, (x, y): (i32, i32)) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// Area of the overlap with `other` (0 if they don't overlap).
    pub fn overlap(&self, other: &Rect) -> i64 {
        let w = self.right.min(other.right) - self.left.max(other.left);
        let h = self.bottom.min(other.bottom) - self.top.max(other.top);
        if w <= 0 || h <= 0 {
            0
        } else {
            i64::from(w) * i64::from(h)
        }
    }

    pub fn offset(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(
            self.left + dx,
            self.top + dy,
            self.right + dx,
            self.bottom + dy,
        )
    }

    /// Whether every edge is within `tolerance` pixels of `other`'s.
    pub fn near(&self, other: &Rect, tolerance: i32) -> bool {
        (self.left - other.left).abs() <= tolerance
            && (self.top - other.top).abs() <= tolerance
            && (self.right - other.right).abs() <= tolerance
            && (self.bottom - other.bottom).abs() <= tolerance
    }
}

/// A connected monitor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Monitor {
    /// Stable id of the physical monitor (its device interface path), so the
    /// same screen is recognised whichever port or order Windows gives it.
    pub id: String,
    /// Friendly name, e.g. "DELL U2720Q".
    pub name: String,
    /// The whole monitor.
    pub rect: Rect,
    /// The part not covered by the taskbar.
    pub work: Rect,
    /// Effective DPI (96 = 100% scaling).
    pub dpi: u32,
    pub primary: bool,
}

impl Monitor {
    /// "DELL U2720Q, 2560 × 1440, 150%".
    pub fn describe(&self) -> String {
        format!(
            "{}, {} × {}, {}%",
            self.name,
            self.rect.width(),
            self.rect.height(),
            self.dpi * 100 / 96
        )
    }
}

/// Identifies a set of connected monitors *and their arrangement*. Positions
/// remembered for one set are only put back when exactly that set returns, so
/// they never need converting between arrangements.
pub fn monitor_set_key(monitors: &[Monitor]) -> String {
    let mut parts: Vec<String> = monitors
        .iter()
        .map(|m| {
            format!(
                "{}@{},{},{},{}",
                m.id, m.rect.left, m.rect.top, m.rect.right, m.rect.bottom
            )
        })
        .collect();
    parts.sort();
    parts.join("|")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShowState {
    #[default]
    Normal,
    Minimized,
    Maximized,
}

/// Where a window is: its restored rectangle and its state. For a maximised or
/// minimised window `rect` is where it goes when restored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Placement {
    pub rect: Rect,
    pub state: ShowState,
    /// For a minimised window: it comes back maximised.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restore_maximized: bool,
}

impl Placement {
    /// Whether a window at `self` already looks like `target`. A few pixels
    /// of difference are ignored (apps round their sizes to character cells).
    pub fn matches(&self, target: &Placement) -> bool {
        const TOLERANCE: i32 = 4;
        self.state == target.state && self.rect.near(&target.rect, TOLERANCE)
    }
}

/// Which app a window belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppIdentity {
    /// Full path of the executable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// AppUserModelID: packaged (Store) apps, and Win32 apps that set one
    /// (e.g. each Chrome profile has its own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aumid: Option<String>,
    /// What to call it in the UI.
    #[serde(default)]
    pub name: String,
}

impl AppIdentity {
    /// Whether both describe the same app. App ids win when both sides have
    /// one (so two Chrome profiles stay apart); otherwise the executable path.
    pub fn same_app(&self, other: &AppIdentity) -> bool {
        if let (Some(a), Some(b)) = (&self.aumid, &other.aumid) {
            return a.eq_ignore_ascii_case(b);
        }
        match (&self.path, &other.path) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        }
    }

    /// The executable's file name, e.g. `Code.exe`.
    pub fn exe_name(&self) -> Option<&str> {
        let path = self.path.as_deref()?;
        Some(path.rsplit(['\\', '/']).next().unwrap_or(path))
    }

    pub fn display_name(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        self.exe_name()
            .map(|n| n.trim_end_matches(".exe").to_string())
            .or_else(|| self.aumid.clone())
            .unwrap_or_else(|| "Unknown app".into())
    }
}

/// A window that is open now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveWindow {
    /// The window handle. Only meaningful while the window exists.
    pub handle: isize,
    pub pid: u32,
    pub app: AppIdentity,
    pub class: String,
    pub title: String,
    pub placement: Placement,
    /// Id of the monitor the window is on.
    pub monitor: String,
    /// Runs as administrator (above Deskmate), so it can't be moved.
    pub elevated: bool,
    /// Not responding; moving it could hang.
    pub hung: bool,
}

/// Which window titles a saved window may match.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum TitleMatch {
    /// Any title; the closest one wins.
    #[default]
    Any,
    /// The title must contain this text (case ignored).
    Contains(String),
    /// The title must match this regular expression.
    Regex(String),
}

impl TitleMatch {
    /// From the text box in the layout editor: empty means any title, `/…/`
    /// a regular expression, anything else "contains".
    pub fn from_user(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Self::Any);
        }
        if let Some(pattern) = text
            .strip_prefix('/')
            .and_then(|t| t.strip_suffix('/'))
            .filter(|p| !p.is_empty())
        {
            regex_lite::Regex::new(pattern).map_err(|e| e.to_string())?;
            return Ok(Self::Regex(pattern.to_string()));
        }
        Ok(Self::Contains(text.to_string()))
    }

    /// The text to show in the editor.
    pub fn to_user(&self) -> String {
        match self {
            Self::Any => String::new(),
            Self::Contains(t) => t.clone(),
            Self::Regex(p) => format!("/{p}/"),
        }
    }
}

/// A live window's handle and process, remembered so that the *same* window is
/// found again while it stays open (used for monitor-change restores).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowHint {
    pub handle: i64,
    pub pid: u32,
}

/// One window in a saved layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedWindow {
    pub app: AppIdentity,
    pub class: String,
    /// The title when saved (for matching and for the UI).
    pub title: String,
    #[serde(default)]
    pub title_match: TitleMatch,
    /// Id of the monitor it was on.
    pub monitor: String,
    pub placement: Placement,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<WindowHint>,
}

impl SavedWindow {
    pub fn from_live(w: &LiveWindow, with_hint: bool) -> Self {
        Self {
            app: w.app.clone(),
            class: w.class.clone(),
            title: w.title.clone(),
            title_match: TitleMatch::Any,
            monitor: w.monitor.clone(),
            placement: w.placement,
            hint: with_hint.then_some(WindowHint {
                handle: w.handle as i64,
                pid: w.pid,
            }),
        }
    }
}

/// A named layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<Hotkey>,
    /// Start apps that aren't running when restoring.
    #[serde(default)]
    pub launch_missing: bool,
    /// Unix seconds.
    pub saved_at: u64,
    /// The monitors connected when it was saved.
    pub monitors: Vec<Monitor>,
    pub windows: Vec<SavedWindow>,
}

/// Where windows were the last time a set of monitors was connected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorSetSnapshot {
    pub key: String,
    pub monitors: Vec<Monitor>,
    pub saved_at: u64,
    pub windows: Vec<SavedWindow>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_app_prefers_app_ids() {
        let chrome = |aumid: Option<&str>| AppIdentity {
            path: Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe".into()),
            aumid: aumid.map(String::from),
            name: "Google Chrome".into(),
        };
        assert!(chrome(None).same_app(&chrome(None)));
        assert!(chrome(Some("Chrome.A")).same_app(&chrome(Some("chrome.a"))));
        assert!(!chrome(Some("Chrome.A")).same_app(&chrome(Some("Chrome.B"))));
        // Only one side knows its app id: fall back to the path.
        assert!(chrome(Some("Chrome.A")).same_app(&chrome(None)));
        assert!(!AppIdentity::default().same_app(&AppIdentity::default()));
        assert_eq!(chrome(None).exe_name(), Some("chrome.exe"));
    }

    #[test]
    fn title_match_from_user_text() {
        assert_eq!(TitleMatch::from_user("  "), Ok(TitleMatch::Any));
        assert_eq!(
            TitleMatch::from_user("Inbox"),
            Ok(TitleMatch::Contains("Inbox".into()))
        );
        assert_eq!(
            TitleMatch::from_user("/^Inbox - .*$/"),
            Ok(TitleMatch::Regex("^Inbox - .*$".into()))
        );
        assert!(TitleMatch::from_user("/(unclosed/").is_err());
        for m in [
            TitleMatch::Any,
            TitleMatch::Contains("a".into()),
            TitleMatch::Regex("a+".into()),
        ] {
            assert_eq!(TitleMatch::from_user(&m.to_user()), Ok(m));
        }
    }

    #[test]
    fn monitor_set_key_ignores_order() {
        let m = |id: &str, left: i32| Monitor {
            id: id.into(),
            name: id.into(),
            rect: Rect::new(left, 0, left + 1920, 1080),
            work: Rect::new(left, 0, left + 1920, 1040),
            dpi: 96,
            primary: left == 0,
        };
        let a = monitor_set_key(&[m("A", 0), m("B", 1920)]);
        assert_eq!(a, monitor_set_key(&[m("B", 1920), m("A", 0)]));
        // Same monitors, different arrangement: a different set.
        assert_ne!(a, monitor_set_key(&[m("A", 0), m("B", -1920)]));
    }
}
