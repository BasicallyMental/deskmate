//! Local crash reports.
//!
//! When Deskmate panics (or, on Windows, hits an unhandled exception), it
//! writes a short plain-text report to the `crashes` folder. Nothing is sent
//! anywhere. At the next start Deskmate offers to open a GitHub issue with the
//! report filled in; the user reads it in their browser and decides whether to
//! submit it.
//!
//! A report holds the version, the Windows build, what went wrong, where, and
//! the stack as `module+offset` lines (release builds carry no symbol names;
//! the matching PDB from the GitHub release turns offsets back into code).
//! It never holds clipboard contents. Paths under the user's profile folder
//! are shortened to `%USERPROFILE%` before a report goes into an issue.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::fsutil::{unix_seconds, write_atomic};

/// How many reports to keep. Older ones are deleted when a new one is written.
const KEEP_REPORTS: usize = 10;

/// GitHub cuts off very long URLs, so the issue body is trimmed to fit.
const MAX_URL_LEN: usize = 7500;

/// Suffix a report gets once the user has been told about it.
const SEEN_SUFFIX: &str = ".seen.txt";

/// What crashed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrashKind {
    /// A Rust panic: a bug that Rust caught.
    Panic,
    /// A Windows exception, e.g. an access violation, with its code.
    Exception(u32),
}

/// One crash, ready to be written out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashReport {
    pub kind: CrashKind,
    /// The panic message, or the exception's name.
    pub message: String,
    /// `file:line:column` of the panic, if known.
    pub location: Option<String>,
    pub thread: String,
    /// Unix time of the crash.
    pub when: u64,
    /// Stack frames, innermost first, as `module+0xoffset`.
    pub frames: Vec<String>,
}

/// Facts about this copy of Deskmate and this PC, set once at start.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Environment {
    pub version: String,
    /// e.g. "x86_64".
    pub arch: String,
    /// e.g. "Windows 11 23H2 (build 22631.4602)".
    pub os: String,
}

impl CrashReport {
    /// The issue title: short and without anything personal in it.
    pub fn title(&self) -> String {
        let what = match &self.kind {
            CrashKind::Panic => first_line(&self.message, 80),
            CrashKind::Exception(code) => format!("{} (0x{code:08X})", self.message),
        };
        format!("Crash: {what}")
    }

    /// The report as text. The first line is the title; the rest is the
    /// issue body.
    pub fn to_text(&self, env: &Environment) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "# {}", self.title());
        let _ = writeln!(s);
        let _ = writeln!(s, "- Version: {} ({})", env.version, env.arch);
        let _ = writeln!(s, "- Windows: {}", env.os);
        let _ = writeln!(s, "- When: {}", format_utc(self.when));
        let _ = writeln!(s, "- Thread: {}", self.thread);
        let _ = writeln!(s);
        let _ = writeln!(s, "## What happened");
        let _ = writeln!(s);
        let _ = writeln!(s, "```");
        match &self.kind {
            CrashKind::Panic => {
                let _ = writeln!(s, "panicked: {}", self.message);
            }
            CrashKind::Exception(code) => {
                let _ = writeln!(s, "exception 0x{code:08X}: {}", self.message);
            }
        }
        if let Some(loc) = &self.location {
            let _ = writeln!(s, "at {loc}");
        }
        let _ = writeln!(s, "```");
        let _ = writeln!(s);
        let _ = writeln!(s, "## Stack");
        let _ = writeln!(s);
        let _ = writeln!(s, "```");
        if self.frames.is_empty() {
            let _ = writeln!(s, "(not captured)");
        }
        for (i, f) in self.frames.iter().enumerate() {
            let _ = writeln!(s, "{i:>2} {f}");
        }
        let _ = writeln!(s, "```");
        s
    }
}

