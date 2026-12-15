//! Startup entries as Windows stores them. `deskmate-platform` reads them,
//! `deskmate-startup` makes sense of them, and `deskmate-elevated` carries out
//! the few changes that need administrator rights. Plain data only.

use serde::{Deserialize, Serialize};

/// Whose entry it is: the current user's (HKCU, own Startup folder) or every
/// user's (HKLM, all-users Startup folder, which needs admin rights to change).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    User,
    Machine,
}

/// The `Explorer\StartupApproved` list that holds an entry's on/off state,
/// shared with Task Manager and Settings › Apps › Startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovedList {
    /// `...\Run` entries.
    Run,
    /// 32-bit `WOW6432Node\...\Run` entries.
    Run32,
    /// Startup folder files.
    StartupFolder,
}

impl ApprovedList {
    pub fn key_name(self) -> &'static str {
        match self {
            Self::Run => "Run",
            Self::Run32 => "Run32",
            Self::StartupFolder => "StartupFolder",
        }
    }
}

/// `HKCU`/`HKLM` path of a `StartupApproved` list.
pub fn approved_key(list: ApprovedList) -> String {
    format!(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\{}",
        list.key_name()
    )
}

/// Whether a `StartupApproved` value means "disabled". The value is 12 bytes:
/// a flag byte (even = enabled, odd = disabled; seen: 0x02/0x06 and
/// 0x03/0x07), three bytes of padding, then when it was disabled (FILETIME).
pub fn approved_is_disabled(value: &[u8]) -> bool {
    value.first().is_some_and(|flag| flag & 1 == 1)
}

/// The value Task Manager writes: enabled, or disabled at `unix_seconds`.
pub fn approved_value(enabled: bool, unix_seconds: u64) -> [u8; 12] {
    let mut value = [0u8; 12];
    if enabled {
        value[0] = 0x02;
    } else {
        value[0] = 0x03;
        // FILETIME: 100 ns intervals since 1601.
        let filetime = (unix_seconds + 11_644_473_600) * 10_000_000;
        value[4..].copy_from_slice(&filetime.to_le_bytes());
    }
    value
}

/// Which `Run`-style key an entry is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RegistryKind {
    Run,
    /// Runs once at the next sign-in and deletes itself.
    RunOnce,
    /// `Policies\Explorer\Run`, set by an organisation or installer.
    Policy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryEntry {
    pub scope: Scope,
    /// In the 32-bit (`WOW6432Node`) view.
    pub wow64: bool,
    pub kind: RegistryKind,
    pub name: String,
    pub command: String,
    /// The entry's `StartupApproved` value, if it has one.
    pub approved: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderEntry {
    pub scope: Scope,
    pub file_name: String,
    pub path: String,
    /// For shortcuts: what they point to, and with which arguments.
    pub target: Option<String>,
    pub arguments: Option<String>,
    pub approved: Option<Vec<u8>>,
}

/// A packaged (Store/MSIX) app's startup task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackagedTask {
    pub family: String,
    pub task_id: String,
    pub app_name: Option<String>,
    pub publisher: Option<String>,
    pub executable: Option<String>,
    /// `StartupTaskState`: 0 disabled, 1 disabled by the user, 2 enabled,
    /// 3 disabled by policy, 4 enabled by policy. `None` if the task has never
    /// been switched, in which case `enabled_by_default` applies.
    pub state: Option<u32>,
    pub enabled_by_default: bool,
}

impl PackagedTask {
    pub fn is_enabled(&self) -> bool {
        match self.state {
            Some(s) => s == 2 || s == 4,
            None => self.enabled_by_default,
        }
    }

    /// Set by policy: can't be changed.
    pub fn is_policy(&self) -> bool {
        matches!(self.state, Some(3 | 4))
    }
}

/// A Task Scheduler task that runs at sign-in or at boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledTask {
    /// Full path, e.g. `\Adobe Acrobat Update Task`.
    pub path: String,
    pub enabled: bool,
    pub at_logon: bool,
    pub at_boot: bool,
    pub command: Option<String>,
    pub arguments: Option<String>,
    pub author: Option<String>,
}

/// A service that starts automatically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoService {
    pub name: String,
    pub display_name: String,
    pub image_path: Option<String>,
    /// "Automatic (Delayed Start)".
    pub delayed: bool,
    pub description: Option<String>,
}

/// A Winlogon value that differs from Windows' default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinlogonValue {
    pub name: String,
    pub value: String,
    pub default: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSetupEntry {
    pub id: String,
    pub name: String,
    pub stub_path: String,
}

/// Everything found that starts with Windows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawScan {
    pub registry: Vec<RegistryEntry>,
    pub folders: Vec<FolderEntry>,
    pub packaged: Vec<PackagedTask>,
    pub tasks: Vec<ScheduledTask>,
    pub services: Vec<AutoService>,
    pub winlogon: Vec<WinlogonValue>,
    pub active_setup: Vec<ActiveSetupEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SignatureStatus {
    /// Signed, and the signature checks out.
    Valid,
    /// No embedded signature (Windows' own files are often signed through a
    /// catalog instead, which isn't checked).
    Unsigned,
    /// Signed, but the signature is broken or untrusted.
    Invalid,
    #[default]
    Unknown,
}

