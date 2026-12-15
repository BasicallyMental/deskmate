//! The Startup page, and keeping delayed items safe when the feature or
//! "Start at login" is switched off.

use deskmate_core::fsutil::unix_seconds;
use deskmate_core::startup::SignatureStatus;
use deskmate_platform::autostart::{self, AutostartState};
use deskmate_platform::{shell, window};
use deskmate_startup::impact::bytes;
use deskmate_startup::{
    Category, Group, Insight, ItemState, LastUsed, RunningApp, Source, StartupEvent, StartupItem,
    describe,
};
use slint::{ModelRc, SharedString, VecModel};

use crate::app::{App, with_app};
use crate::popup;
use crate::ui::{SettingsWindow, StartupChangeRow, StartupRow, StartupRunningRow};

/// Changes listed on the page (more are kept for undo).
const CHANGES_SHOWN: usize = 8;
/// The "Running" tab.
const RUNNING_TAB: i32 = 4;

#[derive(Debug, Default)]
pub(crate) struct StartupUi {
    group: i32,
    search: String,
    show_windows: bool,
    /// Result of the last change: (message, is an error).
    status: Option<(String, bool)>,
}

pub(crate) fn refresh(app: &App) {
    let Some(w) = &app.settings_window else {
        return;
    };
    let ui = &app.startup_ui;
    let handle = &app.startup;
    let items = handle.items();

    let group = match ui.group {
        1 => Group::Tasks,
        2 => Group::Services,
        3 => Group::Other,
        _ => Group::Apps,
    };
    let search = ui.search.to_lowercase();
    let insights = handle.insights(&items);
    let rows: Vec<StartupRow> = items
        .iter()
        .filter(|i| i.source.group() == group)
        .filter(|i| ui.show_windows || !i.windows_component)
        .filter(|i| search.is_empty() || matches_search(i, &search))
        .map(|i| row(i, insights.get(&i.id)))
        .collect();
    w.set_startup_rows(ModelRc::new(VecModel::from(rows)));

    let running = handle.running();
    w.set_startup_suggestion_count(
        running.iter().filter(|a| a.suggestion.is_some()).count() as i32,
    );
    w.set_startup_running(ModelRc::new(VecModel::from(
        running.iter().map(running_row).collect::<Vec<_>>(),
    )));
    w.set_startup_measuring(handle.is_measuring());
    w.set_startup_track_usage(app.settings.startup.track_usage);
    w.set_startup_insight_note(insight_note(app).into());

    let apps: Vec<&StartupItem> = items
        .iter()
        .filter(|i| i.source.group() == Group::Apps)
        .collect();
    let count = |f: fn(&ItemState) -> bool| apps.iter().filter(|i| f(&i.state)).count();
    w.set_startup_summary(
        if !handle.has_scanned() {
            "Startup apps".to_string()
        } else {
            format!(
                "{} startup apps: {} on, {} delayed, {} off",
                apps.len(),
                count(|s| *s == ItemState::Enabled),
                count(|s| matches!(s, ItemState::Delayed(_))),
                count(|s| *s == ItemState::Disabled),
            )
        }
        .into(),
    );
    let (status, error) = ui.status.clone().unwrap_or_default();
    w.set_startup_status(status.into());
    w.set_startup_status_error(error);
    w.set_startup_scanning(handle.is_scanning());
    w.set_startup_group(ui.group);
    w.set_startup_search(ui.search.clone().into());
    w.set_startup_show_windows(ui.show_windows);

    let delayed = handle.delayed_count();
    w.set_startup_delayed_count(delayed as i32);
    w.set_startup_banner(
        if delayed > 0 && autostart::state(&app.exe) != AutostartState::On {
            "Deskmate isn't set to start when you sign in, so it can't start the items you've delayed. Switch on \"Start Deskmate when I sign in\" under General, or restore the delayed items below."
        } else {
            ""
        }
        .into(),
    );

    let now = unix_seconds();
    let changes: Vec<StartupChangeRow> = handle
        .history()
        .into_iter()
        .take(CHANGES_SHOWN)
        .map(|c| StartupChangeRow {
            text: format!("{}: {} → {}", c.name, c.before.label(), c.after.label()).into(),
            when: popup::ago((now.saturating_sub(c.at) * 1000) as i64).into(),
        })
        .collect();
    w.set_startup_changes(ModelRc::new(VecModel::from(changes)));
}

