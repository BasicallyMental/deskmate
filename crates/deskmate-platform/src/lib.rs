//! Safe wrappers over the Windows APIs Deskmate uses.
//!
//! This is the only Deskmate crate allowed to contain `unsafe` code. Every
//! `unsafe` block carries a `SAFETY:` comment, and the rest of the workspace only
//! sees safe functions. On other platforms the crate is empty.

#![cfg(windows)]
#![deny(clippy::undocumented_unsafe_blocks)]

pub mod autostart;
pub mod clipboard;
pub mod desktop;
pub mod dpapi;
pub mod platform_thread;
pub mod process;
pub mod shell;
pub mod single_instance;
pub mod theme;
pub mod win_v;
pub mod window;
