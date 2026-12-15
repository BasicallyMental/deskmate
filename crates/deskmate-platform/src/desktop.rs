//! Monitors and app windows, for Layouts: listing them, and moving windows.
//!
//! Coordinates are physical screen pixels (the app is Per-Monitor-V2 DPI aware).
//! Nothing here sends messages to other apps' windows, so a hung app can't
//! block Deskmate: titles are read with `InternalGetWindowText`, and windows
//! are moved with `WPF_ASYNCWINDOWPLACEMENT`, which hands the move to the
//! window's own thread.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Mutex;

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MONITORINFOEXW, MonitorFromRect, MonitorFromWindow,
};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetClassNameW, GetWindow,
    GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId,
    InternalGetWindowText, IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
    MONITORINFOF_PRIMARY, SW_SHOWMAXIMIZED, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE,
    SetWindowPlacement, WINDOWPLACEMENT, WPF_ASYNCWINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows::core::BOOL;

use crate::process::{self, ProcessInfo};
use crate::window::ScreenRect;

/// A connected monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorDesc {
    /// The monitor's device path, stable across reconnects; the GDI name
    /// (`\\.\DISPLAY1`) if Windows doesn't say.
    pub id: String,
    /// e.g. "DELL U2720Q", or "Display 1".
    pub name: String,
    pub rect: ScreenRect,
    pub work: ScreenRect,
    pub dpi: u32,
    pub primary: bool,
    gdi_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowState {
    Normal,
    Minimized,
    Maximized,
}

/// An ordinary app window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowDesc {
    pub handle: isize,
    pub pid: u32,
    /// The app. For Store apps this is the app inside `ApplicationFrameHost`.
    pub app: ProcessInfo,
    pub class: String,
    pub title: String,
    /// Where the window is, or for a minimised or maximised one, where it
    /// goes when restored.
    pub rect: ScreenRect,
    pub state: WindowState,
    pub restore_maximized: bool,
    /// Id of the monitor it's on (see [`MonitorDesc::id`]).
    pub monitor: String,
    /// Runs as administrator, above Deskmate.
    pub elevated: bool,
    pub hung: bool,
}

fn rect(r: RECT) -> ScreenRect {
    ScreenRect::from(r)
}

fn to_rect(r: ScreenRect) -> RECT {
    RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

// ---------------------------------------------------------------- monitors

/// GDI device name (`\\.\DISPLAY1`) → (friendly name, device path), from the
/// display configuration. Empty if Windows can't say (e.g. under Wine).
fn display_targets() -> HashMap<String, (String, String)> {
    let mut map = HashMap::new();
    let (mut n_paths, mut n_modes) = (0u32, 0u32);
    // SAFETY: the buffers are sized as Windows asks; each device-info request
    // is the documented struct with its header filled in.
    unsafe {
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut n_paths, &mut n_modes)
            != ERROR_SUCCESS
        {
            return map;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n_paths as usize];
        let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> = vec![core::mem::zeroed(); n_modes as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut n_paths,
            paths.as_mut_ptr(),
            &mut n_modes,
            modes.as_mut_ptr(),
            None,
        ) != ERROR_SUCCESS
        {
            return map;
        }
        for path in paths.iter().take(n_paths as usize) {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0 {
                continue;
            }
            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                    size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut target.header) != 0 {
                continue;
            }
            map.entry(wide_to_string(&source.viewGdiDeviceName))
                .or_insert((
                    wide_to_string(&target.monitorFriendlyDeviceName),
                    wide_to_string(&target.monitorDevicePath),
                ));
        }
    }
    map
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    data: LPARAM,
) -> BOOL {
    // SAFETY: `data` is the `Vec` passed by `monitors`, alive for the call.
    let list = unsafe { &mut *(data.0 as *mut Vec<HMONITOR>) };
    list.push(monitor);
    true.into()
}

