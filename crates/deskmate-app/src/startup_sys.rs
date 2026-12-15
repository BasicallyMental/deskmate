//! Connects the Startup feature to Windows: the [`System`] trait implemented
//! with `deskmate-platform`.

use std::path::{Path, PathBuf};

use deskmate_core::startup::{
    ApprovedList, ElevatedOp, FileFacts, ProcessSample, RawScan, Scope, SignatureStatus,
};
use deskmate_platform::elevation::{self, ElevationError};
use deskmate_platform::tasks::TaskError;
use deskmate_platform::{file_facts, process, services, shell, startup, tasks};
use deskmate_startup::{Launch, SysError, System};

pub const HELPER_EXE: &str = "deskmate-elevated.exe";

#[derive(Debug)]
pub struct WinSystem {
    /// Deskmate's own executable, next to which the helper lives.
    exe: PathBuf,
}

impl WinSystem {
    pub fn new(exe: &Path) -> Self {
        Self {
            exe: exe.to_path_buf(),
        }
    }

    /// The helper, if it's there and (for a signed Deskmate) signed by the
    /// same publisher.
    fn helper(&self) -> Result<PathBuf, SysError> {
        let helper = self.exe.with_file_name(HELPER_EXE);
        if !helper.is_file() {
            return Err(SysError::Failed(format!(
                "{HELPER_EXE} is missing from Deskmate's folder, so changes that need administrator rights can't be made. Reinstalling Deskmate puts it back."
            )));
        }
        let own = file_facts::file_facts(&self.exe.display().to_string());
        if own.signature == SignatureStatus::Valid {
            let theirs = file_facts::file_facts(&helper.display().to_string());
            if theirs.signature != SignatureStatus::Valid || theirs.signer != own.signer {
                return Err(SysError::Failed(format!(
                    "{HELPER_EXE} isn't signed by Deskmate's publisher, so it wasn't run."
                )));
            }
        }
        Ok(helper)
    }
}

fn failed(e: impl std::fmt::Display) -> SysError {
    SysError::Failed(e.to_string())
}

impl System for WinSystem {
    fn scan(&self) -> RawScan {
        let mut raw = RawScan::default();
        startup::scan(&mut raw);
        raw.tasks = tasks::startup_tasks();
        raw.services = services::auto_services();
        raw
    }

    fn file_facts(&self, path: &str) -> FileFacts {
        file_facts::file_facts(path)
    }

    fn expand(&self, text: &str) -> String {
        startup::expand_env(text)
    }

    fn set_approved(&self, list: ApprovedList, name: &str, enabled: bool) -> Result<(), SysError> {
        startup::set_approved(Scope::User, list, name, enabled).map_err(failed)
    }

    fn set_packaged(&self, family: &str, task_id: &str, enabled: bool) -> Result<(), SysError> {
        startup::set_packaged(family, task_id, enabled).map_err(failed)
    }

    fn set_task_enabled(&self, path: &str, enabled: bool) -> Result<(), SysError> {
        tasks::set_enabled(path, enabled).map_err(|e| match e {
            TaskError::AccessDenied => SysError::AccessDenied,
            other => failed(other),
        })
    }

    fn run_elevated(&self, ops: &[ElevatedOp]) -> Result<(), SysError> {
        let helper = self.helper()?;
        let json = serde_json::to_vec(ops).map_err(failed)?;
        let hex: String = json.iter().map(|b| format!("{b:02x}")).collect();
        tracing::info!(ops = ops.len(), "asking for administrator rights");
        match elevation::run_elevated(&helper, &format!("apply {hex}")) {
            Ok(0) => Ok(()),
            Ok(code) => Err(SysError::Failed(format!(
                "Some changes couldn't be made with administrator rights (code {code}). See the log for details."
            ))),
            Err(ElevationError::Cancelled) => Err(SysError::Cancelled),
            Err(e) => Err(failed(e)),
        }
    }

    fn launch(&self, launch: &Launch) -> Result<(), SysError> {
        match launch {
            Launch::Command(command) => startup::run_command(command).map_err(failed),
            Launch::Open(path) => shell::open(path).map_err(failed),
        }
    }

    fn running_programs(&self) -> Vec<String> {
        startup::running_programs()
    }

    fn processes(&self) -> Vec<ProcessSample> {
        process::samples()
    }

    fn boot_time(&self) -> u64 {
        startup::boot_time()
    }
}
