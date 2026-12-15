//! Running `deskmate-elevated.exe` through UAC.

use std::path::Path;

use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HSTRING, PCWSTR, w};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ElevationError {
    #[error("the administrator prompt was cancelled")]
    Cancelled,
    #[error("couldn't run the administrator helper: {0}")]
    Failed(String),
}

/// Runs `exe` with `args` as administrator (one UAC prompt) and waits for it.
/// Returns its exit code. Blocks, so call it off the UI thread.
pub fn run_elevated(exe: &Path, args: &str) -> Result<u32, ElevationError> {
    let file = HSTRING::from(exe.as_os_str());
    let params = HSTRING::from(args);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: `info` and the strings it points to outlive the call; the
    // process handle Windows returns is waited on and closed.
    unsafe {
        if let Err(e) = ShellExecuteExW(&mut info) {
            return Err(if e.code() == ERROR_CANCELLED.to_hresult() {
                ElevationError::Cancelled
            } else {
                ElevationError::Failed(e.message())
            });
        }
        if info.hProcess.is_invalid() {
            return Err(ElevationError::Failed("no process".into()));
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 0u32;
        let result = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        result.map_err(|e| ElevationError::Failed(e.message()))?;
        Ok(code)
    }
}
