//! Opening folders and links with the user's default handler.

use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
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
