//! The "Running now" view: startup apps that are running, what they use, how
//! long since you used them, and suggestions to stop the ones you don't use
//! from starting with Windows.
//!
//! Only apps in the **App** category are ever suggested. Background helpers
//! (sync, VPNs, password managers, drivers' tray apps) are meant to work
//! unseen, so not using them says nothing; they're listed with what they use
//! and left alone. Items the catalogue protects and items the user said
//! "never suggest" are never suggested either.

use std::collections::{BTreeSet, HashMap};

use deskmate_core::startup::ProcessSample;

use crate::impact::{Cost, ImpactFile, Level, bytes};
use crate::model::{Category, Group, ItemState, StartupItem};
use crate::usage::{LastUsed, UsageFile, last_used};

/// Suggest only after Deskmate has been noticing usage for this long.
pub const MIN_TRACKED_DAYS: u64 = 7;
/// ...and only for apps unused for at least this long.
pub const MIN_IDLE_DAYS: u64 = 14;
/// ...that use at least this much memory or cost at least "Medium" at sign-in.
pub const MIN_MEMORY: u64 = 50_000_000;

#[derive(Debug, Clone, PartialEq)]
pub struct RunningApp {
    pub item_id: String,
    pub name: String,
    pub exe: String,
    pub category: Category,
    pub protected: bool,
    pub state: ItemState,
    pub can_disable: bool,
    /// Memory in use now, summed over its processes.
    pub memory: u64,
    /// Share of one CPU core over the sampling interval, in percent.
    pub cpu_percent: f32,
    pub processes: usize,
    pub last_used: LastUsed,
    pub impact: Option<(Cost, usize)>,
    /// A sentence suggesting to stop it starting with Windows, if Deskmate
    /// suggests that.
    pub suggestion: Option<String>,
    /// Higher is a stronger suggestion.
    pub score: f64,
}

/// What the view is built from.
#[derive(Debug)]
pub struct Inputs<'a> {
    pub items: &'a [StartupItem],
    /// Two samples `elapsed_ms` apart, to work out CPU use.
    pub before: &'a [ProcessSample],
    pub after: &'a [ProcessSample],
    pub elapsed_ms: u64,
    /// `None` when usage isn't being noticed.
    pub usage: Option<&'a UsageFile>,
    pub impact: &'a ImpactFile,
    pub never_suggest: &'a BTreeSet<String>,
    pub now: u64,
}

/// Startup apps that are running now, most worth looking at first.
pub fn running(inp: &Inputs<'_>) -> Vec<RunningApp> {
    let before: HashMap<u32, u64> = inp.before.iter().map(|p| (p.pid, p.cpu_ms)).collect();
    // Per program: memory, CPU over the interval, process count.
    let mut by_exe: HashMap<&str, (u64, u64, usize)> = HashMap::new();
    for p in inp.after {
        let e = by_exe.entry(p.exe.as_str()).or_default();
        e.0 += p.memory;
        e.1 += before
            .get(&p.pid)
            .map_or(0, |b| p.cpu_ms.saturating_sub(*b));
        e.2 += 1;
    }
    let tracked_days = inp.usage.map(|u| inp.now.saturating_sub(u.since) / 86_400);

    let mut seen = BTreeSet::new();
    let mut apps: Vec<RunningApp> = Vec::new();
    for item in inp.items {
        if item.source.group() != Group::Apps || item.windows_component || !item.state.starts() {
            continue;
        }
        let Some(exe) = item.exe() else { continue };
        let Some(&(memory, cpu, processes)) = by_exe.get(exe.as_str()) else {
            continue;
        };
        if !seen.insert(exe.clone()) {
            continue; // two entries for one program: list it once
        }
        let last = match inp.usage {
            Some(u) => last_used(u, &exe, inp.now),
            None => LastUsed::Unknown,
        };
        let impact = inp.impact.average(&exe);
        let mut app = RunningApp {
            item_id: item.id.clone(),
            name: item.name.clone(),
            exe,
            category: item.category,
            protected: item.protected,
            state: item.state,
            can_disable: item.can_change(),
            memory,
            cpu_percent: if inp.elapsed_ms == 0 {
                0.0
            } else {
                cpu as f32 * 100.0 / inp.elapsed_ms as f32
            },
            processes,
            last_used: last,
            impact,
            suggestion: None,
            score: 0.0,
        };
        let suggest = app.category == Category::App
            && !app.protected
            && app.can_disable
            && !inp.never_suggest.contains(&app.item_id)
            && tracked_days.is_some_and(|d| d >= MIN_TRACKED_DAYS)
            && last.idle_days().is_some_and(|d| d >= MIN_IDLE_DAYS)
            && (app.memory >= MIN_MEMORY
                || impact.is_some_and(|(c, _)| c.level() >= Level::Medium));
        let idle = last.idle_days().unwrap_or(0) as f64;
        let weight = app.memory as f64 / 1e6
            + impact.map_or(0.0, |(c, _)| {
                c.cpu_ms as f64 / 10.0 + c.io_bytes as f64 / 1e6
            });
        app.score = if suggest { weight * idle.max(1.0) } else { 0.0 };
        if suggest {
            app.suggestion = Some(suggestion_text(&app));
        }
        apps.push(app);
    }
    apps.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(b.memory.cmp(&a.memory))
            .then(a.name.cmp(&b.name))
    });
    apps
}

