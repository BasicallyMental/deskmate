//! Other apps' windows (the paste target) and Deskmate's popup: focus,
//! simulated Ctrl+V, and placing the popup next to the text cursor.

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN,
    VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GUITHREADINFO, GWL_EXSTYLE, GetCursorPos, GetForegroundWindow,
    GetGUIThreadInfo, GetWindowLongPtrW, GetWindowThreadProcessId, IsIconic, IsWindow, SW_RESTORE,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

/// A window of another app. Only an id: it may close at any time, and every
/// function here copes with that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRef(isize);

impl WindowRef {
    /// Wraps a raw `HWND` value (e.g. one of Deskmate's own windows).
    pub fn from_raw(hwnd: isize) -> Self {
        Self(hwnd)
    }

    fn hwnd(self) -> HWND {
        HWND(self.0 as *mut _)
    }

    pub fn is_alive(self) -> bool {
        // SAFETY: IsWindow accepts any value.
        unsafe { IsWindow(Some(self.hwnd())) }.as_bool()
    }

    pub fn process_id(self) -> u32 {
        let mut pid = 0;
        // SAFETY: a stale handle just gives 0.
        unsafe { GetWindowThreadProcessId(self.hwnd(), Some(&mut pid)) };
        pid
    }

    fn thread_id(self) -> u32 {
        // SAFETY: as above.
        unsafe { GetWindowThreadProcessId(self.hwnd(), None) }
    }
}

/// The window the user is working in.
pub fn foreground_window() -> Option<WindowRef> {
    // SAFETY: plain query.
    let hwnd = unsafe { GetForegroundWindow() };
    (!hwnd.is_invalid()).then_some(WindowRef(hwnd.0 as isize))
}

/// Gives `window` the keyboard focus. Deskmate may do this while it is in the
/// foreground (it is, while its popup is open). Returns whether it worked.
pub fn activate(window: WindowRef) -> bool {
    if !window.is_alive() {
        return false;
    }
    // SAFETY: plain window calls on a live handle; failures are reported below.
    unsafe {
        if IsIconic(window.hwnd()).as_bool() {
            let _ = ShowWindow(window.hwnd(), SW_RESTORE);
        }
        let _ = SetForegroundWindow(window.hwnd());
    }
    foreground_window() == Some(window)
}

/// Brings one of Deskmate's own windows to the front with the keyboard focus.
pub fn bring_to_front(window: WindowRef) {
    // SAFETY: as in `activate`.
    unsafe {
        let _ = BringWindowToTop(window.hwnd());
        let _ = SetForegroundWindow(window.hwnd());
    }
}

/// Makes a Deskmate window popup-like: no taskbar button, and rounded corners
/// on Windows 11 (ignored on Windows 10).
pub fn style_as_popup(window: WindowRef) {
    // SAFETY: changing extended styles and a DWM attribute of our own window;
    // the attribute value is a 4-byte enum, as documented.
    unsafe {
        let ex = GetWindowLongPtrW(window.hwnd(), GWL_EXSTYLE);
        let ex = (ex | WS_EX_TOOLWINDOW.0 as isize) & !(WS_EX_APPWINDOW.0 as isize);
        SetWindowLongPtrW(window.hwnd(), GWL_EXSTYLE, ex);
        let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            window.hwnd(),
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
    }
}

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Presses Ctrl+V in the focused window.
///
/// Modifier keys the user is still holding (from a hotkey like Ctrl+Alt+V) are
/// released first, or the app would see Ctrl+Alt+V. An unused key is tapped
/// before releasing Alt or Win, so that release doesn't open a menu or Start.
pub fn send_paste() -> anyhow::Result<()> {
    let modifiers = [
        VK_LSHIFT,
        VK_RSHIFT,
        VK_LMENU,
        VK_RMENU,
        VK_LWIN,
        VK_RWIN,
        VK_LCONTROL,
        VK_RCONTROL,
    ];
    // SAFETY: plain key-state queries.
    let held: Vec<VIRTUAL_KEY> = modifiers
        .into_iter()
        .filter(|vk| unsafe { GetAsyncKeyState(i32::from(vk.0)) } < 0)
        .collect();
    let mut inputs = Vec::new();
    if held
        .iter()
        .any(|vk| [VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN].contains(vk))
    {
        let unused = VIRTUAL_KEY(0xE8);
        inputs.push(key(unused, false));
        inputs.push(key(unused, true));
    }
    inputs.extend(held.iter().map(|vk| key(*vk, true)));
    let v = VIRTUAL_KEY(u16::from(b'V'));
    inputs.extend([
        key(VK_CONTROL, false),
        key(v, false),
        key(v, true),
        key(VK_CONTROL, true),
    ]);
    // SAFETY: `inputs` is a valid slice of INPUT structs of the size given.
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    anyhow::ensure!(
        sent as usize == inputs.len(),
        "Windows blocked the simulated Ctrl+V"
    );
    Ok(())
}

