//! Startup items as Deskmate shows them.

use deskmate_core::startup::{ApprovedList, RegistryKind, Scope, SignatureStatus};
use serde::{Deserialize, Serialize};

/// What kind of thing an item is, which decides how it's grouped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Category {
    /// Something you open and use.
    App,
    /// Meant to work unseen: sync, drivers, device software, security.
    Background,
    /// Only checks for updates.
    Updater,
}

impl Category {
    pub const ALL: [Category; 3] = [Category::App, Category::Background, Category::Updater];

    pub fn label(self) -> &'static str {
        match self {
            Self::App => "App",
            Self::Background => "Background",
            Self::Updater => "Updater",
        }
    }
}

/// Where Windows keeps an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    Registry {
        scope: Scope,
        wow64: bool,
        kind: RegistryKind,
    },
    Folder {
        scope: Scope,
    },
    Packaged,
    Task,
    Service,
    Winlogon,
    ActiveSetup,
}

/// Which tab of the Startup page an item is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    /// Run keys, Startup folders and packaged apps: what Task Manager shows.
    Apps,
    Tasks,
    Services,
    /// Winlogon and Active Setup.
    Other,
}

impl Source {
    pub fn group(self) -> Group {
        match self {
            Self::Registry { .. } | Self::Folder { .. } | Self::Packaged => Group::Apps,
            Self::Task => Group::Tasks,
            Self::Service => Group::Services,
            Self::Winlogon | Self::ActiveSetup => Group::Other,
        }
    }

    /// Where to look for it, in words.
    pub fn describe(self) -> String {
        let hive = |s: Scope| match s {
            Scope::User => "HKCU",
            Scope::Machine => "HKLM",
        };
        match self {
            Self::Registry { scope, wow64, kind } => {
                let key = match kind {
                    RegistryKind::Run => "Run",
                    RegistryKind::RunOnce => "RunOnce",
                    RegistryKind::Policy => "Policies\\Explorer\\Run",
                };
                let wow = if wow64 { "WOW6432Node\\" } else { "" };
                format!("Registry: {}\\Software\\{wow}...\\{key}", hive(scope))
            }
            Self::Folder { scope: Scope::User } => "Your Startup folder".into(),
            Self::Folder {
                scope: Scope::Machine,
            } => "All users' Startup folder".into(),
            Self::Packaged => "Store app startup task".into(),
            Self::Task => "Task Scheduler".into(),
            Self::Service => "Service (automatic)".into(),
            Self::Winlogon => "Winlogon (changed from Windows' default)".into(),
            Self::ActiveSetup => "Active Setup (runs once per user)".into(),
        }
    }
}

/// How an item is switched on and off, if Deskmate can.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Switch {
    /// A `StartupApproved` value, like Task Manager uses.
    Approved {
        scope: Scope,
        list: ApprovedList,
        name: String,
    },
    Packaged {
        family: String,
        task_id: String,
    },
    Task {
        path: String,
    },
}

impl Switch {
    /// Needs administrator rights to change.
    pub fn needs_admin(&self) -> bool {
        matches!(
            self,
            Self::Approved {
                scope: Scope::Machine,
                ..
            }
        )
    }
}

/// How Deskmate starts an item it is delaying.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum Launch {
    /// A command line, as a Run entry holds.
    Command(String),
    /// A file opened like a double-click (a Startup folder shortcut).
    Open(String),
}

/// On, off, or started by Deskmate a while after sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "state", content = "seconds")]
pub enum ItemState {
    Enabled,
    Disabled,
    Delayed(u32),
}

impl ItemState {
    pub fn label(self) -> String {
        match self {
            Self::Enabled => "On".into(),
            Self::Disabled => "Off".into(),
            Self::Delayed(s) => format!("Delayed {}", delay_label(s)),
        }
    }

    pub fn starts(self) -> bool {
        !matches!(self, Self::Disabled)
    }
}

/// The delays offered.
pub const DELAYS: [u32; 4] = [30, 60, 120, 300];

