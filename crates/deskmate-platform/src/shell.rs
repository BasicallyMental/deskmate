//! Opening folders and links with the user's default handler, and starting programs.

use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MessageBoxW, SW_SHOWNORMAL,
};
use windows::core::{HSTRING, PCWSTR, w};

/// Opens a folder in Explorer, or an `https://` link in the default browser.
pub fn open(target: &str) -> anyhow::Result<()> {
    let wide = HSTRING::from(target);
    // SAFETY: all strings are valid NUL-terminated UTF-16 for the duration of the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &wide,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecute returns a value greater than 32 on success.
    if result.0 as usize <= 32 {
        anyhow::bail!("couldn't open {target} (code {})", result.0 as usize);
    }
    Ok(())
}

/// Starts a program, in its own folder (some apps expect that).
pub fn start_program(path: &str) -> anyhow::Result<()> {
    let exe = HSTRING::from(path);
    let dir = std::path::Path::new(path)
        .parent()
        .map(|d| HSTRING::from(d.as_os_str()))
        .unwrap_or_default();
    // SAFETY: as in `open`.
    let result =
        unsafe { ShellExecuteW(None, w!("open"), &exe, PCWSTR::null(), &dir, SW_SHOWNORMAL) };
    if result.0 as usize <= 32 {
        anyhow::bail!("couldn't start {path} (code {})", result.0 as usize);
    }
    Ok(())
}

/// Opens File Explorer with `path` selected.
pub fn show_in_folder(path: &str) -> anyhow::Result<()> {
    let args = HSTRING::from(format!("/select,\"{path}\""));
    // SAFETY: as in `open`.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("explorer.exe"),
            &args,
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as usize <= 32 {
        anyhow::bail!("couldn't open the folder of {path}");
    }
    Ok(())
}

/// Shows a plain Windows message box and waits for OK. For the few moments
/// when Deskmate can't show its own window (e.g. it won't run at all).
pub fn message_box(title: &str, text: &str) {
    let title = HSTRING::from(title);
    let text = HSTRING::from(text);
    // SAFETY: both strings are valid NUL-terminated UTF-16 for the call; no
    // owner window.
    unsafe {
        MessageBoxW(
            None,
            &text,
            &title,
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
        );
    }
}