fn monitor_info(monitor: HMONITOR) -> Option<MONITORINFOEXW> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: MONITORINFOEXW starts with MONITORINFO and cbSize says which it is.
    unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast::<MONITORINFO>()) }
        .as_bool()
        .then_some(info)
}

/// The monitors connected now.
pub fn monitors() -> Vec<MonitorDesc> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only pushes into `handles`, which outlives the call.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM((&raw mut handles) as isize),
        )
    };
    let targets = display_targets();
    handles
        .into_iter()
        .filter_map(|h| {
            let info = monitor_info(h)?;
            let gdi_name = wide_to_string(&info.szDevice);
            let (mut dpi, mut dpi_y) = (96u32, 96u32);
            // SAFETY: plain query into locals.
            let _ = unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) };
            let number = gdi_name.trim_start_matches(r"\\.\DISPLAY").to_string();
            let (name, id) = match targets.get(&gdi_name) {
                Some((friendly, path)) if !path.is_empty() => (
                    if friendly.is_empty() {
                        format!("Display {number}")
                    } else {
                        friendly.clone()
                    },
                    path.clone(),
                ),
                _ => (format!("Display {number}"), gdi_name.clone()),
            };
            Some(MonitorDesc {
                id,
                name,
                rect: rect(info.monitorInfo.rcMonitor),
                work: rect(info.monitorInfo.rcWork),
                dpi: dpi.max(48),
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                gdi_name,
            })
        })
        .collect()
}

// ---------------------------------------------------------------- windows

/// Classes of shell windows that look like app windows but aren't.
const SHELL_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
    "XamlExplorerHostIslandWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "ApplicationManager_ImmersiveShellWindow",
];

unsafe extern "system" fn collect_window(hwnd: HWND, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the `Vec` passed by the caller, alive for the call.
    let list = unsafe { &mut *(data.0 as *mut Vec<HWND>) };
    list.push(hwnd);
    true.into()
}

fn window_text(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: reads the title without sending a message; `buf` bounds the length.
    let len = unsafe { InternalGetWindowText(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..len.max(0) as usize])
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: as above.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..len.max(0) as usize])
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: plain query.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

/// Whether `hwnd` is a window the user thinks of as an app window: visible,
/// not cloaked (which also hides windows on other virtual desktops), not
/// owned by another window, and not a tool window or shell surface.
fn is_app_window(hwnd: HWND) -> bool {
    // SAFETY: plain queries on a window handle; stale handles just fail.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return false;
        }
        if GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
            return false;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let tool = ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0;
        if tool && ex & WS_EX_APPWINDOW.0 == 0 {
            return false;
        }
    }
    !SHELL_CLASSES.contains(&class_name(hwnd).as_str())
}

/// Initialises COM on this thread once (needed for window property stores).
fn ensure_com() {
    thread_local!(static DONE: Cell<bool> = const { Cell::new(false) });
    DONE.with(|done| {
        if !done.get() {
            // SAFETY: initialising COM for the calling thread. If it's already
            // initialised in another mode, COM still works; the result is ignored.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            done.set(true);
        }
    });
}

/// The window's own AppUserModelID, if it sets one (Store apps, and Win32
/// apps such as browsers with several profiles).
fn window_aumid(hwnd: HWND) -> Option<String> {
    ensure_com();
    // SAFETY: standard property-store read; the string Windows allocates is
    // copied and freed, and the PROPVARIANT cleared.
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        let mut value = store.GetValue(&PKEY_AppUserModel_ID).ok()?;
        let text = PropVariantToStringAlloc(&value).ok();
        let _ = PropVariantClear(&mut value);
        let text = text?;
        let result = text.to_string().ok();
        CoTaskMemFree(Some(text.0 as *const _));
        result.filter(|s| !s.is_empty())
    }
}

