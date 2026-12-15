//! The module system: each feature (Clipboard, Layouts, Startup) is a module the
//! user can switch off.

use std::fmt;

use crossbeam_channel::Sender;

use crate::events::AppEvent;
use crate::paths::AppPaths;
use crate::storage::DatabaseOpener;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ModuleId {
    Clipboard,
    Layouts,
    Startup,
}

impl ModuleId {
    pub const ALL: [ModuleId; 3] = [ModuleId::Clipboard, ModuleId::Layouts, ModuleId::Startup];

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Clipboard => "Clipboard",
            Self::Layouts => "Layouts",
            Self::Startup => "Startup & Background",
        }
    }

    /// Stable identifier used in settings and logs.
    pub fn key(self) -> &'static str {
        match self {
            Self::Clipboard => "clipboard",
            Self::Layouts => "layouts",
            Self::Startup => "startup",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.key() == key)
    }
}

impl fmt::Display for ModuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

/// What a module gets when it starts.
#[derive(Debug, Clone)]
pub struct ModuleContext {
    pub paths: AppPaths,
    /// Send events to the app (e.g. "show a notification").
    pub events: Sender<AppEvent>,
    /// The encrypted database, if it could be opened at startup.
    pub database: Option<DatabaseOpener>,
}

/// A feature of Deskmate that can be switched on and off at runtime.
///
/// `stop` must release anything the module is holding. It's also called when
/// Deskmate quits, so it must not undo the user's choices: the app restores
/// delayed startup items itself before switching the Startup module off.
pub trait Module: Send {
    fn id(&self) -> ModuleId;
    fn start(&mut self, ctx: &ModuleContext) -> anyhow::Result<()>;
    fn stop(&mut self) -> anyhow::Result<()>;
}

/// Owns the modules and starts or stops them to match the settings.
pub struct ModuleHost {
    ctx: ModuleContext,
    modules: Vec<(Box<dyn Module>, bool)>,
}

impl fmt::Debug for ModuleHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModuleHost")
            .field("running", &self.running().collect::<Vec<_>>())
            .finish()
    }
}

impl ModuleHost {
    pub fn new(ctx: ModuleContext, modules: Vec<Box<dyn Module>>) -> Self {
        Self {
            ctx,
            modules: modules.into_iter().map(|m| (m, false)).collect(),
        }
    }

    /// Starts or stops one module. Errors are returned, and the module is left stopped.
    pub fn set_enabled(&mut self, id: ModuleId, enabled: bool) -> anyhow::Result<()> {
        let Some((module, running)) = self.modules.iter_mut().find(|(m, _)| m.id() == id) else {
            anyhow::bail!("no module {id}");
        };
        match (enabled, *running) {
            (true, false) => {
                module.start(&self.ctx)?;
                *running = true;
                tracing::info!(module = id.key(), "module started");
            }
            (false, true) => {
                *running = false;
                module.stop()?;
                tracing::info!(module = id.key(), "module stopped");
            }
            _ => {}
        }
        Ok(())
    }

    /// Applies `enabled(id)` to every module, logging (not failing on) individual errors.
    pub fn sync(&mut self, enabled: impl Fn(ModuleId) -> bool) -> Vec<(ModuleId, anyhow::Error)> {
        let ids: Vec<ModuleId> = self.modules.iter().map(|(m, _)| m.id()).collect();
        let mut errors = Vec::new();
        for id in ids {
            if let Err(e) = self.set_enabled(id, enabled(id)) {
                tracing::error!(module = id.key(), error = %e, "module failed to change state");
                errors.push((id, e));
            }
        }
        errors
    }

    pub fn running(&self) -> impl Iterator<Item = ModuleId> + '_ {
        self.modules.iter().filter(|(_, r)| *r).map(|(m, _)| m.id())
    }

    /// Stops every module (on quit).
    pub fn stop_all(&mut self) {
        self.sync(|_| false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Fake(ModuleId, Arc<Mutex<Vec<String>>>, bool);
    impl Module for Fake {
        fn id(&self) -> ModuleId {
            self.0
        }
        fn start(&mut self, _: &ModuleContext) -> anyhow::Result<()> {
            if self.2 {
                anyhow::bail!("boom");
            }
            self.1
                .lock()
                .unwrap()
                .push(format!("start {}", self.0.key()));
            Ok(())
        }
        fn stop(&mut self) -> anyhow::Result<()> {
            self.1
                .lock()
                .unwrap()
                .push(format!("stop {}", self.0.key()));
            Ok(())
        }
    }

    #[test]
    fn host_starts_and_stops_to_match_settings() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let (tx, _rx) = crossbeam_channel::unbounded();
        let ctx = ModuleContext {
            paths: AppPaths::in_dir("/tmp/x"),
            events: tx,
            database: None,
        };
        let mut host = ModuleHost::new(
            ctx,
            vec![
                Box::new(Fake(ModuleId::Clipboard, log.clone(), false)),
                Box::new(Fake(ModuleId::Layouts, log.clone(), false)),
                Box::new(Fake(ModuleId::Startup, log.clone(), true)),
            ],
        );
        let errors = host.sync(|id| id != ModuleId::Layouts);
        assert_eq!(errors.len(), 1, "startup fails to start");
        assert_eq!(
            host.running().collect::<Vec<_>>(),
            vec![ModuleId::Clipboard]
        );
        host.set_enabled(ModuleId::Clipboard, true).unwrap(); // no-op
        host.stop_all();
        assert_eq!(
            *log.lock().unwrap(),
            vec!["start clipboard", "stop clipboard"]
        );
    }

    #[test]
    fn module_keys_round_trip() {
        for id in ModuleId::ALL {
            assert_eq!(ModuleId::from_key(id.key()), Some(id));
        }
    }
}