fn matches_search(item: &StartupItem, search: &str) -> bool {
    [
        Some(&item.name),
        Some(&item.entry_name),
        item.publisher.as_ref(),
        item.path.as_ref(),
    ]
    .into_iter()
    .flatten()
    .any(|s| s.to_lowercase().contains(search))
}

/// What the "Notice which apps I use" card says.
fn insight_note(app: &App) -> String {
    let measured = app.startup.sign_ins_measured();
    let sign_ins = match measured {
        0 => "Sign-in cost is measured when Windows starts Deskmate at sign-in.".to_string(),
        1 => "Sign-in cost measured once so far.".to_string(),
        n => format!("Sign-in cost averaged over the last {n} sign-ins."),
    };
    if !app.settings.startup.track_usage {
        return format!(
            "Off. Deskmate can notice which app is in front to tell you which startup apps you never use. {sign_ins}"
        );
    }
    let days = app
        .startup
        .usage_since()
        .map(|since| unix_seconds().saturating_sub(since) / 86_400)
        .unwrap_or(0);
    let since = match days {
        0 => "since today".to_string(),
        1 => "for 1 day".to_string(),
        d => format!("for {d} days"),
    };
    format!(
        "Deskmate has noticed which app is in front {since}. Only program names and times are kept, on this PC; switching this off deletes them. Suggestions start after a week. {sign_ins}"
    )
}

fn running_row(app: &RunningApp) -> StartupRunningRow {
    let mut uses = format!("{} memory · {:.0}% CPU", bytes(app.memory), app.cpu_percent);
    if app.processes > 1 {
        uses.push_str(&format!(" · {} processes", app.processes));
    }
    let used = match app.last_used {
        LastUsed::Unknown => String::new(),
        LastUsed::Never { .. } => " · not used yet".to_string(),
        LastUsed::DaysAgo(0) => " · used today".to_string(),
        LastUsed::DaysAgo(d) => format!(
            " · last used {}",
            LastUsed::DaysAgo(d).label().to_lowercase()
        ),
    };
    let kind = if app.protected {
        "Keep on".to_string()
    } else {
        app.category.label().to_string()
    };
    StartupRunningRow {
        id: app.item_id.clone().into(),
        name: app.name.clone().into(),
        uses: uses.into(),
        detail: format!("{kind}{used}").into(),
        suggestion: app.suggestion.clone().unwrap_or_default().into(),
        can_disable: app.can_disable,
    }
}

fn impact_text(insight: Option<&Insight>) -> String {
    match insight.and_then(|i| i.impact) {
        Some((cost, runs)) => format!(
            "{} impact: {} ({})",
            cost.level().label(),
            cost.describe(),
            if runs == 1 {
                "one sign-in".to_string()
            } else {
                format!("average of {runs} sign-ins")
            }
        ),
        None => String::new(),
    }
}