/// For a Store app's frame window: the process of the app inside it.
fn hosted_app_pid(frame: HWND, frame_pid: u32) -> Option<u32> {
    let mut children: Vec<HWND> = Vec::new();
    // SAFETY: the callback only pushes into `children`, which outlives the call.
    let _ = unsafe {
        EnumChildWindows(
            Some(frame),
            Some(collect_window),
            LPARAM((&raw mut children) as isize),
        )
    };
    children
        .into_iter()
        .map(pid_of)
        .find(|&pid| pid != 0 && pid != frame_pid)
}

/// What's known about a process, cached because windows are listed often.
#[derive(Clone)]
struct ProcessFacts {
    info: ProcessInfo,
    elevated: bool,
}

static PROCESS_CACHE: Mutex<Option<HashMap<u32, ProcessFacts>>> = Mutex::new(None);

fn process_facts(pid: u32, cache: &mut HashMap<u32, ProcessFacts>) -> ProcessFacts {
    cache
        .entry(pid)
        .or_insert_with(|| ProcessFacts {
            info: ProcessInfo::for_pid(pid),
            elevated: process::runs_above_us(pid),
        })
        .clone()
}

fn is_frame_host(info: &ProcessInfo) -> bool {
    info.path.as_deref().is_some_and(|p| {
        p.to_ascii_lowercase()
            .ends_with(r"\applicationframehost.exe")
    })
}

/// Converts a `WINDOWPLACEMENT` rectangle (workspace coordinates, which are
/// offset by the taskbar when it's on the top or left) to screen coordinates.
fn workspace_to_screen(r: RECT) -> ScreenRect {
    let (dx, dy) = workspace_offset(&r);
    rect(r).offset(dx, dy)
}

fn screen_to_workspace(r: ScreenRect) -> RECT {
    let raw = to_rect(r);
    let (dx, dy) = workspace_offset(&raw);
    to_rect(r.offset(-dx, -dy))
}

fn workspace_offset(r: &RECT) -> (i32, i32) {
    // SAFETY: MonitorFromRect never fails with DEFAULTTONEAREST.
    let monitor = unsafe { MonitorFromRect(r, MONITOR_DEFAULTTONEAREST) };
    monitor_info(monitor).map_or((0, 0), |i| {
        let (m, w) = (i.monitorInfo.rcMonitor, i.monitorInfo.rcWork);
        (w.left - m.left, w.top - m.top)
    })
}

