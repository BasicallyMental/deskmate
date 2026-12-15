//! The platform thread: one background thread with a hidden window that receives
//! the Windows messages Deskmate needs (global hotkeys, display changes, and later
//! clipboard updates and WinEvent hooks), and forwards them as [`PlatformEvent`]s.
//!
//! The window is a hidden *top-level* window, not a message-only window, because
//! message-only windows don't receive broadcasts such as `WM_DISPLAYCHANGE`.

use std::cell::RefCell;
use std::thread::JoinHandle;
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender};
use deskmate_core::hotkey::Hotkey;
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};

use crate::clipboard::{self, ClipFormat, RawClipboard, WriteOptions};
use windows::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, ERROR_HOTKEY_ALREADY_REGISTERED, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_SYSTEM_FOREGROUND,
    FindWindowW, GetMessageW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_CLIPBOARDUPDATE, WM_CLOSE,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_HOTKEY, WM_SETTINGCHANGE, WM_WTSSESSION_CHANGE, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{PCWSTR, w};

const CLASS_NAME: PCWSTR = w!("Deskmate.PlatformWindow");
/// "A command is waiting in the channel."
const WM_APP_COMMAND: u32 = WM_APP + 1;
/// Posted by a second Deskmate.exe to ask this one to show itself.
const WM_APP_SHOW: u32 = WM_APP + 2;
/// `WM_WTSSESSION_CHANGE` reasons.
const WTS_SESSION_LOCK: usize = 7;
const WTS_SESSION_UNLOCK: usize = 8;

/// Events from Windows, delivered on the platform thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformEvent {
    /// The hotkey registered with this id was pressed. `pressed_at` is when
    /// Windows delivered it, for measuring how fast Deskmate responds.
    Hotkey { id: i32, pressed_at: Instant },
    /// Monitors were added, removed, or changed resolution.
    DisplayChanged,
    /// Another Deskmate.exe was started and asked this one to come forward.
    SecondInstance,
    /// The Windows accent colour or light/dark setting changed.
    ThemeChanged,
    /// The clipboard changed (only while the listener is on).
    ClipboardChanged(Box<RawClipboard>),
    /// Another app came to the front (only while watching): the path of its
    /// program, if Deskmate may see it.
    Foreground { program: Option<String> },
    /// The session was locked or unlocked (only while watching the foreground).
    SessionLocked(bool),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HotkeyError {
    #[error("{0} is already used by another app")]
    InUse(Hotkey),
    #[error("Windows refused {hotkey}: {message}")]
    Other { hotkey: Hotkey, message: String },
    #[error("the platform thread has stopped")]
    ThreadGone,
}

enum Command {
    RegisterHotkey {
        id: i32,
        hotkey: Hotkey,
        reply: Sender<Result<(), HotkeyError>>,
    },
    UnregisterHotkey {
        id: i32,
    },
    ClipboardListener(bool),
    WatchForeground(bool),
    WriteClipboard {
        formats: Vec<ClipFormat>,
        options: WriteOptions,
        reply: Sender<anyhow::Result<()>>,
    },
    ReadPlainText {
        reply: Sender<Option<String>>,
    },
}

type EventHandler = Box<dyn Fn(PlatformEvent) + Send>;

struct ThreadState {
    on_event: EventHandler,
    commands: Receiver<Command>,
    /// The foreground WinEvent hook, while watching.
    foreground_hook: Option<HWINEVENTHOOK>,
}

thread_local! {
    static STATE: RefCell<Option<ThreadState>> = const { RefCell::new(None) };
}

/// Handle to the running platform thread. Dropping it stops the thread.
#[derive(Debug)]
pub struct PlatformThread {
    /// The hidden window, as an integer because `HWND` isn't `Send`.
    hwnd: isize,
    commands: Sender<Command>,
    join: Option<JoinHandle<()>>,
}

