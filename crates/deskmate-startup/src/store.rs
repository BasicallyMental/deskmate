//! What Deskmate remembers about startup items, as readable JSON:
//!
//! - `delayed-startup.json`: the items Deskmate is delaying (switched off in
//!   Windows and started by Deskmate instead) and how far this sign-in's
//!   queue has got. This is the file that matters for safety: everything in it
//!   is switched back on by "Restore all delayed items" and by the uninstaller.
//! - `startup.json`: recent changes (for undo), categories the user picked,
//!   and items never to suggest switching off.
//! - `usage.json` and `impact.json`: see [`crate::usage`] and [`crate::impact`].

use std::collections::{BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};

use deskmate_core::fsutil::{unix_seconds, write_atomic};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::model::{Category, ItemState, Launch, Switch};

pub const DELAYED_FILE: &str = "delayed-startup.json";
pub const STATE_FILE: &str = "startup.json";
const FORMAT_VERSION: u32 = 1;
/// Changes kept for undo.
pub const MAX_HISTORY: usize = 50;

/// An item Deskmate is delaying.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelayedItem {
    pub id: String,
    pub name: String,
    /// How to switch it back on in Windows.
    pub switch: Switch,
    pub launch: Launch,
    pub seconds: u32,
    /// Its program's file name (lower case), to skip it if already running.
    pub exe: Option<String>,
    pub since: u64,
}

/// How far the delayed items have got this sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueProgress {
    /// When Windows started (identifies the boot).
    pub boot: u64,
    /// When the queue started: delays count from here.
    pub anchor: u64,
    /// Ids already started (or skipped).
    pub done: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelayedFile {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub items: Vec<DelayedItem>,
    #[serde(default)]
    pub queue: Option<QueueProgress>,
}

/// A change the user made, which can be undone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub id: String,
    pub name: String,
    pub before: ItemState,
    pub after: ItemState,
    pub at: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateFile {
    #[serde(default)]
    pub version: u32,
    /// Newest first.
    #[serde(default)]
    pub history: Vec<Change>,
    #[serde(default)]
    pub categories: HashMap<String, Category>,
    /// Items the user asked Deskmate never to suggest switching off.
    #[serde(default)]
    pub never_suggest: BTreeSet<String>,
}

#[derive(Debug)]
pub struct Store {
    dir: PathBuf,
    pub delayed: DelayedFile,
    pub state: StateFile,
}

impl Store {
    /// Loads both files from `dir`. A missing file means nothing saved yet; an
    /// unreadable one is set aside as `<name>.bad-<time>`.
    pub fn load(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            delayed: load_file(&dir.join(DELAYED_FILE)).unwrap_or_default(),
            state: load_file(&dir.join(STATE_FILE)).unwrap_or_default(),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn save_delayed(&mut self) -> io::Result<()> {
        self.delayed.version = FORMAT_VERSION;
        save_file(&self.dir.join(DELAYED_FILE), &self.delayed)
    }

    pub fn save_state(&mut self) -> io::Result<()> {
        self.state.version = FORMAT_VERSION;
        save_file(&self.dir.join(STATE_FILE), &self.state)
    }

    pub fn delayed_item(&self, id: &str) -> Option<&DelayedItem> {
        self.delayed.items.iter().find(|d| d.id == id)
    }

    /// Adds or replaces a delayed item.
    pub fn put_delayed(&mut self, item: DelayedItem) {
        match self.delayed.items.iter_mut().find(|d| d.id == item.id) {
            Some(existing) => *existing = item,
            None => self.delayed.items.push(item),
        }
    }

    pub fn remove_delayed(&mut self, id: &str) -> Option<DelayedItem> {
        let at = self.delayed.items.iter().position(|d| d.id == id)?;
        Some(self.delayed.items.remove(at))
    }

    /// The delays by id, for building items.
    pub fn delays(&self) -> HashMap<String, u32> {
        self.delayed
            .items
            .iter()
            .map(|d| (d.id.clone(), d.seconds))
            .collect()
    }

    pub fn record(&mut self, change: Change) {
        self.state.history.insert(0, change);
        self.state.history.truncate(MAX_HISTORY);
    }
}

fn load_file<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "couldn't read startup file");
            return None;
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(v) => Some(v),
        Err(e) => {
            let mut aside = path.as_os_str().to_os_string();
            aside.push(format!(".bad-{}", unix_seconds()));
            tracing::error!(path = %path.display(), error = %e, "startup file is damaged; set aside");
            let _ = std::fs::rename(path, aside);
            None
        }
    }
}

fn save_file<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    write_atomic(path, &json)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use deskmate_core::startup::{ApprovedList, Scope};

    pub(crate) fn delayed(id: &str, seconds: u32) -> DelayedItem {
        DelayedItem {
            id: id.into(),
            name: id.into(),
            switch: Switch::Approved {
                scope: Scope::User,
                list: ApprovedList::Run,
                name: id.into(),
            },
            launch: Launch::Command(format!("{id}.exe")),
            seconds,
            exe: Some(format!("{id}.exe")),
            since: 1,
        }
    }

    #[test]
    fn round_trip_and_damage() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        store.put_delayed(delayed("a", 30));
        store.put_delayed(delayed("a", 60));
        store.record(Change {
            id: "a".into(),
            name: "A".into(),
            before: ItemState::Enabled,
            after: ItemState::Delayed(60),
            at: 5,
        });
        store.state.categories.insert("a".into(), Category::Updater);
        store.save_delayed().unwrap();
        store.save_state().unwrap();

        let back = Store::load(dir.path());
        assert_eq!(back.delays(), HashMap::from([("a".to_string(), 60)]));
        assert_eq!(back.state.history.len(), 1);
        assert_eq!(back.state.categories["a"], Category::Updater);

        std::fs::write(dir.path().join(DELAYED_FILE), b"{oops").unwrap();
        let damaged = Store::load(dir.path());
        assert!(damaged.delayed.items.is_empty());
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names
                .iter()
                .any(|n| n.starts_with("delayed-startup.json.bad-")),
            "{names:?}"
        );
    }

    #[test]
    fn history_is_capped() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        for i in 0..(MAX_HISTORY as u64 + 5) {
            store.record(Change {
                id: i.to_string(),
                name: String::new(),
                before: ItemState::Enabled,
                after: ItemState::Disabled,
                at: i,
            });
        }
        assert_eq!(store.state.history.len(), MAX_HISTORY);
        assert_eq!(store.state.history[0].at, MAX_HISTORY as u64 + 4);
    }
}
