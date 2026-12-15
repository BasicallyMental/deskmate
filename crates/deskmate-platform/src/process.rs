//! Information about Deskmate's own process.

use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::GetCurrentProcess;

/// Memory use in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryUsage {
    /// Memory only this process uses ("private bytes"); the plan's idle budget is measured on this.
    pub private_bytes: usize,
    /// Physical memory currently mapped into the process (what Task Manager shows by default).
    pub working_set: usize,
}

/// Deskmate's current memory use.
pub fn memory_usage() -> anyhow::Result<MemoryUsage> {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: GetCurrentProcess returns a pseudo-handle that needs no closing; the
    // EX struct starts with the base struct's fields and `cb` tells Windows its size.
    unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            counters.cb,
        )?;
    }
    Ok(MemoryUsage {
        private_bytes: counters.PrivateUsage,
        working_set: counters.WorkingSetSize,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_memory() {
        let m = super::memory_usage().unwrap();
        assert!(m.working_set > 0);
        // Wine doesn't fill in private bytes; real Windows always does.
        let wine = windows_registry::LOCAL_MACHINE
            .open(r"Software\Wine")
            .is_ok();
        assert!(m.private_bytes > 0 || wine);
    }
}
