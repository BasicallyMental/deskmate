//! Information about processes: Deskmate's own memory use, which app a
//! window or clipboard copy belongs to, and what every process has used.

use std::collections::HashMap;
use std::sync::Mutex;

use deskmate_core::startup::ProcessSample;
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, FILETIME, HANDLE, WIN32_ERROR};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessIoCounters, GetProcessTimes, IO_COUNTERS, OpenProcess,
    OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::core::{HSTRING, PWSTR, s, w};

/// Which app a process is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessInfo {
    /// Full path of the executable.
    pub path: Option<String>,
    /// AppUserModelID, for packaged (Store) apps.
    pub aumid: Option<String>,
    /// The executable's description, e.g. "Microsoft Edge".
    pub name: Option<String>,
}

/// Closes a handle when dropped.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by us and is closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn open_process(pid: u32) -> Option<Owned> {
    // SAFETY: limited query access is all we ask for; failure gives None.
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .ok()
        .map(Owned)
}

impl ProcessInfo {
    pub fn for_pid(pid: u32) -> Self {
        let Some(process) = open_process(pid) else {
            return Self::default();
        };
        let path = image_path(process.0);
        let aumid = app_user_model_id(process.0);
        let name = path.as_deref().and_then(cached_description);
        Self { path, aumid, name }
    }
}

fn image_path(process: HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` has room for `len` UTF-16 units; Windows updates `len`.
    unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

/// `GetApplicationUserModelId`, looked up at runtime: every supported Windows
/// has it, but Wine (used for tests) doesn't.
type GetAumidFn = unsafe extern "system" fn(HANDLE, *mut u32, PWSTR) -> WIN32_ERROR;

fn get_aumid_fn() -> Option<GetAumidFn> {
    // SAFETY: kernel32 is always loaded; the symbol, if present, has exactly
    // the signature of `GetAumidFn` (see GetApplicationUserModelId in the SDK).
    unsafe {
        let kernel32 = GetModuleHandleW(w!("kernel32.dll")).ok()?;
        let f = GetProcAddress(kernel32, s!("GetApplicationUserModelId"))?;
        Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            GetAumidFn,
        >(f))
    }
}

fn app_user_model_id(process: HANDLE) -> Option<String> {
    let get = get_aumid_fn()?;
    let mut buf = vec![0u16; 256];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` has room for `len` units including the terminator.
    let result = unsafe { get(process, &mut len, PWSTR(buf.as_mut_ptr())) };
    if result != ERROR_SUCCESS {
        return None; // not a packaged app
    }
    let end = buf.iter().position(|u| *u == 0).unwrap_or(len as usize);
    Some(String::from_utf16_lossy(&buf[..end]))
}

/// File descriptions don't change while Deskmate runs, so they're cached.
fn cached_description(path: &str) -> Option<String> {
    static CACHE: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let map = cache.get_or_insert_with(HashMap::new);
    if let Some(found) = map.get(path) {
        return found.clone();
    }
    let description = file_description(path);
    if map.len() > 500 {
        map.clear();
    }
    map.insert(path.to_string(), description.clone());
    description
}

/// The "File description" from an executable's version information.
pub fn file_description(path: &str) -> Option<String> {
    let path = HSTRING::from(path);
    // SAFETY: the buffer is sized by GetFileVersionInfoSizeW and outlives every
    // pointer VerQueryValueW returns into it; lengths come from Windows.
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()).ok()?;

        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        let mut lang = "040904B0".to_string();
        if VerQueryValueW(
            data.as_ptr().cast(),
            &HSTRING::from(r"\VarFileInfo\Translation"),
            &mut ptr,
            &mut len,
        )
        .as_bool()
            && len >= 4
        {
            let pair = std::slice::from_raw_parts(ptr.cast::<u16>(), 2);
            lang = format!("{:04X}{:04X}", pair[0], pair[1]);
        }
        let key = HSTRING::from(format!(r"\StringFileInfo\{lang}\FileDescription"));
        if !VerQueryValueW(data.as_ptr().cast(), &key, &mut ptr, &mut len).as_bool() || len == 0 {
            return None;
        }
        let text = std::slice::from_raw_parts(ptr.cast::<u16>(), len as usize);
        let end = text.iter().position(|u| *u == 0).unwrap_or(text.len());
        let s = String::from_utf16_lossy(&text[..end]).trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

