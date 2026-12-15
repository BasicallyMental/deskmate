//! Saved layouts and per-monitor-set positions, kept as readable JSON in the
//! `layouts` folder so they're easy to back up or copy to another PC.

use std::io;
use std::path::{Path, PathBuf};

use deskmate_core::fsutil::{unix_seconds, write_atomic};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::model::{Layout, MonitorSetSnapshot};

const LAYOUTS_FILE: &str = "layouts.json";
const SETS_FILE: &str = "monitor-sets.json";
const FORMAT_VERSION: u32 = 1;
/// Monitor sets remembered at most; the least recently seen are dropped.
const MAX_SETS: usize = 12;
pub const MAX_NAME_LEN: usize = 60;

#[derive(Debug, Serialize, Deserialize)]
struct LayoutsFile {
    version: u32,
    layouts: Vec<Layout>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SetsFile {
    version: u32,
    sets: Vec<MonitorSetSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("Type a name for the layout.")]
    Empty,
    #[error("That name is too long (at most {MAX_NAME_LEN} characters).")]
    TooLong,
    #[error("There's already a layout called \"{0}\".")]
    Taken(String),
    #[error("There's no layout called \"{0}\".")]
    NotFound(String),
}

/// Checks a layout name typed by the user and tidies its spaces.
pub fn clean_name(name: &str) -> Result<String, NameError> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err(NameError::Empty);
    }
    if name.chars().count() > MAX_NAME_LEN {
        return Err(NameError::TooLong);
    }
    Ok(name)
}

#[derive(Debug, Default)]
pub struct Store {
    dir: PathBuf,
    pub layouts: Vec<Layout>,
    pub sets: Vec<MonitorSetSnapshot>,
}

impl Store {
    /// Loads both files from `dir`. Missing files mean nothing saved yet; an
    /// unreadable one is set aside as `<name>.bad-<time>` and started afresh.
    pub fn load(dir: &Path) -> Self {
        let layouts: Option<LayoutsFile> = load_file(&dir.join(LAYOUTS_FILE));
        let sets: Option<SetsFile> = load_file(&dir.join(SETS_FILE));
        Self {
            dir: dir.to_path_buf(),
            layouts: layouts.map(|f| f.layouts).unwrap_or_default(),
            sets: sets.map(|f| f.sets).unwrap_or_default(),
        }
    }

    pub fn save_layouts(&self) -> io::Result<()> {
        save_file(
            &self.dir.join(LAYOUTS_FILE),
            &LayoutsFile {
                version: FORMAT_VERSION,
                layouts: self.layouts.clone(),
            },
        )
    }

    pub fn save_sets(&self) -> io::Result<()> {
        save_file(
            &self.dir.join(SETS_FILE),
            &SetsFile {
                version: FORMAT_VERSION,
                sets: self.sets.clone(),
            },
        )
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.layouts
            .iter()
            .position(|l| l.name.eq_ignore_ascii_case(name))
    }

    pub fn layout(&self, name: &str) -> Option<&Layout> {
        self.position(name).map(|i| &self.layouts[i])
    }

    pub fn layout_mut(&mut self, name: &str) -> Option<&mut Layout> {
        self.position(name).map(|i| &mut self.layouts[i])
    }

    /// Adds `layout`, or replaces the one with the same name (keeping its
    /// hotkey and settings). Returns whether it replaced one.
    pub fn put_layout(&mut self, mut layout: Layout) -> bool {
        match self.position(&layout.name) {
            Some(i) => {
                let old = &self.layouts[i];
                layout.hotkey = old.hotkey;
                layout.launch_missing = old.launch_missing;
                self.layouts[i] = layout;
                true
            }
            None => {
                self.layouts.push(layout);
                false
            }
        }
    }

    pub fn remove_layout(&mut self, name: &str) -> Option<Layout> {
        self.position(name).map(|i| self.layouts.remove(i))
    }

    pub fn rename_layout(&mut self, old: &str, new: &str) -> Result<String, NameError> {
        let new = clean_name(new)?;
        let i = self
            .position(old)
            .ok_or_else(|| NameError::NotFound(old.into()))?;
        if let Some(j) = self.position(&new)
            && j != i
        {
            return Err(NameError::Taken(new));
        }
        self.layouts[i].name = new.clone();
        Ok(new)
    }

