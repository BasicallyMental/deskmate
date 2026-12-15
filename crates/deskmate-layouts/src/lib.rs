//! Window layouts: capture, restore and auto-restore when monitors change.
//!
//! Skeleton only: the real implementation arrives in M2 (see the project plan).

#![forbid(unsafe_code)]

use deskmate_core::module::{Module, ModuleContext, ModuleId};

#[derive(Debug, Default)]
pub struct LayoutsModule {
    running: bool,
}

impl LayoutsModule {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Module for LayoutsModule {
    fn id(&self) -> ModuleId {
        ModuleId::Layouts
    }

    fn start(&mut self, _ctx: &ModuleContext) -> anyhow::Result<()> {
        self.running = true;
        tracing::debug!("deskmate-layouts: nothing to do yet (M2)");
        Ok(())
    }

    fn stop(&mut self) -> anyhow::Result<()> {
        self.running = false;
        Ok(())
    }
}