/// A rectangle in physical screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub fn offset(self, dx: i32, dy: i32) -> Self {
        Self {
            left: self.left + dx,
            top: self.top + dy,
            right: self.right + dx,
            bottom: self.bottom + dy,
        }
    }
}

impl From<RECT> for ScreenRect {
    fn from(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

/// Where the popup should appear: below the text cursor if `window` shows one,
/// otherwise at the mouse pointer. Physical screen pixels.
pub fn popup_anchor(window: Option<WindowRef>) -> ScreenRect {
    if let Some(window) = window {
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `info` is a properly sized GUITHREADINFO; the caret rectangle
        // is converted from its window's client coordinates.
        unsafe {
            if GetGUIThreadInfo(window.thread_id(), &mut info).is_ok()
                && !info.hwndCaret.is_invalid()
            {
                let mut top_left = POINT {
                    x: info.rcCaret.left,
                    y: info.rcCaret.top,
                };
                let mut bottom_right = POINT {
                    x: info.rcCaret.right,
                    y: info.rcCaret.bottom,
                };
                if ClientToScreen(info.hwndCaret, &mut top_left).as_bool()
                    && ClientToScreen(info.hwndCaret, &mut bottom_right).as_bool()
                {
                    return ScreenRect {
                        left: top_left.x,
                        top: top_left.y,
                        right: bottom_right.x.max(top_left.x + 1),
                        bottom: bottom_right.y.max(top_left.y + 1),
                    };
                }
            }
        }
    }
    let mut p = POINT::default();
    // SAFETY: plain query into a local.
    let _ = unsafe { GetCursorPos(&mut p) };
    ScreenRect {
        left: p.x,
        top: p.y,
        right: p.x + 1,
        bottom: p.y + 1,
    }
}

/// The usable area (without the taskbar) of the monitor at `(x, y)`, and its
/// scale factor (1.0 = 96 DPI).
pub fn monitor_at(x: i32, y: i32) -> (ScreenRect, f32) {
    // SAFETY: MonitorFromPoint never fails with DEFAULTTONEAREST; the info
    // struct is sized properly.
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if GetMonitorInfoW(monitor, &mut info).as_bool() {
            info.rcWork.into()
        } else {
            ScreenRect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        };
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        (work, dpi_x.max(48) as f32 / 96.0)
    }
}

/// Top-left corner for a popup of `width` × `height` physical pixels next to
/// `anchor`, kept inside `work`: below the anchor if it fits, else above it.
pub fn place(anchor: ScreenRect, width: i32, height: i32, work: ScreenRect) -> (i32, i32) {
    const GAP: i32 = 6;
    let mut y = anchor.bottom + GAP;
    if y + height > work.bottom && anchor.top - GAP - height >= work.top {
        y = anchor.top - GAP - height;
    }
    let x = anchor.left.min(work.right - width).max(work.left);
    let y = y.min(work.bottom - height).max(work.top);
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: ScreenRect = ScreenRect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };

    fn at(x: i32, y: i32) -> ScreenRect {
        ScreenRect {
            left: x,
            top: y,
            right: x + 2,
            bottom: y + 20,
        }
    }

    #[test]
    fn placement_stays_on_screen() {
        assert_eq!(place(at(100, 100), 400, 500, WORK), (100, 126));
        // Near the bottom: above the caret instead.
        assert_eq!(place(at(100, 900), 400, 500, WORK), (100, 394));
        // Near the right edge: shifted left.
        assert_eq!(place(at(1800, 100), 400, 500, WORK), (1520, 126));
        // Taller than the space either side: pinned to the bottom.
        assert_eq!(place(at(10, 300), 400, 900, WORK), (10, 140));
        // A second monitor to the left (negative coordinates).
        let left = ScreenRect {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        assert_eq!(place(at(-10, 10), 400, 500, left), (-400, 36));
    }

    #[test]
    fn foreground_and_monitor_queries_dont_fail() {
        let _ = foreground_window();
        let (work, scale) = monitor_at(0, 0);
        assert!(work.right > work.left && scale >= 0.5);
        let anchor = popup_anchor(None);
        assert!(anchor.right > anchor.left);
    }
}
