//! Reading and writing the Windows clipboard. These functions run on the
//! platform thread, which owns the window the clipboard is opened with.
//!
//! Reading checks the "don't record this" markers *first*, and reads no data
//! at all from a copy that carries one.

use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, CountClipboardFormats, EmptyClipboard, GetClipboardData, GetClipboardOwner,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::HSTRING;

use crate::process::ProcessInfo;

/// Registered format names.
pub mod names {
    pub const HTML: &str = "HTML Format";
    pub const RTF: &str = "Rich Text Format";
    pub const PNG: &str = "PNG";
    /// Password managers' "don't record this" marker.
    pub const EXCLUDE: &str = "ExcludeClipboardContentFromMonitorProcessing";
    /// Older "don't record this" marker.
    pub const VIEWER_IGNORE: &str = "Clipboard Viewer Ignore";
    /// A DWORD; 0 means "keep out of Windows' clipboard history".
    pub const HISTORY: &str = "CanIncludeInClipboardHistory";
    /// A DWORD; 0 means "don't sync to other devices".
    pub const CLOUD: &str = "CanUploadToCloudClipboard";
    /// Marks Deskmate's own writes, so they aren't recorded again.
    pub const DESKMATE: &str = "Deskmate.Paste";
    /// A DWORD telling Explorer whether pasted files are copied (1) or moved (2).
    pub const DROP_EFFECT: &str = "Preferred DropEffect";
}

/// Size limits for reading, so one enormous copy can't exhaust memory.
const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;
const MAX_RICH_BYTES: usize = 16 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 512 * 1024 * 1024;

/// What was on the clipboard. Formats are raw bytes; `deskmate-clipboard`
/// interprets them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawClipboard {
    pub text: Option<String>,
    pub html: Option<Vec<u8>>,
    pub rtf: Option<Vec<u8>>,
    pub png: Option<Vec<u8>>,
    pub dib: Option<Vec<u8>>,
    pub hdrop: Option<Vec<u8>>,
    pub empty: bool,
    pub excluded: bool,
    pub history_disallowed: bool,
    pub from_deskmate: bool,
    /// The app that made the copy (the clipboard owner, or else the
    /// foreground app).
    pub source: ProcessInfo,
}

/// Something to put on the clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipFormat {
    UnicodeText(String),
    Dib(Vec<u8>),
    HDrop(Vec<u8>),
    /// A registered format, by name (see [`names`]).
    Named(&'static str, Vec<u8>),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriteOptions {
    /// Keep this out of Windows' own clipboard history (used while Deskmate
    /// has taken over Win+V, so pastes aren't recorded twice).
    pub hide_from_windows_history: bool,
    /// Mark it as private for every clipboard tool (used for likely secrets).
    pub private: bool,
}

fn format_id(name: &str) -> u32 {
    // SAFETY: registering a format name only reads the string.
    unsafe { RegisterClipboardFormatW(&HSTRING::from(name)) }
}

fn available(format: u32) -> bool {
    // SAFETY: plain query on the open clipboard.
    format != 0 && unsafe { IsClipboardFormatAvailable(format) }.is_ok()
}

/// Closes the clipboard when dropped.
struct Opened;

impl Opened {
    /// Opens the clipboard, retrying briefly: another app may hold it for a moment.
    fn new(owner: HWND) -> Option<Self> {
        for attempt in 0..10 {
            // SAFETY: `owner` is a window on this thread (the platform window).
            if unsafe { OpenClipboard(Some(owner)) }.is_ok() {
                return Some(Self);
            }
            sleep(Duration::from_millis(10 + attempt * 5));
        }
        tracing::warn!("couldn't open the clipboard: another app is holding it");
        None
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        // SAFETY: we opened it in `new`.
        let _ = unsafe { CloseClipboard() };
    }
}

/// Copies a clipboard format's bytes, if present and no larger than `max`.
fn read_bytes(format: u32, max: usize) -> Option<Vec<u8>> {
    if !available(format) {
        return None;
    }
    // SAFETY: the clipboard is open. The handle belongs to the clipboard and
    // stays valid until it closes; it's locked while copied and unlocked after.
    unsafe {
        let handle = GetClipboardData(format).ok()?;
        let global = HGLOBAL(handle.0);
        let size = GlobalSize(global);
        if size == 0 || size > max {
            if size > max {
                tracing::info!(format, size, "clipboard format too large; skipped");
            }
            return None;
        }
        let ptr = GlobalLock(global);
        if ptr.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec();
        let _ = GlobalUnlock(global);
        Some(bytes)
    }
}

fn read_text() -> Option<String> {
    let bytes = read_bytes(u32::from(CF_UNICODETEXT.0), MAX_TEXT_BYTES)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|u| *u != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

fn read_dword(format: u32) -> Option<u32> {
    let bytes = read_bytes(format, 64)?;
    Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))
}

