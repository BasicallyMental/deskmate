//! Startup, the tray icon, the settings window, and wiring events to modules.
//!
//! All UI state lives in [`App`], owned by the UI (main) thread in a
//! thread-local. Other threads never touch it directly: they hand work to the UI
//! thread with `slint::invoke_from_event_loop`.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use deskmate_clipboard::capture::Rules;
use deskmate_clipboard::{
    ClipboardHandle, ClipboardModule, Config, PrivacyFlags, Retention, Snapshot, SourceApp,
};
use deskmate_core::crypto::DbKey;
use deskmate_core::events::AppEvent;
use deskmate_core::fsutil::unix_seconds;
use deskmate_core::hotkey::{Hotkey, HotkeyAction, HotkeyRegistry};
use deskmate_core::module::{ModuleContext, ModuleHost, ModuleId};
use deskmate_core::paths::AppPaths;
use deskmate_core::settings::{Appearance, LoadOutcome, Settings};
use deskmate_core::storage::{Database, DatabaseOpener, StorageError};
use deskmate_layouts::{LayoutsHandle, LayoutsModule};
use deskmate_platform::autostart::{self, AutostartState};
use deskmate_platform::clipboard::RawClipboard;
use deskmate_platform::dpapi::Dpapi;
use deskmate_platform::platform_thread::{self, PlatformEvent, PlatformThread};
use deskmate_platform::single_instance::SingleInstance;
use deskmate_platform::theme::{self as win_theme, Rgb};
use deskmate_platform::win_v;
use deskmate_platform::{process, shell};
use deskmate_startup::{QueueStart, StartupHandle, StartupModule, System};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::desktop::WinDesktop;
use crate::layouts_ui::{self, LayoutsUi};
use crate::popup::{self, PAUSE_FOR, Popup};
use crate::startup_sys::WinSystem;
use crate::startup_ui::{self, StartupUi};
use crate::ui::{CrashWindow, SettingsWindow, Theme, Toast, Tray, WelcomeWindow};
use crate::updates::{self, Updates};

pub(crate) const REPOSITORY_URL: &str = "https://github.com/BasicallyMental/deskmate";

/// `Deskmate.exe --restore-startup`: switch every delayed startup item back
/// on in Windows and exit. For the uninstaller, and for anyone who wants to
/// undo Deskmate's delays without opening it.
const RESTORE_STARTUP_ARG: &str = "--restore-startup";

/// `Deskmate.exe --test-crash`: panics five seconds after starting, to try
/// out crash reports (see docs/testing.md).
const TEST_CRASH_ARG: &str = "--test-crash";

/// Platform hotkey ids.
const HOTKEY_ID_POPUP: i32 = 1;
const HOTKEY_ID_PLAIN: i32 = 2;

/// Settings window pages (must match `page` in app.slint).
pub(crate) const PAGE_CLIPBOARD: i32 = 1;

/// Choices offered on the Clipboard page (must match the Segmented options).
const MAX_ITEMS: [u32; 4] = [250, 1000, 5000, 10_000];
const MAX_AGE_DAYS: [Option<u32>; 4] = [None, Some(1), Some(7), Some(30)];
const MAX_IMAGE_MB: [u32; 3] = [5, 20, 50];

