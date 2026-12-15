//! Window layouts: save where windows are under a name and put them back with
//! a hotkey, and put windows back automatically when monitors return.
//!
//! This crate is plain Rust and runs anywhere. It reaches Windows through the
//! [`Desktop`] trait, which the app implements with `deskmate-platform`.

#![forbid(unsafe_code)]

pub mod geometry;
pub mod matching;
pub mod model;
pub mod preview;
pub mod restore;
pub mod service;
pub mod store;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use crossbeam_channel::Sender;
use deskmate_core::fsutil::unix_seconds;
use deskmate_core::hotkey::Hotkey;
use deskmate_core::module::{Module, ModuleContext, ModuleId};

pub use model::{Layout, Monitor, TitleMatch};
pub use restore::{Desktop, RestoreReport};
use service::Command;
pub use store::NameError;
use store::Store;

/// Something the UI should hear about. Delivered on the worker thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutsEvent {
    /// A restore finished (one the user asked for, or an automatic one that
    /// moved something).
    Restored(RestoreReport),
}

pub type OnEvent = Arc<dyn Fn(LayoutsEvent) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LayoutError {
    #[error("Layouts is switched off.")]
    NotRunning,
    #[error(transparent)]
    Name(#[from] NameError),
    #[error("No windows are open to save.")]
    NoWindows,
    #[error("Couldn't save layouts: {0}")]
    Io(String),
}

/// State shared by the handle and the worker thread.
pub(crate) struct Shared {
    desktop: Arc<dyn Desktop>,
    on_event: OnEvent,
    state: Mutex<State>,
}

struct State {
    store: Option<Store>,
    auto_restore: bool,
    last_report: Option<RestoreReport>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn with_store<R>(&self, f: impl FnOnce(&mut Store) -> R) -> Option<R> {
        self.lock().store.as_mut().map(f)
    }

    pub(crate) fn auto_restore(&self) -> bool {
        self.lock().auto_restore
    }

    pub(crate) fn report(&self, report: RestoreReport) {
        self.lock().last_report = Some(report.clone());
        (self.on_event)(LayoutsEvent::Restored(report));
    }
}

struct Worker {
    commands: Sender<Command>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Dropping the sender wakes the worker if it's waiting for a command.
        let (dead, _) = crossbeam_channel::bounded(0);
        self.commands = dead;
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Shared access to Layouts, usable from any thread. While the module is
/// switched off, reads return nothing and changes return
/// [`LayoutError::NotRunning`].
#[derive(Clone)]
pub struct LayoutsHandle {
    shared: Arc<Shared>,
    worker: Arc<Mutex<Option<Worker>>>,
}

impl std::fmt::Debug for LayoutsHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayoutsHandle")
            .field("running", &self.is_running())
            .finish()
    }
}

