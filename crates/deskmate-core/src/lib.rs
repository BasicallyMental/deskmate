//! Shared foundation for Deskmate: paths, settings, hotkeys, encrypted storage,
//! logging, the event bus and the [`Module`](module::Module) trait.
//!
//! This crate is platform-independent so its tests run anywhere. Everything that
//! touches Windows APIs lives in `deskmate-platform`.

#![forbid(unsafe_code)]

pub mod crash;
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

/// The oldest Windows build Deskmate supports: Windows 10 22H2. (Windows 11
/// builds start at 22000.)
pub const MIN_WINDOWS_BUILD: u32 = 19045;

/// Whether this Windows build is supported. An unknown build is given the
/// benefit of the doubt.
pub fn windows_supported(build: Option<u32>) -> bool {
    build.is_none_or(|b| b >= MIN_WINDOWS_BUILD)
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_builds() {
        use super::windows_supported;
        assert!(!windows_supported(Some(19044)), "Windows 10 21H2");
        assert!(windows_supported(Some(19045)), "Windows 10 22H2");
        assert!(windows_supported(Some(26100)), "Windows 11 24H2");
        assert!(windows_supported(None));
    }
}
