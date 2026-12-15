//! Task Scheduler tasks that run at sign-in or at boot, and switching them on
//! or off. Windows' own tasks (under `\Microsoft`) are skipped.

use deskmate_core::startup::ScheduledTask;
use windows::Win32::Foundation::{E_ACCESSDENIED, VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::TaskScheduler::{
    IExecAction, ITaskFolder, ITaskService, TASK_ACTION_EXEC, TASK_ACTION_TYPE, TASK_ENUM_HIDDEN,
    TASK_TRIGGER_BOOT, TASK_TRIGGER_LOGON, TASK_TRIGGER_TYPE2, TaskScheduler,
};
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_I4};
use windows::core::{BSTR, Interface};

#[derive(Debug, thiserror::Error)]
pub enum TaskError {
    #[error("needs administrator rights")]
    AccessDenied,
    #[error("{0}")]
    Other(String),
}

impl From<windows::core::Error> for TaskError {
    fn from(e: windows::core::Error) -> Self {
        if e.code() == E_ACCESSDENIED {
            Self::AccessDenied
        } else {
            Self::Other(e.message())
        }
    }
}

/// A `VT_I4` VARIANT, as the collections' `Item` expects.
fn index(i: i32) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: std::mem::ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_I4,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 { lVal: i },
            }),
        },
    }
}

fn connect() -> Result<ITaskService, TaskError> {
    crate::startup::ensure_com();
    // SAFETY: standard Task Scheduler connection to the local machine.
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        service.Connect(&none, &none, &none, &none)?;
        Ok(service)
    }
}

/// Tasks (outside `\Microsoft`) with a sign-in or boot trigger.
pub fn startup_tasks() -> Vec<ScheduledTask> {
    let Ok(service) = connect() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    // SAFETY: COM calls on interfaces we hold; strings are owned BSTRs.
    if let Ok(root) = unsafe { service.GetFolder(&BSTR::from("\\")) } {
        walk(&root, &mut found, 0);
    }
    found
}

fn walk(folder: &ITaskFolder, found: &mut Vec<ScheduledTask>, depth: u32) {
    if depth > 12 {
        return;
    }
    // SAFETY: COM calls on interfaces we hold; collections are 1-based.
    unsafe {
        if let Ok(tasks) = folder.GetTasks(TASK_ENUM_HIDDEN.0) {
            for i in 1..=tasks.Count().unwrap_or(0) {
                if let Ok(task) = tasks.get_Item(&index(i))
                    && let Some(info) = describe(&task)
                {
                    found.push(info);
                }
            }
        }
        if let Ok(folders) = folder.GetFolders(0) {
            for i in 1..=folders.Count().unwrap_or(0) {
                let Ok(sub) = folders.get_Item(&index(i)) else {
                    continue;
                };
                let path = sub
                    .Path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                if path.eq_ignore_ascii_case(r"\Microsoft") {
                    continue;
                }
                walk(&sub, found, depth + 1);
            }
        }
    }
}

fn describe(
    task: &windows::Win32::System::TaskScheduler::IRegisteredTask,
) -> Option<ScheduledTask> {
    // SAFETY: COM calls on interfaces we hold; out-parameters are locals.
    unsafe {
        let definition = task.Definition().ok()?;
        let triggers = definition.Triggers().ok()?;
        let mut count = 0;
        triggers.Count(&mut count).ok()?;
        let (mut at_logon, mut at_boot) = (false, false);
        for i in 1..=count {
            let Ok(trigger) = triggers.get_Item(i) else {
                continue;
            };
            let mut kind = TASK_TRIGGER_TYPE2::default();
            if trigger.Type(&mut kind).is_ok() {
                at_logon |= kind == TASK_TRIGGER_LOGON;
                at_boot |= kind == TASK_TRIGGER_BOOT;
            }
        }
        if !at_logon && !at_boot {
            return None;
        }
        let (mut command, mut arguments) = (None, None);
        if let Ok(actions) = definition.Actions() {
            let mut n = 0;
            let _ = actions.Count(&mut n);
            for i in 1..=n {
                let Ok(action) = actions.get_Item(i) else {
                    continue;
                };
                let mut kind = TASK_ACTION_TYPE::default();
                if action.Type(&mut kind).is_err() || kind != TASK_ACTION_EXEC {
                    continue;
                }
                if let Ok(exec) = action.cast::<IExecAction>() {
                    let mut path = BSTR::new();
                    let mut args = BSTR::new();
                    let _ = exec.Path(&mut path);
                    let _ = exec.Arguments(&mut args);
                    command = Some(path.display().to_string()).filter(|s| !s.is_empty());
                    arguments = Some(args.display().to_string()).filter(|s| !s.is_empty());
                    break;
                }
            }
        }
        let mut author = BSTR::new();
        if let Ok(info) = definition.RegistrationInfo() {
            let _ = info.Author(&mut author);
        }
        Some(ScheduledTask {
            path: task.Path().ok()?.display().to_string(),
            enabled: task.Enabled().is_ok_and(|e| e.as_bool()),
            at_logon,
            at_boot,
            command,
            arguments,
            author: Some(author.display().to_string()).filter(|s| !s.is_empty()),
        })
    }
}

/// Switches a task on or off. Tasks created by an administrator or another
/// user need administrator rights ([`TaskError::AccessDenied`]).
pub fn set_enabled(path: &str, enabled: bool) -> Result<(), TaskError> {
    let service = connect()?;
    // SAFETY: COM calls on interfaces we hold.
    unsafe {
        let root = service.GetFolder(&BSTR::from("\\"))?;
        let task = root.GetTask(&BSTR::from(path))?;
        task.SetEnabled(if enabled { VARIANT_TRUE } else { VARIANT_FALSE })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn listing_tasks_does_not_fail() {
        for task in super::startup_tasks() {
            assert!(task.path.starts_with('\\'));
            assert!(task.at_logon || task.at_boot);
        }
        assert!(super::set_enabled(r"\Deskmate\no such task", true).is_err());
    }
}
