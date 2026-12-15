//! Clipboard history: what to record, the encrypted history store, search, and
//! the formats needed to paste items back.
//!
//! This crate is plain Rust and runs anywhere. Reading and writing the real
//! Windows clipboard is done by `deskmate-platform`; the app hands each
//! clipboard change to [`ClipboardHandle::capture`].

#![forbid(unsafe_code)]

pub mod capture;
pub mod formats;
pub mod history;
pub mod image;
pub mod ocr;
pub mod secret;
pub mod service;

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use deskmate_core::module::{Module, ModuleContext, ModuleId};

pub use capture::{Kind, PrivacyFlags, Snapshot, SourceApp};
pub use history::{FullItem, ItemSummary, Retention, Stats};
pub use ocr::{Ocr, OcrError, SharedOcr, picture_text};
use service::{Command, Service};
pub use service::{Config, OnChange, ServiceError};

/// Shared access to clipboard history, usable from any thread. Calls made while
/// the Clipboard module is switched off return [`ServiceError::NotRunning`]
/// (or do nothing).
#[derive(Clone)]
pub struct ClipboardHandle {
    inner: Arc<Mutex<Inner>>,
}

impl std::fmt::Debug for ClipboardHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipboardHandle")
            .field("running", &self.is_running())
            .finish()
    }
}

struct Inner {
    service: Option<Service>,
    config: Config,
    paused_until: Option<Instant>,
    on_change: OnChange,
    ocr: Option<SharedOcr>,
}

impl ClipboardHandle {
    /// `on_change` is called (on the worker thread) whenever the history changes.
    pub fn new(config: Config, on_change: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                service: None,
                config,
                paused_until: None,
                on_change: Arc::new(on_change),
                ocr: None,
            })),
        }
    }

    /// Sets the text recogniser for pictures; it's used from the next start
    /// of the feature (call it before the module starts).
    pub fn set_ocr(&self, ocr: SharedOcr) {
        self.lock().ocr = Some(ocr);
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sender(&self) -> Option<Sender<Command>> {
        self.lock().service.as_ref().map(Service::sender)
    }

    fn send(&self, command: Command) {
        if let Some(tx) = self.sender() {
            let _ = tx.send(command);
        }
    }

    fn ask<T>(
        &self,
        make: impl FnOnce(Sender<Result<T, ServiceError>>) -> Command,
    ) -> Result<T, ServiceError> {
        let tx = self.sender().ok_or(ServiceError::NotRunning)?;
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        tx.send(make(reply_tx))
            .map_err(|_| ServiceError::NotRunning)?;
        reply_rx.recv().map_err(|_| ServiceError::NotRunning)?
    }

    pub fn is_running(&self) -> bool {
        self.lock().service.is_some()
    }

    /// Updates the recording rules and retention.
    pub fn configure(&self, config: Config) {
        let mut inner = self.lock();
        if inner.config == config {
            return;
        }
        inner.config = config.clone();
        if let Some(service) = &inner.service {
            let _ = service.sender().send(Command::Configure(config));
        }
    }

    /// Hands over a new clipboard snapshot (from the platform thread).
    pub fn capture(&self, snapshot: Snapshot) {
        if self.paused_for().is_some() {
            tracing::debug!("clipboard change ignored: history is paused");
            return;
        }
        self.send(Command::Capture(Box::new(snapshot)));
    }

    /// Stops recording for `duration`, or resumes with `None`.
    pub fn pause(&self, duration: Option<Duration>) {
        let mut inner = self.lock();
        inner.paused_until = duration.map(|d| Instant::now() + d);
        let on_change = inner.on_change.clone();
        drop(inner);
        tracing::info!(?duration, "clipboard history pause changed");
        on_change();
    }

    /// How much longer recording is paused, if it is.
    pub fn paused_for(&self) -> Option<Duration> {
        let mut inner = self.lock();
        let left = inner
            .paused_until
            .map(|t| t.saturating_duration_since(Instant::now()))
            .filter(|d| !d.is_zero());
        if left.is_none() {
            inner.paused_until = None;
        }
        left
    }

    pub fn list(
        &self,
        query: &str,
        pinned_only: bool,
        limit: usize,
    ) -> Result<Vec<ItemSummary>, ServiceError> {
        let query = query.to_string();
        self.ask(|reply| Command::List {
            query,
            pinned_only,
            limit,
            reply,
        })
    }

    pub fn get(&self, id: i64) -> Result<Option<FullItem>, ServiceError> {
        self.ask(|reply| Command::Get { id, reply })
    }

    /// Moves an item to the top after it was pasted.
    pub fn touch(&self, id: i64) {
        self.send(Command::Touch(id));
    }

    pub fn set_pinned(&self, id: i64, pinned: bool) {
        self.send(Command::SetPinned(id, pinned));
    }

    pub fn delete(&self, id: i64) {
        self.send(Command::Delete(id));
    }

    /// Saves a "looks like a secret" item to history after all.
    pub fn keep(&self, id: i64) {
        self.send(Command::Keep(id));
    }

    pub fn clear(&self, include_pinned: bool) -> Result<usize, ServiceError> {
        self.ask(|reply| Command::Clear {
            include_pinned,
            reply,
        })
    }

    pub fn stats(&self) -> Result<Stats, ServiceError> {
        self.ask(Command::Stats)
    }

    fn start(&self, ctx: &ModuleContext) -> anyhow::Result<()> {
        let opener = ctx
            .database
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("the history database isn't available"))?;
        let history = history::History::new(opener.open()?);
        let mut inner = self.lock();
        let service = Service::spawn(
            history,
            inner.config.clone(),
            inner.on_change.clone(),
            inner.ocr.clone(),
        )?;
        inner.service = Some(service);
        Ok(())
    }

    fn stop(&self) {
        let service = self.lock().service.take();
        // Dropped outside the lock: it waits for the worker to finish.
        drop(service);
    }
}

