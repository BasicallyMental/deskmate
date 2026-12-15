//! Deskmate: one Windows tray app for clipboard history, window layouts and
//! startup management. See the README for the overview.

// Release builds are GUI apps (no console window). Debug builds keep the console
// so log output is visible while developing.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
// Hand-written code here has no `unsafe`; only Slint's generated UI code (see
// `app::ui`) is allowed it. Windows API calls belong in `deskmate-platform`.
#![deny(unsafe_code)]

#[cfg(windows)]
mod app;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    app::run()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("Deskmate only runs on Windows.");
    std::process::ExitCode::FAILURE
}