fn row(item: &StartupItem, insight: Option<&Insight>) -> StartupRow {
    let choices = item.choices();
    let state_index = choices.iter().position(|c| *c == item.state).unwrap_or(0);
    let state_text = match (item.source, item.state) {
        (Source::Service, ItemState::Delayed(_)) => "Automatic (delayed start)".to_string(),
        (Source::Service, _) => "Automatic".to_string(),
        (_, s) => s.label(),
    };
    let publisher = item
        .publisher
        .clone()
        .unwrap_or_else(|| "Unknown publisher".into());
    let level = insight
        .and_then(|i| i.impact)
        .map(|(c, _)| format!(" · {} impact", c.level().label()))
        .unwrap_or_default();
    let last_used = match insight.map(|i| i.last_used) {
        None | Some(LastUsed::Unknown) => String::new(),
        Some(l) => l.label(),
    };
    let signature = match item.signature {
        SignatureStatus::Valid => format!(
            "Signed{}",
            item.publisher
                .as_ref()
                .map(|p| format!(" ({p})"))
                .unwrap_or_default()
        ),
        SignatureStatus::Unsigned => {
            "Not signed (common for Windows' own files and small apps)".into()
        }
        SignatureStatus::Invalid => "The signature is broken or untrusted".into(),
        SignatureStatus::Unknown => "Not checked".into(),
    };
    let warning = if item.path.is_some() && !item.file_exists && item.source != Source::Packaged {
        "Its program is missing; this entry may be left over from an uninstalled app.".to_string()
    } else if item.signature == SignatureStatus::Invalid {
        "Its signature is broken or untrusted.".to_string()
    } else {
        String::new()
    };
    let note = item
        .read_only
        .map(|r| r.reason())
        .or(if item.can_change() {
            item.no_delay_reason
        } else {
            None
        })
        .unwrap_or("");
    StartupRow {
        id: item.id.clone().into(),
        name: item.name.clone().into(),
        subtitle: format!("{publisher} · {}{level}", item.category.label()).into(),
        choices: ModelRc::new(VecModel::from(
            choices
                .iter()
                .map(|c| SharedString::from(c.label()))
                .collect::<Vec<_>>(),
        )),
        state_index: state_index as i32,
        can_change: item.can_change(),
        state_text: state_text.into(),
        needs_admin: item.needs_admin(),
        protected: item.protected,
        warning: warning.into(),
        description: item.description.clone().unwrap_or_default().into(),
        source: item.source.describe().into(),
        entry: item.entry_name.clone().into(),
        command: item.command.clone().unwrap_or_default().into(),
        path: item.path.clone().unwrap_or_default().into(),
        publisher: publisher.into(),
        signature: signature.into(),
        note: note.into(),
        category_index: Category::ALL
            .iter()
            .position(|c| *c == item.category)
            .unwrap_or(0) as i32,
        last_used: last_used.into(),
        impact: impact_text(insight).into(),
    }
}

pub(crate) fn on_event(event: StartupEvent) {
    with_app(|app| {
        match event {
            StartupEvent::Scanned | StartupEvent::Measured => {}
            StartupEvent::Changed { message, failed } => {
                app.startup_ui.status = Some((message, failed));
            }
            StartupEvent::QueueFinished(report) => {
                if !report.failed.is_empty() {
                    let names: Vec<&str> = report.failed.iter().map(|(n, _)| n.as_str()).collect();
                    let refocus = window::foreground_window();
                    popup::show_toast(
                        app,
                        &format!(
                            "Deskmate couldn't start {} after sign-in.",
                            names.join(", ")
                        ),
                        refocus,
                    );
                }
            }
        }
        refresh(app);
    });
}

fn set_status(app: &mut App, message: impl Into<String>, error: bool) {
    app.startup_ui.status = Some((message.into(), error));
    refresh(app);
}

/// Switches every delayed item back on in Windows, before the Startup
/// feature or "Start at login" is switched off (Deskmate wouldn't be there to
/// start them). Returns false if that failed and the switch-off should wait.
/// Blocks while Windows shows a UAC prompt, if one's needed.
pub(crate) fn restore_before_switching_off(app: &mut App, why: &str) -> bool {
    let result = if app.startup.is_running() {
        if app.startup.delayed_count() == 0 {
            return true;
        }
        app.startup.restore_all_now()
    } else {
        let dir = app.paths.startup_dir();
        if !deskmate_startup::has_delayed_in(&dir) {
            return true;
        }
        deskmate_startup::restore_all_in(app.startup_system.as_ref(), &dir)
    };
    match result {
        Ok(n) => {
            tracing::info!(restored = n, why, "delayed items handed back to Windows");
            app.startup_ui.status = Some((
                format!(
                    "{n} delayed item{} handed back to Windows.",
                    if n == 1 { "" } else { "s" }
                ),
                false,
            ));
            true
        }
        Err(e) => {
            tracing::warn!(error = %e, why, "couldn't restore delayed items");
            app.startup_ui.status = Some((
                format!(
                    "Delayed items couldn't all be switched back on, so nothing was switched off. {e}"
                ),
                true,
            ));
            false
        }
    }
}

/// Starts or stops noticing which app is in front, to match the settings.
/// Switching it off deletes what was recorded.
pub(crate) fn sync_usage(app: &App) {
    let wanted = app.settings.startup.track_usage;
    app.startup.set_usage_tracking(wanted);
    app.platform
        .watch_foreground(wanted && app.settings.modules.startup);
}