/// Saves `report` in `dir` as `crash-<unix time>.txt`, then deletes the
/// oldest reports beyond [`KEEP_REPORTS`]. Returns the file written.
pub fn write(dir: &Path, report: &CrashReport, env: &Environment) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let mut path = dir.join(format!("crash-{}.txt", report.when));
    // Two crashes in the same second (e.g. two threads): don't overwrite.
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!("crash-{}-{n}.txt", report.when));
        n += 1;
    }
    write_atomic(&path, report.to_text(env).as_bytes())?;
    prune(dir);
    Ok(path)
}

/// Reports the user hasn't been told about yet, newest first.
pub fn unseen(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = reports(dir).into_iter().filter(|p| !is_seen(p)).collect();
    out.reverse();
    out
}

/// Marks a report as seen, so it isn't offered again. Returns its new path.
pub fn mark_seen(report: &Path) -> io::Result<PathBuf> {
    if is_seen(report) {
        return Ok(report.to_path_buf());
    }
    let name = report
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".txt"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a crash report"))?;
    let to = report.with_file_name(format!("{name}{SEEN_SUFFIX}"));
    std::fs::rename(report, &to)?;
    Ok(to)
}

fn is_seen(p: &Path) -> bool {
    p.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(SEEN_SUFFIX))
}

/// All reports in `dir`, oldest first.
fn reports(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(u64, String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_owned();
            let rest = name.strip_prefix("crash-")?.strip_suffix(".txt")?;
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            let when = digits.parse().ok()?;
            Some((when, name, e.path()))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, _, p)| p).collect()
}

fn prune(dir: &Path) {
    let all = reports(dir);
    let extra = all.len().saturating_sub(KEEP_REPORTS);
    for old in &all[..extra] {
        let _ = std::fs::remove_file(old);
    }
}

/// Builds a "new issue" link for `repo` with a saved report's title and body.
/// Paths inside `profile` (the user's profile folder, e.g. `C:\Users\Sam`)
/// are replaced with `%USERPROFILE%`. A body too long for a URL is trimmed,
/// stack first.
pub fn issue_url(repo: &str, report_text: &str, profile: Option<&str>) -> String {
    let text = match profile {
        Some(p) if p.len() > 3 => replace_ignore_case(report_text, p, "%USERPROFILE%"),
        _ => report_text.to_owned(),
    };
    let (title, body) = match text.split_once('\n') {
        Some((first, rest)) => (
            first.trim_start_matches("# ").trim().to_owned(),
            rest.trim_start().to_owned(),
        ),
        None => ("Crash".to_owned(), text.clone()),
    };
    let intro = "<!-- Deskmate wrote this report on your PC. Nothing has been sent yet. \
                 Add what you were doing when it happened, if you remember, then submit. -->\n\n\
                 **What I was doing:**\n\n\n";
    let base = format!(
        "{}/issues/new?labels=crash&title={}&body=",
        repo.trim_end_matches('/'),
        encode(&title)
    );
    let mut body = format!("{intro}{body}");
    loop {
        let url = format!("{base}{}", encode(&body));
        if url.len() <= MAX_URL_LEN {
            return url;
        }
        // Drop the last stack line (the outermost frames matter least), or
        // failing that, cut the text.
        match trim_last_frame(&body) {
            Some(shorter) => body = shorter,
            None => {
                let mut cut = body.len() * 3 / 4;
                while !body.is_char_boundary(cut) {
                    cut -= 1;
                }
                body.truncate(cut);
                body.push_str("\n… (cut to fit; the full report is in the crashes folder)");
            }
        }
    }
}

