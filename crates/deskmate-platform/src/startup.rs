//! Reading and changing what starts with Windows: Run keys, Startup folders,
//! packaged apps' startup tasks, Winlogon and Active Setup. (Scheduled tasks
//! and services are in `tasks` and `services`.)
//!
//! On/off states use the same places Task Manager does, so both always agree.

use std::collections::HashMap;
use std::sync::Mutex;

use deskmate_core::fsutil::unix_seconds;
use deskmate_core::startup::{
    ActiveSetupEntry, ApprovedList, FolderEntry, PackagedTask, RawScan, RegistryEntry,
    RegistryKind, Scope, WinlogonValue, approved_key, approved_value, package_family,
    parse_manifest, split_command,
};
use windows::Win32::Foundation::{CloseHandle, MAX_PATH};
use windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    IPersistFile, STGM_READ,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::Shell::{
    FOLDERID_CommonStartup, FOLDERID_Startup, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
    SHLoadIndirectString, ShellLink,
};
use windows::core::{HSTRING, Interface, PWSTR};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE, Type};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_ONCE: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
const RUN_WOW: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const RUN_ONCE_WOW: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\RunOnce";
const POLICY_RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer\Run";
const APP_MODEL: &str =
    r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel";
const WINLOGON: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";
const ACTIVE_SETUP: &str = r"Software\Microsoft\Active Setup\Installed Components";

fn hive(scope: Scope) -> &'static Key {
    match scope {
        Scope::User => CURRENT_USER,
        Scope::Machine => LOCAL_MACHINE,
    }
}

/// Everything in this module's sources (not tasks or services).
pub fn scan(raw: &mut RawScan) {
    raw.registry = registry_entries();
    raw.folders = folder_entries();
    raw.packaged = packaged_tasks();
    raw.winlogon = winlogon_values();
    raw.active_setup = active_setup_entries();
}

fn approved(scope: Scope, list: ApprovedList, name: &str) -> Option<Vec<u8>> {
    hive(scope)
        .open(approved_key(list))
        .and_then(|k| k.get_bytes(name))
        .ok()
}

fn string_values(key: &Key) -> Vec<(String, String)> {
    let Ok(values) = key.values() else {
        return Vec::new();
    };
    values
        .filter_map(|(name, value)| {
            let text: String = value.try_into().ok()?;
            (!name.is_empty() && !text.trim().is_empty()).then_some((name, text))
        })
        .collect()
}

fn registry_entries() -> Vec<RegistryEntry> {
    let sources = [
        (Scope::User, false, RegistryKind::Run, RUN),
        (Scope::Machine, false, RegistryKind::Run, RUN),
        (Scope::Machine, true, RegistryKind::Run, RUN_WOW),
        (Scope::User, false, RegistryKind::RunOnce, RUN_ONCE),
        (Scope::Machine, false, RegistryKind::RunOnce, RUN_ONCE),
        (Scope::Machine, true, RegistryKind::RunOnce, RUN_ONCE_WOW),
        (Scope::User, false, RegistryKind::Policy, POLICY_RUN),
        (Scope::Machine, false, RegistryKind::Policy, POLICY_RUN),
    ];
    let mut entries = Vec::new();
    for (scope, wow64, kind, path) in sources {
        let Ok(key) = hive(scope).open(path) else {
            continue;
        };
        for (name, command) in string_values(&key) {
            let approved = (kind == RegistryKind::Run)
                .then(|| {
                    let list = if wow64 {
                        ApprovedList::Run32
                    } else {
                        ApprovedList::Run
                    };
                    approved(scope, list, &name)
                })
                .flatten();
            entries.push(RegistryEntry {
                scope,
                wow64,
                kind,
                name,
                command,
                approved,
            });
        }
    }
    entries
}

fn known_folder(id: &windows::core::GUID) -> Option<String> {
    // SAFETY: the returned string is copied, then freed as documented.
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        text
    }
}

/// Initialises COM on this thread once (needed for shortcuts and tasks).
pub(crate) fn ensure_com() {
    thread_local!(static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    DONE.with(|done| {
        if !done.get() {
            // SAFETY: initialising COM for this thread; if it already is (in
            // either mode) COM still works, so the result is ignored.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            done.set(true);
        }
    });
}

/// A shortcut's target and arguments.
pub fn resolve_shortcut(path: &str) -> Option<(String, String)> {
    ensure_com();
    // SAFETY: standard IShellLink use; buffers are sized and read up to their
    // terminators.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(&HSTRING::from(path), STGM_READ).ok()?;
        let mut target = [0u16; MAX_PATH as usize * 2];
        let mut find = WIN32_FIND_DATAW::default();
        link.GetPath(&mut target, &mut find, 0).ok()?;
        let mut args = [0u16; 1024];
        let _ = link.GetArguments(&mut args);
        let text = |buf: &[u16]| {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..end])
        };
        let target = text(&target);
        (!target.is_empty()).then(|| (target, text(&args)))
    }
}

