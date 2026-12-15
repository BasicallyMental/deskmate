//! The Windows half of crash reports: capturing the stack as `module+offset`
//! lines, catching unhandled exceptions (access violations and the like, which
//! aren't Rust panics), and describing the Windows version.
//!
//! The reports themselves are written by `deskmate_core::crash`.

use std::ffi::c_void;
use std::path::Path;

use deskmate_core::crash::{self, CrashKind};
use windows::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, HMODULE, NTSTATUS};
use windows::Win32::System::Diagnostics::Debug::{
    EXCEPTION_POINTERS, RtlCaptureStackBackTrace, SetUnhandledExceptionFilter,
};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::core::PCWSTR;
use windows_registry::LOCAL_MACHINE;

/// The most frames a report keeps.
const MAX_FRAMES: usize = 56;

/// `EXCEPTION_CONTINUE_SEARCH`: let Windows Error Reporting carry on as usual.
const CONTINUE_SEARCH: i32 = 0;

/// The current thread's stack, innermost first, as `module+0xoffset` lines.
/// Release builds carry no symbol names, so the first few lines are the crash
/// handler itself; the PDB from the release resolves them all.
pub fn stack() -> Vec<String> {
    let mut frames = [std::ptr::null_mut::<c_void>(); MAX_FRAMES];
    // SAFETY: the slice is a valid, writable buffer; the hash output is
    // optional.
    let n = unsafe { RtlCaptureStackBackTrace(1, &mut frames, None) };
    frames[..usize::from(n)]
        .iter()
        .map(|&addr| describe(addr as usize))
        .collect()
}

/// `Deskmate.exe+0x1a2b3`, or the bare address if no module owns it.
fn describe(addr: usize) -> String {
    let mut module = HMODULE::default();
    // SAFETY: with FROM_ADDRESS the "name" is any address inside the module;
    // UNCHANGED_REFCOUNT means no handle is taken that would need freeing.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(addr as *const u16),
            &mut module,
        )
    }
    .is_ok();
    if !found || module.is_invalid() {
        return format!("0x{addr:x}");
    }
    let mut buf = [0u16; 260];
    // SAFETY: `module` is a loaded module (just looked up) and the buffer is
    // valid for its length.
    let len = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
    let path = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
    let name = Path::new(&path)
        .file_name()
        .map_or_else(|| "?".into(), |n| n.to_string_lossy().into_owned());
    format!("{name}+0x{:x}", addr.wrapping_sub(module.0 as usize))
}

/// From now on, unhandled exceptions are saved as crash reports (through
/// `deskmate_core::crash::record`, so `install_panic_hook` must have been
/// called). Windows then handles the exception as it would have anyway.
pub fn catch_exceptions() {
    // SAFETY: `on_exception` is a plain function that lives for the whole
    // program; the previous filter isn't needed.
    unsafe {
        SetUnhandledExceptionFilter(Some(on_exception));
    }
}

unsafe extern "system" fn on_exception(info: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: Windows passes valid exception pointers to the filter; both are
    // checked for null before use.
    let code = unsafe {
        info.as_ref()
            .and_then(|i| i.ExceptionRecord.as_ref())
            .map_or(0, |r| r.ExceptionCode.0 as u32)
    };
    let message = exception_name(NTSTATUS(code as i32)).to_owned();
    // Never unwind out of an exception filter.
    let _ = std::panic::catch_unwind(|| crash::record(CrashKind::Exception(code), message, None));
    CONTINUE_SEARCH
}

fn exception_name(code: NTSTATUS) -> &'static str {
    match code.0 as u32 {
        c if c == EXCEPTION_ACCESS_VIOLATION.0 as u32 => "access violation",
        0xC000_00FD => "stack overflow",
        0xC000_0094 => "integer divide by zero",
        0xC000_001D => "illegal instruction",
        0xC000_0006 => "in-page error",
        0xC000_0409 => "stack buffer overrun",
        0xC000_0374 => "heap corruption",
        0xE06D_7363 => "C++ exception",
        _ => "unhandled exception",
    }
}

/// The Windows version, e.g. `Windows 11 23H2 (build 22631.4602)`.
pub fn windows_version() -> String {
    let (build, ubr, display) = version_parts();
    let name = match build {
        Some(b) if b >= 22_000 => "Windows 11",
        Some(_) => "Windows 10",
        None => "Windows",
    };
    let mut s = name.to_owned();
    if let Some(d) = display {
        s.push(' ');
        s.push_str(&d);
    }
    match (build, ubr) {
        (Some(b), Some(u)) => s.push_str(&format!(" (build {b}.{u})")),
        (Some(b), None) => s.push_str(&format!(" (build {b})")),
        _ => {}
    }
    s
}

/// The OS build number, e.g. 22631.
pub fn windows_build() -> Option<u32> {
    version_parts().0
}

fn version_parts() -> (Option<u32>, Option<u32>, Option<String>) {
    let Ok(key) = LOCAL_MACHINE.open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion") else {
        return (None, None, None);
    };
    let build = key
        .get_string("CurrentBuildNumber")
        .ok()
        .and_then(|b| b.trim().parse().ok());
    let ubr = key.get_u32("UBR").ok();
    let display = key
        .get_string("DisplayVersion")
        .ok()
        .filter(|d| !d.trim().is_empty());
    (build, ubr, display)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_names_this_program() {
        let frames = stack();
        assert!(!frames.is_empty());
        let exe = std::env::current_exe().unwrap();
        let exe = exe.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            frames.iter().any(|f| f.starts_with(&format!("{exe}+0x"))),
            "{frames:?}"
        );
    }

    #[test]
    fn version_is_described() {
        let v = windows_version();
        assert!(v.starts_with("Windows"), "{v}");
    }

    #[test]
    fn exception_names() {
        assert_eq!(
            exception_name(NTSTATUS(0xC000_0005_u32 as i32)),
            "access violation"
        );
        assert_eq!(exception_name(NTSTATUS(0x1234)), "unhandled exception");
    }
}
