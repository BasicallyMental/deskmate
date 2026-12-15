//! The clipboard worker thread. It owns the history database, so recording
//! (which can mean encoding a large screenshot) never holds up the UI or the
//! platform thread. Likely secrets are held here in memory only.

use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};

use crate::capture::{self, Decision, NewItem, Rules, Snapshot, SourceApp};
use crate::history::{FullItem, History, ItemSummary, Retention, Stats};
use crate::secret::{self, SECRET_LIFETIME};

/// When a browser clears the clipboard, its last copy is deleted if it was
/// made within this time. (Password managers clear after 10 s to a few minutes.)
pub const CLEAR_WINDOW: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub rules: Rules,
    pub retention: Retention,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            rules: Rules::default(),
            retention: Retention {
                max_items: 1000,
                max_age_days: None,
            },
        }
    }
}

pub type OnChange = std::sync::Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error("clipboard history is switched off")]
    NotRunning,
    #[error(transparent)]
    Database(#[from] rusqlite::Error),
}

type Reply<T> = Sender<Result<T, ServiceError>>;

pub(crate) enum Command {
    Capture(Box<Snapshot>),
    Configure(Config),
    List {
        query: String,
        pinned_only: bool,
        limit: usize,
        reply: Reply<Vec<ItemSummary>>,
    },
    Get {
        id: i64,
        reply: Reply<Option<FullItem>>,
    },
    Touch(i64),
    SetPinned(i64, bool),
    Delete(i64),
    /// Save a "looks like a secret" item after all.
    Keep(i64),
    Clear {
        include_pinned: bool,
        reply: Reply<usize>,
    },
    Stats(Reply<Stats>),
}

/// A running worker. Dropping it stops the thread (after it finishes the
/// command in hand).
#[derive(Debug)]
pub struct Service {
    tx: Sender<Command>,
    join: Option<JoinHandle<()>>,
}

impl Service {
    pub fn spawn(history: History, config: Config, on_change: OnChange) -> std::io::Result<Self> {
        let (tx, rx) = crossbeam_channel::unbounded();
        let join = std::thread::Builder::new()
            .name("deskmate-clipboard".into())
            .spawn(move || {
                Worker {
                    history,
                    config,
                    on_change,
                    secrets: Vec::new(),
                    next_secret_id: -1,
                }
                .run(rx)
            })?;
        Ok(Self {
            tx,
            join: Some(join),
        })
    }