/// Removes the last numbered stack line, adding a "… more" marker once.
fn trim_last_frame(body: &str) -> Option<String> {
    const MARK: &str = "   … more frames in the saved report\n";
    let stack = body.find("## Stack")?;
    let lines: Vec<&str> = body[stack..].lines().collect();
    let last = lines.iter().rposition(|l| {
        let t = l.trim_start();
        t.split_once(' ')
            .is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    })?;
    // Keep at least the 8 innermost frames.
    let numbered = lines
        .iter()
        .filter(|l| {
            l.trim_start()
                .split_once(' ')
                .is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        })
        .count();
    if numbered <= 8 {
        return None;
    }
    let mut out = body[..stack].to_owned();
    for (i, l) in lines.iter().enumerate() {
        if i == last {
            if !body.contains(MARK) {
                out.push_str(MARK);
            }
            continue;
        }
        out.push_str(l);
        out.push('\n');
    }
    Some(out)
}

/// Percent-encodes everything except unreserved URL characters.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn replace_ignore_case(text: &str, find: &str, with: &str) -> String {
    let lower_text = text.to_lowercase();
    let lower_find = find.to_lowercase();
    // Lower-casing can change byte lengths outside ASCII; fall back to an
    // exact replace then.
    if lower_text.len() != text.len() || lower_find.len() != find.len() {
        return text.replace(find, with);
    }
    let mut out = String::with_capacity(text.len());
    let mut start = 0;
    while let Some(i) = lower_text[start..].find(&lower_find) {
        out.push_str(&text[start..start + i]);
        out.push_str(with);
        start += i + find.len();
    }
    out.push_str(&text[start..]);
    out
}

fn first_line(s: &str, max: usize) -> String {
    let line = s.lines().next().unwrap_or_default();
    if line.chars().count() <= max {
        line.to_owned()
    } else {
        let mut t: String = line.chars().take(max - 1).collect();
        t.push('…');
        t
    }
}

/// `2026-12-15 09:30 UTC` from Unix seconds.
fn format_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        (rem % 3600) / 60
    )
}

// ------------------------------------------------------------ panic hook

struct Recorder {
    dir: PathBuf,
    env: Environment,
    stack: fn() -> Vec<String>,
}

static RECORDER: OnceLock<Recorder> = OnceLock::new();
static RECORDED: AtomicBool = AtomicBool::new(false);

/// Writes a report for every panic from now on, then runs the previous hook.
/// `stack` captures the current thread's stack as `module+offset` lines (the
/// platform crate provides it; pass `Vec::new` where there's none).
///
/// Call once, early. Later calls are ignored.
pub fn install_panic_hook(dir: PathBuf, env: Environment, stack: fn() -> Vec<String>) {
    if RECORDER.set(Recorder { dir, env, stack }).is_err() {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "(no message)".to_owned()
        };
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        tracing::error!(%message, ?location, "panic");
        record(CrashKind::Panic, message, location);
        previous(info);
    }));
}

