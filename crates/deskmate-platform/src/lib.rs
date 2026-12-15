//! Safe wrappers over the Windows APIs Deskmate uses.
//!
//! This is the only Deskmate crate allowed to contain `unsafe` code. Every
//! `unsafe` block carries a `SAFETY:` comment, and the rest of the workspace only
//! sees safe functions. On other platforms the crate is empty.

#![cfg(windows)]
#![deny(clippy::undocumented_unsafe_blocks)]

pub mod autostart;
pub mod clipboard;
pub mod crash;
pub mod desktop;
pub mod dpapi;
pub mod elevation;
pub mod file_facts;
pub mod ocr;
pub mod platform_thread;
pub mod process;
pub mod services;
pub mod shell;
pub mod single_instance;
pub mod startup;
pub mod tasks;
pub mod theme;
pub mod win_v;
pub mod window;
