//! Deskmate's own "start at login" entry: `HKCU\...\Run\Deskmate`.
//!
//! Task Manager and Settings › Apps › Startup can disable the entry without
//! deleting it, by writing to `...\Explorer\StartupApproved\Run`. Deskmate reads
//! that too, so it can tell the user when that has happened.

use std::path::Path;

use windows_registry::{CURRENT_USER, Type};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const VALUE_NAME: &str = "Deskmate";
/// Argument passed when Windows starts Deskmate at login.
pub const AUTOSTART_ARG: &str = "--autostart";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutostartState {
    /// No Run entry.
    Off,
    /// Run entry present and pointing at this Deskmate.
    On,
    /// Run entry present but disabled in Task Manager / Settings.
    DisabledByWindows,
    /// Run entry present but pointing at a different Deskmate.exe (e.g. an old install).
    PointsElsewhere(String),
}

/// The command line Windows should run at login.
pub fn command_for(exe: &Path) -> String {
    format!("\"{}\" {AUTOSTART_ARG}", exe.display())
}

/// Reads the current state for `exe`.
pub fn state(exe: &Path) -> AutostartState {
    let Ok(command) = CURRENT_USER
        .open(RUN_KEY)
        .and_then(|k| k.get_string(VALUE_NAME))
    else {
        return AutostartState::Off;
    };
    if !command.eq_ignore_ascii_case(&command_for(exe)) {
        return AutostartState::PointsElsewhere(command);
    }
    let approved = CURRENT_USER
        .open(APPROVED_KEY)
        .and_then(|k| k.get_bytes(VALUE_NAME))
        .ok();
    if approved.as_deref().is_some_and(is_disabled_by_windows) {
        AutostartState::DisabledByWindows
    } else {
        AutostartState::On
    }
}

/// Turns autostart on for `exe`. Also clears a "disabled" mark left by Task
/// Manager, because the user has just asked for autostart explicitly.
pub fn enable(exe: &Path) -> anyhow::Result<()> {
    CURRENT_USER
        .create(RUN_KEY)?
        .set_string(VALUE_NAME, command_for(exe))?;
    if let Ok(approved) = CURRENT_USER.open(APPROVED_KEY)
        && approved.get_bytes(VALUE_NAME).is_ok()
    {
        approved.set_bytes(VALUE_NAME, Type::Bytes, &ENABLED_MARK)?;
    }
    Ok(())
}

/// Turns autostart off.
pub fn disable() -> anyhow::Result<()> {
    if let Ok(run) = CURRENT_USER.create(RUN_KEY) {
        let _ = run.remove_value(VALUE_NAME);
    }
    if let Ok(approved) = CURRENT_USER.create(APPROVED_KEY) {
        let _ = approved.remove_value(VALUE_NAME);
    }
    Ok(())
}

/// `StartupApproved` value meaning "enabled": first byte 0x02, then zeros.
const ENABLED_MARK: [u8; 12] = [0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// `StartupApproved` values are 12 bytes: a flag byte (even = enabled, odd =
/// disabled; seen values are 0x02/0x06 and 0x03/0x07), padding, then the time it
/// was disabled.
pub fn is_disabled_by_windows(value: &[u8]) -> bool {
    value.first().is_some_and(|flag| flag & 1 == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_approved_flags() {
        assert!(!is_disabled_by_windows(&ENABLED_MARK));
        assert!(!is_disabled_by_windows(&[0x06, 0, 0, 0]));
        assert!(is_disabled_by_windows(&[
            0x03, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4
        ]));
        assert!(!is_disabled_by_windows(&[]));
    }

    #[test]
    fn command_is_quoted() {
        let cmd = command_for(Path::new(
            r"C:\Users\A B\AppData\Local\Deskmate\current\Deskmate.exe",
        ));
        assert_eq!(
            cmd,
            r#""C:\Users\A B\AppData\Local\Deskmate\current\Deskmate.exe" --autostart"#
        );
    }
}