fn folder_entries() -> Vec<FolderEntry> {
    let mut entries = Vec::new();
    for (scope, id) in [
        (Scope::User, &FOLDERID_Startup),
        (Scope::Machine, &FOLDERID_CommonStartup),
    ] {
        let Some(folder) = known_folder(id) else {
            continue;
        };
        let Ok(dir) = std::fs::read_dir(&folder) else {
            continue;
        };
        for file in dir.flatten() {
            let file_name = file.file_name().to_string_lossy().to_string();
            if file_name.eq_ignore_ascii_case("desktop.ini") || file.path().is_dir() {
                continue;
            }
            let path = file.path().display().to_string();
            let (target, arguments) = if file_name.to_ascii_lowercase().ends_with(".lnk") {
                match resolve_shortcut(&path) {
                    Some((t, a)) => (Some(t), (!a.is_empty()).then_some(a)),
                    None => (None, None),
                }
            } else {
                (None, None)
            };
            let approved = approved(scope, ApprovedList::StartupFolder, &file_name);
            entries.push(FolderEntry {
                scope,
                file_name,
                path,
                target,
                arguments,
                approved,
            });
        }
    }
    entries
}

/// Resolves `@{Package?ms-resource://…}` strings to text.
fn indirect_string(source: &str) -> Option<String> {
    if !source.starts_with('@') {
        return Some(source.to_string());
    }
    let mut buf = [0u16; 512];
    // SAFETY: `buf` is a fixed buffer; Windows writes a terminated string.
    unsafe { SHLoadIndirectString(&HSTRING::from(source), &mut buf, None) }.ok()?;
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..end]);
    (!text.is_empty()).then_some(text)
}

/// Startup tasks declared by installed packages, with their state. Manifests
/// are cached by package (a new version is a new package name).
fn packaged_tasks() -> Vec<PackagedTask> {
    type Parsed = (Option<String>, Vec<deskmate_core::startup::ManifestTask>);
    static MANIFESTS: Mutex<Option<HashMap<String, Parsed>>> = Mutex::new(None);
    let Ok(packages) = CURRENT_USER.open(format!(r"{APP_MODEL}\Repository\Packages")) else {
        return Vec::new();
    };
    let Ok(names) = packages.keys() else {
        return Vec::new();
    };
    let mut cache = MANIFESTS.lock().unwrap_or_else(|e| e.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    let mut tasks = Vec::new();
    for full_name in names {
        let Some(family) = package_family(&full_name) else {
            continue;
        };
        let Ok(package) = packages.open(&full_name) else {
            continue;
        };
        let (publisher, manifest_tasks) = cache
            .entry(full_name.clone())
            .or_insert_with(|| {
                let root = package
                    .get_string("PackageRootFolder")
                    .unwrap_or_else(|_| format!(r"C:\Program Files\WindowsApps\{full_name}"));
                match std::fs::read_to_string(format!(r"{root}\AppxManifest.xml")) {
                    Ok(xml) if xml.contains("windows.startupTask") => parse_manifest(&xml),
                    _ => (None, Vec::new()),
                }
            })
            .clone();
        if manifest_tasks.is_empty() {
            continue;
        }
        let app_name = package
            .get_string("DisplayName")
            .ok()
            .and_then(|d| indirect_string(&d));
        let root = package.get_string("PackageRootFolder").ok();
        for task in manifest_tasks {
            let state = CURRENT_USER
                .open(format!(
                    r"{APP_MODEL}\SystemAppData\{family}\{}",
                    task.task_id
                ))
                .and_then(|k| k.get_u32("State"))
                .ok();
            tasks.push(PackagedTask {
                family: family.clone(),
                task_id: task.task_id,
                app_name: app_name.clone(),
                publisher: publisher.clone(),
                executable: match (&root, &task.executable) {
                    (Some(root), Some(exe)) => Some(format!(r"{root}\{exe}")),
                    _ => None,
                },
                state,
                enabled_by_default: task.enabled,
            });
        }
    }
    tasks
}

fn winlogon_values() -> Vec<WinlogonValue> {
    let mut values = Vec::new();
    let defaults = [
        (r"Userinit", r"C:\Windows\system32\userinit.exe,"),
        ("Shell", "explorer.exe"),
    ];
    for (scope, key) in [(Scope::Machine, LOCAL_MACHINE), (Scope::User, CURRENT_USER)] {
        let Ok(winlogon) = key.open(WINLOGON) else {
            continue;
        };
        for (name, default) in defaults {
            let Ok(value) = winlogon.get_string(name) else {
                continue;
            };
            let normalise = |s: &str| s.trim().trim_end_matches(',').to_ascii_lowercase();
            if normalise(&value) != normalise(default) {
                values.push(WinlogonValue {
                    name: format!("{}{name}", if scope == Scope::User { "Your " } else { "" }),
                    value,
                    default: default.to_string(),
                });
            }
        }
    }
    values
}

fn active_setup_entries() -> Vec<ActiveSetupEntry> {
    let Ok(root) = LOCAL_MACHINE.open(ACTIVE_SETUP) else {
        return Vec::new();
    };
    let Ok(ids) = root.keys() else {
        return Vec::new();
    };
    ids.filter_map(|id| {
        let key = root.open(&id).ok()?;
        let stub_path = key.get_string("StubPath").ok()?;
        if stub_path.trim().is_empty() || key.get_u32("IsInstalled").is_ok_and(|v| v == 0) {
            return None;
        }
        let name = key
            .get_string("")
            .ok()
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| id.clone());
        Some(ActiveSetupEntry {
            id,
            name,
            stub_path,
        })
    })
    .collect()
}

