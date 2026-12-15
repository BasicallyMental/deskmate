//! The first-run welcome guide, and the "Deskmate closed unexpectedly" dialog
//! shown at the start after a crash.

use deskmate_core::crash;
use deskmate_core::module::ModuleId;
use slint::ComponentHandle;

use crate::app::{self, App, REPOSITORY_URL, apply_theme, with_app};
use crate::ui::{CrashWindow, Theme, WelcomeWindow};

/// The privacy statement on the project website.
pub(crate) const PRIVACY_URL: &str = "https://basicallymental.github.io/deskmate/privacy.html";

/// Shows the welcome guide, filled in with the current settings.
pub(crate) fn show(app: &mut App) {
    if let Some(w) = &app.welcome {
        let _ = w.show();
        return;
    }
    let w = match WelcomeWindow::new() {
        Ok(w) => w,
        Err(e) => {
            tracing::error!("couldn't create the welcome window: {e}");
            return;
        }
    };
    apply_theme(&w.global::<Theme>());
    let s = &app.settings;
    w.set_version(deskmate_core::VERSION.into());
    w.set_clipboard_on(s.modules.clipboard);
    w.set_layouts_on(s.modules.layouts);
    w.set_startup_on(s.modules.startup);
    w.set_start_at_login(s.start_at_login);
    w.set_check_updates(s.updates.check_automatically);
    w.set_crash_reports(s.crash_reports != Some(false));
    w.set_popup_hotkey(s.clipboard.effective_popup_hotkey().to_string().into());
    w.on_finish(|| {
        let _ = slint::invoke_from_event_loop(|| with_app(finish).unwrap_or(()));
    });
    w.on_open_privacy(|| app::open_or_log(PRIVACY_URL));
    w.window().on_close_requested(|| {
        let _ = slint::invoke_from_event_loop(|| with_app(finish).unwrap_or(()));
        slint::CloseRequestResponse::KeepWindowShown
    });
    if let Err(e) = w.show() {
        tracing::error!("couldn't show the welcome window: {e}");
    }
    app.welcome = Some(w);
}

/// Saves the guide's choices and closes it. Closing the window or pressing
/// Esc counts as finishing, with whatever is switched on at that moment.
fn finish(app: &mut App) {
    let Some(w) = app.welcome.take() else { return };
    let _ = w.hide();
    let first_time = !app.settings.onboarded;
    app.settings.onboarded = true;
    app.settings.updates.check_automatically = w.get_check_updates();
    app.settings.crash_reports = Some(w.get_crash_reports());
    app.save_settings();
    for (id, on) in [
        (ModuleId::Clipboard, w.get_clipboard_on()),
        (ModuleId::Layouts, w.get_layouts_on()),
        (ModuleId::Startup, w.get_startup_on()),
    ] {
        app::set_module(app, id, on);
    }
    if w.get_start_at_login() != app.settings.start_at_login
        || (w.get_start_at_login()
            && deskmate_platform::autostart::state(&app.exe)
                != deskmate_platform::autostart::AutostartState::On)
    {
        app::set_start_at_login(app, w.get_start_at_login());
    }
    crate::updates::schedule(app);
    crate::updates::refresh(app);
    tracing::info!(
        clipboard = w.get_clipboard_on(),
        layouts = w.get_layouts_on(),
        startup = w.get_startup_on(),
        updates = app.settings.updates.check_automatically,
        crash_reports = w.get_crash_reports(),
        "welcome guide finished"
    );
    if first_time {
        // Outside this borrow of the app state.
        let _ = slint::invoke_from_event_loop(|| app::open_settings(None));
    }
}

/// After a crash: offers to report it, unless the user said not to. Every
/// waiting report is marked as seen either way, so this shows once per crash.
pub(crate) fn offer_crash_reports(app: &mut App) {
    let dir = app.paths.crashes_dir();
    let waiting = crash::unseen(&dir);
    let Some(newest) = waiting.first().cloned() else {
        return;
    };
    let mut seen = Vec::new();
    for report in &waiting {
        match crash::mark_seen(report) {
            Ok(p) => seen.push(p),
            Err(e) => tracing::warn!("couldn't mark a crash report as seen: {e}"),
        }
    }
    tracing::info!(
        reports = waiting.len(),
        "found crash reports from earlier runs"
    );
    if app.settings.crash_reports == Some(false) {
        return;
    }
    let newest = seen.first().cloned().unwrap_or(newest);
    let text = match std::fs::read_to_string(&newest) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!("couldn't read the crash report: {e}");
            return;
        }
    };
    let w = match CrashWindow::new() {
        Ok(w) => w,
        Err(e) => {
            tracing::error!("couldn't create the crash dialog: {e}");
            return;
        }
    };
    apply_theme(&w.global::<Theme>());
    let title = text
        .lines()
        .next()
        .unwrap_or_default()
        .trim_start_matches("# ");
    w.set_summary(title.into());
    w.set_count(waiting.len() as i32);

    let profile = std::env::var("USERPROFILE").ok();
    let url = crash::issue_url(REPOSITORY_URL, &text, profile.as_deref());
    w.on_report(move || {
        app::open_or_log(&url);
        close_crash_window(false);
    });
    let file = newest.display().to_string();
    w.on_show_file(move || {
        // Plain text, so Notepad rather than whatever owns .txt files.
        if let Err(e) = std::process::Command::new("notepad.exe").arg(&file).spawn() {
            tracing::warn!("couldn't open the crash report: {e}");
        }
    });
    w.on_close(close_crash_window);
    w.window().on_close_requested(|| {
        close_crash_window(false);
        slint::CloseRequestResponse::HideWindow
    });
    if let Err(e) = w.show() {
        tracing::error!("couldn't show the crash dialog: {e}");
    }
    app.crash_window = Some(w);
}

fn close_crash_window(dont_ask: bool) {
    let _ = slint::invoke_from_event_loop(move || {
        with_app(|app| {
            if let Some(w) = app.crash_window.take() {
                let _ = w.hide();
            }
            if dont_ask {
                app.settings.crash_reports = Some(false);
                app.save_settings();
                app.refresh_window();
            }
        });
    });
}
