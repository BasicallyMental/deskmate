//! Startup & Background: see everything that starts with Windows, in plain
//! English, and switch it on, off, or to "start a while after sign-in".
//!
//! This crate is plain Rust and runs anywhere. It reaches Windows through the
//! [`System`] trait, which the app implements with `deskmate-platform`.
//!
//! Safety: a delayed item is switched off in Windows and started by Deskmate.
//! Everything Deskmate is delaying is listed in `delayed-startup.json`, and
//! [`restore_all_in`] switches it all back on. The app calls that before the
//! Startup feature or "Start at login" is switched off, and the uninstaller
//! calls it through `Deskmate.exe --restore-startup`.

#![forbid(unsafe_code)]

pub mod catalog;
pub mod changes;
pub mod items;
pub mod model;
pub mod queue;
pub mod store;
pub mod system;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use crossbeam_channel::{Receiver, Sender};
use deskmate_core::module::{Module, ModuleContext, ModuleId};
use deskmate_core::startup::{FileFacts, RawScan};

pub use catalog::Catalog;
pub use changes::ChangeError;
pub use model::{Category, Group, ItemState, Launch, ReadOnly, Source, StartupItem, Switch};
pub use queue::{QueueReport, QueueStart};
pub use store::Change;
use store::Store;
pub use system::{SysError, System};

/// Something the UI should hear about. Delivered on a worker thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupEvent {
    /// A scan finished; [`StartupHandle::items`] has the new list.
    Scanned,
    /// A change finished (or failed): a sentence for the user.
    Changed { message: String, failed: bool },
    /// The delayed items for this sign-in have all been started.
    QueueFinished(QueueReport),
}

pub type OnEvent = Arc<dyn Fn(StartupEvent) + Send + Sync>;

#[derive(Debug)]
enum Command {
    Scan,
    Set { id: String, state: ItemState },
    Undo { index: usize },
    RestoreAll,
}

#[derive(Default)]
struct View {
    items: Vec<StartupItem>,
    raw: Option<RawScan>,
    facts: HashMap<String, FileFacts>,
    scanning: bool,
}

struct Shared {
    system: Arc<dyn System>,
    catalog: Catalog,
    own_exe: String,
    on_event: OnEvent,
    /// Lock order: `store` before `view`.
    store: Mutex<Option<Store>>,
    view: Mutex<View>,
}