impl PlatformThread {
    /// Starts the thread. `on_event` runs on the platform thread for every event,
    /// so it should only hand the event on (e.g. to the UI thread) and return.
    pub fn spawn(on_event: impl Fn(PlatformEvent) + Send + 'static) -> anyhow::Result<Self> {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<anyhow::Result<isize>>(1);
        let on_event: EventHandler = Box::new(on_event);
        let join = std::thread::Builder::new()
            .name("deskmate-platform".into())
            .spawn(move || {
                STATE.with(|s| {
                    *s.borrow_mut() = Some(ThreadState {
                        on_event,
                        commands: cmd_rx,
                        foreground_hook: None,
                    })
                });
                match create_window() {
                    Ok(hwnd) => {
                        let _ = ready_tx.send(Ok(hwnd.0 as isize));
                        run_message_loop();
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
                STATE.with(|s| s.borrow_mut().take());
            })?;
        let hwnd = ready_rx.recv()??;
        tracing::debug!("platform thread started");
        Ok(Self {
            hwnd,
            commands: cmd_tx,
            join: Some(join),
        })
    }

    /// Registers a global hotkey under `id`. Blocks until Windows answers.
    pub fn register_hotkey(&self, id: i32, hotkey: Hotkey) -> Result<(), HotkeyError> {
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        self.send(Command::RegisterHotkey {
            id,
            hotkey,
            reply: reply_tx,
        })?;
        reply_rx.recv().map_err(|_| HotkeyError::ThreadGone)?
    }

    /// Unregisters the hotkey with `id` (no-op if none).
    pub fn unregister_hotkey(&self, id: i32) {
        let _ = self.send(Command::UnregisterHotkey { id });
    }

    /// Starts or stops watching the clipboard. While on, every change is read
    /// and delivered as [`PlatformEvent::ClipboardChanged`].
    pub fn set_clipboard_listener(&self, on: bool) {
        let _ = self.send(Command::ClipboardListener(on));
    }

    /// Starts or stops watching which app is in front, and whether the
    /// session is locked: [`PlatformEvent::Foreground`] and
    /// [`PlatformEvent::SessionLocked`]. This is an out-of-process WinEvent
    /// hook: it sees which window came to the front, never any input.
    pub fn watch_foreground(&self, on: bool) {
        let _ = self.send(Command::WatchForeground(on));
    }

    /// Replaces the clipboard's contents. Blocks until done.
    pub fn write_clipboard(
        &self,
        formats: Vec<ClipFormat>,
        options: WriteOptions,
    ) -> anyhow::Result<()> {
        let (reply, rx) = crossbeam_channel::bounded(1);
        self.send(Command::WriteClipboard {
            formats,
            options,
            reply,
        })?;
        rx.recv()
            .map_err(|_| anyhow::anyhow!("the platform thread has stopped"))?
    }

    /// The plain text on the clipboard now, if any.
    pub fn read_clipboard_text(&self) -> Option<String> {
        let (reply, rx) = crossbeam_channel::bounded(1);
        self.send(Command::ReadPlainText { reply }).ok()?;
        rx.recv().ok().flatten()
    }

    fn send(&self, command: Command) -> Result<(), HotkeyError> {
        self.commands
            .send(command)
            .map_err(|_| HotkeyError::ThreadGone)?;
        // SAFETY: posting to our own window; a stale handle only makes the call fail.
        unsafe { PostMessageW(Some(self.hwnd()), WM_APP_COMMAND, WPARAM(0), LPARAM(0)) }
            .map_err(|_| HotkeyError::ThreadGone)
    }

    fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut _)
    }
}

