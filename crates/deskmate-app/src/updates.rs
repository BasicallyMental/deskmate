//! Checking for, downloading and installing updates from GitHub releases
//! (through Velopack).
//!
//! With "Check for updates automatically" on, Deskmate checks two minutes
//! after starting and then once a day. A new version downloads in the
//! background (as a small delta where possible) and is installed the next time
//! Deskmate starts, or straight away with "Restart now". With the setting off,
//! Deskmate only connects when the user presses "Check now".
//!
//! A copy that wasn't installed by the installer (a development build, or one
//! run from a zip) can't update itself, and says so.

use std::time::{Duration, Instant};

use velopack::sources::GithubSource;
use velopack::{UpdateCheck, UpdateManager};

use crate::app::{App, REPOSITORY_URL, with_app};

const FIRST_CHECK_AFTER: Duration = Duration::from_secs(120);
const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Where updating has got to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum UpdateState {
    #[default]
    NotChecked,
    Checking,
    UpToDate,
    Downloading(String),
    /// Downloaded; installs at the next start.
    Ready(String),
    /// Not an installed copy, so it can't update itself.
    NotInstalled,
    Failed(String),
}

#[derive(Default)]
pub(crate) struct Updates {
    pub(crate) state: UpdateState,
    last_check: Option<Instant>,
    timer: slint::Timer,
}

impl std::fmt::Debug for Updates {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Updates")
            .field("state", &self.state)
            .field("last_check", &self.last_check)
            .finish_non_exhaustive()
    }
}

impl Updates {
    pub(crate) fn busy(&self) -> bool {
        matches!(
            self.state,
            UpdateState::Checking | UpdateState::Downloading(_)
        )
    }

    pub(crate) fn ready_version(&self) -> Option<&str> {
        match &self.state {
            UpdateState::Ready(v) => Some(v),
            _ => None,
        }
    }

    /// One line for the About page.
    pub(crate) fn status_text(&self, automatic: bool) -> String {
        let when = self
            .last_check
            .map(|t| {
                let mins = t.elapsed().as_secs() / 60;
                match mins {
                    0 => " just now".to_owned(),
                    1..=59 => format!(" {mins} min ago"),
                    _ => format!(" {} h ago", mins / 60),
                }
            })
            .unwrap_or_default();
        match &self.state {
            UpdateState::NotChecked if automatic => {
                format!(
                    "Version {}. Deskmate checks shortly after it starts.",
                    deskmate_core::VERSION
                )
            }
            UpdateState::NotChecked => format!(
                "Version {}. Automatic checks are off.",
                deskmate_core::VERSION
            ),
            UpdateState::Checking => "Checking GitHub for a new version…".into(),
            UpdateState::UpToDate => format!(
                "Version {} is the latest (checked{when}).",
                deskmate_core::VERSION
            ),
            UpdateState::Downloading(v) => format!("Downloading version {v}…"),
            UpdateState::Ready(v) => format!(
                "Version {v} has been downloaded. It installs when Deskmate next starts, or restart now."
            ),
            UpdateState::NotInstalled => {
                "This copy wasn't installed with the installer, so it can't update itself.".into()
            }
            UpdateState::Failed(e) => format!("Couldn't check for updates: {e}"),
        }
    }
}

/// Starts (or stops) the automatic checks to match the setting.
pub(crate) fn schedule(app: &mut App) {
    if !app.settings.updates.check_automatically {
        app.updates.timer.stop();
        return;
    }
    let first = match app.updates.last_check {
        Some(t) => CHECK_EVERY.saturating_sub(t.elapsed()),
        None => FIRST_CHECK_AFTER,
    };
    app.updates
        .timer
        .start(slint::TimerMode::SingleShot, first, || {
            with_app(|app| {
                check(app);
                // Then once a day, for as long as Deskmate runs.
                app.updates
                    .timer
                    .start(slint::TimerMode::Repeated, CHECK_EVERY, || {
                        with_app(check);
                    });
            });
        });
}