impl Shared {
    fn store(&self) -> MutexGuard<'_, Option<Store>> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn view(&self) -> MutexGuard<'_, View> {
        self.view.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn emit(&self, event: StartupEvent) {
        (self.on_event)(event);
    }

    fn changed(&self, message: String, failed: bool) {
        self.emit(StartupEvent::Changed { message, failed });
    }

    /// Builds the items from the last scan, using cached file facts.
    fn rebuild(&self) {
        let (categories, delayed) = match self.store().as_ref() {
            Some(s) => (s.state.categories.clone(), s.delays()),
            None => return,
        };
        let (raw, mut cache) = {
            let mut view = self.view();
            let Some(raw) = view.raw.clone() else {
                return;
            };
            (raw, std::mem::take(&mut view.facts))
        };
        let system = self.system.clone();
        let mut facts = |path: &str| {
            cache
                .entry(path.to_ascii_lowercase())
                .or_insert_with(|| system.file_facts(path))
                .clone()
        };
        let expand = |s: &str| self.system.expand(s);
        let mut cx = items::Context {
            catalog: &self.catalog,
            facts: &mut facts,
            expand: &expand,
            categories: &categories,
            delayed: &delayed,
            own_exe: &self.own_exe,
        };
        let built = items::build(&raw, &mut cx);
        let mut view = self.view();
        view.items = built;
        view.facts = cache;
    }

    fn scan(&self) {
        self.view().scanning = true;
        let raw = self.system.scan();
        self.view().raw = Some(raw);
        self.rebuild();
        self.reconcile();
        self.view().scanning = false;
        self.emit(StartupEvent::Scanned);
    }

    /// Forgets delayed items that are on again in Windows (switched back on
    /// in Task Manager, say), so they aren't started twice.
    fn reconcile(&self) {
        let mut guard = self.store();
        let Some(store) = guard.as_mut() else {
            return;
        };
        let enabled: Vec<String> = {
            let view = self.view();
            store
                .delayed
                .items
                .iter()
                .filter(|d| {
                    view.items
                        .iter()
                        .any(|i| i.id == d.id && i.state == ItemState::Enabled)
                })
                .map(|d| d.id.clone())
                .collect()
        };
        if enabled.is_empty() {
            return;
        }
        for id in &enabled {
            tracing::info!(item = %id, "delayed item was switched back on outside Deskmate");
            store.remove_delayed(id);
        }
        if let Err(e) = store.save_delayed() {
            tracing::warn!(error = %e, "couldn't save the delayed list");
        }
    }

    fn item(&self, id: &str) -> Option<StartupItem> {
        self.view().items.iter().find(|i| i.id == id).cloned()
    }

    fn set_item_state(&self, id: &str, state: ItemState) {
        if let Some(i) = self.view().items.iter_mut().find(|i| i.id == id) {
            i.state = state;
        }
    }

    fn set(&self, id: &str, target: ItemState) -> Result<String, ChangeError> {
        let item = self.item(id).ok_or(ChangeError::NotFound)?;
        if item.state == target {
            return Ok(String::new());
        }
        let mut guard = self.store();
        let store = guard.as_mut().ok_or(ChangeError::NotRunning)?;
        changes::set_state(self.system.as_ref(), store, &item, target)?;
        store.record(Change {
            id: item.id.clone(),
            name: item.name.clone(),
            before: item.state,
            after: target,
            at: self.system.now(),
        });
        if let Err(e) = store.save_state() {
            tracing::warn!(error = %e, "couldn't save startup history");
        }
        drop(guard);
        self.set_item_state(id, target);
        tracing::info!(item = %item.id, from = ?item.state, to = ?target, "startup item changed");
        Ok(describe(&item.name, target))
    }

    fn undo(&self, index: usize) -> Result<String, ChangeError> {
        let change = self
            .store()
            .as_ref()
            .ok_or(ChangeError::NotRunning)?
            .state
            .history
            .get(index)
            .cloned()
            .ok_or(ChangeError::NotFound)?;
        let item = self.item(&change.id).ok_or(ChangeError::NotFound)?;
        if item.state != change.after {
            return Err(ChangeError::Changed);
        }
        let mut guard = self.store();
        let store = guard.as_mut().ok_or(ChangeError::NotRunning)?;
        changes::set_state(self.system.as_ref(), store, &item, change.before)?;
        if store.state.history.get(index) == Some(&change) {
            store.state.history.remove(index);
        }
        if let Err(e) = store.save_state() {
            tracing::warn!(error = %e, "couldn't save startup history");
        }
        drop(guard);
        self.set_item_state(&item.id, change.before);
        Ok(format!("Undone. {}", describe(&item.name, change.before)))
    }

    fn restore_all(&self) -> Result<usize, ChangeError> {
        let mut guard = self.store();
        let store = guard.as_mut().ok_or(ChangeError::NotRunning)?;
        let ids: Vec<String> = store.delayed.items.iter().map(|d| d.id.clone()).collect();
        let restored = changes::restore_all(self.system.as_ref(), store)?;
        let still: Vec<String> = store.delayed.items.iter().map(|d| d.id.clone()).collect();
        drop(guard);
        for id in ids.iter().filter(|id| !still.contains(id)) {
            self.set_item_state(id, ItemState::Enabled);
        }
        Ok(restored)
    }

    fn handle(&self, command: Command) {
        match command {
            Command::Scan => self.scan(),
            Command::Set { id, state } => match self.set(&id, state) {
                Ok(m) if m.is_empty() => {}
                Ok(m) => self.changed(m, false),
                Err(e) => self.changed(e.to_string(), true),
            },
            Command::Undo { index } => match self.undo(index) {
                Ok(m) => self.changed(m, false),
                Err(e) => self.changed(e.to_string(), true),
            },
            Command::RestoreAll => match self.restore_all() {
                Ok(0) => self.changed("Nothing was being delayed.".into(), false),
                Ok(n) => self.changed(
                    format!(
                        "Switched {n} delayed item{} back on. Windows will start {} at sign-in again.",
                        if n == 1 { "" } else { "s" },
                        if n == 1 { "it" } else { "them" }
                    ),
                    false,
                ),
                Err(e) => self.changed(e.to_string(), true),
            },
        }
    }
}

/// "Spotify won't start with Windows."
pub fn describe(name: &str, state: ItemState) -> String {
    match state {
        ItemState::Enabled => format!("{name} will start with Windows."),
        ItemState::Disabled => format!("{name} won't start with Windows."),
        ItemState::Delayed(s) => format!(
            "Deskmate will start {name} {} after you sign in.",
            model::delay_label(s)
        ),
    }
}

struct Worker {
    commands: Sender<Command>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let (dead, _) = crossbeam_channel::bounded(0);
        self.commands = dead;
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn run_worker(shared: Arc<Shared>, commands: Receiver<Command>, stop: Arc<AtomicBool>) {
    while let Ok(command) = commands.recv() {
        if stop.load(Ordering::Acquire) {
            break;
        }
        shared.handle(command);
    }
}

/// Shared access to the Startup feature, usable from any thread.
#[derive(Clone)]
pub struct StartupHandle {
    shared: Arc<Shared>,
    worker: Arc<Mutex<Option<Worker>>>,
    dir: Arc<Mutex<Option<PathBuf>>>,
}

impl std::fmt::Debug for StartupHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartupHandle")
            .field("running", &self.is_running())
            .finish()
    }
}