/// Records a crash with the settings given to [`install_panic_hook`]. For the
/// platform's exception handler. Does nothing if the hook isn't installed.
pub fn record(kind: CrashKind, message: String, location: Option<String>) {
    let Some(r) = RECORDER.get() else { return };
    // Only the first crash of a run: anything after it (a panic while
    // unwinding, threads dying because the main one did) is a consequence.
    if RECORDED.swap(true, Ordering::AcqRel) {
        return;
    }
    let thread = std::thread::current();
    let report = CrashReport {
        kind,
        message,
        location,
        thread: thread.name().unwrap_or("unnamed").to_owned(),
        when: unix_seconds(),
        frames: (r.stack)(),
    };
    if let Err(e) = write(&r.dir, &report, &r.env) {
        tracing::error!("couldn't save the crash report: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Environment {
        Environment {
            version: "0.1.0".into(),
            arch: "x86_64".into(),
            os: "Windows 11 23H2 (build 22631.4602)".into(),
        }
    }

    fn report(when: u64, frames: usize) -> CrashReport {
        CrashReport {
            kind: CrashKind::Panic,
            message: r"couldn't open C:\Users\Sam\AppData\Local\Deskmate\x".into(),
            location: Some("crates/deskmate-app/src/app.rs:10:5".into()),
            thread: "main".into(),
            when,
            frames: (0..frames)
                .map(|i| format!("Deskmate.exe+0x{:x}", 0x1000 + i * 16))
                .collect(),
        }
    }

    #[test]
    fn text_has_the_facts() {
        let text = report(1_765_791_000, 2).to_text(&env());
        assert!(text.starts_with("# Crash: couldn't open"));
        assert!(text.contains("- Version: 0.1.0 (x86_64)"));
        assert!(text.contains("- Windows: Windows 11 23H2"));
        assert!(text.contains("- When: 2025-12-15 09:30 UTC"));
        assert!(text.contains("at crates/deskmate-app/src/app.rs:10:5"));
        assert!(text.contains(" 1 Deskmate.exe+0x1010"));
    }

    #[test]
    fn exception_title_has_the_code() {
        let r = CrashReport {
            kind: CrashKind::Exception(0xC000_0005),
            message: "access violation".into(),
            ..report(0, 0)
        };
        assert_eq!(r.title(), "Crash: access violation (0xC0000005)");
        assert!(r.to_text(&env()).contains("(not captured)"));
    }

    #[test]
    fn dates() {
        assert_eq!(format_utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_utc(951_782_400), "2000-02-29 00:00 UTC");
        assert_eq!(format_utc(1_798_761_599), "2026-12-31 23:59 UTC");
    }

    #[test]
    fn write_unseen_and_mark_seen() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), &report(100, 1), &env()).unwrap();
        let b = write(dir.path(), &report(200, 1), &env()).unwrap();
        // Same second: a second file, not an overwrite.
        let b2 = write(dir.path(), &report(200, 1), &env()).unwrap();
        assert_ne!(b, b2);
        assert_eq!(unseen(dir.path()).len(), 3);
        assert_eq!(unseen(dir.path())[2], a, "oldest last");

        let seen = mark_seen(&a).unwrap();
        assert!(seen.to_string_lossy().ends_with("crash-100.seen.txt"));
        assert!(seen.exists() && !a.exists());
        assert_eq!(unseen(dir.path()).len(), 2);
        assert_eq!(mark_seen(&seen).unwrap(), seen, "already seen");
    }

    #[test]
    fn keeps_only_the_newest_reports() {
        let dir = tempfile::tempdir().unwrap();
        for when in 0..(KEEP_REPORTS as u64 + 3) {
            write(dir.path(), &report(1000 + when, 1), &env()).unwrap();
        }
        let left = reports(dir.path());
        assert_eq!(left.len(), KEEP_REPORTS);
        assert!(left[0].to_string_lossy().ends_with("crash-1003.txt"));
    }

    #[test]
    fn issue_url_hides_the_profile_folder() {
        let text = report(100, 3).to_text(&env());
        let url = issue_url(
            "https://github.com/BasicallyMental/deskmate/",
            &text,
            Some(r"c:\users\sam"),
        );
        assert!(url.starts_with(
            "https://github.com/BasicallyMental/deskmate/issues/new?labels=crash&title=Crash%3A%20"
        ));
        assert!(!url.contains("Sam"), "{url}");
        assert!(url.contains("%25USERPROFILE%25"));
        assert!(url.contains("Deskmate.exe%2B0x1020"));
    }

    #[test]
    fn long_reports_are_trimmed_to_fit() {
        let text = report(100, 400).to_text(&env());
        let url = issue_url("https://github.com/o/r", &text, None);
        assert!(url.len() <= MAX_URL_LEN);
        assert!(url.contains("more%20frames%20in%20the%20saved%20report"));
        // The innermost frames survive.
        assert!(url.contains("Deskmate.exe%2B0x1000"));

        let huge = format!("# t\n{}", "x".repeat(20_000));
        let url = issue_url("https://github.com/o/r", &huge, None);
        assert!(url.len() <= MAX_URL_LEN);
        assert!(url.contains("cut%20to%20fit"));
    }
}
