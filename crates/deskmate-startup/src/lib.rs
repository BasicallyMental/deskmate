//! Startup & Background: startup-source scanners, enable/disable/delay and usage tracking.
//!
//! Skeleton only: the real implementation arrives in M3 (see the project plan).

#![forbid(unsafe_code)]

use deskmate_core::module::{Module, ModuleContext, ModuleId};

#[derive(Debug, Default)]
pub struct StartupModule {
    running: bool,
}

impl StartupModule {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Module for StartupModule {
    fn id(&self) -> ModuleId {
        ModuleId::Startup
    }

    fn start(&mut self, _ctx: &ModuleContext) -> anyhow::Result<()> {
        self.running = true;
        tracing::debug!("deskmate-startup: nothing to do yet (M3)");
        Ok(())
    }

    fn stop(&mut self) -> anyhow::Result<()> {
        self.running = false;
        Ok(())
    }
}
