//! Which apps the user actually uses, from which app is in front.
//!
//! The app reports every change of foreground app (a WinEvent hook, not a
//! keyboard hook) and when the session is locked. Deskmate keeps, per program
//! file name, when it was last in front and how long it was in front each day,
//! for the last 90 days, in `usage.json`. Nothing else is recorded: no window
//! titles, no keystrokes, and the file never leaves the PC.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use deskmate_core::fsutil::write_atomic;
use serde::{Deserialize, Serialize};

pub const USAGE_FILE: &str = "usage.json";
const FORMAT_VERSION: u32 = 1;
const DAY: u64 = 24 * 60 * 60;
/// Daily totals older than this are dropped.
const KEEP_DAYS: u64 = 90;
/// Programs not seen for this long are forgotten altogether.
const FORGET_AFTER_DAYS: u64 = 365;
/// A longer stretch in front counts only this much: the user has probably
/// walked away without locking the PC.
pub const MAX_SPAN: u64 = 15 * 60;
/// How often the totals are written to disk while tracking.
pub const SAVE_EVERY: u64 = 5 * 60;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUsage {
    /// When it was last in front, as Unix seconds.
    pub last_used: u64,
    /// Seconds in front, by day (Unix seconds / 86400, UTC).
    #[serde(default)]
    pub days: BTreeMap<u64, u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageFile {
    #[serde(default)]
    pub version: u32,
    /// When Deskmate started noticing, as Unix seconds.
    #[serde(default)]
    pub since: u64,
    /// By program file name, lower case.
    #[serde(default)]
    pub apps: BTreeMap<String, AppUsage>,
}

/// How recently an app was used, for showing and for suggestions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastUsed {
    /// Deskmate isn't noticing usage.
    Unknown,
    /// Not in front since Deskmate started noticing, `tracked_days` ago.
    Never {
        tracked_days: u64,
    },
    DaysAgo(u64),
}

impl LastUsed {
    /// "Today", "3 days ago", "Not since Deskmate started noticing, 12 days ago".
    pub fn label(self) -> String {
        match self {
            Self::Unknown => "Not tracked".into(),
            Self::Never { tracked_days: 0 } => "Not yet (Deskmate started noticing today)".into(),
            Self::Never { tracked_days } => format!(
                "Not once in the {tracked_days} day{} Deskmate has been noticing",
                plural(tracked_days)
            ),
            Self::DaysAgo(0) => "Today".into(),
            Self::DaysAgo(1) => "Yesterday".into(),
            Self::DaysAgo(d) => format!("{d} days ago"),
        }
    }

    /// Days without use, if known: for "never", how long Deskmate has been
    /// noticing.
    pub fn idle_days(self) -> Option<u64> {
        match self {
            Self::Unknown => None,
            Self::Never { tracked_days } => Some(tracked_days),
            Self::DaysAgo(d) => Some(d),
        }
    }
}

fn plural(n: u64) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Records foreground time. Not thread-safe by itself; the Startup worker
/// keeps it behind a lock.
#[derive(Debug)]
pub struct UsageTracker {
    path: PathBuf,
    file: UsageFile,
    /// The app in front now and since when.
    current: Option<(String, u64)>,
    dirty: bool,
    saved_at: u64,
}

impl UsageTracker {
    /// Loads `dir`'s usage file; a missing or damaged one starts afresh.
    pub fn load(dir: &Path, now: u64) -> Self {
        let path = dir.join(USAGE_FILE);
        let mut file: UsageFile = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let dirty = file.since == 0;
        if file.since == 0 {
            file.since = now;
        }
        Self {
            path,
            file,
            current: None,
            dirty,
            saved_at: now,
        }
    }

    pub fn since(&self) -> u64 {
        self.file.since
    }

    pub fn file(&self) -> &UsageFile {
        &self.file
    }

    /// `exe` came to the front (`None`: something unidentifiable did).
    pub fn foreground(&mut self, exe: Option<&str>, now: u64) {
        self.close_span(now);
        if let Some(exe) = exe {
            let exe = exe.to_ascii_lowercase();
            self.file.apps.entry(exe.clone()).or_default().last_used = now;
            self.current = Some((exe, now));
            self.dirty = true;
        }
    }

    /// The session was locked or the user switched away: nothing is in front.
    pub fn pause(&mut self, now: u64) {
        self.close_span(now);
    }

    fn close_span(&mut self, now: u64) {
        let Some((exe, start)) = self.current.take() else {
            return;
        };
        let end = now.max(start).min(start + MAX_SPAN);
        let app = self.file.apps.entry(exe).or_default();
        app.last_used = app.last_used.max(end);
        // Split at midnight so each day gets its own share.
        let mut t = start;
        while t < end {
            let day = t / DAY;
            let day_end = ((day + 1) * DAY).min(end);
            let total = app.days.entry(day).or_default();
            *total = total.saturating_add((day_end - t) as u32);
            t = day_end;
        }
        self.dirty = true;
    }

