//! Makes sure only one Deskmate runs per user session.

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::w;

/// Held for as long as this process is "the" Deskmate.
#[derive(Debug)]
pub struct SingleInstance {
    handle: HANDLE,
}

// SAFETY: a mutex HANDLE is just a kernel object reference; any thread may close it.
unsafe impl Send for SingleInstance {}

impl SingleInstance {
    /// Returns `Some` if this is the only Deskmate in the session, `None` if one is
    /// already running.
    pub fn acquire() -> anyhow::Result<Option<Self>> {
        // SAFETY: plain call with a static, NUL-terminated name.
        let handle = unsafe { CreateMutexW(None, false, w!("Local\\Deskmate.SingleInstance"))? };
        // SAFETY: GetLastError reads this thread's last-error value, set by CreateMutexW.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // SAFETY: we own this handle and close it once.
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(Self { handle }))
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: we own the handle and close it exactly once.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}