    pub fn set_for(&self, key: &str) -> Option<&MonitorSetSnapshot> {
        self.sets.iter().find(|s| s.key == key)
    }

    /// Records where windows are for a monitor set. Returns whether anything
    /// changed (and so needs saving).
    pub fn put_set(&mut self, snapshot: MonitorSetSnapshot) -> bool {
        if let Some(existing) = self.sets.iter_mut().find(|s| s.key == snapshot.key) {
            if existing.windows == snapshot.windows && existing.monitors == snapshot.monitors {
                return false;
            }
            *existing = snapshot;
        } else {
            self.sets.push(snapshot);
            self.sets.sort_by_key(|s| std::cmp::Reverse(s.saved_at));
            self.sets.truncate(MAX_SETS);
        }
        true
    }
}

fn load_file<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::error!(path = %path.display(), "couldn't read: {e}");
            return None;
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(v) => Some(v),
        Err(e) => {
            let mut backup = path.as_os_str().to_owned();
            backup.push(format!(".bad-{}", unix_seconds()));
            let kept = std::fs::rename(path, &backup).is_ok();
            tracing::warn!(path = %path.display(), kept, "unreadable layouts file set aside: {e}");
            None
        }
    }
}

fn save_file<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    write_atomic(path, &json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Monitor, Rect};

    fn layout(name: &str) -> Layout {
        Layout {
            name: name.into(),
            hotkey: None,
            launch_missing: false,
            saved_at: 1,
            monitors: vec![],
            windows: vec![],
        }
    }

    fn set(key: &str, saved_at: u64) -> MonitorSetSnapshot {
        MonitorSetSnapshot {
            key: key.into(),
            monitors: vec![Monitor {
                id: key.into(),
                name: key.into(),
                rect: Rect::new(0, 0, 10, 10),
                work: Rect::new(0, 0, 10, 10),
                dpi: 96,
                primary: true,
            }],
            saved_at,
            windows: vec![],
        }
    }

    #[test]
    fn save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        assert!(store.layouts.is_empty());
        store.put_layout(layout("Coding"));
        store.layout_mut("coding").unwrap().hotkey = Some("Ctrl+Alt+1".parse().unwrap());
        // Saving again under the same name keeps the hotkey.
        assert!(store.put_layout(Layout {
            saved_at: 2,
            ..layout("CODING")
        }));
        assert!(store.put_set(set("A", 5)));
        assert!(!store.put_set(set("A", 6)), "nothing new to save");
        store.save_layouts().unwrap();
        store.save_sets().unwrap();

        let store = Store::load(dir.path());
        assert_eq!(store.layouts.len(), 1);
        assert_eq!(store.layouts[0].name, "CODING");
        assert_eq!(store.layouts[0].saved_at, 2);
        assert!(store.layouts[0].hotkey.is_some());
        assert!(store.set_for("A").is_some());
    }

    #[test]
    fn names() {
        assert_eq!(clean_name("  Two   words "), Ok("Two words".into()));
        assert_eq!(clean_name(" "), Err(NameError::Empty));
        assert_eq!(clean_name(&"x".repeat(61)), Err(NameError::TooLong));
        let mut store = Store::default();
        store.put_layout(layout("A"));
        store.put_layout(layout("B"));
        assert_eq!(
            store.rename_layout("a", "b"),
            Err(NameError::Taken("b".into()))
        );
        assert_eq!(store.rename_layout("a", "a "), Ok("a".into()));
        assert!(store.remove_layout("B").is_some());
        assert_eq!(store.layouts.len(), 1);
    }

    #[test]
    fn old_sets_are_dropped_and_bad_files_kept() {
        let mut store = Store::default();
        for i in 0..20 {
            store.put_set(set(&format!("S{i}"), i));
        }
        assert_eq!(store.sets.len(), MAX_SETS);
        assert!(store.set_for("S19").is_some() && store.set_for("S0").is_none());

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(LAYOUTS_FILE), b"{ not json").unwrap();
        let store = Store::load(dir.path());
        assert!(store.layouts.is_empty());
        let kept = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains(".bad-"));
        assert!(kept);
    }
}