pub(crate) struct App {
    pub(crate) paths: AppPaths,
    pub(crate) exe: PathBuf,
    pub(crate) settings: Settings,
    pub(crate) platform: PlatformThread,
    hotkeys: HotkeyRegistry,
    popup_hotkey_status: Result<String, String>,
    plain_hotkey_status: Result<String, String>,
    /// Why the "paste next" shortcut was refused, if it was.
    next_hotkey_error: String,
    /// Result of the last Win+V change: (message, is a warning).
    win_v_status: Option<(String, bool)>,
    /// An Explorer restart is in progress.
    win_v_busy: bool,
    modules: ModuleHost,
    pub(crate) clipboard: ClipboardHandle,
    pub(crate) layouts: LayoutsHandle,
    pub(crate) layouts_ui: LayoutsUi,
    pub(crate) startup: StartupHandle,
    pub(crate) startup_system: std::sync::Arc<dyn System>,
    pub(crate) startup_ui: StartupUi,
    storage_info: String,
    pub(crate) tray: Tray,
    pub(crate) settings_window: Option<SettingsWindow>,
    pub(crate) popup: Option<Popup>,
    /// A running paste queue.
    pub(crate) paste_queue: Option<crate::paste_queue::PasteQueue>,
    pub(crate) toast: Option<Toast>,
    pub(crate) toast_timer: slint::Timer,
    /// Refreshes the memory figure while the settings window is open.
    memory_timer: slint::Timer,
    /// Updates the tray and windows when a pause ends.
    pause_timer: slint::Timer,
    pub(crate) updates: Updates,
    pub(crate) welcome: Option<WelcomeWindow>,
    pub(crate) crash_window: Option<CrashWindow>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` with the app state. Returns `None` before startup, after
/// shutdown, or (logged as a bug) if called while the state is already in use.
pub(crate) fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut app) => app.as_mut().map(f),
        Err(_) => {
            tracing::error!("app state used re-entrantly; ignored");
            None
        }
    })
}

pub fn run() -> ExitCode {
    match try_run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("Deskmate stopped: {e:#}");
            eprintln!("Deskmate stopped: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn try_run() -> anyhow::Result<()> {
    let started_by_windows = std::env::args().any(|a| a == autostart::AUTOSTART_ARG);

    let paths = AppPaths::for_current_user()?;
    paths.ensure()?;
    let _log_guard = deskmate_core::logging::init(&paths.logs_dir())?;
    deskmate_core::crash::install_panic_hook(
        paths.crashes_dir(),
        deskmate_core::crash::Environment {
            version: deskmate_core::VERSION.into(),
            arch: std::env::consts::ARCH.into(),
            os: deskmate_platform::crash::windows_version(),
        },
        deskmate_platform::crash::stack,
    );
    deskmate_platform::crash::catch_exceptions();

    if std::env::args().any(|a| a == RESTORE_STARTUP_ARG) {
        return restore_startup(&paths);
    }
    // Setup only checks for Windows 10 (Velopack ignores the build number),
    // so the 22H2 minimum is enforced here. Debug builds skip it (Wine reports
    // an older build).
    let build = deskmate_platform::crash::windows_build();
    if !cfg!(debug_assertions) && !deskmate_core::windows_supported(build) {
        tracing::warn!(?build, "this Windows build is too old");
        shell::message_box(
            "Deskmate",
            "Deskmate needs Windows 10 version 22H2 or Windows 11.\n\n\
             Update Windows with Windows Update, then start Deskmate again. \
             You can uninstall Deskmate from Settings > Apps in the meantime.",
        );
        return Ok(());
    }
    tracing::info!(
        version = deskmate_core::VERSION,
        started_by_windows,
        "Deskmate starting"
    );

    let Some(_instance) = SingleInstance::acquire()? else {
        tracing::info!("Deskmate is already running; asking it to show itself");
        platform_thread::signal_running_instance();
        return Ok(());
    };

    let exe = std::env::current_exe()?;
    let (settings, outcome) = Settings::load(&paths.settings_file())?;
    match &outcome {
        LoadOutcome::Loaded => {}
        LoadOutcome::Created => tracing::info!("first run: using default settings"),
        LoadOutcome::ResetFromCorrupt { backup, error } => tracing::warn!(
            backup = %backup.display(),
            %error,
            "settings file was unreadable; kept a backup and reset to defaults"
        ),
    }
    if outcome != LoadOutcome::Loaded {
        settings.save(&paths.settings_file())?;
    }
    reconcile_autostart(&settings, &exe, outcome == LoadOutcome::Created);

    let (database, storage_info) = open_database(&paths);

    // Creating the tray first also starts Slint, which the other threads'
    // `invoke_from_event_loop` calls need.
    let tray = Tray::new()?;
    tray.on_open_settings(|| open_settings(None));
    tray.on_open_clipboard(|| {
        with_app(|app| popup::toggle(app, false, None));
    });
    tray.on_pause_clipboard(|| with_app(toggle_pause).unwrap_or(()));
    tray.on_cancel_queue(|| with_app(crate::paste_queue::cancel).unwrap_or(()));
    tray.on_restore_layout(|name| {
        with_app(|app| app.layouts.restore(&name));
    });
    tray.on_restart_to_update(|| with_app(updates::restart_to_update).unwrap_or(()));
    tray.on_quit(|| {
        tracing::info!("quit from the tray menu");
        let _ = slint::quit_event_loop();
    });

    let clipboard = ClipboardHandle::new(clipboard_config(&settings), on_history_changed);
    clipboard.set_ocr(std::sync::Arc::new(WinOcr));
    let startup_system: std::sync::Arc<dyn System> = std::sync::Arc::new(WinSystem::new(&exe));
    let own_exe = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let startup = StartupHandle::new(startup_system.clone(), &own_exe, |event| {
        let _ = slint::invoke_from_event_loop(move || startup_ui::on_event(event));
    });
    // At sign-in Deskmate starts the delayed items; started by hand, it
    // finishes this boot's queue if a crash interrupted it.
    let queue = if started_by_windows {
        QueueStart::SignIn
    } else {
        QueueStart::Resume
    };
    let layouts = LayoutsHandle::new(
        std::sync::Arc::new(WinDesktop),
        settings.layouts.auto_restore,
        |event| {
            let _ = slint::invoke_from_event_loop(move || layouts_ui::on_event(event));
        },
    );

    // Clipboard changes go straight to the clipboard worker; everything else
    // to the UI thread.
    let capture = clipboard.clone();
    let usage = startup.clone();
    usage.set_usage_tracking(settings.startup.track_usage);
    let platform = PlatformThread::spawn(move |event| match event {
        PlatformEvent::ClipboardChanged(raw) => capture.capture(to_snapshot(*raw)),
        PlatformEvent::Foreground { program } => usage.foreground(program.as_deref()),
        PlatformEvent::SessionLocked(locked) => usage.session_locked(locked),
        other => {
            let _ = slint::invoke_from_event_loop(move || on_platform_event(other));
        }
    })?;

    let (events_tx, events_rx) = crossbeam_channel::unbounded::<AppEvent>();
    std::thread::Builder::new()
        .name("deskmate-events".into())
        .spawn(move || {
            for event in events_rx {
                let _ = slint::invoke_from_event_loop(move || on_app_event(event));
            }
        })?;
    let modules = ModuleHost::new(
        ModuleContext {
            paths: paths.clone(),
            events: events_tx,
            database,
        },
        vec![
            Box::new(ClipboardModule::new(clipboard.clone())),
            Box::new(LayoutsModule::new(layouts.clone())),
            Box::new(StartupModule::new(startup.clone(), Some(queue))),
        ],
    );

    let app = App {
        paths,
        exe,
        settings,
        platform,
        hotkeys: HotkeyRegistry::new(),
        popup_hotkey_status: Ok(String::new()),
        plain_hotkey_status: Ok(String::new()),
        next_hotkey_error: String::new(),
        win_v_status: None,
        win_v_busy: false,
        modules,
        clipboard,
        layouts,
        layouts_ui: LayoutsUi::default(),
        startup,
        startup_system,
        startup_ui: StartupUi::default(),
        storage_info,
        tray,
        settings_window: None,
        popup: None,
        paste_queue: None,
        toast: None,
        toast_timer: slint::Timer::default(),
        memory_timer: slint::Timer::default(),
        pause_timer: slint::Timer::default(),
        updates: Updates::default(),
        welcome: None,
        crash_window: None,
    };
    APP.with(|cell| *cell.borrow_mut() = Some(app));

    with_app(|app| {
        app.apply_hotkeys();
        let toggles = app.settings.modules.clone();
        app.modules.sync(|id| toggles.is_enabled(id));
        app.sync_clipboard();
        startup_ui::sync_usage(app);
        layouts_ui::apply_hotkeys(app);
        layouts_ui::refresh(app);
        // Created now (hidden) so the first hotkey press is quick.
        match popup::create() {
            Ok(p) => app.popup = Some(p),
            Err(e) => tracing::error!("couldn't create the clipboard popup: {e}"),
        }
        app.tray.show()
    })
    .transpose()?;

    // First run: the welcome guide. Otherwise, started by hand: show the
    // window so the user sees something happen; started at login: stay
    // quietly in the tray.
    let onboarded = with_app(|app| {
        updates::schedule(app);
        crate::welcome::offer_crash_reports(app);
        if !app.settings.onboarded {
            crate::welcome::show(app);
        }
        app.settings.onboarded
    })
    .unwrap_or(true);
    if onboarded && !started_by_windows {
        open_settings(None);
    }
    log_memory_after(Duration::from_secs(15));
    if std::env::args().any(|a| a == TEST_CRASH_ARG) {
        slint::Timer::single_shot(Duration::from_secs(5), || {
            panic!("test crash requested with {TEST_CRASH_ARG}");
        });
    }

    slint::run_event_loop_until_quit()?;

    tracing::info!("Deskmate shutting down");
    if let Some(mut app) = APP.with(|cell| cell.borrow_mut().take()) {
        app.platform.set_clipboard_listener(false);
        app.modules.stop_all();
        let _ = app.tray.hide();
        // Dropping `app` stops the platform thread and unregisters its hotkeys.
    }
    Ok(())
}

fn to_snapshot(raw: RawClipboard) -> Snapshot {
    Snapshot {
        text: raw.text,
        html: raw.html,
        rtf: raw.rtf,
        png: raw.png,
        dib: raw.dib,
        hdrop: raw.hdrop,
        empty: raw.empty,
        privacy: PrivacyFlags {
            excluded: raw.excluded,
            history_disallowed: raw.history_disallowed,
            from_deskmate: raw.from_deskmate,
        },
        source: SourceApp {
            path: raw.source.path,
            aumid: raw.source.aumid,
            name: raw.source.name,
        },
    }
}

/// Windows' own OCR, for reading text in copied pictures.
struct WinOcr;

impl deskmate_clipboard::Ocr for WinOcr {
    fn recognize(&self, png: &[u8]) -> Result<String, deskmate_clipboard::OcrError> {
        use deskmate_platform::ocr::{OcrError, recognize_png};
        recognize_png(png).map_err(|e| match e {
            OcrError::Unavailable(m) => deskmate_clipboard::OcrError::Unavailable(m),
            OcrError::Failed(m) => deskmate_clipboard::OcrError::Failed(m),
        })
    }
}

fn clipboard_config(settings: &Settings) -> Config {
    let c = &settings.clipboard;
    Config {
        rules: Rules {
            excluded_apps: c.excluded_apps.clone(),
            secret_rule: c.secret_rule,
            max_image_bytes: u64::from(c.max_image_mb) * 1024 * 1024,
        },
        retention: Retention {
            max_items: c.max_items,
            max_age_days: c.max_age_days,
        },
        ocr: c.read_picture_text,
    }
}

/// Called on the clipboard worker thread after every change. Several changes
/// in quick succession are folded into one refresh.
fn on_history_changed() {
    static PENDING: AtomicBool = AtomicBool::new(false);
    if PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = slint::invoke_from_event_loop(|| {
        PENDING.store(false, Ordering::Release);
        with_app(|app| {
            if app.popup.as_ref().is_some_and(Popup::is_visible) {
                popup::refresh(app);
            }
            app.refresh_clipboard_info();
        });
    });
}

fn toggle_pause(app: &mut App) {
    if app.clipboard.paused_for().is_some() {
        app.clipboard.pause(None);
        app.pause_timer.stop();
    } else {
        app.clipboard.pause(Some(PAUSE_FOR));
        app.pause_timer
            .start(slint::TimerMode::SingleShot, PAUSE_FOR, || {
                with_app(|app| app.refresh_clipboard_info());
            });
    }
    app.refresh_clipboard_info();
}

impl App {
    /// Registers the hotkeys from the settings, recording any problems for the UI.
    fn apply_hotkeys(&mut self) {
        let popup = self.settings.clipboard.effective_popup_hotkey();
        self.popup_hotkey_status = self
            .register(HOTKEY_ID_POPUP, HotkeyAction::ClipboardPopup, Some(popup))
            .map(|()| format!("Press {popup} anywhere."));
        if self.popup_hotkey_status.is_err() && self.settings.clipboard.replace_win_v {
            self.popup_hotkey_status = Err(if win_v::is_released() {
                "Windows still owns Win+V. Sign out and back in, or turn \"Replace Windows clipboard\" off and on again.".into()
            } else {
                "Windows owns Win+V. Turn \"Replace Windows clipboard\" off and on again to free it.".into()
            });
        }
        let plain = self.settings.clipboard.plain_text_hotkey;
        self.plain_hotkey_status = self
            .register(HOTKEY_ID_PLAIN, HotkeyAction::PastePlainText, plain)
            .map(|()| {
                plain
                    .map(|k| format!("Press {k} to paste what you copied as plain text."))
                    .unwrap_or_default()
            });
    }

    /// (Re)registers one hotkey, or just unregisters it when `hotkey` is `None`.
    pub(crate) fn register(
        &mut self,
        id: i32,
        action: HotkeyAction,
        hotkey: Option<Hotkey>,
    ) -> Result<(), String> {
        self.platform.unregister_hotkey(id);
        let Some(hotkey) = hotkey else {
            self.hotkeys.remove(&action);
            return Ok(());
        };
        self.hotkeys
            .assign(action, hotkey)
            .map_err(|e| e.to_string())?;
        self.platform
            .register_hotkey(id, hotkey)
            .map_err(|e| e.to_string())
    }

    /// Matches the clipboard listener and tray to whether the Clipboard module runs.
    fn sync_clipboard(&mut self) {
        let on = self.clipboard.is_running();
        self.platform.set_clipboard_listener(on);
        self.tray.set_clipboard_on(on);
        self.refresh_clipboard_info();
    }

    /// Updates the parts of the UI that show clipboard state.
    pub(crate) fn refresh_clipboard_info(&self) {
        let paused = self.clipboard.paused_for();
        self.tray.set_paused(paused.is_some());
        let Some(w) = &self.settings_window else {
            return;
        };
        w.set_paused_text(
            paused
                .map(|d| {
                    format!(
                        "Paused. Recording resumes in {} min.",
                        d.as_secs().div_ceil(60)
                    )
                })
                .unwrap_or_default()
                .into(),
        );
        w.set_history_stats(
            match self.clipboard.stats() {
                Ok(s) => format!(
                    "{} items ({:.1} MB), {} pinned. Pinned items are kept unless you choose otherwise.",
                    s.items,
                    s.bytes as f64 / 1_048_576.0,
                    s.pinned
                ),
                Err(e) => e.to_string(),
            }
            .into(),
        );
    }

    pub(crate) fn refresh_window(&self) {
        let Some(w) = &self.settings_window else {
            return;
        };
        let state = autostart::state(&self.exe);
        w.set_start_at_login(state == AutostartState::On);
        w.set_start_at_login_note(
            match state {
                AutostartState::On | AutostartState::Off => "",
                AutostartState::DisabledByWindows => {
                    "Turned off in Task Manager or Settings. Switch on to start Deskmate at sign-in again."
                }
                AutostartState::PointsElsewhere(_) => {
                    "The startup entry points to a different copy of Deskmate. Switch on to use this one."
                }
            }
            .into(),
        );
        w.set_appearance(self.settings.appearance.index());
        w.set_clipboard_enabled(self.settings.modules.clipboard);
        w.set_layouts_enabled(self.settings.modules.layouts);
        w.set_startup_enabled(self.settings.modules.startup);

        let c = &self.settings.clipboard;
        w.set_popup_hotkey(c.effective_popup_hotkey().to_string().into());
        let (status, ok) = split_status(&self.popup_hotkey_status);
        w.set_popup_hotkey_status(status.into());
        w.set_popup_hotkey_ok(ok);
        w.set_plain_hotkey(
            c.plain_text_hotkey
                .map(|k| k.to_string())
                .unwrap_or_default()
                .into(),
        );
        let (status, ok) = split_status(&self.plain_hotkey_status);
        w.set_plain_hotkey_status(status.into());
        w.set_plain_hotkey_ok(ok);
        w.set_next_hotkey(c.paste_next_hotkey.to_string().into());
        w.set_next_hotkey_error(self.next_hotkey_error.clone().into());
        w.set_replace_win_v(c.replace_win_v);
        let (win_v_text, win_v_warn) = self.win_v_status.clone().unwrap_or_default();
        w.set_win_v_status(win_v_text.into());
        w.set_win_v_warning(win_v_warn);
        w.set_win_v_busy(self.win_v_busy);
        w.set_max_items_index(nearest(&MAX_ITEMS, c.max_items));
        w.set_max_age_index(
            MAX_AGE_DAYS
                .iter()
                .position(|d| *d == c.max_age_days)
                .unwrap_or(0) as i32,
        );
        w.set_max_image_index(nearest(&MAX_IMAGE_MB, c.max_image_mb));
        w.set_secret_rule(c.secret_rule);
        w.set_read_picture_text(c.read_picture_text);
        let apps: Vec<SharedString> = c.excluded_apps.iter().map(SharedString::from).collect();
        w.set_excluded_apps(ModelRc::new(VecModel::from(apps)));

        w.set_version(deskmate_core::VERSION.into());
        w.set_data_folder(self.paths.root().display().to_string().into());
        w.set_storage_info(self.storage_info.clone().into());
        w.set_memory_info(memory_text().into());
        w.set_crash_reports(self.settings.crash_reports != Some(false));
        w.set_crash_info(crash_info(&self.paths).into());
        updates::refresh(self);
        w.set_status_text(self.status_text().into());
        apply_theme(&w.global::<Theme>());
        self.refresh_clipboard_info();
        layouts_ui::refresh(self);
        startup_ui::refresh(self);
    }

    /// One line for the window's status bar.
    fn status_text(&self) -> String {
        let on = ModuleId::ALL
            .iter()
            .filter(|id| self.settings.modules.is_enabled(**id))
            .count();
        let hotkey = match &self.popup_hotkey_status {
            Ok(_) => format!("{} ready", self.settings.clipboard.effective_popup_hotkey()),
            Err(_) => "Clipboard hotkey unavailable".to_string(),
        };
        let memory = process::memory_usage()
            .map(|m| format!(" · {:.1} MB in use", m.private_bytes as f64 / 1_048_576.0))
            .unwrap_or_default();
        format!(
            "{on} of {} features on · {hotkey}{memory}",
            ModuleId::ALL.len()
        )
    }

    pub(crate) fn save_settings(&self) {
        if let Err(e) = self.settings.save(&self.paths.settings_file()) {
            tracing::error!("couldn't save settings: {e}");
        }
    }

    /// Saves the settings and passes the clipboard part to the worker.
    fn clipboard_settings_changed(&mut self) {
        self.save_settings();
        self.clipboard.configure(clipboard_config(&self.settings));
        self.refresh_window();
    }
}

fn split_status(status: &Result<String, String>) -> (String, bool) {
    match status {
        Ok(s) => (s.clone(), true),
        Err(s) => (s.clone(), false),
    }
}

/// Index of the option closest to `value`.
fn nearest(options: &[u32], value: u32) -> i32 {
    options
        .iter()
        .enumerate()
        .min_by_key(|(_, o)| o.abs_diff(value))
        .map_or(0, |(i, _)| i as i32)
}

/// Shows the settings window, creating it if needed, optionally on a given page.
pub(crate) fn open_settings(page: Option<i32>) {
    let window = with_app(|app| {
        if app.settings_window.is_none() {
            match create_settings_window() {
                Ok(w) => app.settings_window = Some(w),
                Err(e) => {
                    tracing::error!("couldn't create the settings window: {e}");
                    return None;
                }
            }
            app.refresh_window();
            app.memory_timer
                .start(slint::TimerMode::Repeated, Duration::from_secs(2), || {
                    with_app(|app| {
                        if let Some(w) = &app.settings_window {
                            w.set_memory_info(memory_text().into());
                            w.set_status_text(app.status_text().into());
                        }
                        app.refresh_clipboard_info();
                    });
                });
        }
        app.settings_window.as_ref().map(|w| w.clone_strong())
    })
    .flatten();
    let Some(window) = window else { return };
    if let Some(page) = page {
        window.set_page(page);
    }
    window.window().set_minimized(false);
    if let Err(e) = window.show() {
        tracing::error!("couldn't show the settings window: {e}");
    }
}

/// Turns "Start at login" on or off (restoring delayed startup items first
/// when switching off).
pub(crate) fn set_start_at_login(app: &mut App, on: bool) {
    if !on && !startup_ui::restore_before_switching_off(app, "start at login switched off") {
        app.refresh_window();
        return;
    }
    let result = if on {
        autostart::enable(&app.exe)
    } else {
        autostart::disable()
    };
    if let Err(e) = result {
        tracing::error!("couldn't change start at login: {e}");
    }
    app.settings.start_at_login = on;
    app.save_settings();
    app.refresh_window();
}

/// Switches a feature on or off, saving the choice.
pub(crate) fn set_module(app: &mut App, id: ModuleId, on: bool) {
    if app.settings.modules.is_enabled(id) == on && app.modules.running().any(|m| m == id) == on {
        return;
    }
    if id == ModuleId::Startup
        && !on
        && !startup_ui::restore_before_switching_off(app, "startup feature switched off")
    {
        app.refresh_window();
        return;
    }
    app.settings.modules.set(id, on);
    app.save_settings();
    if let Err(e) = app.modules.set_enabled(id, on) {
        tracing::error!(module = id.key(), "couldn't switch module: {e}");
        app.settings.modules.set(id, false);
        app.save_settings();
    }
    if id == ModuleId::Clipboard {
        app.sync_clipboard();
    }
    if id == ModuleId::Layouts {
        layouts_ui::apply_hotkeys(app);
    }
    if id == ModuleId::Startup {
        startup_ui::sync_usage(app);
    }
    app.refresh_window();
}

fn create_settings_window() -> anyhow::Result<SettingsWindow> {
    let w = SettingsWindow::new()?;

    w.on_start_at_login_changed(|on| {
        with_app(|app| set_start_at_login(app, on));
    });

    w.on_module_changed(|key, on| {
        let Some(id) = ModuleId::from_key(&key) else {
            return;
        };
        with_app(|app| set_module(app, id, on));
    });

    w.on_appearance_changed(|index| {
        with_app(|app| {
            app.settings.appearance = Appearance::from_index(index);
            app.save_settings();
        });
    });

    w.on_win_v_confirmed(change_win_v);

    w.on_hotkey_recorded(|which, text| {
        with_app(|app| {
            let parsed = if text.is_empty() {
                Ok(None)
            } else {
                text.parse::<Hotkey>().map(Some)
            };
            match (which.as_str(), parsed) {
                ("popup", Ok(Some(k))) => app.settings.clipboard.popup_hotkey = k,
                ("plain", Ok(k)) => app.settings.clipboard.plain_text_hotkey = k,
                ("next", Ok(Some(k))) => {
                    let c = &app.settings.clipboard;
                    app.next_hotkey_error =
                        if k == c.effective_popup_hotkey() || Some(k) == c.plain_text_hotkey {
                            format!("{k} is already used by another Deskmate shortcut.")
                        } else {
                            app.settings.clipboard.paste_next_hotkey = k;
                            String::new()
                        };
                }
                (_, Ok(_)) => return,
                (which, Err(e)) => {
                    let message = format!("{text} can't be used: {e}. Try another shortcut.");
                    if which == "popup" {
                        app.popup_hotkey_status = Err(message);
                    } else if which == "next" {
                        app.next_hotkey_error = message;
                    } else {
                        app.plain_hotkey_status = Err(message);
                    }
                    app.refresh_window();
                    return;
                }
            }
            app.save_settings();
            app.apply_hotkeys();
            app.refresh_window();
        });
    });

    w.on_history_setting_changed(|| {
        with_app(|app| {
            let Some(w) = &app.settings_window else {
                return;
            };
            let pick = |i: i32, len: usize| usize::try_from(i).unwrap_or(0).min(len - 1);
            let (items, age, image, secret, ocr) = (
                w.get_max_items_index(),
                w.get_max_age_index(),
                w.get_max_image_index(),
                w.get_secret_rule(),
                w.get_read_picture_text(),
            );
            let c = &mut app.settings.clipboard;
            c.max_items = MAX_ITEMS[pick(items, MAX_ITEMS.len())];
            c.max_age_days = MAX_AGE_DAYS[pick(age, MAX_AGE_DAYS.len())];
            c.max_image_mb = MAX_IMAGE_MB[pick(image, MAX_IMAGE_MB.len())];
            c.secret_rule = secret;
            c.read_picture_text = ocr;
            app.clipboard_settings_changed();
        });
    });

    w.on_clear_history(|include_pinned| {
        with_app(|app| {
            if let Err(e) = app.clipboard.clear(include_pinned) {
                tracing::error!("couldn't clear history: {e}");
            }
            app.refresh_clipboard_info();
        });
    });

    w.on_pause_clicked(|| with_app(toggle_pause).unwrap_or(()));

    w.on_add_excluded(|text| {
        with_app(|app| {
            let entry = text.trim().trim_matches('"').to_string();
            let apps = &mut app.settings.clipboard.excluded_apps;
            if entry.is_empty() || apps.iter().any(|a| a.eq_ignore_ascii_case(&entry)) {
                return;
            }
            apps.push(entry);
            app.clipboard_settings_changed();
        });
    });

    w.on_remove_excluded(|index| {
        with_app(|app| {
            let apps = &mut app.settings.clipboard.excluded_apps;
            if let Ok(i) = usize::try_from(index)
                && i < apps.len()
            {
                apps.remove(i);
                app.clipboard_settings_changed();
            }
        });
    });

    layouts_ui::connect(&w);
    startup_ui::connect(&w);

    w.on_open_data_folder(|| {
        with_app(|app| open_or_log(&app.paths.root().display().to_string()));
    });
    w.on_open_logs(|| {
        with_app(|app| open_or_log(&app.paths.logs_dir().display().to_string()));
    });
    w.on_open_repository(|| open_or_log(REPOSITORY_URL));
    w.on_open_privacy(|| open_or_log(crate::welcome::PRIVACY_URL));
    w.on_show_welcome(|| with_app(crate::welcome::show).unwrap_or(()));
    w.on_check_updates_now(|| with_app(updates::check).unwrap_or(()));
    w.on_restart_to_update(|| with_app(updates::restart_to_update).unwrap_or(()));
    w.on_check_updates_changed(|on| {
        with_app(|app| {
            app.settings.updates.check_automatically = on;
            app.save_settings();
            updates::schedule(app);
            updates::refresh(app);
        });
    });
    w.on_crash_reports_changed(|on| {
        with_app(|app| {
            app.settings.crash_reports = Some(on);
            app.save_settings();
        });
    });
    w.on_open_crashes(|| {
        with_app(|app| {
            let dir = app.paths.crashes_dir();
            let _ = std::fs::create_dir_all(&dir);
            open_or_log(&dir.display().to_string());
        });
    });

    // Closing the window frees it; Deskmate keeps running in the tray.
    w.window().on_close_requested(|| {
        slint::Timer::single_shot(Duration::ZERO, || {
            with_app(|app| {
                app.memory_timer.stop();
                app.settings_window = None;
            });
        });
        slint::CloseRequestResponse::HideWindow
    });
    Ok(w)
}

/// Takes Win+V from Windows (`take == true`) or gives it back, restarting
/// Explorer on a background thread so the change applies now.
fn change_win_v(take: bool) {
    let started = with_app(|app| {
        if app.win_v_busy {
            return false;
        }
        let changed = if take {
            win_v::release()
        } else {
            win_v::restore()
        };
        if let Err(e) = changed {
            app.win_v_status = Some((format!("Couldn't change the Windows setting: {e}"), true));
            app.refresh_window();
            return false;
        }
        app.settings.clipboard.replace_win_v = take;
        app.save_settings();
        if !take {
            // Back to Ctrl+Shift+V straight away; Windows gets Win+V after the restart.
            app.apply_hotkeys();
        }
        app.win_v_busy = true;
        app.win_v_status = Some(("Restarting Explorer…".into(), false));
        app.refresh_window();
        true
    })
    .unwrap_or(false);
    if !started {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("deskmate-explorer".into())
        .spawn(move || {
            let result = win_v::restart_explorer().map_err(|e| e.to_string());
            let _ = slint::invoke_from_event_loop(move || finish_win_v_change(take, result));
        });
    if let Err(e) = spawned {
        finish_win_v_change(take, Err(e.to_string()));
    }
}

fn finish_win_v_change(take: bool, restart: Result<(), String>) {
    with_app(|app| {
        app.win_v_busy = false;
        if take {
            app.apply_hotkeys();
            let registered = app.popup_hotkey_status.is_ok();
            // M0 spike 1: does DisabledHotkeys + RegisterHotKey work on this PC?
            tracing::info!(
                registered,
                explorer_restarted = restart.is_ok(),
                restart_error = restart.as_ref().err().map_or("", String::as_str),
                "Win+V takeover result"
            );
            app.win_v_status = Some(match (&restart, registered) {
                (_, true) => ("Win+V now opens Deskmate. Windows' own clipboard history still works from the Settings app.".into(), false),
                (Err(e), false) => (e.clone(), true),
                (Ok(()), false) => (
                    "Explorer restarted but Windows kept Win+V. Please report this; Deskmate will need its fallback method on this PC.".into(),
                    true,
                ),
            });
        } else {
            app.win_v_status = Some(match &restart {
                Ok(()) => ("Win+V is back with Windows.".into(), false),
                Err(e) => (
                    format!("Win+V goes back to Windows after you sign out and in. ({e})"),
                    true,
                ),
            });
        }
        app.refresh_window();
    });
}

fn on_platform_event(event: PlatformEvent) {
    match event {
        PlatformEvent::Hotkey {
            id: HOTKEY_ID_POPUP,
            pressed_at,
        } => {
            tracing::debug!("clipboard hotkey pressed");
            with_app(|app| popup::toggle(app, true, Some(pressed_at)));
        }
        PlatformEvent::Hotkey {
            id: HOTKEY_ID_PLAIN,
            ..
        } => {
            with_app(popup::paste_plain_text);
        }
        PlatformEvent::Hotkey {
            id: crate::paste_queue::HOTKEY_ID_PASTE_NEXT,
            ..
        } => {
            with_app(crate::paste_queue::hotkey_pressed);
        }
        PlatformEvent::Hotkey { id, .. } => {
            if !with_app(|app| layouts_ui::hotkey_pressed(app, id)).unwrap_or(false) {
                tracing::warn!(id, "unknown hotkey id");
            }
        }
        PlatformEvent::DisplayChanged => {
            tracing::info!("display configuration changed");
            with_app(|app| {
                app.layouts.display_changed();
                layouts_ui::refresh(app);
            });
        }
        PlatformEvent::SecondInstance => open_settings(None),
        PlatformEvent::ThemeChanged => {
            with_app(|app| {
                if let Some(w) = &app.settings_window {
                    apply_theme(&w.global::<Theme>());
                }
            });
        }
        // Handled on the platform thread (see `try_run`).
        PlatformEvent::ClipboardChanged(_)
        | PlatformEvent::Foreground { .. }
        | PlatformEvent::SessionLocked(_) => {}
    }
}

fn on_app_event(event: AppEvent) {
    match event {
        AppEvent::ModuleFailed { module, error } => {
            tracing::error!(module = module.key(), %error, "module failed");
            with_app(|app| {
                let _ = app.modules.set_enabled(module, false);
                app.sync_clipboard();
                layouts_ui::apply_hotkeys(app);
                app.refresh_window();
            });
        }
        other => tracing::debug!(?other, "app event"),
    }
}

/// `--restore-startup`: hands every delayed item back to Windows.
pub(crate) fn restore_startup(paths: &AppPaths) -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    let system = WinSystem::new(&exe);
    let restored = deskmate_startup::restore_all_in(&system, &paths.startup_dir())?;
    tracing::info!(
        restored,
        "restored delayed startup items (--restore-startup)"
    );
    println!("Switched {restored} delayed startup item(s) back on.");
    Ok(())
}

/// Makes the Run entry match the settings where that's clearly what the user wants:
/// on first run, and when the entry points at an old copy of Deskmate. It never
/// overrides a choice made in Task Manager.
fn reconcile_autostart(settings: &Settings, exe: &Path, first_run: bool) {
    if !settings.start_at_login {
        return;
    }
    let state = autostart::state(exe);
    // Debug builds don't add themselves at first run, so development copies
    // don't end up starting with Windows.
    let enable = match state {
        AutostartState::Off => first_run && !cfg!(debug_assertions),
        AutostartState::PointsElsewhere(_) => !cfg!(debug_assertions),
        AutostartState::On | AutostartState::DisabledByWindows => false,
    };
    if enable {
        match autostart::enable(exe) {
            Ok(()) => tracing::info!("start at login turned on"),
            Err(e) => tracing::warn!("couldn't turn on start at login: {e}"),
        }
    }
}

/// Opens the encrypted database once, creating it (and its key) on first run
/// and bringing the schema up to date. Modules then open their own connections
/// with the returned opener. Also returns a line for the About page.
fn open_database(paths: &AppPaths) -> (Option<DatabaseOpener>, String) {
    match try_open_database(paths) {
        Ok((db, key)) => {
            let info = format!(
                "Encrypted with SQLCipher {} · schema v{}",
                db.cipher_version().unwrap_or_default(),
                db.schema_version().unwrap_or_default()
            );
            tracing::info!("{info}");
            (Some(DatabaseOpener::new(paths.database_file(), key)), info)
        }
        Err(e) => {
            tracing::error!("database unavailable: {e:#}");
            (None, format!("Not available: {e}"))
        }
    }
}

fn try_open_database(paths: &AppPaths) -> anyhow::Result<(Database, DbKey)> {
    let (key, created) = DbKey::load_or_create(&paths.key_file(), &Dpapi)?;
    if created {
        tracing::info!("created a new database key");
    }
    let db_file = paths.database_file();
    let db = match Database::open(&db_file, &key) {
        Err(StorageError::WrongKeyOrNotADatabase) => {
            // The key can't open the file (for example, the key file was deleted,
            // or the profile was restored onto another PC). The history can't be
            // read any more, but keep the file rather than delete someone's data.
            let suffix = format!("unreadable-{}", unix_seconds());
            for ext in ["", "-wal", "-shm"] {
                let from = PathBuf::from(format!("{}{ext}", db_file.display()));
                if from.exists() {
                    let to = PathBuf::from(format!("{}.{suffix}{ext}", db_file.display()));
                    std::fs::rename(&from, &to)?;
                }
            }
            tracing::warn!(%suffix, "database couldn't be unlocked; set it aside and started a new one");
            Database::open(&db_file, &key)?
        }
        other => other?,
    };
    Ok((db, key))
}

/// Gives a window the Windows accent colour (light/dark mode itself is
/// followed by Slint, or set by the Appearance setting).
pub(crate) fn apply_theme(theme: &Theme<'_>) {
    let accent = win_theme::accent();
    let color = |c: Rgb| slint::Color::from_rgb_u8(c.0, c.1, c.2);
    theme.set_accent_for_light(color(accent.light_mode));
    theme.set_accent_for_dark(color(accent.dark_mode));
    theme.set_on_accent_for_light(color(accent.light_mode.readable_foreground()));
    theme.set_on_accent_for_dark(color(accent.dark_mode.readable_foreground()));
}

/// How many crash reports are saved, for the About page.
fn crash_info(paths: &AppPaths) -> String {
    let n = std::fs::read_dir(paths.crashes_dir())
        .map(|d| {
            d.flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("crash-"))
                .count()
        })
        .unwrap_or(0);
    match n {
        0 => "None saved.".into(),
        1 => "1 saved.".into(),
        n => format!("{n} saved."),
    }
}

fn memory_text() -> String {
    match process::memory_usage() {
        Ok(m) => format!(
            "{:.1} MB private · {:.1} MB working set (target when idle: under 30 MB private)",
            m.private_bytes as f64 / 1_048_576.0,
            m.working_set as f64 / 1_048_576.0
        ),
        Err(e) => format!("Unavailable: {e}"),
    }
}

/// Logs memory use once, after startup has settled (M0 spike: idle memory).
fn log_memory_after(delay: Duration) {
    slint::Timer::single_shot(delay, || {
        if let Ok(m) = process::memory_usage() {
            tracing::info!(
                private_mb = format!("{:.1}", m.private_bytes as f64 / 1_048_576.0),
                working_set_mb = format!("{:.1}", m.working_set as f64 / 1_048_576.0),
                "memory after startup"
            );
        }
    });
}

pub(crate) fn open_or_log(target: &str) {
    if let Err(e) = shell::open(target) {
        tracing::warn!("{e}");
    }
}
