//! The Layouts page, layout hotkeys, the tray's "Restore layout" menu, and
//! what happens when a restore finishes.

use std::collections::HashMap;

use deskmate_core::fsutil::unix_seconds;
use deskmate_core::hotkey::{Hotkey, HotkeyAction};
use deskmate_layouts::model::{Layout, Monitor, ShowState};
use deskmate_layouts::preview::{self, Frame};
use deskmate_layouts::{LayoutError, LayoutsEvent, RestoreReport, TitleMatch};
use deskmate_platform::{desktop, window};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::app::{App, with_app};
use crate::popup;
use crate::ui::{LayoutBox, LayoutRow, LayoutWindowRow, SettingsWindow};

/// Platform hotkey ids for layouts: this plus the layout's position.
pub(crate) const HOTKEY_ID_FIRST: i32 = 100;

/// Layout state the app keeps besides the layouts themselves.
#[derive(Debug, Default)]
pub(crate) struct LayoutsUi {
    /// Registered layout hotkeys: (platform id, layout name).
    hotkeys: Vec<(i32, String)>,
    /// Why a layout's hotkey isn't working, by layout name.
    hotkey_problems: HashMap<String, String>,
    /// Result of the last change made on the page: (message, is an error).
    status: Option<(String, bool)>,
}

/// (Re)registers every layout's hotkey.
pub(crate) fn apply_hotkeys(app: &mut App) {
    for (id, name) in std::mem::take(&mut app.layouts_ui.hotkeys) {
        let _ = app.register(id, HotkeyAction::RestoreLayout(name), None);
    }
    app.layouts_ui.hotkey_problems.clear();
    if !app.layouts.is_running() {
        return;
    }
    for (i, layout) in app.layouts.layouts().into_iter().enumerate() {
        let Some(hotkey) = layout.hotkey else {
            continue;
        };
        let id = HOTKEY_ID_FIRST + i as i32;
        let result = app.register(
            id,
            HotkeyAction::RestoreLayout(layout.name.clone()),
            Some(hotkey),
        );
        if let Err(problem) = result {
            app.layouts_ui.hotkey_problems.insert(
                layout.name.clone(),
                format!("{hotkey} isn't available: {problem}"),
            );
        }
        app.layouts_ui.hotkeys.push((id, layout.name));
    }
}

/// A layout hotkey was pressed. Returns `false` if `id` isn't one.
pub(crate) fn hotkey_pressed(app: &mut App, id: i32) -> bool {
    let Some((_, name)) = app.layouts_ui.hotkeys.iter().find(|(i, _)| *i == id) else {
        return false;
    };
    tracing::info!(layout = %name, "layout hotkey pressed");
    app.layouts.restore(name);
    true
}

/// Updates the tray menu and, if it's open, the Layouts page.
pub(crate) fn refresh(app: &App) {
    let layouts = app.layouts.layouts();
    let names: Vec<SharedString> = layouts.iter().map(|l| l.name.as_str().into()).collect();
    app.tray
        .set_layout_names(ModelRc::new(VecModel::from(names)));
    let Some(w) = &app.settings_window else {
        return;
    };
    let now = unix_seconds();
    let rows: Vec<LayoutRow> = layouts
        .iter()
        .map(|l| row(l, now, app.layouts_ui.hotkey_problems.get(&l.name)))
        .collect();
    w.set_layouts(ModelRc::new(VecModel::from(rows)));
    let (status, error) = app.layouts_ui.status.clone().unwrap_or_default();
    w.set_layout_status(status.into());
    w.set_layout_status_error(error);
    w.set_last_restore(
        app.layouts
            .last_report()
            .map(|r| last_restore_text(&r))
            .unwrap_or_default()
            .into(),
    );
    w.set_auto_restore(app.settings.layouts.auto_restore);
    w.set_auto_restore_note(
        match desktop::windows_remembers_locations() {
            Some(true) => "Windows' own \"Remember window locations based on monitor connection\" is on too; Deskmate lets Windows go first, then fixes any window it missed.",
            _ => "",
        }
        .into(),
    );
    w.set_monitors_text(monitors_text(&app.layouts.monitors()).into());
}