impl LayoutsHandle {
    pub fn new(
        desktop: Arc<dyn Desktop>,
        auto_restore: bool,
        on_event: impl Fn(LayoutsEvent) + Send + Sync + 'static,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                desktop,
                on_event: Arc::new(on_event),
                state: Mutex::new(State {
                    store: None,
                    auto_restore,
                    last_report: None,
                }),
            }),
            worker: Arc::new(Mutex::new(None)),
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

    /// Loads the saved layouts from `dir` and starts the worker.
    pub fn start(&self, dir: &Path) -> anyhow::Result<()> {
        let mut worker = self.worker();
        if worker.is_some() {
            return Ok(());
        }
        std::fs::create_dir_all(dir)?;
        self.shared.lock().store = Some(Store::load(dir));
        let (tx, rx) = crossbeam_channel::unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let shared = self.shared.clone();
        let stop2 = stop.clone();
        let join = std::thread::Builder::new()
            .name("deskmate-layouts".into())
            .spawn(move || service::run(shared, rx, stop2))?;
        *worker = Some(Worker {
            commands: tx,
            stop,
            join: Some(join),
        });
        Ok(())
    }

    /// Stops the worker (waiting for a restore in progress to finish its
    /// current step) and forgets the loaded layouts.
    pub fn stop(&self) {
        let worker = self.worker().take();
        drop(worker);
        self.shared.lock().store = None;
    }

    pub fn is_running(&self) -> bool {
        self.worker().is_some()
    }

    /// Runs `f` on the store, then saves the layouts file.
    fn change<R>(
        &self,
        f: impl FnOnce(&mut Store) -> Result<R, LayoutError>,
    ) -> Result<R, LayoutError> {
        let mut state = self.shared.lock();
        let store = state.store.as_mut().ok_or(LayoutError::NotRunning)?;
        let result = f(store)?;
        store
            .save_layouts()
            .map_err(|e| LayoutError::Io(e.to_string()))?;
        Ok(result)
    }

    fn change_layout(&self, name: &str, f: impl FnOnce(&mut Layout)) -> Result<(), LayoutError> {
        self.change(|s| {
            let layout = s
                .layout_mut(name)
                .ok_or_else(|| NameError::NotFound(name.into()))?;
            f(layout);
            Ok(())
        })
    }

    /// The saved layouts, in the order they were made.
    pub fn layouts(&self) -> Vec<Layout> {
        self.shared
            .with_store(|s| s.layouts.clone())
            .unwrap_or_default()
    }

    /// Saves where every window is now as `name`, replacing a layout of that
    /// name (but keeping its hotkey and options). Returns the layout and
    /// whether it replaced one.
    pub fn save(&self, name: &str) -> Result<(Layout, bool), LayoutError> {
        let name = store::clean_name(name)?;
        if !self.is_running() {
            return Err(LayoutError::NotRunning);
        }
        let (monitors, windows) = restore::capture(self.shared.desktop.as_ref(), false);
        if windows.is_empty() {
            return Err(LayoutError::NoWindows);
        }
        self.change(|s| {
            let name = s.layout(&name).map_or(name, |l| l.name.clone());
            let replaced = s.put_layout(Layout {
                name: name.clone(),
                hotkey: None,
                launch_missing: false,
                saved_at: unix_seconds(),
                monitors,
                windows,
            });
            let layout = s.layout(&name).cloned().expect("just saved");
            tracing::info!(layout = %name, windows = layout.windows.len(), replaced, "layout saved");
            Ok((layout, replaced))
        })
    }

    pub fn delete(&self, name: &str) -> Result<(), LayoutError> {
        self.change(|s| {
            s.remove_layout(name)
                .map(|_| ())
                .ok_or_else(|| NameError::NotFound(name.into()).into())
        })
    }

    /// Renames a layout; returns the tidied new name.
    pub fn rename(&self, old: &str, new: &str) -> Result<String, LayoutError> {
        self.change(|s| Ok(s.rename_layout(old, new)?))
    }

    pub fn set_hotkey(&self, name: &str, hotkey: Option<Hotkey>) -> Result<(), LayoutError> {
        self.change_layout(name, |l| l.hotkey = hotkey)
    }

    pub fn set_launch_missing(&self, name: &str, on: bool) -> Result<(), LayoutError> {
        self.change_layout(name, |l| l.launch_missing = on)
    }

    /// Changes which titles window `index` of a layout matches.
    pub fn set_title_match(
        &self,
        name: &str,
        index: usize,
        rule: TitleMatch,
    ) -> Result<(), LayoutError> {
        self.change_layout(name, |l| {
            if let Some(w) = l.windows.get_mut(index) {
                w.title_match = rule;
            }
        })
    }

    /// Leaves window `index` out of a layout.
    pub fn remove_window(&self, name: &str, index: usize) -> Result<(), LayoutError> {
        self.change_layout(name, |l| {
            if index < l.windows.len() {
                l.windows.remove(index);
            }
        })
    }

    /// Puts the windows of layout `name` back, on the worker thread. The
    /// result arrives as [`LayoutsEvent::Restored`].
    pub fn restore(&self, name: &str) {
        self.send(Command::Restore(name.to_string()));
    }

    /// Tells Layouts that the monitors changed (`WM_DISPLAYCHANGE`).
    pub fn display_changed(&self) {
        self.send(Command::DisplayChanged);
    }

    pub fn set_auto_restore(&self, on: bool) {
        self.shared.lock().auto_restore = on;
    }

    /// The monitors connected now.
    pub fn monitors(&self) -> Vec<Monitor> {
        self.shared.desktop.monitors()
    }

    /// The last restore's result, if any this session.
    pub fn last_report(&self) -> Option<RestoreReport> {
        self.shared.lock().last_report.clone()
    }
}