/// A web search for an item, using its program's file name to be specific.
fn search_url(item: &StartupItem) -> String {
    let file = item
        .path
        .as_deref()
        .and_then(|p| p.rsplit(['\\', '/']).next())
        .unwrap_or("");
    let query = format!("{} {} startup", item.name, file);
    let encoded: String = query
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            b' ' => "+".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("https://duckduckgo.com/?q={encoded}")
}

pub(crate) fn connect(w: &SettingsWindow) {
    w.on_startup_opened(|| {
        with_app(|app| {
            if app.startup.is_running() && !app.startup.has_scanned() && !app.startup.is_scanning()
            {
                app.startup.refresh();
                // After the scan (same worker): what's running, for suggestions.
                app.startup.measure();
            }
            refresh(app);
        });
    });
    w.on_startup_refresh(|| {
        with_app(|app| {
            app.startup_ui.status = None;
            app.startup.refresh();
            app.startup.measure();
            refresh(app);
        });
    });
    w.on_startup_filter_changed(|| {
        with_app(|app| {
            if let Some(w) = &app.settings_window {
                let group = w.get_startup_group();
                if group == RUNNING_TAB && app.startup_ui.group != RUNNING_TAB {
                    app.startup.measure();
                }
                app.startup_ui.group = group;
                app.startup_ui.search = w.get_startup_search().to_string();
                app.startup_ui.show_windows = w.get_startup_show_windows();
            }
            refresh(app);
        });
    });
    w.on_startup_switch_off(|id| {
        with_app(|app| {
            let Some(item) = app
                .startup
                .items()
                .into_iter()
                .find(|i| i.id == id.as_str())
            else {
                return;
            };
            app.startup.set_state(&item.id, ItemState::Disabled);
            // Measure again afterwards so the suggestion goes.
            app.startup.measure();
            set_status(
                app,
                format!("Working… {}", describe(&item.name, ItemState::Disabled)),
                false,
            );
        });
    });
    w.on_startup_never_suggest(|id| {
        with_app(|app| {
            if let Err(e) = app.startup.never_suggest(&id) {
                set_status(app, e.to_string(), true);
            } else {
                refresh(app);
            }
        });
    });
    w.on_startup_track_usage_changed(|on| {
        with_app(|app| {
            app.settings.startup.track_usage = on;
            app.save_settings();
            sync_usage(app);
            refresh(app);
        });
    });
    w.on_startup_state_chosen(|id, index| {
        with_app(|app| {
            let Some(item) = app
                .startup
                .items()
                .into_iter()
                .find(|i| i.id == id.as_str())
            else {
                return;
            };
            let choices = item.choices();
            let Some(&target) = usize::try_from(index).ok().and_then(|i| choices.get(i)) else {
                return;
            };
            if target == item.state {
                return;
            }
            let message = if item.needs_admin() {
                "Waiting for Windows to ask for administrator rights…".to_string()
            } else {
                format!("Working… {}", describe(&item.name, target))
            };
            app.startup.set_state(&item.id, target);
            set_status(app, message, false);
        });
    });
    w.on_startup_category_chosen(|id, index| {
        with_app(|app| {
            let Some(&category) = usize::try_from(index)
                .ok()
                .and_then(|i| Category::ALL.get(i))
            else {
                return;
            };
            if let Err(e) = app.startup.set_category(&id, Some(category)) {
                set_status(app, e.to_string(), true);
            } else {
                refresh(app);
            }
        });
    });
    w.on_startup_undo(|index| {
        with_app(|app| {
            if let Ok(i) = usize::try_from(index) {
                app.startup.undo(i);
                set_status(app, "Undoing…", false);
            }
        });
    });
    w.on_startup_restore_all(|| {
        with_app(|app| {
            app.startup.restore_all();
            set_status(app, "Switching delayed items back on…", false);
        });
    });
    w.on_startup_show_file(|path| {
        if let Err(e) = shell::show_in_folder(&path) {
            tracing::warn!("{e}");
        }
    });
    w.on_startup_search_web(|id| {
        with_app(|app| {
            if let Some(item) = app
                .startup
                .items()
                .into_iter()
                .find(|i| i.id == id.as_str())
                && let Err(e) = shell::open(&search_url(&item))
            {
                tracing::warn!("{e}");
            }
        });
    });
}
