//! `deskmate-elevated.exe`: run by Deskmate through UAC (`runas`) for the few
//! changes a normal user can't make, so the main app never runs as
//! administrator.
//!
//! The only action is `apply <hex>`: a hex-encoded JSON list of
//! [`ElevatedOp`]s, passed on the command line rather than in a file so nothing
//! can swap it between the prompt and the change. Each op is validated before
//! anything is done, and only these changes exist:
//!
//! - switch an all-users startup entry on or off in
//!   `HKLM\...\Explorer\StartupApproved` (exactly what Task Manager does), and
//! - switch a scheduled task on or off (never one under `\Microsoft\`).

#![forbid(unsafe_code)]

use std::process::ExitCode;

use deskmate_core::startup::ElevatedOp;

/// Exit codes the main app understands.
mod exit {
    pub const OK: u8 = 0;
    /// Some ops failed (the rest were done).
    pub const FAILED: u8 = 1;
    pub const USAGE: u8 = 2;
    pub const NOT_ALLOWED: u8 = 3;
}

/// Most ops accepted in one run.
const MAX_OPS: usize = 100;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            ExitCode::from(exit::OK)
        }
        Some("apply") if args.len() == 2 => match parse(&args[1]) {
            Ok(ops) => ExitCode::from(apply(&ops)),
            Err(e) => {
                eprintln!("refused: {e}");
                ExitCode::from(exit::NOT_ALLOWED)
            }
        },
        Some(other) if other != "apply" => {
            eprintln!("action not allowed: {other}");
            ExitCode::from(exit::NOT_ALLOWED)
        }
        _ => {
            eprintln!("usage: deskmate-elevated apply <hex-encoded JSON ops>");
            ExitCode::from(exit::USAGE)
        }
    }
}

/// Decodes and checks every op; refuses the lot if any is wrong.
fn parse(hex: &str) -> Result<Vec<ElevatedOp>, String> {
    let bytes = decode_hex(hex).ok_or("not hex")?;
    let ops: Vec<ElevatedOp> = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if ops.is_empty() || ops.len() > MAX_OPS {
        return Err(format!("expected 1 to {MAX_OPS} ops"));
    }
    for op in &ops {
        op.validate()?;
        if let ElevatedOp::SetTaskEnabled { path, .. } = op
            && path.to_ascii_lowercase().starts_with(r"\microsoft\")
        {
            return Err("Windows' own tasks are off limits".into());
        }
    }
    Ok(ops)
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) || !hex.is_ascii() {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect()
}

#[cfg(windows)]
fn apply(ops: &[ElevatedOp]) -> u8 {
    use deskmate_core::startup::Scope;
    use deskmate_platform::{startup, tasks};

    let mut code = exit::OK;
    for op in ops {
        let result = match op {
            ElevatedOp::SetApproved {
                list,
                name,
                enabled,
            } => startup::set_approved(Scope::Machine, *list, name, *enabled)
                .map_err(|e| e.to_string()),
            ElevatedOp::SetTaskEnabled { path, enabled } => {
                tasks::set_enabled(path, *enabled).map_err(|e| e.to_string())
            }
        };
        if let Err(e) = result {
            eprintln!("{op:?}: {e}");
            code = exit::FAILED;
        }
    }
    code
}

#[cfg(not(windows))]
fn apply(_ops: &[ElevatedOp]) -> u8 {
    eprintln!("deskmate-elevated only works on Windows");
    exit::FAILED
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> String {
        s.bytes().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn accepts_only_valid_ops() {
        let ok = hex(
            r#"[{"op":"setApproved","list":"run32","name":"Vendor","enabled":true},{"op":"setTaskEnabled","path":"\\Adobe Acrobat Update Task","enabled":false}]"#,
        );
        assert_eq!(parse(&ok).unwrap().len(), 2);
        for bad in [
            hex("[]"),
            hex(r#"[{"op":"deleteEverything"}]"#),
            hex(
                r#"[{"op":"setTaskEnabled","path":"\\Microsoft\\Windows\\Defrag\\ScheduledDefrag","enabled":false}]"#,
            ),
            hex(r#"[{"op":"setTaskEnabled","path":"no-backslash","enabled":false}]"#),
            hex(r#"[{"op":"setApproved","list":"run","name":"","enabled":true}]"#),
            "zz".into(),
            "abc".into(),
        ] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
    }
}