// ---------------------------------------------------------------- changes

/// Switches a `StartupApproved` entry on or off, as Task Manager does.
/// `Scope::Machine` needs administrator rights.
pub fn set_approved(
    scope: Scope,
    list: ApprovedList,
    name: &str,
    enabled: bool,
) -> anyhow::Result<()> {
    let key = hive(scope).create(approved_key(list))?;
    key.set_bytes(name, Type::Bytes, &approved_value(enabled, unix_seconds()))?;
    Ok(())
}

/// Switches a packaged app's startup task on (2) or off (1, "disabled by the
/// user"), as Task Manager does.
pub fn set_packaged(family: &str, task_id: &str, enabled: bool) -> anyhow::Result<()> {
    let key = CURRENT_USER.create(format!(r"{APP_MODEL}\SystemAppData\{family}\{task_id}"))?;
    key.set_u32("State", if enabled { 2 } else { 1 })?;
    Ok(())
}

/// Expands `%VARIABLES%` in a command line.
pub fn expand_env(text: &str) -> String {
    let source = HSTRING::from(text);
    // SAFETY: the first call sizes the buffer, the second fills it.
    unsafe {
        let needed = ExpandEnvironmentStringsW(&source, None);
        if needed == 0 {
            return text.to_string();
        }
        let mut buf = vec![0u16; needed as usize];
        let written = ExpandEnvironmentStringsW(&source, Some(&mut buf));
        if written == 0 {
            return text.to_string();
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }
}

/// Runs a command line as the current user, from its program's folder.
pub fn run_command(command: &str) -> anyhow::Result<()> {
    let command = expand_env(command);
    let (program, _) = split_command(&command);
    let dir = std::path::Path::new(&program)
        .parent()
        .filter(|d| d.is_dir())
        .map(|d| HSTRING::from(d.as_os_str()));
    let mut line: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: `line` is a mutable, terminated buffer as CreateProcessW needs;
    // the returned handles are closed straight away.
    unsafe {
        CreateProcessW(
            None,
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NEW_PROCESS_GROUP,
            None,
            dir.as_ref().map_or(windows::core::PCWSTR::null(), |d| {
                windows::core::PCWSTR(d.as_ptr())
            }),
            &startup,
            &mut info,
        )?;
        let _ = CloseHandle(info.hThread);
        let _ = CloseHandle(info.hProcess);
    }
    Ok(())
}

/// The file names (lower case) of every running program.
pub fn running_programs() -> Vec<String> {
    let mut names = Vec::new();
    // SAFETY: a process snapshot walked with a properly sized entry, then closed.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return names;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snapshot, &mut entry).is_ok();
        while ok {
            let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            names.push(String::from_utf16_lossy(&entry.szExeFile[..end]).to_ascii_lowercase());
            ok = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    names
}

/// When Windows started, as Unix seconds (identifies this boot).
pub fn boot_time() -> u64 {
    // SAFETY: plain query.
    let up = unsafe { GetTickCount64() } / 1000;
    unix_seconds().saturating_sub(up)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_and_user_changes() {
        let mut raw = RawScan::default();
        scan(&mut raw);
        // Whatever is installed, a value Deskmate writes reads back.
        let name = "DeskmateTestEntry";
        CURRENT_USER
            .create(RUN)
            .unwrap()
            .set_string(name, r#""C:\x.exe" -y"#)
            .unwrap();
        set_approved(Scope::User, ApprovedList::Run, name, false).unwrap();
        let mut raw = RawScan::default();
        scan(&mut raw);
        let entry = raw.registry.iter().find(|e| e.name == name).unwrap();
        assert!(deskmate_core::startup::approved_is_disabled(
            entry.approved.as_deref().unwrap()
        ));
        assert_eq!(entry.kind, RegistryKind::Run);
        let _ = CURRENT_USER.create(RUN).unwrap().remove_value(name);
        let _ = CURRENT_USER
            .create(approved_key(ApprovedList::Run))
            .unwrap()
            .remove_value(name);

        assert!(boot_time() <= unix_seconds());
        assert!(!running_programs().is_empty());
        assert!(
            expand_env("%SystemRoot%")
                .to_ascii_lowercase()
                .contains("windows")
        );
    }
}
