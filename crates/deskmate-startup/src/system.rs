//! What the Startup feature needs from Windows. The app implements this with
//! `deskmate-platform`; tests use a fake.

use std::time::Duration;

use deskmate_core::fsutil::unix_seconds;
use deskmate_core::startup::{ApprovedList, ElevatedOp, FileFacts, ProcessSample, RawScan};

use crate::model::Launch;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SysError {
    #[error("Administrator rights are needed.")]
    AccessDenied,
    #[error("The administrator prompt was cancelled.")]
    Cancelled,
    #[error("{0}")]
    Failed(String),
}

pub trait System: Send + Sync {
    /// Everything that starts with Windows (all sources, services and tasks
    /// included).
    fn scan(&self) -> RawScan;
    fn file_facts(&self, path: &str) -> FileFacts;
    /// Expands `%VARIABLES%`.
    fn expand(&self, text: &str) -> String;
    /// Switches a current-user entry in `HKCU\...\StartupApproved`.
    fn set_approved(&self, list: ApprovedList, name: &str, enabled: bool) -> Result<(), SysError>;
    fn set_packaged(&self, family: &str, task_id: &str, enabled: bool) -> Result<(), SysError>;
    /// [`SysError::AccessDenied`] if it needs administrator rights.
    fn set_task_enabled(&self, path: &str, enabled: bool) -> Result<(), SysError>;
    /// Carries out `ops` with administrator rights, after one UAC prompt.
    fn run_elevated(&self, ops: &[ElevatedOp]) -> Result<(), SysError>;
    fn launch(&self, launch: &Launch) -> Result<(), SysError>;
    /// File names (lower case) of running programs.
    fn running_programs(&self) -> Vec<String>;
    /// Every process Deskmate can look at, with what it has used.
    fn processes(&self) -> Vec<ProcessSample>;
    /// When Windows started, as Unix seconds. May wobble by a second or two.
    fn boot_time(&self) -> u64;

    fn now(&self) -> u64 {
        unix_seconds()
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}