impl StartupHandle {
    /// `own_exe` is Deskmate's executable name, which can't be delayed.
    pub fn new(
        system: Arc<dyn System>,
        own_exe: &str,
        on_event: impl Fn(StartupEvent) + Send + Sync + 'static,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                system,
                catalog: Catalog::builtin(),
                own_exe: own_exe.to_ascii_lowercase(),
                on_event: Arc::new(on_event),
                store: Mutex::new(None),
                view: Mutex::new(View::default()),
            }),
            worker: Arc::new(Mutex::new(None)),
            dir: Arc::new(Mutex::new(None)),
        }
    }

    fn worker(&self) -> MutexGuard<'_, Option<Worker>> {
        self.worker.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn send(&self, command: Command) {
        if let Some(w) = self.worker().as_ref() {
            let _ = w.commands.send(command);
        }
    }

    /// Loads what Deskmate remembers from `dir` and starts the worker, and
    /// the delayed-items queue if `queue` says so. Nothing is scanned until
    /// [`refresh`](Self::refresh), so sign-in stays quick.
    pub fn start(&self, dir: &Path, queue: Option<QueueStart>) -> anyhow::Result<()> {
        let mut worker = self.worker();
        if worker.is_some() {
            return Ok(());
        }
        std::fs::create_dir_all(dir)?;
        *self.shared.store() = Some(Store::load(dir));
        *self.dir.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir.to_path_buf());

        let (tx, rx) = crossbeam_channel::unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        let (shared, stop2) = (self.shared.clone(), stop.clone());
        threads.push(
            std::thread::Builder::new()
                .name("deskmate-startup".into())
                .spawn(move || run_worker(shared, rx, stop2))?,
        );
        if let Some(start) = queue {
            let (shared, stop2) = (self.shared.clone(), stop.clone());
            threads.push(
                std::thread::Builder::new()
                    .name("deskmate-startup-queue".into())
                    .spawn(move || {
                        let report =
                            queue::run(shared.system.as_ref(), &shared.store, start, &stop2);
                        if !report.interrupted
                            && (report.started.len() + report.skipped.len() + report.failed.len())
                                > 0
                        {
                            shared.emit(StartupEvent::QueueFinished(report));
                        }
                    })?,
            );
        }
        *worker = Some(Worker {
            commands: tx,
            stop,
            threads,
        });
        Ok(())
    }

    /// Stops the worker. Delayed items stay delayed (they're started at the
    /// next sign-in); see [`restore_all_in`] for switching them back on.
    pub fn stop(&self) {
        let worker = self.worker().take();
        drop(worker);
        *self.shared.store() = None;
        *self.shared.view() = View::default();
    }

    pub fn is_running(&self) -> bool {
        self.worker().is_some()
    }

    /// Scans again, in the background; [`StartupEvent::Scanned`] follows.
    pub fn refresh(&self) {
        if self.is_running() {
            self.shared.view().scanning = true;
            self.send(Command::Scan);
        }
    }

    pub fn is_scanning(&self) -> bool {
        self.shared.view().scanning
    }

    /// Whether a scan has finished since starting.
    pub fn has_scanned(&self) -> bool {
        self.shared.view().raw.is_some()
    }

    pub fn items(&self) -> Vec<StartupItem> {
        self.shared.view().items.clone()
    }

    /// Changes an item, in the background (it may show a UAC prompt);
    /// [`StartupEvent::Changed`] follows.
    pub fn set_state(&self, id: &str, state: ItemState) {
        self.send(Command::Set {
            id: id.to_string(),
            state,
        });
    }

    /// Recent changes, newest first.
    pub fn history(&self) -> Vec<Change> {
        self.shared
            .store()
            .as_ref()
            .map(|s| s.state.history.clone())
            .unwrap_or_default()
    }

    /// Undoes change `index` of [`history`](Self::history), in the background.
    pub fn undo(&self, index: usize) {
        self.send(Command::Undo { index });
    }

    /// How many items Deskmate is delaying.
    pub fn delayed_count(&self) -> usize {
        self.shared
            .store()
            .as_ref()
            .map_or(0, |s| s.delayed.items.len())
    }

    /// Switches every delayed item back on, in the background.
    pub fn restore_all(&self) {
        self.send(Command::RestoreAll);
    }

    /// Switches every delayed item back on now, on this thread (it may show a
    /// UAC prompt). Works whether or not the feature is running.
    pub fn restore_all_now(&self) -> Result<usize, ChangeError> {
        if self.is_running() {
            return self.shared.restore_all();
        }
        let dir = self.dir.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match dir {
            Some(dir) => restore_all_in(self.shared.system.as_ref(), &dir),
            None => Ok(0),
        }
    }

    /// Sets the category the user wants for an item (`None`: the default).
    pub fn set_category(&self, id: &str, category: Option<Category>) -> Result<(), ChangeError> {
        {
            let mut guard = self.shared.store();
            let store = guard.as_mut().ok_or(ChangeError::NotRunning)?;
            match category {
                Some(c) => store.state.categories.insert(id.to_string(), c),
                None => store.state.categories.remove(id),
            };
            store
                .save_state()
                .map_err(|e| ChangeError::Io(e.to_string()))?;
        }
        self.shared.rebuild();
        Ok(())
    }

    pub fn catalog_size(&self) -> usize {
        self.shared.catalog.len()
    }
}

