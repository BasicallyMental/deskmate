//! Shared foundation for Deskmate: paths, settings, hotkeys, encrypted storage,
//! logging, the event bus and the [`Module`](module::Module) trait.
//!
//! This crate is platform-independent so its tests run anywhere. Everything that
//! touches Windows APIs lives in `deskmate-platform`.

#![forbid(unsafe_code)]

pub mod crypto;
pub mod events;
pub mod fsutil;
pub mod hotkey;
pub mod logging;
pub mod module;
pub mod paths;
pub mod settings;
pub mod startup;
pub mod storage;

/// Deskmate's version, from Cargo.toml.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