/// The Layouts feature as a [`Module`]: starting it loads the layouts and
/// starts the worker; stopping it stops both.
#[derive(Debug)]
pub struct LayoutsModule {
    handle: LayoutsHandle,
}

impl LayoutsModule {
    pub fn new(handle: LayoutsHandle) -> Self {
        Self { handle }
    }
}

impl Module for LayoutsModule {
    fn id(&self) -> ModuleId {
        ModuleId::Layouts
    }

    fn start(&mut self, ctx: &ModuleContext) -> anyhow::Result<()> {
        self.handle.start(&ctx.paths.layouts_dir())
    }

    fn stop(&mut self) -> anyhow::Result<()> {
        self.handle.stop();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Rect;
    use crate::restore::tests::{FakeDesktop, LEFT, RIGHT, monitor, window};
    use deskmate_core::paths::AppPaths;
    use std::time::Duration;

    fn context(dir: &Path) -> ModuleContext {
        let (tx, _rx) = crossbeam_channel::unbounded();
        ModuleContext {
            paths: AppPaths::in_dir(dir),
            events: tx,
            database: None,
        }
    }

    #[test]
    fn save_restore_and_persist() {
        let dir = tempfile::tempdir().unwrap();
        let desktop = Arc::new(FakeDesktop::default());
        *desktop.monitors.lock().unwrap() =
            vec![monitor("L", LEFT, true), monitor("R", RIGHT, false)];
        *desktop.windows.lock().unwrap() =
            vec![window(1, "Code.exe", Rect::new(1920, 0, 3840, 1080), "R")];
        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = LayoutsHandle::new(desktop.clone(), true, move |e| {
            let _ = tx.send(e);
        });
        let mut module = LayoutsModule::new(handle.clone());

        assert_eq!(handle.save("x"), Err(LayoutError::NotRunning));
        module.start(&context(dir.path())).unwrap();
        assert_eq!(handle.save("  "), Err(LayoutError::Name(NameError::Empty)));
        let (layout, replaced) = handle.save(" Coding ").unwrap();
        assert_eq!((layout.name.as_str(), replaced), ("Coding", false));
        handle
            .set_hotkey("coding", Some("Ctrl+Alt+1".parse().unwrap()))
            .unwrap();
        handle
            .set_title_match("Coding", 0, TitleMatch::Contains("deskmate".into()))
            .unwrap();

        // The window wanders off; restoring brings it back.
        desktop.windows.lock().unwrap()[0].placement.rect = Rect::new(0, 0, 900, 900);
        desktop.windows.lock().unwrap()[0].title = "deskmate - Code".into();
        handle.restore("Coding");
        let LayoutsEvent::Restored(report) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(report.layout.as_deref(), Some("Coding"));
        assert_eq!(report.moved, 1);
        assert_eq!(handle.last_report(), Some(report));

        // Saved to disk: a restart finds the layout with its hotkey and rule.
        module.stop().unwrap();
        assert!(handle.layouts().is_empty());
        module.start(&context(dir.path())).unwrap();
        let layouts = handle.layouts();
        assert_eq!(layouts.len(), 1);
        assert_eq!(layouts[0].hotkey, Some("Ctrl+Alt+1".parse().unwrap()));
        assert_eq!(
            layouts[0].windows[0].title_match,
            TitleMatch::Contains("deskmate".into())
        );
        assert_eq!(handle.rename("Coding", "Work").unwrap(), "Work");
        handle.delete("Work").unwrap();
        assert!(handle.layouts().is_empty());
        module.stop().unwrap();
    }
}