/// Switches every item listed in `dir`'s delayed list back on in Windows.
/// For `Deskmate.exe --restore-startup` and for when the feature is off.
pub fn restore_all_in(system: &dyn System, dir: &Path) -> Result<usize, ChangeError> {
    let mut store = Store::load(dir);
    changes::restore_all(system, &mut store)
}

/// Whether `dir`'s delayed list has anything in it.
pub fn has_delayed_in(dir: &Path) -> bool {
    !Store::load(dir).delayed.items.is_empty()
}

/// The Startup feature as a [`Module`].
#[derive(Debug)]
pub struct StartupModule {
    handle: StartupHandle,
    queue: Option<QueueStart>,
}

impl StartupModule {
    /// `queue`: how to run the delayed items the first time the module
    /// starts (later starts, from switching the feature back on, don't).
    pub fn new(handle: StartupHandle, queue: Option<QueueStart>) -> Self {
        Self { handle, queue }
    }
}

impl Module for StartupModule {
    fn id(&self) -> ModuleId {
        ModuleId::Startup
    }

    fn start(&mut self, ctx: &ModuleContext) -> anyhow::Result<()> {
        self.handle
            .start(&ctx.paths.startup_dir(), self.queue.take())
    }

    fn stop(&mut self) -> anyhow::Result<()> {
        self.handle.stop();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::tests::FakeSystem;
    use crate::items::tests::sample_scan;
    use std::time::Duration;

    fn started(dir: &Path) -> (Arc<FakeSystem>, StartupHandle, Receiver<StartupEvent>) {
        let sys = Arc::new(FakeSystem::default());
        *sys.scan.lock().unwrap() = sample_scan();
        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = StartupHandle::new(sys.clone(), "Deskmate.exe", move |e| {
            let _ = tx.send(e);
        });
        handle.start(dir, None).unwrap();
        (sys, handle, rx)
    }

    fn next(rx: &Receiver<StartupEvent>) -> StartupEvent {
        rx.recv_timeout(Duration::from_secs(5)).expect("event")
    }

    #[test]
    fn scan_change_undo_and_restore() {
        let dir = tempfile::tempdir().unwrap();
        let (sys, handle, rx) = started(dir.path());
        assert!(handle.items().is_empty(), "nothing scanned at start");
        handle.refresh();
        assert_eq!(next(&rx), StartupEvent::Scanned);
        let discord = "reg:user:64:run:Discord";
        assert_eq!(
            handle
                .items()
                .iter()
                .find(|i| i.id == discord)
                .unwrap()
                .state,
            ItemState::Enabled
        );

        handle.set_state(discord, ItemState::Delayed(60));
        assert_eq!(
            next(&rx),
            StartupEvent::Changed {
                message: "Deskmate will start Discord 1 min after you sign in.".into(),
                failed: false
            }
        );
        assert_eq!(handle.delayed_count(), 1);
        assert_eq!(handle.history()[0].after, ItemState::Delayed(60));

        // A rescan sees it off in Windows and keeps it delayed.
        handle.refresh();
        assert_eq!(next(&rx), StartupEvent::Scanned);
        assert_eq!(
            handle
                .items()
                .iter()
                .find(|i| i.id == discord)
                .unwrap()
                .state,
            ItemState::Delayed(60)
        );

        handle.undo(0);
        let StartupEvent::Changed { message, failed } = next(&rx) else {
            panic!()
        };
        assert!(!failed && message.starts_with("Undone."), "{message}");
        assert_eq!(handle.delayed_count(), 0);
        assert!(handle.history().is_empty());

        // Read-only items explain themselves.
        handle.set_state("reg:user:64:runonce:Once", ItemState::Disabled);
        let StartupEvent::Changed { failed, .. } = next(&rx) else {
            panic!()
        };
        assert!(failed);

        // Category overrides survive a rescan.
        handle
            .set_category(discord, Some(Category::Background))
            .unwrap();
        handle.refresh();
        next(&rx);
        let d = handle
            .items()
            .into_iter()
            .find(|i| i.id == discord)
            .unwrap();
        assert_eq!(
            (d.category, d.category_overridden),
            (Category::Background, true)
        );

        // Restore all, even after the feature is switched off.
        handle.set_state(discord, ItemState::Delayed(30));
        next(&rx);
        handle.stop();
        assert!(has_delayed_in(dir.path()));
        assert_eq!(handle.restore_all_now(), Ok(1));
        assert!(!has_delayed_in(dir.path()));
        assert!(sys.log().last().unwrap().contains("Discord true"));
    }

    #[test]
    fn switched_back_on_elsewhere_is_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let (sys, handle, rx) = started(dir.path());
        handle.refresh();
        next(&rx);
        handle.set_state("reg:user:64:run:Discord", ItemState::Delayed(30));
        next(&rx);
        // Task Manager switches it back on.
        for e in &mut sys.scan.lock().unwrap().registry {
            if e.name == "Discord" {
                e.approved = Some(deskmate_core::startup::approved_value(true, 0).to_vec());
            }
        }
        handle.refresh();
        next(&rx);
        assert_eq!(handle.delayed_count(), 0);
    }

    #[test]
    fn queue_runs_at_start() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut store = Store::load(dir.path());
            store.put_delayed(crate::store::tests::delayed("x", 0));
            store.save_delayed().unwrap();
        }
        let sys = Arc::new(FakeSystem::default());
        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = StartupHandle::new(sys.clone(), "deskmate.exe", move |e| {
            let _ = tx.send(e);
        });
        handle.start(dir.path(), Some(QueueStart::SignIn)).unwrap();
        let StartupEvent::QueueFinished(report) = next(&rx) else {
            panic!()
        };
        assert_eq!(report.started, vec!["x"]);
        handle.stop();
    }
}