    pub(crate) fn sender(&self) -> Sender<Command> {
        self.tx.clone()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // Closing the channel ends the loop.
        let (dead_tx, _) = crossbeam_channel::bounded(0);
        self.tx = dead_tx;
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

struct Secret {
    id: i64,
    item: NewItem,
    created: Instant,
    created_ms: i64,
}

struct Worker {
    history: History,
    config: Config,
    on_change: OnChange,
    secrets: Vec<Secret>,
    next_secret_id: i64,
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

impl Worker {
    fn run(mut self, rx: Receiver<Command>) {
        loop {
            let timeout = self
                .secrets
                .iter()
                .map(|s| (s.created + SECRET_LIFETIME).saturating_duration_since(Instant::now()))
                .min()
                .unwrap_or(Duration::from_secs(3600));
            match rx.recv_timeout(timeout) {
                Ok(command) => self.handle(command),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.expire_secrets();
        }
        // Secrets never outlive the module.
        self.secrets.clear();
    }

    fn changed(&self) {
        (self.on_change)();
    }

    fn expire_secrets(&mut self) {
        let before = self.secrets.len();
        self.secrets
            .retain(|s| s.created.elapsed() < SECRET_LIFETIME);
        if self.secrets.len() != before {
            tracing::debug!("forgot a likely secret after 30 s");
            self.changed();
        }
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Capture(snapshot) => self.capture(*snapshot),
            Command::Configure(config) => {
                self.config = config;
                self.enforce();
            }
            Command::List {
                query,
                pinned_only,
                limit,
                reply,
            } => {
                let result = self.list(&query, pinned_only, limit);
                let _ = reply.send(result);
            }
            Command::Get { id, reply } => {
                let result = if id < 0 {
                    Ok(self.secrets.iter().find(|s| s.id == id).map(|s| FullItem {
                        id,
                        kind: s.item.kind,
                        text: s.item.text.clone(),
                        formats: s.item.formats.clone(),
                    }))
                } else {
                    self.history.get(id).map_err(Into::into)
                };
                let _ = reply.send(result);
            }
            Command::Touch(id) if id >= 0 => {
                self.log(self.history.touch(id, now_ms()));
                self.changed();
            }
            Command::Touch(_) => {}
            Command::SetPinned(id, pinned) => {
                let id = if id < 0 && pinned {
                    self.keep(id)
                } else {
                    Some(id)
                };
                if let Some(id) = id {
                    self.log(self.history.set_pinned(id, pinned));
                }
                self.changed();
            }
            Command::Delete(id) => {
                if id < 0 {
                    self.secrets.retain(|s| s.id != id);
                } else {
                    self.log(self.history.delete(id));
                }
                self.changed();
            }
            Command::Keep(id) => {
                self.keep(id);
                self.changed();
            }
            Command::Clear {
                include_pinned,
                reply,
            } => {
                self.secrets.clear();
                let result = self.history.clear(include_pinned).map_err(Into::into);
                if let Ok(n) = &result {
                    tracing::info!(deleted = n, include_pinned, "clipboard history cleared");
                }
                let _ = reply.send(result);
                self.changed();
            }
            Command::Stats(reply) => {
                let _ = reply.send(self.history.stats().map_err(Into::into));
            }
        }
    }

    fn log<T>(&self, result: rusqlite::Result<T>) {
        if let Err(e) = result {
            tracing::error!("clipboard history: {e}");
        }
    }

    fn capture(&mut self, snapshot: Snapshot) {
        match capture::decide(snapshot, &self.config.rules) {
            Decision::Ignore(reason) => tracing::debug!(?reason, "clipboard change not recorded"),
            Decision::Store(item) => {
                let kind = item.kind;
                match self.history.record(&item, now_ms()) {
                    Ok(_) => {
                        tracing::debug!(kind = kind.as_str(), bytes = item.size_bytes, "recorded");
                        self.enforce();
                        self.changed();
                    }
                    Err(e) => tracing::error!("couldn't record a clipboard item: {e}"),
                }
            }
            Decision::Secret(item) => {
                tracing::info!("kept a likely secret from a browser in memory for 30 s");
                let id = self.next_secret_id;
                self.next_secret_id -= 1;
                // A repeat copy of the same secret replaces the old entry.
                self.secrets.retain(|s| s.item.hash != item.hash);
                self.secrets.push(Secret {
                    id,
                    item,
                    created: Instant::now(),
                    created_ms: now_ms(),
                });
                self.changed();
            }
            Decision::Cleared(source) => self.cleared(&source),
        }
    }

    /// An app emptied the clipboard. Password managers do this after a delay,
    /// so the copy they made is deleted too. Only browsers' copies are deleted
    /// from saved history: apps like Excel clear the clipboard all the time.
    fn cleared(&mut self, source: &SourceApp) {
        let Some(path) = source.path.as_deref() else {
            return;
        };
        let before = self.secrets.len();
        self.secrets.retain(|s| {
            !s.item
                .source_path
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case(path))
        });
        let mut changed = before != self.secrets.len();
        if secret::is_browser(path) {
            let since = now_ms() - CLEAR_WINDOW.as_millis() as i64;
            match self.history.latest_from(path, since) {
                Ok(Some(id)) => {
                    tracing::info!("a browser cleared the clipboard; deleted its last copy");
                    self.log(self.history.delete(id));
                    changed = true;
                }
                Ok(None) => {}
                Err(e) => tracing::error!("clipboard history: {e}"),
            }
        }
        if changed {
            self.changed();
        }
    }

    fn keep(&mut self, id: i64) -> Option<i64> {
        let at = self.secrets.iter().position(|s| s.id == id)?;
        let secret = self.secrets.remove(at);
        match self.history.record(&secret.item, secret.created_ms) {
            Ok(new_id) => Some(new_id),
            Err(e) => {
                tracing::error!("couldn't save the item: {e}");
                None
            }
        }
    }

    fn enforce(&mut self) {
        match self.history.enforce(self.config.retention, now_ms()) {
            Ok(0) => {}
            Ok(n) => tracing::debug!(deleted = n, "history trimmed"),
            Err(e) => tracing::error!("couldn't trim history: {e}"),
        }
    }

    fn list(
        &self,
        query: &str,
        pinned_only: bool,
        limit: usize,
    ) -> Result<Vec<ItemSummary>, ServiceError> {
        let mut rows = Vec::new();
        if !pinned_only {
            let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
            for s in self.secrets.iter().rev() {
                let text = s.item.text.to_lowercase();
                if words.iter().all(|w| text.contains(w.as_str())) {
                    rows.push(ItemSummary {
                        id: s.id,
                        kind: s.item.kind,
                        preview: s.item.text.clone(),
                        source_name: s.item.source_name.clone(),
                        created_at: s.created_ms,
                        last_used_at: s.created_ms,
                        pinned: false,
                        thumbnail: None,
                        secret: true,
                    });
                }
            }
        }
        rows.extend(self.history.list(query, pinned_only, limit)?);
        rows.truncate(limit);
        Ok(rows)
    }
}