/// What an executable says about itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileFacts {
    pub exists: bool,
    pub description: Option<String>,
    pub company: Option<String>,
    pub signer: Option<String>,
    pub signature: SignatureStatus,
    /// Its manifest asks for administrator rights.
    pub requires_admin: bool,
}

/// One running process, for measuring what startup apps cost.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessSample {
    pub pid: u32,
    /// The executable's file name, lower case.
    pub exe: String,
    /// CPU time used since it started (user and kernel), in milliseconds.
    pub cpu_ms: u64,
    /// Bytes read and written since it started.
    pub io_bytes: u64,
    /// Memory only this process uses, in bytes.
    pub memory: u64,
    /// When it started, as Unix seconds (0 if unknown).
    pub started: u64,
}

/// A change only an administrator can make, carried out by
/// `deskmate-elevated` after one UAC prompt. The helper checks each one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "op")]
pub enum ElevatedOp {
    /// Switch an all-users entry on or off in `HKLM\...\StartupApproved`.
    SetApproved {
        list: ApprovedList,
        name: String,
        enabled: bool,
    },
    /// Switch a scheduled task on or off.
    SetTaskEnabled { path: String, enabled: bool },
}

impl ElevatedOp {
    /// Rejects anything malformed, so the helper only ever touches what it's
    /// meant to.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::SetApproved { name, .. } => {
                if name.is_empty() || name.len() > 260 || name.contains('\0') {
                    return Err("bad entry name".into());
                }
            }
            Self::SetTaskEnabled { path, .. } => {
                if !path.starts_with('\\') || path.len() > 1024 || path.contains('\0') {
                    return Err("bad task path".into());
                }
            }
        }
        Ok(())
    }
}

/// Splits a command line into the program and its arguments. Handles quoted
/// paths and unquoted paths with spaces (`C:\Program Files\App\app.exe -x`).
pub fn split_command(command: &str) -> (String, String) {
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"') {
        return match rest.find('"') {
            Some(end) => (rest[..end].to_string(), rest[end + 1..].trim().to_string()),
            None => (rest.to_string(), String::new()),
        };
    }
    let lower = command.to_ascii_lowercase();
    let mut search = 0;
    while let Some(found) = lower[search..].find(".exe") {
        let end = search + found + 4;
        if end == command.len() || command[end..].starts_with(char::is_whitespace) {
            return (
                command[..end].to_string(),
                command[end..].trim().to_string(),
            );
        }
        search = end;
    }
    match command.split_once(char::is_whitespace) {
        Some((program, args)) => (program.to_string(), args.trim().to_string()),
        None => (command.to_string(), String::new()),
    }
}

/// A package's family name (`Name_PublisherId`) from its full name
/// (`Name_Version_Architecture_ResourceId_PublisherId`).
pub fn package_family(full_name: &str) -> Option<String> {
    let parts: Vec<&str> = full_name.split('_').collect();
    (parts.len() == 5).then(|| format!("{}_{}", parts[0], parts[4]))
}

/// A startup task declared in a package's `AppxManifest.xml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestTask {
    pub task_id: String,
    pub enabled: bool,
    pub executable: Option<String>,
}

/// The startup tasks in an `AppxManifest.xml`, and the publisher's display
/// name. A small scanner rather than a full XML parser: manifests are
/// machine-written, and only a few attributes are needed.
pub fn parse_manifest(xml: &str) -> (Option<String>, Vec<ManifestTask>) {
    let publisher = element_text(xml, "PublisherDisplayName");
    let mut tasks = Vec::new();
    let mut executable: Option<String> = None;
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        let Some(len) = rest[start..].find('>') else {
            break;
        };
        let tag = &rest[start + 1..start + len];
        rest = &rest[start + len + 1..];
        if tag.starts_with('/') || tag.starts_with('?') || tag.starts_with('!') {
            continue;
        }
        let name = tag.split(char::is_whitespace).next().unwrap_or("");
        let local = name.rsplit(':').next().unwrap_or(name);
        if local == "Extension" {
            executable = (attribute(tag, "Category").as_deref() == Some("windows.startupTask"))
                .then(|| attribute(tag, "Executable"))
                .flatten();
        } else if local == "StartupTask"
            && let Some(task_id) = attribute(tag, "TaskId")
        {
            tasks.push(ManifestTask {
                task_id,
                enabled: attribute(tag, "Enabled").is_some_and(|v| v.eq_ignore_ascii_case("true")),
                executable: executable.clone(),
            });
        }
    }
    (publisher, tasks)
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let mut search = 0;
    while let Some(found) = tag[search..].find(name) {
        let at = search + found;
        let before_ok = at == 0 || tag[..at].ends_with(char::is_whitespace);
        let after = tag[at + name.len()..].trim_start();
        if before_ok && let Some(after) = after.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next()?;
            if quote == '"' || quote == '\'' {
                let value = &after[1..];
                let end = value.find(quote)?;
                return Some(unescape(&value[..end]));
            }
        }
        search = at + name.len();
    }
    None
}