/// The ordinary app windows on the current virtual desktop, front to back.
/// Deskmate's own windows are left out.
pub fn app_windows(monitors: &[MonitorDesc]) -> Vec<WindowDesc> {
    let mut handles: Vec<HWND> = Vec::new();
    // SAFETY: the callback only pushes into `handles`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(collect_window), LPARAM((&raw mut handles) as isize)) };
    let own_pid = std::process::id();
    let mut guard = PROCESS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = guard.get_or_insert_with(HashMap::new);
    let mut seen = Vec::new();
    let monitor_id = |m: HMONITOR| -> String {
        let gdi = monitor_info(m)
            .map(|i| wide_to_string(&i.szDevice))
            .unwrap_or_default();
        monitors
            .iter()
            .find(|d| d.gdi_name == gdi)
            .map_or(gdi, |d| d.id.clone())
    };

    let mut result = Vec::new();
    for hwnd in handles {
        if !is_app_window(hwnd) {
            continue;
        }
        let title = window_text(hwnd);
        let pid = pid_of(hwnd);
        if title.is_empty() || pid == 0 || pid == own_pid {
            continue;
        }
        seen.push(pid);
        let facts = process_facts(pid, cache);
        let mut app = facts.info.clone();
        if is_frame_host(&app)
            && let Some(inner) = hosted_app_pid(hwnd, pid)
        {
            seen.push(inner);
            app = process_facts(inner, cache).info;
        }
        if let Some(aumid) = window_aumid(hwnd) {
            app.aumid = Some(aumid);
        }

        let mut wp = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        // SAFETY: plain queries into properly sized locals.
        let (placed, minimized, maximized, hung) = unsafe {
            (
                GetWindowPlacement(hwnd, &mut wp).is_ok(),
                IsIconic(hwnd).as_bool(),
                IsZoomed(hwnd).as_bool(),
                IsHungAppWindow(hwnd).as_bool(),
            )
        };
        if !placed {
            continue;
        }
        let state = if minimized {
            WindowState::Minimized
        } else if maximized {
            WindowState::Maximized
        } else {
            WindowState::Normal
        };
        // A snapped window's restore rectangle is where it was before
        // snapping, so for a normal window use where it actually is.
        let rect = if state == WindowState::Normal {
            let mut r = RECT::default();
            // SAFETY: plain query into a local.
            match unsafe { GetWindowRect(hwnd, &mut r) } {
                Ok(()) => rect(r),
                Err(_) => workspace_to_screen(wp.rcNormalPosition),
            }
        } else {
            workspace_to_screen(wp.rcNormalPosition)
        };
        // A minimised window sits off-screen, so use where it will come back.
        // SAFETY: monitor lookups never fail with DEFAULTTONEAREST.
        let monitor = unsafe {
            if minimized {
                MonitorFromRect(&to_rect(rect), MONITOR_DEFAULTTONEAREST)
            } else {
                MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
            }
        };
        result.push(WindowDesc {
            handle: hwnd.0 as isize,
            pid,
            app,
            class: class_name(hwnd),
            title,
            rect,
            state,
            restore_maximized: wp.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0,
            monitor: monitor_id(monitor),
            elevated: facts.elevated,
            hung,
        });
    }
    // Forget processes that have no windows any more (pids get reused).
    cache.retain(|pid, _| seen.contains(pid));
    result
}

/// Moves a window to `rect` in `state`, without waiting for its app. With
/// `two_pass`, the window is first moved (unmaximised) so that it adopts the
/// target monitor's scale, then sized, because an app that changes scale
/// resizes itself.
pub fn place(
    handle: isize,
    target: ScreenRect,
    state: WindowState,
    restore_maximized: bool,
    two_pass: bool,
) -> anyhow::Result<()> {
    let hwnd = HWND(handle as *mut _);
    // SAFETY: IsWindow accepts any value.
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        anyhow::bail!("the window has closed");
    }
    let mut flags = WPF_ASYNCWINDOWPLACEMENT;
    if restore_maximized {
        flags |= WPF_RESTORETOMAXIMIZED;
    }
    let show = match state {
        WindowState::Normal => SW_SHOWNOACTIVATE,
        WindowState::Minimized => SW_SHOWMINNOACTIVE,
        WindowState::Maximized => SW_SHOWMAXIMIZED,
    };
    let mut wp = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        flags,
        showCmd: show.0 as u32,
        ptMinPosition: Default::default(),
        ptMaxPosition: Default::default(),
        rcNormalPosition: screen_to_workspace(target),
    };
    wp.ptMinPosition.x = -1;
    wp.ptMinPosition.y = -1;
    wp.ptMaxPosition.x = -1;
    wp.ptMaxPosition.y = -1;
    // SAFETY: `wp` is a fully initialised WINDOWPLACEMENT; with
    // WPF_ASYNCWINDOWPLACEMENT the call doesn't wait for the window's thread.
    unsafe {
        if two_pass && state != WindowState::Minimized {
            let first = WINDOWPLACEMENT {
                showCmd: SW_SHOWNOACTIVATE.0 as u32,
                ..wp
            };
            SetWindowPlacement(hwnd, &first)?;
        }
        SetWindowPlacement(hwnd, &wp)?;
    }
    Ok(())
}