    /// Saves if something changed and `SAVE_EVERY` has passed (or `force`).
    /// The app in front keeps counting from `now`.
    pub fn save_if_due(&mut self, now: u64, force: bool) -> io::Result<()> {
        if !force && now < self.saved_at + SAVE_EVERY {
            return Ok(());
        }
        if let Some((exe, _)) = self.current.clone() {
            self.close_span(now);
            self.current = Some((exe, now));
        }
        if !self.dirty {
            return Ok(());
        }
        self.prune(now);
        self.file.version = FORMAT_VERSION;
        let mut json = serde_json::to_vec_pretty(&self.file).map_err(io::Error::other)?;
        json.push(b'\n');
        write_atomic(&self.path, &json)?;
        self.dirty = false;
        self.saved_at = now;
        Ok(())
    }

    fn prune(&mut self, now: u64) {
        let oldest_day = (now / DAY).saturating_sub(KEEP_DAYS);
        let forget = now.saturating_sub(FORGET_AFTER_DAYS * DAY);
        self.file.apps.retain(|_, app| {
            app.days.retain(|day, _| *day >= oldest_day);
            app.last_used >= forget
        });
    }

    pub fn last_used(&self, exe: &str, now: u64) -> LastUsed {
        last_used(&self.file, exe, now)
    }
}

/// How recently `exe` was in front, according to `file`.
pub fn last_used(file: &UsageFile, exe: &str, now: u64) -> LastUsed {
    match file.apps.get(&exe.to_ascii_lowercase()) {
        Some(app) => LastUsed::DaysAgo(now.saturating_sub(app.last_used) / DAY),
        None => LastUsed::Never {
            tracked_days: now.saturating_sub(file.since) / DAY,
        },
    }
}

/// Deletes `dir`'s usage file (when the user switches tracking off).
pub fn forget(dir: &Path) -> io::Result<()> {
    match std::fs::remove_file(dir.join(USAGE_FILE)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_765_000_000 - (1_765_000_000 % DAY); // a midnight

    #[test]
    fn records_foreground_time_and_last_use() {
        let dir = tempfile::tempdir().unwrap();
        let mut u = UsageTracker::load(dir.path(), T0);
        assert_eq!(u.since(), T0);
        u.foreground(Some("Code.exe"), T0 + 100);
        u.foreground(Some("discord.exe"), T0 + 160);
        u.pause(T0 + 200);
        // Locked overnight: nothing counts.
        u.foreground(Some("code.exe"), T0 + DAY + 10);
        u.save_if_due(T0 + DAY + 70, true).unwrap();

        let f = u.file();
        assert_eq!(f.apps["code.exe"].days[&(T0 / DAY)], 60);
        assert_eq!(f.apps["code.exe"].days[&(T0 / DAY + 1)], 60);
        assert_eq!(f.apps["discord.exe"].days[&(T0 / DAY)], 40);
        assert_eq!(f.apps["discord.exe"].last_used, T0 + 200);

        let now = T0 + 5 * DAY;
        assert_eq!(u.last_used("Discord.exe", now), LastUsed::DaysAgo(4));
        assert_eq!(
            u.last_used("spotify.exe", now),
            LastUsed::Never { tracked_days: 5 }
        );

        // It survives a restart, and the app in front kept counting.
        let again = UsageTracker::load(dir.path(), now);
        assert_eq!(again.since(), T0);
        assert_eq!(again.file().apps["code.exe"].last_used, T0 + DAY + 70);
    }

    #[test]
    fn long_spans_are_capped_and_split_at_midnight() {
        let dir = tempfile::tempdir().unwrap();
        let mut u = UsageTracker::load(dir.path(), T0);
        u.foreground(Some("game.exe"), T0 + DAY - 60);
        u.foreground(None, T0 + DAY + 3 * 60 * 60);
        let days = &u.file().apps["game.exe"].days;
        assert_eq!(days[&(T0 / DAY)], 60);
        assert_eq!(days[&(T0 / DAY + 1)], (MAX_SPAN - 60) as u32);
        assert_eq!(
            u.file().apps["game.exe"].last_used,
            T0 + DAY - 60 + MAX_SPAN
        );
    }

    #[test]
    fn old_data_is_pruned_and_can_be_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let mut u = UsageTracker::load(dir.path(), T0);
        u.foreground(Some("old.exe"), T0);
        u.foreground(Some("new.exe"), T0 + 60);
        u.pause(T0 + 120);
        let later = T0 + (KEEP_DAYS + 1) * DAY;
        u.foreground(Some("new.exe"), later);
        u.save_if_due(later + 60, true).unwrap();
        assert!(u.file().apps["old.exe"].days.is_empty());
        assert_eq!(u.file().apps["new.exe"].days.len(), 1);

        let much_later = T0 + (FORGET_AFTER_DAYS + 2) * DAY;
        u.save_if_due(much_later, true).unwrap();
        assert!(!u.file().apps.contains_key("old.exe"));

        forget(dir.path()).unwrap();
        forget(dir.path()).unwrap();
        assert!(!dir.path().join(USAGE_FILE).exists());
    }

    #[test]
    fn labels() {
        assert_eq!(LastUsed::DaysAgo(0).label(), "Today");
        assert_eq!(LastUsed::DaysAgo(41).label(), "41 days ago");
        assert_eq!(
            LastUsed::Never { tracked_days: 12 }.label(),
            "Not once in the 12 days Deskmate has been noticing"
        );
        assert_eq!(LastUsed::Never { tracked_days: 12 }.idle_days(), Some(12));
        assert_eq!(LastUsed::Unknown.idle_days(), None);
    }
}
