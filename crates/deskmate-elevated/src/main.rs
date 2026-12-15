//! `deskmate-elevated.exe`: run by Deskmate through UAC (`runas`), one action per
//! prompt, for changes a normal user can't make (HKLM startup entries, scheduled
//! tasks owned by other users, services).
//!
//! Every action must be on the allow-list below and its arguments validated. The
//! main app checks this file's signature before launching it. M0 ships the
//! skeleton with an empty allow-list; actions are added in M3.

#![forbid(unsafe_code)]

use std::process::ExitCode;

/// Exit codes the main app understands.
mod exit {
    pub const OK: u8 = 0;
    pub const USAGE: u8 = 2;
    pub const NOT_ALLOWED: u8 = 3;
}

/// Actions this helper will perform. Empty until M3.
const ALLOWED_ACTIONS: &[&str] = &[];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(action) = args.first() else {
        eprintln!("usage: deskmate-elevated <action> [args...]");
        return ExitCode::from(exit::USAGE);
    };
    if action == "--version" {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return ExitCode::from(exit::OK);
    }
    if !ALLOWED_ACTIONS.contains(&action.as_str()) {
        eprintln!("action not allowed: {action}");
        return ExitCode::from(exit::NOT_ALLOWED);
    }
    unreachable!("no actions are allowed yet")
}