/// Starts an app: a Store app by its AppUserModelID, anything else by its
/// executable.
pub fn launch(path: Option<&str>, aumid: Option<&str>) -> anyhow::Result<()> {
    let packaged = |p: &str| {
        let p = p.to_ascii_lowercase();
        p.contains(r"\windowsapps\") || p.ends_with(r"\applicationframehost.exe")
    };
    match (path, aumid) {
        (Some(path), _) if !packaged(path) => crate::shell::start_program(path),
        (_, Some(aumid)) => crate::shell::open(&format!(r"shell:AppsFolder\{aumid}")),
        (Some(path), None) => crate::shell::start_program(path),
        (None, None) => anyhow::bail!("nothing to start"),
    }
}

/// Windows 11's "Remember window locations based on monitor connection":
/// `Some(on)` on Windows 11, `None` on Windows 10, which has no such setting.
pub fn windows_remembers_locations() -> Option<bool> {
    let build: u32 = windows_registry::LOCAL_MACHINE
        .open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .and_then(|k| k.get_string("CurrentBuildNumber"))
        .ok()?
        .parse()
        .ok()?;
    if build < 22000 {
        return None;
    }
    // Missing means the default, which is on; 1 means it was turned off.
    let value = windows_registry::CURRENT_USER
        .open(r"Control Panel\Desktop")
        .and_then(|k| k.get_u32("RestorePreviousStateRecalcBehavior"))
        .ok();
    Some(value != Some(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_monitors_and_windows() {
        let monitors = monitors();
        assert!(!monitors.is_empty(), "at least one monitor");
        assert!(monitors.iter().any(|m| m.primary));
        for m in &monitors {
            assert!(m.rect.right > m.rect.left && !m.id.is_empty() && !m.name.is_empty());
        }
        // Whatever is open, listing must not fail or include Deskmate itself.
        for w in app_windows(&monitors) {
            assert_ne!(w.pid, std::process::id());
            assert!(!w.title.is_empty());
        }
        let _ = windows_remembers_locations();
    }

    #[test]
    fn workspace_conversion_round_trips() {
        let r = ScreenRect {
            left: 100,
            top: 120,
            right: 700,
            bottom: 500,
        };
        assert_eq!(workspace_to_screen(screen_to_workspace(r)), r);
    }

    #[test]
    fn places_a_real_window() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
        };
        use windows::core::w;
        // SAFETY: a plain top-level window of a built-in class, destroyed below.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("Deskmate placement test"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                100,
                100,
                400,
                300,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        let handle = hwnd.0 as isize;
        let target = ScreenRect {
            left: 150,
            top: 120,
            right: 650,
            bottom: 520,
        };
        let restore_rect = || {
            let mut wp = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            // SAFETY: plain query into a local.
            unsafe { GetWindowPlacement(hwnd, &mut wp) }.unwrap();
            workspace_to_screen(wp.rcNormalPosition)
        };

        place(handle, target, WindowState::Normal, false, true).unwrap();
        let mut r = RECT::default();
        // SAFETY: plain query into a local.
        unsafe { GetWindowRect(hwnd, &mut r) }.unwrap();
        assert_eq!(rect(r), target);

        place(handle, target, WindowState::Maximized, false, false).unwrap();
        // SAFETY: plain query.
        assert!(unsafe { IsZoomed(hwnd) }.as_bool());
        assert_eq!(restore_rect(), target, "restored size is kept");

        place(handle, target, WindowState::Minimized, true, false).unwrap();
        // SAFETY: plain query.
        assert!(unsafe { IsIconic(hwnd) }.as_bool());
        assert_eq!(restore_rect(), target);

        // SAFETY: our own window, on the thread that created it.
        unsafe { DestroyWindow(hwnd) }.unwrap();
    }

    #[test]
    fn placing_a_closed_window_fails() {
        let r = ScreenRect {
            left: 0,
            top: 0,
            right: 10,
            bottom: 10,
        };
        assert!(place(0x7fff_0000, r, WindowState::Normal, false, false).is_err());
    }
}
