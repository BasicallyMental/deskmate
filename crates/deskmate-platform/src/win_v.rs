//! "Replace Windows clipboard (Win+V)": freeing Win+V so Deskmate can register it.
//!
//! Explorer owns the Win+letter shortcuts. It skips the letters listed in
//! `HKCU\...\Explorer\Advanced\DisabledHotkeys`, but only reads that value when it
//! starts, so changing it needs an Explorer restart. After that, Deskmate can claim
//! Win+V with an ordinary `RegisterHotKey`, with no keyboard hook (which antivirus
//! tools treat as suspicious).
//!
//! This is spike 1 of M0: if it turns out not to work on some Windows build, the
//! fallback is an opt-in low-level keyboard hook (see the project plan).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
use windows::core::{PCWSTR, w};
use windows_registry::CURRENT_USER;

const ADVANCED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const VALUE_NAME: &str = "DisabledHotkeys";
const LETTER: char = 'V';

/// Whether Explorer has been told to leave Win+V alone (takes effect after a restart).
pub fn is_released() -> bool {
    current_value()
        .chars()
        .any(|c| c.eq_ignore_ascii_case(&LETTER))
}

/// Tells Explorer to leave Win+V alone from its next start. Returns whether the
/// value changed.
pub fn release() -> anyhow::Result<bool> {
    let current = current_value();
    let updated = with_letter(&current, LETTER);
    if updated == current {
        return Ok(false);
    }
    CURRENT_USER
        .create(ADVANCED_KEY)?
        .set_string(VALUE_NAME, &updated)?;
    tracing::info!("Win+V released from Explorer (after restart)");
    Ok(true)
}

/// Gives Win+V back to Explorer from its next start, keeping any other letters
/// the user disabled themselves. Returns whether the value changed.
pub fn restore() -> anyhow::Result<bool> {
    let current = current_value();
    let updated = without_letter(&current, LETTER);
    if updated == current {
        return Ok(false);
    }
    let key = CURRENT_USER.create(ADVANCED_KEY)?;
    if updated.is_empty() {
        key.remove_value(VALUE_NAME)?;
    } else {
        key.set_string(VALUE_NAME, &updated)?;
    }
    tracing::info!("Win+V given back to Explorer (after restart)");
    Ok(true)
}

fn current_value() -> String {
    CURRENT_USER
        .open(ADVANCED_KEY)
        .and_then(|k| k.get_string(VALUE_NAME))
        .unwrap_or_default()
}

fn with_letter(current: &str, letter: char) -> String {
    if current.chars().any(|c| c.eq_ignore_ascii_case(&letter)) {
        current.to_string()
    } else {
        format!("{current}{}", letter.to_ascii_uppercase())
    }
}

fn without_letter(current: &str, letter: char) -> String {
    current
        .chars()
        .filter(|c| !c.eq_ignore_ascii_case(&letter))
        .collect()
}

/// Restarts Explorer (the taskbar and desktop) so it re-reads `DisabledHotkeys`.
/// Open File Explorer windows close. Blocks for up to ~25 s, so call it from a
/// background thread.
pub fn restart_explorer() -> anyhow::Result<()> {
    // Asking the taskbar to exit (message 0x5B4) is how Explorer itself handles
    // "Exit Explorer"; it shuts down cleanly rather than being killed.
    const WM_EXIT_EXPLORER: u32 = 0x5B4;
    let Some(taskbar) = find_taskbar() else {
        anyhow::bail!("Explorer isn't running");
    };
    // SAFETY: posting a message to another process's window by handle; a stale
    // handle only makes the call fail.
    unsafe { PostMessageW(Some(taskbar), WM_EXIT_EXPLORER, WPARAM(0), LPARAM(0)) }?;
    if !wait_until(Duration::from_secs(8), || find_taskbar().is_none()) {
        anyhow::bail!("Explorer didn't close. Sign out and back in to apply the change.");
    }
    // Windows sometimes restarts the shell by itself; don't start a second one.
    if !wait_until(Duration::from_millis(1500), || find_taskbar().is_some()) {
        let windir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| r"C:\Windows".into());
        std::process::Command::new(windir.join("explorer.exe")).spawn()?;
    }
    if !wait_until(Duration::from_secs(15), || find_taskbar().is_some()) {
        anyhow::bail!(
            "Explorer didn't come back. Press Ctrl+Shift+Esc, then Run new task: explorer.exe"
        );
    }
    tracing::info!("Explorer restarted");
    Ok(())
}

fn find_taskbar() -> Option<windows::Win32::Foundation::HWND> {
    // SAFETY: plain lookup by the taskbar's well-known class name.
    unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }.ok()
}

fn wait_until(timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    done()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_and_removes_only_v() {
        assert_eq!(with_letter("", 'V'), "V");
        assert_eq!(with_letter("XE", 'V'), "XEV");
        assert_eq!(with_letter("xvE", 'V'), "xvE");
        assert_eq!(without_letter("XVE", 'V'), "XE");
        assert_eq!(without_letter("v", 'V'), "");
        assert_eq!(without_letter("XE", 'V'), "XE");
    }
}