impl Drop for PlatformThread {
    fn drop(&mut self) {
        // SAFETY: as in `send`.
        let _ = unsafe { PostMessageW(Some(self.hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// If another Deskmate is running in this session, asks it to show itself and
/// returns `true`.
pub fn signal_running_instance() -> bool {
    // SAFETY: plain lookup by our own class name.
    let Ok(hwnd) = (unsafe { FindWindowW(CLASS_NAME, PCWSTR::null()) }) else {
        return false;
    };
    // SAFETY: posting a private message to a window of our own class.
    unsafe { PostMessageW(Some(hwnd), WM_APP_SHOW, WPARAM(0), LPARAM(0)) }.is_ok()
}

fn create_window() -> anyhow::Result<HWND> {
    // SAFETY: standard window class registration and creation with static strings.
    // The window is never shown.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        // The class outlives the thread, so a restarted platform thread finds it registered.
        if RegisterClassW(&class) == 0 {
            let error = windows::core::Error::from_thread();
            if error.code() != ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
                return Err(error.into());
            }
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS_NAME,
            w!("Deskmate"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        Ok(hwnd)
    }
}

fn run_message_loop() {
    let mut msg = MSG::default();
    // SAFETY: standard message loop on the thread that owns the window.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn emit(event: PlatformEvent) {
    STATE.with(|s| {
        if let Some(state) = s.borrow().as_ref() {
            (state.on_event)(event);
        }
    });
}

fn run_commands(hwnd: HWND) {
    let commands: Vec<Command> = STATE.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| st.commands.try_iter().collect())
            .unwrap_or_default()
    });
    for command in commands {
        match command {
            Command::RegisterHotkey { id, hotkey, reply } => {
                let mods = HOT_KEY_MODIFIERS(hotkey.modifiers.bits()) | MOD_NOREPEAT;
                // SAFETY: registering on our own window from its owning thread.
                let result = unsafe { RegisterHotKey(Some(hwnd), id, mods, hotkey.key.vk()) }
                    .map_err(|e| {
                        if e.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult() {
                            HotkeyError::InUse(hotkey)
                        } else {
                            HotkeyError::Other {
                                hotkey,
                                message: e.message(),
                            }
                        }
                    });
                match &result {
                    Ok(()) => tracing::info!(%hotkey, id, "hotkey registered"),
                    Err(e) => tracing::warn!(%hotkey, id, error = %e, "hotkey not registered"),
                }
                let _ = reply.send(result);
            }
            Command::UnregisterHotkey { id } => {
                // SAFETY: as above; failure just means it wasn't registered.
                let _ = unsafe { UnregisterHotKey(Some(hwnd), id) };
            }
            Command::ClipboardListener(on) => {
                // SAFETY: (un)subscribing our own window from its owning thread.
                // Removing a listener that isn't there just fails harmlessly.
                let result = unsafe {
                    if on {
                        AddClipboardFormatListener(hwnd)
                    } else {
                        RemoveClipboardFormatListener(hwnd)
                    }
                };
                match result {
                    Ok(()) => tracing::info!(on, "clipboard listener changed"),
                    Err(e) if on => tracing::error!("couldn't watch the clipboard: {e}"),
                    Err(_) => {}
                }
            }
            Command::WatchForeground(on) => watch_foreground(hwnd, on),
            Command::WriteClipboard {
                formats,
                options,
                reply,
            } => {
                let _ = reply.send(clipboard::write(hwnd, &formats, options));
            }
            Command::ReadPlainText { reply } => {
                let _ = reply.send(clipboard::read_plain_text(hwnd));
            }
        }
    }
}

fn watch_foreground(hwnd: HWND, on: bool) {
    let current = STATE.with(|s| s.borrow().as_ref().and_then(|st| st.foreground_hook));
    match (on, current) {
        (true, None) => {
            // SAFETY: an out-of-context hook delivered to this thread's message
            // loop; the callback is a plain function that lives forever.
            let hook = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(on_foreground),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if hook.is_invalid() {
                tracing::warn!("couldn't watch which app is in front");
                return;
            }
            // SAFETY: registering our own window; undone when watching stops.
            if let Err(e) = unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) }
            {
                tracing::debug!("no lock notifications: {e}");
            }
            STATE.with(|s| {
                if let Some(st) = s.borrow_mut().as_mut() {
                    st.foreground_hook = Some(hook);
                }
            });
            tracing::info!("watching which app is in front");
        }
        (false, Some(hook)) => {
            // SAFETY: the hook was set by this thread and is removed once.
            unsafe {
                let _ = UnhookWinEvent(hook);
                let _ = WTSUnRegisterSessionNotification(hwnd);
            }
            STATE.with(|s| {
                if let Some(st) = s.borrow_mut().as_mut() {
                    st.foreground_hook = None;
                }
            });
            tracing::info!("stopped watching which app is in front");
        }
        _ => {}
    }
}