/// The Clipboard feature as a [`Module`]: starting it opens the history and
/// starts the worker; stopping it closes them and forgets in-memory secrets.
#[derive(Debug)]
pub struct ClipboardModule {
    handle: ClipboardHandle,
}

impl ClipboardModule {
    pub fn new(handle: ClipboardHandle) -> Self {
        Self { handle }
    }
}

impl Module for ClipboardModule {
    fn id(&self) -> ModuleId {
        ModuleId::Clipboard
    }

    fn start(&mut self, ctx: &ModuleContext) -> anyhow::Result<()> {
        self.handle.start(ctx)
    }

    fn stop(&mut self) -> anyhow::Result<()> {
        self.handle.stop();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmate_core::crypto::DbKey;
    use deskmate_core::paths::AppPaths;
    use deskmate_core::storage::DatabaseOpener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn started(dir: &std::path::Path) -> (ClipboardHandle, ClipboardModule, Arc<AtomicUsize>) {
        let changes = Arc::new(AtomicUsize::new(0));
        let c = changes.clone();
        let handle = ClipboardHandle::new(Config::default(), move || {
            c.fetch_add(1, Ordering::SeqCst);
        });
        let mut module = ClipboardModule::new(handle.clone());
        let (tx, _rx) = crossbeam_channel::unbounded();
        let ctx = ModuleContext {
            paths: AppPaths::in_dir(dir),
            events: tx,
            database: Some(DatabaseOpener::new(
                dir.join("test.db"),
                DbKey::from_bytes([3; 32]),
            )),
        };
        module.start(&ctx).unwrap();
        (handle, module, changes)
    }

    fn snap(text: &str, exe: &str) -> Snapshot {
        Snapshot {
            text: Some(text.into()),
            source: SourceApp {
                path: Some(exe.into()),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn records_lists_and_stops() {
        let dir = tempfile::tempdir().unwrap();
        let (handle, mut module, changes) = started(dir.path());
        handle.capture(snap("first", "notepad.exe"));
        handle.capture(snap("second", "notepad.exe"));
        let items = handle.list("", false, 10).unwrap();
        assert_eq!(
            items.iter().map(|i| i.preview.as_str()).collect::<Vec<_>>(),
            ["second", "first"]
        );
        assert!(changes.load(Ordering::SeqCst) >= 2);

        handle.pause(Some(Duration::from_secs(60)));
        handle.capture(snap("while paused", "notepad.exe"));
        assert!(handle.paused_for().is_some());
        handle.pause(None);
        assert_eq!(handle.list("paused", false, 10).unwrap().len(), 0);

        module.stop().unwrap();
        assert!(matches!(
            handle.list("", false, 10),
            Err(ServiceError::NotRunning)
        ));
        // History survives a restart.
        let (handle, _module, _) = started(dir.path());
        assert_eq!(handle.stats().unwrap().items, 2);
    }

    #[test]
    fn reads_text_in_pictures_in_the_background() {
        struct FakeOcr(std::sync::atomic::AtomicUsize);
        impl Ocr for FakeOcr {
            fn recognize(&self, png: &[u8]) -> Result<String, OcrError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                match image::png_size(png) {
                    Some((40, _)) => Ok("Quarterly report\nTotal 4471".into()),
                    Some((41, _)) => Ok(String::new()),
                    _ => Err(OcrError::Failed("unreadable".into())),
                }
            }
        }
        let picture = |width: u32| Snapshot {
            png: Some(
                image::encode_png(&formats::Rgba {
                    width,
                    height: 10,
                    pixels: vec![255; width as usize * 40],
                })
                .unwrap(),
            ),
            ..Default::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let ocr = Arc::new(FakeOcr(Default::default()));
        let handle = ClipboardHandle::new(Config::default(), || {});
        handle.set_ocr(ocr.clone());
        let mut module = ClipboardModule::new(handle.clone());
        let (tx, _rx) = crossbeam_channel::unbounded();
        let ctx = ModuleContext {
            paths: AppPaths::in_dir(dir.path()),
            events: tx,
            database: Some(DatabaseOpener::new(
                dir.path().join("test.db"),
                DbKey::from_bytes([3; 32]),
            )),
        };
        module.start(&ctx).unwrap();
        handle.capture(picture(40));
        handle.capture(picture(41));

        let deadline = Instant::now() + Duration::from_secs(5);
        while handle.list("quarterly", false, 10).unwrap().is_empty() {
            assert!(Instant::now() < deadline, "picture text never arrived");
            std::thread::sleep(Duration::from_millis(10));
        }
        let found = handle.list("4471", false, 10).unwrap();
        let full = handle.get(found[0].id).unwrap().unwrap();
        assert_eq!(
            picture_text(&full.text),
            Some("Quarterly report\nTotal 4471")
        );

        // Each picture is read once, even after a restart.
        while ocr.0.load(Ordering::SeqCst) < 2 {
            std::thread::sleep(Duration::from_millis(10));
        }
        module.stop().unwrap();
        module.start(&ctx).unwrap();
        handle.stats().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(ocr.0.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn secrets_stay_in_memory_until_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (handle, _module, _) = started(dir.path());
        handle.capture(snap("x9#Lq2!vRt8z", "chrome.exe"));
        let items = handle.list("", false, 10).unwrap();
        assert_eq!(items.len(), 1);
        assert!(items[0].secret && items[0].id < 0);
        assert_eq!(handle.stats().unwrap().items, 0, "nothing saved");
        let full = handle.get(items[0].id).unwrap().unwrap();
        assert_eq!(full.text, "x9#Lq2!vRt8z");

        // The browser clears the clipboard: the secret goes.
        handle.capture(Snapshot {
            empty: true,
            source: SourceApp {
                path: Some("CHROME.EXE".into()),
                ..Default::default()
            },
            ..Default::default()
        });
        assert!(handle.list("", false, 10).unwrap().is_empty());

        // Keeping one saves it.
        handle.capture(snap("hY7$kP2@mN9!", "msedge.exe"));
        let id = handle.list("", false, 10).unwrap()[0].id;
        handle.keep(id);
        let items = handle.list("", false, 10).unwrap();
        assert!(!items[0].secret && items[0].id > 0);
        assert_eq!(handle.stats().unwrap().items, 1);
    }

    #[test]
    fn browser_clearing_deletes_its_last_saved_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (handle, _module, _) = started(dir.path());
        handle.capture(snap("kept from notepad", "notepad.exe"));
        handle.capture(snap("a normal sentence from the web", "firefox.exe"));
        let cleared = |exe: &str| Snapshot {
            empty: true,
            source: SourceApp {
                path: Some(exe.into()),
                ..Default::default()
            },
            ..Default::default()
        };
        // Excel-style clearing by a non-browser deletes nothing.
        handle.capture(cleared("notepad.exe"));
        assert_eq!(handle.stats().unwrap().items, 2);
        handle.capture(cleared("firefox.exe"));
        let items = handle.list("", false, 10).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].preview, "kept from notepad");
    }
}