fn row(layout: &Layout, now: u64, hotkey_problem: Option<&String>) -> LayoutRow {
    let monitor_name = |id: &str| {
        layout.monitors.iter().find(|m| m.id == id).map_or_else(
            || "A monitor no longer connected".to_string(),
            |m| m.name.clone(),
        )
    };
    let windows: Vec<LayoutWindowRow> = layout
        .windows
        .iter()
        .map(|w| {
            let r = &w.placement.rect;
            let state = match w.placement.state {
                ShowState::Normal => format!("{} × {}", r.width(), r.height()),
                ShowState::Maximized => "maximised".into(),
                ShowState::Minimized => "minimised".into(),
            };
            LayoutWindowRow {
                app: w.app.display_name().into(),
                place: format!("{} · {state}", monitor_name(&w.monitor)).into(),
                title: w.title.as_str().into(),
                rule: w.title_match.to_user().into(),
            }
        })
        .collect();
    let count = |n: usize, one: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {one}s")
        }
    };
    let saved = popup::ago((now.saturating_sub(layout.saved_at) * 1000) as i64);
    let map = preview::map(layout);
    LayoutRow {
        name: layout.name.as_str().into(),
        summary: format!(
            "{} on {} · saved {}{}",
            count(layout.windows.len(), "window"),
            count(layout.monitors.len(), "monitor"),
            saved.to_lowercase(),
            if layout.launch_missing {
                " · opens missing apps"
            } else {
                ""
            }
        )
        .into(),
        hotkey: layout
            .hotkey
            .map(|k| k.to_string())
            .unwrap_or_default()
            .into(),
        hotkey_problem: hotkey_problem.cloned().unwrap_or_default().into(),
        launch_missing: layout.launch_missing,
        windows: ModelRc::new(VecModel::from(windows)),
        map_aspect: map.as_ref().map_or(1.0, |m| m.aspect),
        map_monitors: ModelRc::new(VecModel::from(
            map.iter()
                .flat_map(|m| &m.monitors)
                .map(|m| layout_box(m.frame, &m.name, m.primary))
                .collect::<Vec<_>>(),
        )),
        map_windows: ModelRc::new(VecModel::from(
            map.iter()
                .flat_map(|m| &m.windows)
                .map(|w| layout_box(w.frame, &w.number.to_string(), false))
                .collect::<Vec<_>>(),
        )),
    }
}

fn layout_box(f: Frame, label: &str, primary: bool) -> LayoutBox {
    LayoutBox {
        x: f.x,
        y: f.y,
        w: f.w,
        h: f.h,
        label: label.into(),
        primary,
    }
}