extern "system" fn on_foreground(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    if hwnd.is_invalid() {
        return;
    }
    emit(PlatformEvent::Foreground {
        program: crate::desktop::window_program(hwnd),
    });
}

/// `WM_SETTINGCHANGE` carries the name of what changed; accent and light/dark
/// changes arrive as "ImmersiveColorSet".
fn is_theme_change(lparam: LPARAM) -> bool {
    if lparam.0 == 0 {
        return false;
    }
    // SAFETY: for WM_SETTINGCHANGE a non-zero lParam points to a NUL-terminated
    // UTF-16 string owned by the sender for the duration of the message.
    let name = unsafe { PCWSTR(lparam.0 as *const u16).to_string() };
    name.is_ok_and(|n| n == "ImmersiveColorSet")
}

extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => emit(PlatformEvent::Hotkey {
            id: wparam.0 as i32,
            pressed_at: Instant::now(),
        }),
        WM_DISPLAYCHANGE => emit(PlatformEvent::DisplayChanged),
        WM_APP_SHOW => emit(PlatformEvent::SecondInstance),
        WM_SETTINGCHANGE if is_theme_change(lparam) => emit(PlatformEvent::ThemeChanged),
        WM_CLIPBOARDUPDATE => {
            if let Some(raw) = clipboard::read(hwnd) {
                emit(PlatformEvent::ClipboardChanged(Box::new(raw)));
            }
        }
        WM_WTSSESSION_CHANGE => match wparam.0 {
            WTS_SESSION_LOCK => emit(PlatformEvent::SessionLocked(true)),
            WTS_SESSION_UNLOCK => emit(PlatformEvent::SessionLocked(false)),
            _ => {}
        },
        WM_APP_COMMAND => run_commands(hwnd),
        WM_CLOSE => {
            watch_foreground(hwnd, false);
            // SAFETY: destroying our own window on its owning thread.
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        WM_DESTROY => {
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
        }
        // SAFETY: default handling for every other message.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // One test, because `signal_running_instance` finds *any* platform window in
    // the process, so parallel tests would steal each other's messages.
    #[test]
    fn hotkeys_second_instance_and_restart() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let thread = PlatformThread::spawn(move |e| {
            let _ = tx.send(e);
        })
        .unwrap();

        let hotkey: Hotkey = "Ctrl+Alt+Shift+F12".parse().unwrap();
        thread.register_hotkey(1, hotkey).unwrap();
        // The same combination can't be registered twice.
        assert_eq!(
            thread.register_hotkey(2, hotkey),
            Err(HotkeyError::InUse(hotkey))
        );
        thread.unregister_hotkey(1);
        thread.register_hotkey(2, hotkey).unwrap();

        assert!(signal_running_instance());
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(PlatformEvent::SecondInstance)
        );

        // Clipboard: our own writes are read back but flagged as Deskmate's.
        thread.set_clipboard_listener(true);
        thread
            .write_clipboard(
                vec![ClipFormat::UnicodeText("Deskmate test ✓".into())],
                WriteOptions::default(),
            )
            .unwrap();
        assert_eq!(
            thread.read_clipboard_text().as_deref(),
            Some("Deskmate test ✓")
        );
        let changed = loop {
            match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                PlatformEvent::ClipboardChanged(raw) => break raw,
                _ => continue,
            }
        };
        assert!(changed.from_deskmate);
        assert_eq!(changed.text, None, "own writes aren't read");
        thread.set_clipboard_listener(false);

        // Watching the foreground can be switched on and off (and is undone
        // when the thread stops).
        thread.watch_foreground(true);
        thread.watch_foreground(true);
        thread.watch_foreground(false);
        thread.watch_foreground(true);

        drop(thread); // must not hang
        assert!(!signal_running_instance(), "window should be gone");

        // The thread can be started again in the same process.
        let again = PlatformThread::spawn(|_| {}).unwrap();
        again.register_hotkey(1, hotkey).unwrap();
    }
}
