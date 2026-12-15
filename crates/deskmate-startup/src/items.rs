//! Turns what the scanners found into [`StartupItem`]s.

use std::collections::HashMap;

use deskmate_core::startup::{
    ApprovedList, FileFacts, RawScan, RegistryKind, Scope, approved_is_disabled, split_command,
};

use crate::catalog::{Catalog, CatalogEntry, Key};
use crate::model::{Category, ItemState, Launch, ReadOnly, Source, StartupItem, Switch};

/// What item building needs besides the scan.
pub struct Context<'a> {
    pub catalog: &'a Catalog,
    /// Facts about an executable (cached by the caller).
    pub facts: &'a mut dyn FnMut(&str) -> FileFacts,
    /// Expands `%VARIABLES%`.
    pub expand: &'a dyn Fn(&str) -> String,
    /// Categories the user picked, by item id.
    pub categories: &'a HashMap<String, Category>,
    /// Items Deskmate is delaying, by id, with their delay.
    pub delayed: &'a HashMap<String, u32>,
    /// Deskmate's own executable name (lower case), which mustn't be delayed.
    pub own_exe: &'a str,
}

impl std::fmt::Debug for Context<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context").finish_non_exhaustive()
    }
}

/// Builds every item in `raw`, sorted by group then name.
pub fn build(raw: &RawScan, cx: &mut Context<'_>) -> Vec<StartupItem> {
    let mut items = Vec::new();

    for e in &raw.registry {
        let id = format!(
            "reg:{}:{}:{}:{}",
            scope_key(e.scope),
            if e.wow64 { 32 } else { 64 },
            match e.kind {
                RegistryKind::Run => "run",
                RegistryKind::RunOnce => "runonce",
                RegistryKind::Policy => "policy",
            },
            e.name
        );
        let source = Source::Registry {
            scope: e.scope,
            wow64: e.wow64,
            kind: e.kind,
        };
        let (switch, read_only) = match e.kind {
            RegistryKind::Run => (
                Some(Switch::Approved {
                    scope: e.scope,
                    list: if e.wow64 && e.scope == Scope::Machine {
                        ApprovedList::Run32
                    } else {
                        ApprovedList::Run
                    },
                    name: e.name.clone(),
                }),
                None,
            ),
            RegistryKind::RunOnce => (None, Some(ReadOnly::RunOnce)),
            RegistryKind::Policy => (None, Some(ReadOnly::Policy)),
        };
        let enabled = !e.approved.as_deref().is_some_and(approved_is_disabled);
        let launch = switch.as_ref().map(|_| Launch::Command(e.command.clone()));
        items.push(app_item(
            cx,
            Partial {
                id,
                entry_name: e.name.clone(),
                source,
                command: e.command.clone(),
                enabled,
                switch,
                read_only,
                launch,
            },
        ));
    }

    for e in &raw.folders {
        let id = format!("folder:{}:{}", scope_key(e.scope), e.file_name);
        let command = match (&e.target, &e.arguments) {
            (Some(t), Some(a)) if !a.is_empty() => format!("\"{t}\" {a}"),
            (Some(t), _) => format!("\"{t}\""),
            (None, _) => format!("\"{}\"", e.path),
        };
        let entry_name = e
            .file_name
            .strip_suffix(".lnk")
            .unwrap_or(&e.file_name)
            .to_string();
        items.push(app_item(
            cx,
            Partial {
                id,
                entry_name,
                source: Source::Folder { scope: e.scope },
                command,
                enabled: !e.approved.as_deref().is_some_and(approved_is_disabled),
                switch: Some(Switch::Approved {
                    scope: e.scope,
                    list: ApprovedList::StartupFolder,
                    name: e.file_name.clone(),
                }),
                read_only: None,
                launch: Some(Launch::Open(e.path.clone())),
            },
        ));
    }

    for t in &raw.packaged {
        let entry = cx.catalog.find(Key::Package(&t.family));
        let path = t.executable.clone();
        let facts = path.as_deref().map(|p| (cx.facts)(p)).unwrap_or_default();
        let name = t
            .app_name
            .clone()
            .or_else(|| entry.map(|e| e.name.clone()))
            .unwrap_or_else(|| t.family.split('_').next().unwrap_or(&t.family).to_string());
        let id = format!("pkg:{}!{}", t.family, t.task_id);
        let category = category_for(cx, &id, entry, Category::App);
        items.push(StartupItem {
            id,
            name,
            entry_name: t.task_id.clone(),
            source: Source::Packaged,
            command: None,
            path,
            description: entry.map(|e| e.description.clone()),
            publisher: t.publisher.clone().or(facts.company),
            signature: facts.signature,
            file_exists: true,
            category: category.0,
            category_overridden: category.1,
            protected: entry.is_some_and(|e| e.protected),
            windows_component: false,
            state: if t.is_enabled() {
                ItemState::Enabled
            } else {
                ItemState::Disabled
            },
            switch: (!t.is_policy()).then(|| Switch::Packaged {
                family: t.family.clone(),
                task_id: t.task_id.clone(),
            }),
            read_only: t.is_policy().then_some(ReadOnly::Policy),
            launch: None,
            no_delay_reason: Some("Store apps can't be delayed yet."),
        });
    }

    for t in &raw.tasks {
        let command = t.command.as_ref().map(|c| match &t.arguments {
            Some(a) if !a.is_empty() => format!("\"{c}\" {a}"),
            _ => format!("\"{c}\""),
        });
        let path = t.command.as_deref().map(|c| (cx.expand)(c));
        let facts = path.as_deref().map(|p| (cx.facts)(p)).unwrap_or_default();
        let entry = cx.catalog.find(Key::Task(&t.path));
        let leaf = t.path.rsplit('\\').next().unwrap_or(&t.path).to_string();
        let id = format!("task:{}", t.path);
        let fallback = if contains_update(&t.path) {
            Category::Updater
        } else {
            Category::Background
        };
        let category = category_for(cx, &id, entry, fallback);
        let publisher = facts
            .company
            .clone()
            .or(facts.signer.clone())
            .or(t.author.clone());
        items.push(StartupItem {
            id,
            name: leaf,
            entry_name: t.path.clone(),
            source: Source::Task,
            command,
            windows_component: is_windows(path.as_deref(), publisher.as_deref()),
            path,
            description: entry
                .map(|e| e.description.clone())
                .or_else(|| facts.description.clone()),
            publisher,
            signature: facts.signature,
            file_exists: facts.exists,
            category: category.0,
            category_overridden: category.1,
            protected: entry.is_some_and(|e| e.protected),
            state: if t.enabled {
                ItemState::Enabled
            } else {
                ItemState::Disabled
            },
            switch: Some(Switch::Task {
                path: t.path.clone(),
            }),
            read_only: None,
            launch: None,
            no_delay_reason: Some(
                "Scheduled tasks can't be delayed here; Task Scheduler has its own delay setting.",
            ),
        });
    }

    for s in &raw.services {
        let path = s
            .image_path
            .as_deref()
            .map(|p| service_program(p, cx.expand));
        let facts = path.as_deref().map(|p| (cx.facts)(p)).unwrap_or_default();
        let entry = cx.catalog.find(Key::Service(&s.name));
        let id = format!("svc:{}", s.name);
        let fallback = if contains_update(&s.name) || contains_update(&s.display_name) {
            Category::Updater
        } else {
            Category::Background
        };
        let category = category_for(cx, &id, entry, fallback);
        let publisher = facts.company.clone().or(facts.signer.clone());
        items.push(StartupItem {
            id,
            name: s.display_name.clone(),
            entry_name: s.name.clone(),
            source: Source::Service,
            command: s.image_path.clone(),
            windows_component: is_windows(path.as_deref(), publisher.as_deref()),
            path,
            description: entry
                .map(|e| e.description.clone())
                .or_else(|| s.description.clone()),
            publisher,
            signature: facts.signature,
            file_exists: facts.exists,
            category: category.0,
            category_overridden: category.1,
            protected: entry.is_some_and(|e| e.protected),
            state: if s.delayed {
                // "Automatic (Delayed Start)", Windows' own delay.
                ItemState::Delayed(120)
            } else {
                ItemState::Enabled
            },
            switch: None,
            read_only: Some(ReadOnly::Service),
            launch: None,
            no_delay_reason: None,
        });
    }

    for w in &raw.winlogon {
        let id = format!("winlogon:{}", w.name);
        let category = category_for(cx, &id, None, Category::Background);
        let path = (cx.expand)(&split_command(&w.value).0);
        let facts = (cx.facts)(&path);
        items.push(StartupItem {
            id,
            name: format!("Winlogon {}", w.name),
            entry_name: w.name.clone(),
            source: Source::Winlogon,
            command: Some(w.value.clone()),
            path: Some(path),
            description: Some(format!(
                "Windows normally has \"{}\" here. A different value is often harmless, but malware uses it too.",
                w.default
            )),
            publisher: facts.company.or(facts.signer),
            signature: facts.signature,
            file_exists: facts.exists,
            category: category.0,
            category_overridden: category.1,
            protected: false,
            windows_component: false,
            state: ItemState::Enabled,
            switch: None,
            read_only: Some(ReadOnly::System),
            launch: None,
            no_delay_reason: None,
        });
    }

    for a in &raw.active_setup {
        let id = format!("activesetup:{}", a.id);
        let category = category_for(cx, &id, None, Category::Background);
        let path = (cx.expand)(&split_command(&a.stub_path).0);
        let facts = (cx.facts)(&path);
        let publisher = facts.company.clone().or(facts.signer.clone());
        items.push(StartupItem {
            id,
            name: if a.name.is_empty() {
                a.id.clone()
            } else {
                a.name.clone()
            },
            entry_name: a.id.clone(),
            source: Source::ActiveSetup,
            command: Some(a.stub_path.clone()),
            windows_component: is_windows(Some(&path), publisher.as_deref()),
            path: Some(path),
            description: Some(
                "Runs once for each new user who signs in, usually to finish an installation."
                    .into(),
            ),
            publisher,
            signature: facts.signature,
            file_exists: facts.exists,
            category: category.0,
            category_overridden: category.1,
            protected: false,
            state: ItemState::Enabled,
            switch: None,
            read_only: Some(ReadOnly::System),
            launch: None,
            no_delay_reason: None,
        });
    }

    items.sort_by(|a, b| {
        group_order(a)
            .cmp(&group_order(b))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    items
}

fn group_order(item: &StartupItem) -> u8 {
    item.source.group() as u8
}

struct Partial {
    id: String,
    entry_name: String,
    source: Source,
    command: String,
    enabled: bool,
    switch: Option<Switch>,
    read_only: Option<ReadOnly>,
    launch: Option<Launch>,
}

/// A Run-key or Startup-folder item.
fn app_item(cx: &mut Context<'_>, p: Partial) -> StartupItem {
    let expanded = (cx.expand)(&p.command);
    let (program, args) = split_command(&expanded);
    let names = exe_names(&program, &args);
    let facts = (cx.facts)(&program);
    let entry = cx.catalog.find(Key::Exe(&names));
    let publisher = facts.company.clone().or(facts.signer.clone());
    let fallback = heuristic_category(&p.entry_name, &program, publisher.as_deref());
    let category = category_for(cx, &p.id, entry, fallback);
    let is_self = names.first().is_some_and(|n| n == cx.own_exe);

    let mut launch = p.launch;
    let mut no_delay_reason = None;
    if p.switch.is_some() {
        if is_self {
            launch = None;
            no_delay_reason = Some("Deskmate starts the delayed items, so it can't delay itself.");
        } else if facts.requires_admin {
            launch = None;
            no_delay_reason = Some(
                "It asks for administrator rights when it starts, so Deskmate can't start it for you.",
            );
        }
    }

    let windows_enabled = p.enabled;
    let state = match cx.delayed.get(&p.id) {
        Some(&s) if !windows_enabled => ItemState::Delayed(s),
        _ if windows_enabled => ItemState::Enabled,
        _ => ItemState::Disabled,
    };

    StartupItem {
        name: entry
            .map(|e| e.name.clone())
            .or_else(|| facts.description.clone().filter(|d| d.len() > 3))
            .unwrap_or_else(|| p.entry_name.clone()),
        id: p.id,
        entry_name: p.entry_name,
        source: p.source,
        command: Some(p.command),
        path: Some(program),
        description: entry.map(|e| e.description.clone()),
        publisher,
        signature: facts.signature,
        file_exists: facts.exists,
        category: category.0,
        category_overridden: category.1,
        protected: is_self || entry.is_some_and(|e| e.protected),
        windows_component: false,
        state,
        switch: p.switch,
        read_only: p.read_only,
        launch,
        no_delay_reason,
    }
}

fn category_for(
    cx: &Context<'_>,
    id: &str,
    entry: Option<&CatalogEntry>,
    fallback: Category,
) -> (Category, bool) {
    match cx.categories.get(id) {
        Some(&c) => (c, true),
        None => (entry.map_or(fallback, |e| e.category), false),
    }
}

/// Companies whose startup programs are usually drivers or device software.
const HARDWARE_VENDORS: [&str; 16] = [
    "realtek",
    "nvidia",
    "intel",
    "advanced micro devices",
    "amd",
    "synaptics",
    "elan",
    "logitech",
    "razer",
    "corsair",
    "dell",
    "hp inc",
    "hewlett",
    "lenovo",
    "asus",
    "conexant",
];

/// A guess for items the catalogue doesn't know.
pub fn heuristic_category(name: &str, program: &str, publisher: Option<&str>) -> Category {
    let file = program.rsplit(['\\', '/']).next().unwrap_or(program);
    if contains_update(name) || contains_update(file) {
        return Category::Updater;
    }
    if let Some(p) = publisher {
        let p = p.to_lowercase();
        if HARDWARE_VENDORS.iter().any(|v| {
            p == *v
                || p.starts_with(&format!("{v} "))
                || p.starts_with(&format!("{v},"))
                || p.starts_with(&format!("{v}."))
        }) {
            return Category::Background;
        }
    }
    Category::App
}

fn contains_update(text: &str) -> bool {
    text.to_lowercase().contains("update")
}

/// Lower-case executable names in a command: the program's, then any others
/// in its arguments (`Update.exe --processStart Discord.exe`).
pub fn exe_names(program: &str, args: &str) -> Vec<String> {
    let file = |s: &str| {
        s.trim_matches('"')
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    let mut names = vec![file(program)];
    for token in args.split_whitespace() {
        let name = file(token);
        if name.ends_with(".exe") && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The program of a service's `ImagePath`, which may use NT-style prefixes.
pub fn service_program(image_path: &str, expand: &dyn Fn(&str) -> String) -> String {
    let (program, _) = split_command(image_path);
    let program = program
        .strip_prefix(r"\??\")
        .map(str::to_string)
        .unwrap_or(program);
    let lower = program.to_ascii_lowercase();
    let program = if lower.starts_with(r"\systemroot\") {
        format!("%SystemRoot%{}", &program[r"\SystemRoot".len()..])
    } else if lower.starts_with(r"system32\") {
        format!(r"%SystemRoot%\{program}")
    } else {
        program
    };
    expand(&program)
}

/// Part of Windows: signed by Microsoft, or in the Windows folder.
fn is_windows(path: Option<&str>, publisher: Option<&str>) -> bool {
    let in_windows = path.is_some_and(|p| {
        let p = p.to_ascii_lowercase();
        p.contains(r":\windows\") || p.starts_with(r"%systemroot%") || p.starts_with(r"%windir%")
    });
    let microsoft = publisher.is_some_and(|p| p.to_ascii_lowercase().starts_with("microsoft"));
    in_windows || microsoft
}

fn scope_key(scope: Scope) -> &'static str {
    match scope {
        Scope::User => "user",
        Scope::Machine => "machine",
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use deskmate_core::startup::{
        AutoService, FolderEntry, PackagedTask, RegistryEntry, ScheduledTask, SignatureStatus,
        approved_value,
    };

    pub(crate) fn sample_scan() -> RawScan {
        RawScan {
            registry: vec![
                RegistryEntry {
                    scope: Scope::User,
                    wow64: false,
                    kind: RegistryKind::Run,
                    name: "Discord".into(),
                    command: r#""C:\Users\me\AppData\Local\Discord\Update.exe" --processStart Discord.exe"#.into(),
                    approved: None,
                },
                RegistryEntry {
                    scope: Scope::User,
                    wow64: false,
                    kind: RegistryKind::Run,
                    name: "Thing".into(),
                    command: r"%LOCALAPPDATA%\Thing\thing.exe /tray".into(),
                    approved: Some(approved_value(false, 1_700_000_000).to_vec()),
                },
                RegistryEntry {
                    scope: Scope::Machine,
                    wow64: true,
                    kind: RegistryKind::Run,
                    name: "Vendor Updater".into(),
                    command: r"C:\Program Files (x86)\Vendor\vupd.exe".into(),
                    approved: Some(approved_value(true, 0).to_vec()),
                },
                RegistryEntry {
                    scope: Scope::User,
                    wow64: false,
                    kind: RegistryKind::RunOnce,
                    name: "Once".into(),
                    command: r"C:\x\once.exe".into(),
                    approved: None,
                },
                RegistryEntry {
                    scope: Scope::User,
                    wow64: false,
                    kind: RegistryKind::Run,
                    name: "Deskmate".into(),
                    command: r#""C:\Apps\Deskmate.exe" --autostart"#.into(),
                    approved: None,
                },
                RegistryEntry {
                    scope: Scope::User,
                    wow64: false,
                    kind: RegistryKind::Run,
                    name: "AdminTool".into(),
                    command: r"C:\Tools\admin.exe".into(),
                    approved: None,
                },
            ],
            folders: vec![FolderEntry {
                scope: Scope::User,
                file_name: "Notes.lnk".into(),
                path: r"C:\Users\me\Start Menu\Programs\Startup\Notes.lnk".into(),
                target: Some(r"C:\Apps\notes.exe".into()),
                arguments: Some("--min".into()),
                approved: None,
            }],
            packaged: vec![PackagedTask {
                family: "SpotifyAB.SpotifyMusic_zpdnekdrzrea0".into(),
                task_id: "SpotifyStartupTask".into(),
                app_name: None,
                publisher: Some("Spotify AB".into()),
                executable: None,
                state: Some(1),
                enabled_by_default: true,
            }],
            tasks: vec![ScheduledTask {
                path: r"\GoogleSystem\GoogleUpdater\GoogleUpdaterTaskSystem".into(),
                enabled: true,
                at_logon: true,
                at_boot: false,
                command: Some(r"C:\Program Files\Google\updater.exe".into()),
                arguments: Some("--wake".into()),
                author: None,
            }],
            services: vec![
                AutoService {
                    name: "WinDefend".into(),
                    display_name: "Microsoft Defender Antivirus Service".into(),
                    image_path: Some(r#""C:\ProgramData\Microsoft\Windows Defender\MsMpEng.exe""#.into()),
                    delayed: false,
                    description: None,
                },
                AutoService {
                    name: "Spooler".into(),
                    display_name: "Print Spooler".into(),
                    image_path: Some(r"%SystemRoot%\System32\spoolsv.exe".into()),
                    delayed: false,
                    description: Some("Prints.".into()),
                },
            ],
            winlogon: vec![],
            active_setup: vec![],
        }
    }

    pub(crate) fn fake_facts(path: &str) -> FileFacts {
        let lower = path.to_ascii_lowercase();
        FileFacts {
            exists: !lower.contains("missing"),
            description: lower.contains("thing").then(|| "Thing Helper".to_string()),
            company: if lower.contains("vendor") {
                Some("Realtek Semiconductor".into())
            } else if lower.contains("spoolsv") || lower.contains("msmpeng") {
                Some("Microsoft Corporation".into())
            } else {
                None
            },
            signer: None,
            signature: SignatureStatus::Unsigned,
            requires_admin: lower.contains("admin.exe"),
        }
    }

    pub(crate) fn fake_expand(s: &str) -> String {
        s.replace("%LOCALAPPDATA%", r"C:\Users\me\AppData\Local")
            .replace("%SystemRoot%", r"C:\Windows")
    }

    fn build_sample(
        delayed: &HashMap<String, u32>,
        cats: &HashMap<String, Category>,
    ) -> Vec<StartupItem> {
        let catalog = Catalog::builtin();
        let mut facts = fake_facts;
        let mut cx = Context {
            catalog: &catalog,
            facts: &mut facts,
            expand: &fake_expand,
            categories: cats,
            delayed,
            own_exe: "deskmate.exe",
        };
        build(&sample_scan(), &mut cx)
    }

    fn get<'a>(items: &'a [StartupItem], id: &str) -> &'a StartupItem {
        items
            .iter()
            .find(|i| i.id == id)
            .unwrap_or_else(|| panic!("no {id}"))
    }

    #[test]
    fn builds_items_from_a_scan() {
        let delayed = HashMap::from([("reg:user:64:run:Thing".to_string(), 60)]);
        let cats = HashMap::from([("svc:Spooler".to_string(), Category::App)]);
        let items = build_sample(&delayed, &cats);

        let discord = get(&items, "reg:user:64:run:Discord");
        assert_eq!(discord.name, "Discord");
        assert_eq!(discord.state, ItemState::Enabled);
        assert!(discord.can_delay());
        assert_eq!(discord.choices().len(), 6);

        let thing = get(&items, "reg:user:64:run:Thing");
        assert_eq!(
            thing.name, "Thing Helper",
            "file description when not catalogued"
        );
        assert_eq!(
            thing.path.as_deref(),
            Some(r"C:\Users\me\AppData\Local\Thing\thing.exe")
        );
        assert_eq!(thing.state, ItemState::Delayed(60));

        let vendor = get(&items, "reg:machine:32:run:Vendor Updater");
        assert_eq!(vendor.category, Category::Updater);
        assert!(vendor.needs_admin());
        assert_eq!(
            vendor.switch,
            Some(Switch::Approved {
                scope: Scope::Machine,
                list: ApprovedList::Run32,
                name: "Vendor Updater".into()
            })
        );

        let once = get(&items, "reg:user:64:runonce:Once");
        assert_eq!(once.read_only, Some(ReadOnly::RunOnce));
        assert_eq!(once.choices(), vec![ItemState::Enabled]);

        let me = get(&items, "reg:user:64:run:Deskmate");
        assert!(me.can_change() && !me.can_delay() && me.protected);
        let admin = get(&items, "reg:user:64:run:AdminTool");
        assert!(!admin.can_delay());
        assert_eq!(
            admin.choices(),
            vec![ItemState::Enabled, ItemState::Disabled]
        );

        let notes = get(&items, "folder:user:Notes.lnk");
        assert_eq!(notes.entry_name, "Notes");
        assert_eq!(
            notes.launch,
            Some(Launch::Open(
                r"C:\Users\me\Start Menu\Programs\Startup\Notes.lnk".into()
            ))
        );

        let spotify = get(
            &items,
            "pkg:SpotifyAB.SpotifyMusic_zpdnekdrzrea0!SpotifyStartupTask",
        );
        assert_eq!(spotify.name, "Spotify");
        assert_eq!(spotify.state, ItemState::Disabled);
        assert!(spotify.can_change() && !spotify.can_delay());

        let task = get(
            &items,
            r"task:\GoogleSystem\GoogleUpdater\GoogleUpdaterTaskSystem",
        );
        assert_eq!(task.name, "GoogleUpdaterTaskSystem");
        assert_eq!(task.category, Category::Updater);
        assert!(!task.windows_component);

        let defender = get(&items, "svc:WinDefend");
        assert!(defender.protected && defender.windows_component && !defender.can_change());
        let spooler = get(&items, "svc:Spooler");
        assert!(spooler.windows_component);
        assert_eq!(
            (spooler.category, spooler.category_overridden),
            (Category::App, true)
        );
        assert_eq!(
            spooler.path.as_deref(),
            Some(r"C:\Windows\System32\spoolsv.exe")
        );

        // Grouped: apps, then tasks, then services.
        let groups: Vec<_> = items.iter().map(|i| i.source.group()).collect();
        let mut sorted = groups.clone();
        sorted.sort_by_key(|g| *g as u8);
        assert_eq!(groups, sorted);
    }

    #[test]
    fn helpers() {
        assert_eq!(
            exe_names(r"C:\a\Update.exe", "--processStart \"Discord.exe\""),
            vec!["update.exe", "discord.exe"]
        );
        assert_eq!(
            heuristic_category("x", r"C:\a\x.exe", Some("NVIDIA Corporation")),
            Category::Background
        );
        assert_eq!(
            heuristic_category("x", r"C:\a\x.exe", Some("Intelligent Ltd")),
            Category::App
        );
        assert_eq!(
            heuristic_category("AutoUpdate", r"C:\a\x.exe", None),
            Category::Updater
        );
        let expand = |s: &str| fake_expand(s);
        assert_eq!(
            service_program(r"\SystemRoot\System32\drivers\x.sys", &expand),
            r"C:\Windows\System32\drivers\x.sys"
        );
        assert_eq!(
            service_program(r"system32\svchost.exe -k netsvcs", &expand),
            r"C:\Windows\system32\svchost.exe"
        );
        assert_eq!(service_program(r"\??\C:\x\y.sys", &expand), r"C:\x\y.sys");
    }
}