/// A process's integrity level (e.g. 0x2000 medium, 0x3000 high = "run as
/// administrator").
fn integrity_level(process: HANDLE) -> Result<u32, windows::core::Error> {
    // SAFETY: the token is opened for query and closed by `Owned`; the buffer
    // is sized by the first GetTokenInformation call and holds a
    // TOKEN_MANDATORY_LABEL whose SID points inside the buffer.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
        let token = Owned(token);
        let mut needed = 0u32;
        let _ = GetTokenInformation(token.0, TokenIntegrityLevel, None, 0, &mut needed);
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        GetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )?;
        let label = &*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>();
        let count = *GetSidSubAuthorityCount(label.Label.Sid);
        Ok(*GetSidSubAuthority(
            label.Label.Sid,
            u32::from(count.saturating_sub(1)),
        ))
    }
}

/// Whether process `pid` runs at a higher integrity level than Deskmate (for
/// example "as administrator"). Windows blocks simulated keystrokes into such
/// windows. If its level can't be read, it's assumed higher, because that's
/// what access-denied usually means.
pub fn runs_above_us(pid: u32) -> bool {
    // SAFETY: pseudo-handle for our own process; no need to close it.
    let Ok(ours) = integrity_level(unsafe { GetCurrentProcess() }) else {
        return false;
    };
    let Some(process) = open_process(pid) else {
        return true;
    };
    integrity_level(process.0).map_or(true, |theirs| theirs > ours)
}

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

fn filetime_ticks(t: FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

/// 100 ns ticks between 1601 (FILETIME's start) and 1970.
const UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;

/// What one process has used since it started, if Deskmate may look.
fn sample(pid: u32, exe: String) -> Option<ProcessSample> {
    let process = open_process(pid)?;
    let (mut created, mut exited, mut kernel, mut user) = Default::default();
    let mut io = IO_COUNTERS::default();
    let mut memory = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: queries on a handle we opened with limited query rights, which
    // all three accept; every out-pointer is a local of the right type, and
    // `cb` tells Windows the size of the EX memory struct.
    unsafe {
        GetProcessTimes(process.0, &mut created, &mut exited, &mut kernel, &mut user).ok()?;
        let _ = GetProcessIoCounters(process.0, &mut io);
        let _ = GetProcessMemoryInfo(
            process.0,
            (&raw mut memory).cast::<PROCESS_MEMORY_COUNTERS>(),
            memory.cb,
        );
    }
    let created = filetime_ticks(created);
    Some(ProcessSample {
        pid,
        exe,
        cpu_ms: (filetime_ticks(kernel) + filetime_ticks(user)) / 10_000,
        io_bytes: io.ReadTransferCount + io.WriteTransferCount,
        // Private bytes, or the working set where that isn't filled in (Wine).
        memory: if memory.PrivateUsage > 0 {
            memory.PrivateUsage
        } else {
            memory.WorkingSetSize
        } as u64,
        started: created.saturating_sub(UNIX_EPOCH_TICKS) / 10_000_000,
    })
}

/// Every process Deskmate may look at (those of other users and protected
/// ones are left out), with the CPU time, disk use and memory each has used.
pub fn samples() -> Vec<ProcessSample> {
    let mut found = Vec::new();
    // SAFETY: a process snapshot walked with a properly sized entry, then closed.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return Vec::new();
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snapshot, &mut entry).is_ok();
        while ok {
            let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            let exe = String::from_utf16_lossy(&entry.szExeFile[..end]).to_ascii_lowercase();
            found.push((entry.th32ProcessID, exe));
            ok = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    found
        .into_iter()
        .filter(|(pid, _)| *pid != 0)
        .filter_map(|(pid, exe)| sample(pid, exe))
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn samples_processes() {
        let all = super::samples();
        let ours = all
            .iter()
            .find(|p| p.pid == std::process::id())
            .expect("our own process");
        assert!(ours.exe.ends_with(".exe"));
        let now = deskmate_core::fsutil::unix_seconds();
        assert!(
            ours.started > now - 3600 && ours.started <= now + 1,
            "{ours:?}"
        );
    }

    #[test]
    fn describes_our_own_process() {
        let info = super::ProcessInfo::for_pid(std::process::id());
        let path = info.path.unwrap();
        assert!(path.to_ascii_lowercase().ends_with(".exe"), "{path}");
        assert!(!super::runs_above_us(std::process::id()));
        assert_eq!(
            super::ProcessInfo::for_pid(0),
            super::ProcessInfo::default()
        );
    }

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