/// Checks now, on a background thread, and downloads a new version if there
/// is one.
pub(crate) fn check(app: &mut App) {
    if app.updates.busy() || app.updates.ready_version().is_some() {
        return;
    }
    app.updates.state = UpdateState::Checking;
    refresh(app);
    let spawned = std::thread::Builder::new()
        .name("deskmate-update".into())
        .spawn(|| {
            let result = check_and_download(|version| {
                let version = version.to_owned();
                let _ = slint::invoke_from_event_loop(move || {
                    with_app(|app| {
                        app.updates.state = UpdateState::Downloading(version);
                        refresh(app);
                    });
                });
            });
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| {
                    app.updates.last_check = Some(Instant::now());
                    app.updates.state = result;
                    // No pop-up: the tray menu and the About page say so.
                    if let UpdateState::Ready(v) = &app.updates.state {
                        tracing::info!(version = %v, "update downloaded");
                    }
                    refresh(app);
                });
            });
        });
    if let Err(e) = spawned {
        app.updates.state = UpdateState::Failed(e.to_string());
        refresh(app);
    }
}

fn manager() -> Result<UpdateManager, velopack::Error> {
    let version = deskmate_core::VERSION;
    // Until 1.0, releases are marked as pre-releases on GitHub.
    let prerelease = version.starts_with("0.") || version.contains('-');
    UpdateManager::new(
        GithubSource::new(REPOSITORY_URL, None, prerelease),
        None,
        None,
    )
}

fn check_and_download(on_download: impl FnOnce(&str)) -> UpdateState {
    let um = match manager() {
        Ok(um) => um,
        Err(velopack::Error::NotInstalled(why)) => {
            tracing::info!("updates unavailable: not an installed copy ({why})");
            return UpdateState::NotInstalled;
        }
        Err(e) => return failed(e),
    };
    if let Some(pending) = um.get_update_pending_restart() {
        return UpdateState::Ready(pending.Version);
    }
    let info = match um.check_for_updates() {
        Ok(UpdateCheck::UpdateAvailable(info)) => info,
        Ok(UpdateCheck::NoUpdateAvailable | UpdateCheck::RemoteIsEmpty) => {
            tracing::info!("update check: up to date");
            return UpdateState::UpToDate;
        }
        Err(e) => return failed(e),
    };
    let version = info.TargetFullRelease.Version.clone();
    tracing::info!(%version, "update found; downloading");
    on_download(&version);
    match um.download_updates(&info, None) {
        Ok(()) => UpdateState::Ready(version),
        Err(e) => failed(e),
    }
}

fn failed(e: velopack::Error) -> UpdateState {
    tracing::warn!("update check failed: {e}");
    let short = match e {
        velopack::Error::Network(_) => "no connection to GitHub".to_owned(),
        other => other.to_string(),
    };
    UpdateState::Failed(short)
}

/// "Restart now": installs the downloaded version and starts it.
pub(crate) fn restart_to_update(app: &mut App) {
    let result = manager().and_then(|um| match um.get_update_pending_restart() {
        Some(asset) => um.apply_updates_and_restart(&asset),
        None => Err(velopack::Error::Other("the download is missing".into())),
    });
    match result {
        Ok(()) => {
            tracing::info!("restarting to install the update");
            // Velopack waits for this process to exit before installing.
            let _ = slint::quit_event_loop();
        }
        Err(e) => {
            tracing::error!("couldn't install the update: {e}");
            app.updates.state = UpdateState::Failed(format!("couldn't install it: {e}"));
            refresh(app);
        }
    }
}

/// Shows the update state in the tray and the About page.
pub(crate) fn refresh(app: &App) {
    app.tray
        .set_update_ready(app.updates.ready_version().unwrap_or_default().into());
    if let Some(w) = &app.settings_window {
        let automatic = app.settings.updates.check_automatically;
        w.set_update_status(app.updates.status_text(automatic).into());
        w.set_update_busy(app.updates.busy());
        w.set_update_ready(app.updates.ready_version().unwrap_or_default().into());
        w.set_check_updates(automatic);
    }
}