/// "Razer Synapse uses 180 MB of memory and you last used it 41 days ago.
/// Stop it starting with Windows?"
fn suggestion_text(app: &RunningApp) -> String {
    let uses = match app.impact {
        Some((c, _)) if c.level() >= Level::Medium && app.memory < MIN_MEMORY => {
            format!("costs {} when you sign in", c.describe())
        }
        _ => format!("uses {} of memory", bytes(app.memory)),
    };
    let when = match app.last_used {
        LastUsed::Never { tracked_days } => {
            format!("you haven't opened it in the {tracked_days} days Deskmate has been noticing")
        }
        LastUsed::DaysAgo(d) => format!("you last used it {d} days ago"),
        LastUsed::Unknown => String::new(),
    };
    format!(
        "{} {uses} and {when}. Stop it starting with Windows?",
        app.name
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::tests::item;
    use crate::impact::{Cost, ImpactRun};
    use crate::usage::AppUsage;
    use deskmate_core::startup::Scope;

    const DAY: u64 = 86_400;
    const NOW: u64 = 100 * DAY;

    fn it(id: &str, category: Category) -> StartupItem {
        let mut i = item(id, Scope::User, ItemState::Enabled);
        i.category = category;
        i
    }

    fn proc(exe: &str, pid: u32, cpu_ms: u64, memory: u64) -> ProcessSample {
        ProcessSample {
            pid,
            exe: exe.into(),
            cpu_ms,
            io_bytes: 0,
            memory,
            started: 1,
        }
    }

    fn usage(since_days_ago: u64, used: &[(&str, u64)]) -> UsageFile {
        UsageFile {
            version: 1,
            since: NOW - since_days_ago * DAY,
            apps: used
                .iter()
                .map(|(exe, days_ago)| {
                    (
                        exe.to_string(),
                        AppUsage {
                            last_used: NOW - days_ago * DAY,
                            days: Default::default(),
                        },
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn suggests_only_unused_apps_that_cost_something() {
        let mut protected = it("antivirus", Category::App);
        protected.protected = true;
        let mut off = it("off", Category::App);
        off.state = ItemState::Disabled;
        let items = vec![
            it("synapse", Category::App),
            it("spotify", Category::App),
            it("onedrive", Category::Background),
            it("tiny", Category::App),
            it("updater", Category::Updater),
            protected,
            off,
            it("notrunning", Category::App),
            it("muted", Category::App),
        ];
        let before = vec![proc("synapse.exe", 1, 1000, 0)];
        let after = vec![
            proc("synapse.exe", 1, 1500, 120_000_000),
            proc("synapse.exe", 2, 0, 60_000_000),
            proc("spotify.exe", 3, 0, 200_000_000),
            proc("onedrive.exe", 4, 0, 90_000_000),
            proc("tiny.exe", 5, 0, 5_000_000),
            proc("updater.exe", 6, 0, 80_000_000),
            proc("antivirus.exe", 7, 0, 300_000_000),
            proc("off.exe", 8, 0, 300_000_000),
            proc("muted.exe", 9, 0, 300_000_000),
        ];
        let usage = usage(60, &[("spotify.exe", 1), ("tiny.exe", 30)]);
        let never = BTreeSet::from(["muted".to_string()]);
        let impact = ImpactFile::default();
        let apps = running(&Inputs {
            items: &items,
            before: &before,
            after: &after,
            elapsed_ms: 2000,
            usage: Some(&usage),
            impact: &impact,
            never_suggest: &never,
            now: NOW,
        });
        let names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
        // Only Synapse is suggested, so it comes first; the rest by memory.
        assert_eq!(
            names,
            [
                "synapse",
                "antivirus",
                "muted",
                "spotify",
                "onedrive",
                "updater",
                "tiny"
            ]
        );
        let synapse = &apps[0];
        assert_eq!(synapse.memory, 180_000_000);
        assert_eq!(synapse.processes, 2);
        assert_eq!(synapse.cpu_percent, 25.0);
        assert_eq!(
            synapse.suggestion.as_deref(),
            Some(
                "synapse uses 180 MB of memory and you haven't opened it in the 60 days Deskmate has been noticing. Stop it starting with Windows?"
            )
        );
        assert!(apps[1..].iter().all(|a| a.suggestion.is_none()));
    }

    #[test]
    fn waits_for_a_week_of_noticing_and_uses_sign_in_cost() {
        let items = vec![it("light", Category::App)];
        let after = vec![proc("light.exe", 1, 0, 10_000_000)];
        let mut impact = ImpactFile::default();
        impact.runs.push(ImpactRun {
            boot: 1,
            at: 2,
            costs: [(
                "light.exe".to_string(),
                Cost {
                    cpu_ms: 2500,
                    io_bytes: 40_000_000,
                    memory: 10_000_000,
                },
            )]
            .into(),
        });
        let never = BTreeSet::new();
        let run = |usage: Option<&UsageFile>| {
            running(&Inputs {
                items: &items,
                before: &[],
                after: &after,
                elapsed_ms: 2000,
                usage,
                impact: &impact,
                never_suggest: &never,
                now: NOW,
            })
        };
        assert!(run(Some(&usage(3, &[])))[0].suggestion.is_none());
        assert!(run(None)[0].suggestion.is_none());
        let apps = run(Some(&usage(20, &[("light.exe", 15)])));
        assert_eq!(
            apps[0].suggestion.as_deref(),
            Some(
                "light costs 2.5 s CPU, 40 MB disk when you sign in and you last used it 15 days ago. Stop it starting with Windows?"
            )
        );
    }
}