fn element_text(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find('<')?;
    let text = unescape(xml[start..start + end].trim());
    (!text.is_empty() && !text.starts_with("ms-resource:")).then_some(text)
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approved_values() {
        assert!(!approved_is_disabled(&approved_value(true, 0)));
        let off = approved_value(false, 1_700_000_000);
        assert!(approved_is_disabled(&off));
        assert_eq!(&off[1..4], &[0, 0, 0]);
        assert_eq!(
            u64::from_le_bytes(off[4..].try_into().unwrap()),
            (1_700_000_000 + 11_644_473_600) * 10_000_000
        );
        assert!(!approved_is_disabled(&[0x06, 0, 0, 0]));
        assert!(approved_is_disabled(&[0x07]));
        assert!(!approved_is_disabled(&[]));
    }

    #[test]
    fn elevated_ops_are_checked_and_round_trip() {
        let ops = vec![
            ElevatedOp::SetApproved {
                list: ApprovedList::Run32,
                name: "Steam".into(),
                enabled: false,
            },
            ElevatedOp::SetTaskEnabled {
                path: r"\Adobe Acrobat Update Task".into(),
                enabled: true,
            },
        ];
        let json = serde_json::to_string(&ops).unwrap();
        assert_eq!(serde_json::from_str::<Vec<ElevatedOp>>(&json).unwrap(), ops);
        assert!(ops.iter().all(|o| o.validate().is_ok()));
        assert!(
            ElevatedOp::SetTaskEnabled {
                path: "C:/x".into(),
                enabled: true
            }
            .validate()
            .is_err()
        );
        assert!(
            ElevatedOp::SetApproved {
                list: ApprovedList::Run,
                name: String::new(),
                enabled: true
            }
            .validate()
            .is_err()
        );
        let packaged = PackagedTask {
            family: "f".into(),
            task_id: "t".into(),
            app_name: None,
            publisher: None,
            executable: None,
            state: None,
            enabled_by_default: true,
        };
        assert!(packaged.is_enabled());
        assert!(
            !PackagedTask {
                state: Some(1),
                ..packaged.clone()
            }
            .is_enabled()
        );
        assert!(
            PackagedTask {
                state: Some(4),
                ..packaged
            }
            .is_policy()
        );
    }

    #[test]
    fn commands_split() {
        let s = |c: &str| split_command(c);
        assert_eq!(
            s(r#""C:\Program Files\App\app.exe" --min"#),
            (r"C:\Program Files\App\app.exe".into(), "--min".into())
        );
        assert_eq!(
            s(r"C:\Program Files\Steam\steam.exe -silent"),
            (r"C:\Program Files\Steam\steam.exe".into(), "-silent".into())
        );
        assert_eq!(
            s(r"C:\a.exe.bak\b.exe"),
            (r"C:\a.exe.bak\b.exe".into(), String::new())
        );
        assert_eq!(
            s("rundll32 shell32.dll,Foo"),
            ("rundll32".into(), "shell32.dll,Foo".into())
        );
        assert_eq!(
            s(r#""C:\x y\z.exe"#),
            (r"C:\x y\z.exe".into(), String::new())
        );
    }

    #[test]
    fn manifests() {
        let xml = r#"<?xml version="1.0"?>
<Package xmlns:uap5="x">
  <Properties><DisplayName>ms-resource:AppName</DisplayName>
    <PublisherDisplayName>Spotify AB</PublisherDisplayName></Properties>
  <Applications><Application Id="Spotify" Executable="Spotify.exe">
    <Extensions>
      <uap5:Extension Category="windows.startupTask" Executable="Spotify.exe" EntryPoint="Windows.FullTrustApplication">
        <uap5:StartupTask TaskId='SpotifyStartupTask' Enabled="false" DisplayName="Spotify &amp; friends" />
      </uap5:Extension>
      <uap:Extension Category="windows.protocol"><uap:Protocol Name="spotify"/></uap:Extension>
    </Extensions>
  </Application></Applications>
</Package>"#;
        let (publisher, tasks) = parse_manifest(xml);
        assert_eq!(publisher.as_deref(), Some("Spotify AB"));
        assert_eq!(
            tasks,
            [ManifestTask {
                task_id: "SpotifyStartupTask".into(),
                enabled: false,
                executable: Some("Spotify.exe".into()),
            }]
        );
        assert_eq!(parse_manifest("<Package/>"), (None, vec![]));
        assert_eq!(
            package_family("SpotifyAB.SpotifyMusic_1.2.3.0_x64__zpdnekdrzrea0").as_deref(),
            Some("SpotifyAB.SpotifyMusic_zpdnekdrzrea0")
        );
        assert_eq!(package_family("bad"), None);
    }
}