/// Reads the clipboard after a change. `owner` is the platform window.
pub fn read(owner: HWND) -> Option<RawClipboard> {
    let source = clipboard_source();
    let _open = Opened::new(owner)?;
    let mut raw = RawClipboard {
        source,
        ..Default::default()
    };
    // SAFETY: plain query on the open clipboard.
    raw.empty = unsafe { CountClipboardFormats() } == 0;
    raw.from_deskmate = available(format_id(names::DESKMATE));
    raw.excluded =
        available(format_id(names::EXCLUDE)) || available(format_id(names::VIEWER_IGNORE));
    raw.history_disallowed = read_dword(format_id(names::HISTORY)) == Some(0);
    if raw.empty || raw.from_deskmate || raw.excluded || raw.history_disallowed {
        return Some(raw);
    }

    raw.hdrop = read_bytes(u32::from(CF_HDROP.0), MAX_RICH_BYTES);
    if raw.hdrop.is_some() {
        return Some(raw);
    }
    raw.text = read_text();
    raw.html = read_bytes(format_id(names::HTML), MAX_RICH_BYTES);
    if raw.text.as_deref().is_some_and(|t| !t.is_empty()) {
        raw.rtf = read_bytes(format_id(names::RTF), MAX_RICH_BYTES);
        // Images aren't read when there's text: apps like Excel offer a
        // picture of every copied range, and rendering it is slow.
        return Some(raw);
    }
    raw.png = read_bytes(format_id(names::PNG), MAX_IMAGE_BYTES);
    if raw.png.is_none() {
        raw.dib = read_bytes(u32::from(CF_DIBV5.0), MAX_IMAGE_BYTES)
            .or_else(|| read_bytes(u32::from(CF_DIB.0), MAX_IMAGE_BYTES));
    }
    Some(raw)
}

/// Just the plain text currently on the clipboard.
pub fn read_plain_text(owner: HWND) -> Option<String> {
    let _open = Opened::new(owner)?;
    read_text()
}

/// The process that owns the clipboard, falling back to the foreground app
/// (some apps copy without an owner window).
fn clipboard_source() -> ProcessInfo {
    // SAFETY: plain queries; a null window just gives pid 0.
    let pid = unsafe {
        let mut owner = GetClipboardOwner().unwrap_or_default();
        if owner.is_invalid() {
            owner = GetForegroundWindow();
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(owner, Some(&mut pid));
        pid
    };
    if pid == 0 {
        return ProcessInfo::default();
    }
    ProcessInfo::for_pid(pid)
}

/// Puts `formats` on the clipboard, replacing what's there. `owner` is the
/// platform window.
pub fn write(owner: HWND, formats: &[ClipFormat], options: WriteOptions) -> anyhow::Result<()> {
    let Some(_open) = Opened::new(owner) else {
        anyhow::bail!("another app is using the clipboard");
    };
    // SAFETY: the clipboard is open, so emptying it is allowed; this makes
    // `owner` the new clipboard owner.
    unsafe { EmptyClipboard()? };

    let dword = |v: u32| v.to_le_bytes().to_vec();
    let mut all: Vec<(u32, Vec<u8>)> = formats
        .iter()
        .map(|f| match f {
            ClipFormat::UnicodeText(s) => {
                let mut bytes: Vec<u8> = s
                    .encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect();
                bytes.shrink_to_fit();
                (u32::from(CF_UNICODETEXT.0), bytes)
            }
            ClipFormat::Dib(d) => (u32::from(CF_DIB.0), d.clone()),
            ClipFormat::HDrop(d) => (u32::from(CF_HDROP.0), d.clone()),
            ClipFormat::Named(name, d) => (format_id(name), d.clone()),
        })
        .collect();
    all.push((format_id(names::DESKMATE), vec![1]));
    if options.hide_from_windows_history || options.private {
        all.push((format_id(names::HISTORY), dword(0)));
        all.push((format_id(names::CLOUD), dword(0)));
    }
    if options.private {
        all.push((format_id(names::EXCLUDE), dword(0)));
    }

    for (format, bytes) in all {
        if format == 0 {
            continue;
        }
        set_bytes(format, &bytes)?;
    }
    Ok(())
}

fn set_bytes(format: u32, bytes: &[u8]) -> anyhow::Result<()> {
    // SAFETY: a fresh moveable block of exactly `bytes.len()` (at least 1)
    // bytes is filled while locked. On success the clipboard owns the block;
    // on failure it's freed here.
    unsafe {
        let global = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))?;
        let ptr = GlobalLock(global);
        if ptr.is_null() {
            let _ = GlobalFree(Some(global));
            anyhow::bail!("out of memory");
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(global);
        if let Err(e) = SetClipboardData(format, Some(HANDLE(global.0))) {
            let _ = GlobalFree(Some(global));
            return Err(e.into());
        }
    }
    Ok(())
}
