//! Clipboard history: listener, encrypted history store, search, OCR and paste engine.
//!
//! Skeleton only: the real implementation arrives in M1 (see the project plan).

#![forbid(unsafe_code)]

use deskmate_core::module::{Module, ModuleContext, ModuleId};

#[derive(Debug, Default)]
pub struct ClipboardModule {
    running: bool,
}

impl ClipboardModule {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Module for ClipboardModule {
    fn id(&self) -> ModuleId {
        ModuleId::Clipboard
    }

    fn start(&mut self, _ctx: &ModuleContext) -> anyhow::Result<()> {
        self.running = true;
        tracing::debug!("deskmate-clipboard: nothing to do yet (M1)");
        Ok(())
    }

    fn stop(&mut self) -> anyhow::Result<()> {
        self.running = false;
        Ok(())
    }
}
