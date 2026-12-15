//! Installer hooks. Deskmate is installed per user by Velopack, which runs
//! `Deskmate.exe` with special arguments at a few moments (after install,
//! before uninstall, …). Those runs must finish quickly and then exit.
//!
//! Uninstalling has to undo what Deskmate changed outside its own folder:
//! - startup items it delayed are switched back on in Windows (an item in
//!   HKLM may show one UAC prompt);
//! - Win+V goes back to Windows if Deskmate had taken it over;
//! - the "start at sign-in" entry is removed.
//!
//! The data folder (`%LOCALAPPDATA%\Deskmate`: settings, encrypted clipboard
//! history, layouts) is left alone, so reinstalling keeps everything. Velopack
//! installs into `%LOCALAPPDATA%\BasicallyMental.Deskmate`, a different
//! folder, so removing the program never touches the data.

use deskmate_core::paths::AppPaths;
use deskmate_platform::autostart::{self, AutostartState};
use deskmate_platform::win_v;

/// Runs Velopack's startup handling. For an installer hook this does the
/// work and exits the process; otherwise it returns at once (and, if an
/// update was downloaded earlier, may first restart into the new version).
pub(crate) fn handle_installer_hooks() {
    velopack::VelopackApp::build()
        .on_before_uninstall_fast_callback(|_version| before_uninstall())
        .run();
}

fn before_uninstall() {
    let Ok(paths) = AppPaths::for_current_user() else {
        return;
    };
    let _ = paths.ensure();
    let _log = deskmate_core::logging::init(&paths.logs_dir());
    tracing::info!("uninstalling: undoing Deskmate's changes to Windows");

    if let Err(e) = crate::app::restore_startup(&paths) {
        tracing::error!("uninstall: couldn't restore delayed startup items: {e:#}");
    }

    match win_v::restore() {
        Ok(true) => {
            // Explorer only rereads the setting when it starts.
            if let Err(e) = win_v::restart_explorer() {
                tracing::warn!("uninstall: Win+V is Windows' again after the next sign-in ({e})");
            }
        }
        Ok(false) => {}
        Err(e) => tracing::error!("uninstall: couldn't give Win+V back to Windows: {e:#}"),
    }

    if let Ok(exe) = std::env::current_exe() {
        // Only remove the entry if it's ours: a development copy elsewhere
        // keeps its own.
        if matches!(
            autostart::state(&exe),
            AutostartState::On | AutostartState::DisabledByWindows
        ) && let Err(e) = autostart::disable()
        {
            tracing::error!("uninstall: couldn't remove the sign-in entry: {e:#}");
        }
    }
    tracing::info!("uninstall hook finished");
}