/// "30 s", "1 min", "2 min 30 s".
pub fn delay_label(seconds: u32) -> String {
    match (seconds / 60, seconds % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

/// Why an item can't be changed (when it can't).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadOnly {
    /// Runs once and removes itself.
    RunOnce,
    /// Set by an organisation's policy.
    Policy,
    /// Services are shown, not changed (use services.msc).
    Service,
    /// Winlogon and Active Setup: shown for completeness.
    System,
}

impl ReadOnly {
    pub fn reason(self) -> &'static str {
        match self {
            Self::RunOnce => "Runs once at the next sign-in, then removes itself.",
            Self::Policy => "Set by your organisation or an installer's policy.",
            Self::Service => {
                "Services are shown here for reference. Change them in Services (services.msc)."
            }
            Self::System => "Part of how Windows signs you in. Shown for reference only.",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupItem {
    /// Stable across scans, e.g. `run:user:64:OneDrive`.
    pub id: String,
    pub name: String,
    /// The entry's own name, where Windows keeps it.
    pub entry_name: String,
    pub source: Source,
    pub command: Option<String>,
    /// The program, with environment variables expanded.
    pub path: Option<String>,
    pub description: Option<String>,
    pub publisher: Option<String>,
    pub signature: SignatureStatus,
    pub file_exists: bool,
    pub category: Category,
    /// The user picked the category.
    pub category_overridden: bool,
    /// The catalogue recommends keeping it on.
    pub protected: bool,
    /// Part of Windows itself; hidden unless asked for.
    pub windows_component: bool,
    pub state: ItemState,
    pub switch: Option<Switch>,
    pub read_only: Option<ReadOnly>,
    /// How Deskmate would start it if delayed; `None` if it can't be delayed.
    pub launch: Option<Launch>,
    /// Why it can't be delayed, when it could otherwise be switched.
    pub no_delay_reason: Option<&'static str>,
}

impl StartupItem {
    /// Its program's file name, lower case, to match it with running
    /// processes. For a launcher that starts another program
    /// (`Update.exe --processStart Discord.exe`) it's the other program.
    pub fn exe(&self) -> Option<String> {
        let launched = self.command.as_deref().and_then(|c| {
            let (program, args) = deskmate_core::startup::split_command(c);
            let names = crate::items::exe_names(&program, &args);
            (names.len() > 1).then(|| names.last().cloned()).flatten()
        });
        let name = launched.or_else(|| {
            let path = self.path.as_deref()?;
            Some(path.rsplit(['\\', '/']).next()?.trim().to_ascii_lowercase())
        })?;
        name.ends_with(".exe").then_some(name)
    }

    pub fn can_change(&self) -> bool {
        self.switch.is_some()
    }

    pub fn can_delay(&self) -> bool {
        self.switch.is_some() && self.launch.is_some()
    }

    /// Changing it asks for administrator rights.
    pub fn needs_admin(&self) -> bool {
        self.switch.as_ref().is_some_and(|s| s.needs_admin())
    }

    /// The states this item can be put in.
    pub fn choices(&self) -> Vec<ItemState> {
        if !self.can_change() {
            return vec![self.state];
        }
        let mut choices = vec![ItemState::Enabled];
        if self.can_delay() {
            choices.extend(DELAYS.map(ItemState::Delayed));
            if let ItemState::Delayed(s) = self.state
                && !DELAYS.contains(&s)
            {
                choices.push(self.state);
            }
        }
        choices.push(ItemState::Disabled);
        choices
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_names_the_program_that_runs() {
        let mut item = crate::changes::tests::item(
            "x",
            deskmate_core::startup::Scope::User,
            ItemState::Enabled,
        );
        assert_eq!(item.exe().as_deref(), Some("x.exe"));
        item.command = Some(r#""C:\a\Update.exe" --processStart "Discord.exe""#.into());
        item.path = Some(r"C:\a\Update.exe".into());
        assert_eq!(item.exe().as_deref(), Some("discord.exe"));
        item.command = None;
        item.path = Some(r"C:\a\thing.lnk".into());
        assert_eq!(item.exe(), None);
    }

    #[test]
    fn labels() {
        assert_eq!(delay_label(30), "30 s");
        assert_eq!(delay_label(60), "1 min");
        assert_eq!(delay_label(150), "2 min 30 s");
        assert_eq!(ItemState::Delayed(120).label(), "Delayed 2 min");
    }

    #[test]
    fn state_serialises_readably() {
        let json = serde_json::to_string(&ItemState::Delayed(60)).unwrap();
        assert_eq!(json, r#"{"state":"delayed","seconds":60}"#);
        let back: ItemState = serde_json::from_str(r#"{"state":"enabled"}"#).unwrap();
        assert_eq!(back, ItemState::Enabled);
    }
}