fn monitors_text(monitors: &[Monitor]) -> String {
    if monitors.is_empty() {
        return "No monitors found.".into();
    }
    monitors
        .iter()
        .map(|m| {
            if m.primary {
                format!("{} (main)", m.describe())
            } else {
                m.describe()
            }
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn last_restore_text(report: &RestoreReport) -> String {
    match &report.layout {
        Some(name) => format!("Restored \"{name}\". {}", report.summary()),
        None => format!("Monitors changed. {}", report.summary()),
    }
}

/// Short text for the notification after a restore.
fn toast_text(report: &RestoreReport) -> String {
    let moved = match report.moved {
        0 if report.in_place > 0 => "everything was already in place".to_string(),
        0 => "no matching windows are open".to_string(),
        1 => "moved 1 window".to_string(),
        n => format!("moved {n} windows"),
    };
    let leftovers = report.not_open.len() + report.admin.len() + report.failed.len();
    let tail = if leftovers > 0 {
        " Some windows weren't moved; see Layouts for details."
    } else {
        ""
    };
    match &report.layout {
        Some(name) => format!("{name}: {moved}.{tail}"),
        None => format!("Monitors changed: {moved}.{tail}"),
    }
}

/// A Layouts event, delivered on the UI thread.
pub(crate) fn on_event(event: LayoutsEvent) {
    match event {
        LayoutsEvent::Restored(report) => {
            with_app(|app| {
                // The result replaces "Restoring…".
                if report.layout.is_some()
                    && app
                        .layouts_ui
                        .status
                        .as_ref()
                        .is_some_and(|(m, _)| m.starts_with("Restoring"))
                {
                    app.layouts_ui.status = None;
                }
                // Clicked Restore in the settings window: the page shows the result.
                let user_is_here = app.settings_window.as_ref().is_some_and(|w| {
                    w.window().is_visible()
                        && w.window()
                            .with_winit_window(|ww| ww.has_focus())
                            .unwrap_or(false)
                });
                if !user_is_here {
                    // Restores from a hotkey, the tray, or a monitor change: say
                    // what happened without taking the focus from the user's app.
                    let refocus = window::foreground_window();
                    popup::show_notice(app, &toast_text(&report), refocus, true);
                }
                refresh(app);
            });
        }
    }
}

fn set_status(app: &mut App, message: impl Into<String>, error: bool) {
    app.layouts_ui.status = Some((message.into(), error));
}

fn error_text(e: &LayoutError) -> String {
    e.to_string()
}

/// Connects the Layouts page's callbacks.
pub(crate) fn connect(w: &SettingsWindow) {
    w.on_save_layout(|name| {
        with_app(|app| {
            match app.layouts.save(&name) {
                Ok((layout, replaced)) => {
                    let n = layout.windows.len();
                    let windows = if n == 1 {
                        "1 window".to_string()
                    } else {
                        format!("{n} windows")
                    };
                    let verb = if replaced { "Updated" } else { "Saved" };
                    set_status(
                        app,
                        format!("{verb} \"{}\" with {windows}.", layout.name),
                        false,
                    );
                    if let Some(w) = &app.settings_window {
                        w.set_new_layout_name(SharedString::new());
                    }
                }
                Err(e) => set_status(app, error_text(&e), true),
            }
            apply_hotkeys(app);
            refresh(app);
        });
    });

    w.on_restore_layout(|name| {
        with_app(|app| {
            app.layouts.restore(&name);
            set_status(app, format!("Restoring \"{name}\"…"), false);
            refresh(app);
        });
    });

    w.on_delete_layout(|name| {
        with_app(|app| {
            match app.layouts.delete(&name) {
                Ok(()) => set_status(app, format!("Deleted \"{name}\"."), false),
                Err(e) => set_status(app, error_text(&e), true),
            }
            apply_hotkeys(app);
            refresh(app);
        });
    });

    w.on_rename_layout(|old, new| {
        with_app(|app| {
            if old.trim() == new.trim() {
                return;
            }
            match app.layouts.rename(&old, &new) {
                Ok(name) => set_status(app, format!("Renamed \"{old}\" to \"{name}\"."), false),
                Err(e) => set_status(app, error_text(&e), true),
            }
            apply_hotkeys(app);
            refresh(app);
        });
    });

    w.on_layout_hotkey_recorded(|name, text| {
        with_app(|app| {
            let hotkey = if text.is_empty() {
                None
            } else {
                match text.parse::<Hotkey>() {
                    Ok(k) => Some(k),
                    Err(e) => {
                        set_status(
                            app,
                            format!("{text} can't be used: {e}. Try another shortcut."),
                            true,
                        );
                        refresh(app);
                        return;
                    }
                }
            };
            if let Err(e) = app.layouts.set_hotkey(&name, hotkey) {
                set_status(app, error_text(&e), true);
            } else {
                app.layouts_ui.status = None;
            }
            apply_hotkeys(app);
            refresh(app);
        });
    });

    w.on_layout_launch_changed(|name, on| {
        with_app(|app| {
            if let Err(e) = app.layouts.set_launch_missing(&name, on) {
                set_status(app, error_text(&e), true);
            }
            refresh(app);
        });
    });

    w.on_layout_match_changed(|name, index, text| {
        with_app(|app| {
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            let result = TitleMatch::from_user(&text)
                .map_err(|e| format!("\"{text}\" isn't a valid pattern: {e}"))
                .and_then(|rule| {
                    app.layouts
                        .set_title_match(&name, index, rule)
                        .map_err(|e| error_text(&e))
                });
            // The text box already shows the new rule, so the page is only
            // rebuilt (which would take the focus away) when something's wrong.
            if let Err(message) = result {
                set_status(app, message, true);
                refresh(app);
            }
        });
    });

    w.on_layout_remove_window(|name, index| {
        with_app(|app| {
            if let Ok(index) = usize::try_from(index)
                && let Err(e) = app.layouts.remove_window(&name, index)
            {
                set_status(app, error_text(&e), true);
            }
            refresh(app);
        });
    });

    w.on_auto_restore_changed(|on| {
        with_app(|app| {
            app.settings.layouts.auto_restore = on;
            app.save_settings();
            app.layouts.set_auto_restore(on);
            refresh(app);
        });
    });
}
