//! Switching items on, off and to delayed, safely.
//!
//! Order matters. When delaying, the item goes into the delayed list (on disk)
//! *before* it's switched off in Windows, and when un-delaying it's switched
//! back on *before* it leaves the list. A crash in between therefore leaves an
//! item that's either still on, or listed for "Restore all delayed items": it
//! can never be left off without Deskmate knowing.

use deskmate_core::startup::{ElevatedOp, Scope};

use crate::model::{ItemState, StartupItem, Switch};
use crate::store::{DelayedItem, Store};
use crate::system::{SysError, System};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChangeError {
    #[error("The Startup feature is switched off.")]
    NotRunning,
    #[error("That item is no longer there. Refresh the list.")]
    NotFound,
    #[error("{0}")]
    ReadOnly(&'static str),
    #[error("{0}")]
    CantDelay(&'static str),
    #[error("It has been changed since. Refresh the list.")]
    Changed,
    #[error(transparent)]
    System(#[from] SysError),
    #[error("Couldn't save Deskmate's startup list: {0}")]
    Io(String),
}

fn io(e: std::io::Error) -> ChangeError {
    ChangeError::Io(e.to_string())
}

/// Switches each `(switch, on)` pair, asking for administrator rights at most
/// once for all of those that need it. Returns a result per pair.
pub fn apply_switches(
    system: &dyn System,
    switches: &[(Switch, bool)],
) -> Vec<Result<(), SysError>> {
    let mut results: Vec<Option<Result<(), SysError>>> = vec![None; switches.len()];
    let mut elevated: Vec<(usize, ElevatedOp)> = Vec::new();
    for (i, (switch, on)) in switches.iter().enumerate() {
        let on = *on;
        match switch {
            Switch::Approved {
                scope: Scope::User,
                list,
                name,
            } => results[i] = Some(system.set_approved(*list, name, on)),
            Switch::Approved {
                scope: Scope::Machine,
                list,
                name,
            } => elevated.push((
                i,
                ElevatedOp::SetApproved {
                    list: *list,
                    name: name.clone(),
                    enabled: on,
                },
            )),
            Switch::Packaged { family, task_id } => {
                results[i] = Some(system.set_packaged(family, task_id, on));
            }
            Switch::Task { path } => match system.set_task_enabled(path, on) {
                Err(SysError::AccessDenied) => elevated.push((
                    i,
                    ElevatedOp::SetTaskEnabled {
                        path: path.clone(),
                        enabled: on,
                    },
                )),
                other => results[i] = Some(other),
            },
        }
    }
    if !elevated.is_empty() {
        let ops: Vec<ElevatedOp> = elevated.iter().map(|(_, op)| op.clone()).collect();
        let outcome = system.run_elevated(&ops);
        for (i, _) in elevated {
            results[i] = Some(outcome.clone());
        }
    }
    results
        .into_iter()
        .map(|r| r.unwrap_or(Err(SysError::Failed("not attempted".into()))))
        .collect()
}

fn switch(system: &dyn System, switch: &Switch, on: bool) -> Result<(), SysError> {
    apply_switches(system, &[(switch.clone(), on)])
        .pop()
        .unwrap_or(Ok(()))
}

/// Puts `item` in `target` state. Doesn't record the change.
pub fn set_state(
    system: &dyn System,
    store: &mut Store,
    item: &StartupItem,
    target: ItemState,
) -> Result<(), ChangeError> {
    if item.state == target {
        return Ok(());
    }
    let Some(sw) = &item.switch else {
        return Err(ChangeError::ReadOnly(
            item.read_only
                .map_or("This item can't be changed.", |r| r.reason()),
        ));
    };
    match (item.state, target) {
        (from, ItemState::Delayed(seconds)) => {
            let Some(launch) = item.launch.clone() else {
                return Err(ChangeError::CantDelay(
                    item.no_delay_reason
                        .unwrap_or("This item can't be delayed."),
                ));
            };
            let exe = item.exe();
            let previous = store.delayed_item(&item.id).cloned();
            store.put_delayed(DelayedItem {
                id: item.id.clone(),
                name: item.name.clone(),
                switch: sw.clone(),
                launch,
                seconds,
                exe,
                since: previous.as_ref().map_or_else(|| system.now(), |p| p.since),
            });
            // It already ran this sign-in: don't start it again if the queue
            // is resumed after a crash.
            if let Some(q) = store.delayed.queue.as_mut()
                && !q.done.contains(&item.id)
            {
                q.done.push(item.id.clone());
            }
            store.save_delayed().map_err(io)?;
            if from == ItemState::Enabled
                && let Err(e) = switch(system, sw, false)
            {
                store.remove_delayed(&item.id);
                let _ = store.save_delayed();
                return Err(e.into());
            }
        }
        (ItemState::Delayed(_), ItemState::Enabled) => {
            switch(system, sw, true)?;
            store.remove_delayed(&item.id);
            store.save_delayed().map_err(io)?;
        }
        (ItemState::Delayed(_), ItemState::Disabled) => {
            store.remove_delayed(&item.id);
            store.save_delayed().map_err(io)?;
        }
        (_, on) => switch(system, sw, on == ItemState::Enabled)?,
    }
    Ok(())
}

/// Switches every delayed item back on in Windows and empties the delayed
/// list. Items that fail stay listed. Returns how many were restored.
pub fn restore_all(system: &dyn System, store: &mut Store) -> Result<usize, ChangeError> {
    let items = store.delayed.items.clone();
    if items.is_empty() {
        return Ok(0);
    }
    let switches: Vec<(Switch, bool)> = items.iter().map(|d| (d.switch.clone(), true)).collect();
    let results = apply_switches(system, &switches);
    let mut first_error = None;
    let mut restored = 0;
    for (item, result) in items.iter().zip(results) {
        match result {
            Ok(()) => {
                store.remove_delayed(&item.id);
                restored += 1;
            }
            Err(e) => {
                tracing::warn!(item = %item.name, error = %e, "couldn't restore delayed item");
                first_error.get_or_insert(e);
            }
        }
    }
    if store.delayed.items.is_empty() {
        store.delayed.queue = None;
    }
    store.save_delayed().map_err(io)?;
    tracing::info!(restored, "restored delayed startup items");
    match first_error {
        Some(e) if restored == 0 => Err(e.into()),
        _ => Ok(restored),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::{Category, Launch, Source};
    use deskmate_core::startup::{ApprovedList, FileFacts, RawScan, RegistryKind, SignatureStatus};
    use std::sync::Mutex;

    /// Records what it's asked to do.
    #[derive(Default)]
    pub(crate) struct FakeSystem {
        pub scan: Mutex<RawScan>,
        pub log: Mutex<Vec<String>>,
        pub fail_approved: Mutex<bool>,
        pub cancel_elevation: Mutex<bool>,
        pub task_needs_admin: Mutex<bool>,
        pub running: Mutex<Vec<String>>,
        pub clock: Mutex<u64>,
        pub boot: Mutex<u64>,
        pub processes: Mutex<Vec<deskmate_core::startup::ProcessSample>>,
    }

    impl FakeSystem {
        pub fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
        fn push(&self, s: String) {
            self.log.lock().unwrap().push(s);
        }
    }

    impl System for FakeSystem {
        fn scan(&self) -> RawScan {
            self.scan.lock().unwrap().clone()
        }
        fn file_facts(&self, path: &str) -> FileFacts {
            crate::items::tests::fake_facts(path)
        }
        fn expand(&self, text: &str) -> String {
            crate::items::tests::fake_expand(text)
        }
        fn set_approved(
            &self,
            list: ApprovedList,
            name: &str,
            enabled: bool,
        ) -> Result<(), SysError> {
            if *self.fail_approved.lock().unwrap() {
                return Err(SysError::Failed("registry says no".into()));
            }
            self.push(format!("approved {list:?} {name} {enabled}"));
            // Reflect it in the next scan.
            for e in &mut self.scan.lock().unwrap().registry {
                if e.name == name && e.scope == Scope::User {
                    e.approved = Some(deskmate_core::startup::approved_value(enabled, 1).to_vec());
                }
            }
            Ok(())
        }
        fn set_packaged(&self, family: &str, task_id: &str, enabled: bool) -> Result<(), SysError> {
            self.push(format!("packaged {family}!{task_id} {enabled}"));
            Ok(())
        }
        fn set_task_enabled(&self, path: &str, enabled: bool) -> Result<(), SysError> {
            if *self.task_needs_admin.lock().unwrap() {
                return Err(SysError::AccessDenied);
            }
            self.push(format!("task {path} {enabled}"));
            Ok(())
        }
        fn run_elevated(&self, ops: &[ElevatedOp]) -> Result<(), SysError> {
            if *self.cancel_elevation.lock().unwrap() {
                return Err(SysError::Cancelled);
            }
            self.push(format!("elevated {}", serde_json::to_string(ops).unwrap()));
            Ok(())
        }
        fn launch(&self, launch: &Launch) -> Result<(), SysError> {
            let at = *self.clock.lock().unwrap();
            self.push(format!("launch {launch:?} at {at}"));
            Ok(())
        }
        fn running_programs(&self) -> Vec<String> {
            self.running.lock().unwrap().clone()
        }
        fn processes(&self) -> Vec<deskmate_core::startup::ProcessSample> {
            self.processes.lock().unwrap().clone()
        }
        fn boot_time(&self) -> u64 {
            *self.boot.lock().unwrap()
        }
        fn now(&self) -> u64 {
            *self.clock.lock().unwrap()
        }
        fn sleep(&self, duration: std::time::Duration) {
            *self.clock.lock().unwrap() += duration.as_secs().max(1);
        }
    }

    pub(crate) fn item(id: &str, scope: Scope, state: ItemState) -> StartupItem {
        StartupItem {
            id: id.into(),
            name: id.into(),
            entry_name: id.into(),
            source: Source::Registry {
                scope,
                wow64: false,
                kind: RegistryKind::Run,
            },
            command: Some(format!("C:\\x\\{id}.exe")),
            path: Some(format!("C:\\x\\{id}.exe")),
            description: None,
            publisher: None,
            signature: SignatureStatus::Unknown,
            file_exists: true,
            category: Category::App,
            category_overridden: false,
            protected: false,
            windows_component: false,
            state,
            switch: Some(Switch::Approved {
                scope,
                list: ApprovedList::Run,
                name: id.into(),
            }),
            read_only: None,
            launch: Some(Launch::Command(format!("C:\\x\\{id}.exe"))),
            no_delay_reason: None,
        }
    }

    #[test]
    fn every_transition() {
        let dir = tempfile::tempdir().unwrap();
        let sys = FakeSystem::default();
        let mut store = Store::load(dir.path());
        let a = item("a", Scope::User, ItemState::Enabled);

        set_state(&sys, &mut store, &a, ItemState::Delayed(30)).unwrap();
        assert_eq!(store.delays()["a"], 30);
        assert_eq!(sys.log(), vec!["approved Run a false"]);

        let a = StartupItem {
            state: ItemState::Delayed(30),
            ..a
        };
        set_state(&sys, &mut store, &a, ItemState::Delayed(60)).unwrap();
        assert_eq!(store.delays()["a"], 60);
        assert_eq!(
            sys.log().len(),
            1,
            "changing the delay doesn't touch Windows"
        );

        let a = StartupItem {
            state: ItemState::Delayed(60),
            ..a
        };
        set_state(&sys, &mut store, &a, ItemState::Enabled).unwrap();
        assert!(store.delays().is_empty());
        assert_eq!(sys.log()[1], "approved Run a true");

        let a = StartupItem {
            state: ItemState::Enabled,
            ..a
        };
        set_state(&sys, &mut store, &a, ItemState::Disabled).unwrap();
        let a = StartupItem {
            state: ItemState::Disabled,
            ..a
        };
        set_state(&sys, &mut store, &a, ItemState::Delayed(120)).unwrap();
        assert_eq!(sys.log().len(), 3, "already off in Windows");
        let a = StartupItem {
            state: ItemState::Delayed(120),
            ..a
        };
        set_state(&sys, &mut store, &a, ItemState::Disabled).unwrap();
        assert!(store.delays().is_empty());
        assert_eq!(sys.log().len(), 3);

        // Saved to disk each time.
        assert!(Store::load(dir.path()).delays().is_empty());
    }

    #[test]
    fn failures_leave_nothing_half_done() {
        let dir = tempfile::tempdir().unwrap();
        let sys = FakeSystem::default();
        let mut store = Store::load(dir.path());
        *sys.fail_approved.lock().unwrap() = true;
        let a = item("a", Scope::User, ItemState::Enabled);
        assert!(matches!(
            set_state(&sys, &mut store, &a, ItemState::Delayed(30)),
            Err(ChangeError::System(SysError::Failed(_)))
        ));
        assert!(store.delays().is_empty());
        assert!(Store::load(dir.path()).delays().is_empty());

        let mut ro = item("ro", Scope::User, ItemState::Enabled);
        ro.switch = None;
        ro.read_only = Some(crate::model::ReadOnly::Policy);
        assert!(matches!(
            set_state(&sys, &mut store, &ro, ItemState::Disabled),
            Err(ChangeError::ReadOnly(_))
        ));
        let mut nd = item("nd", Scope::User, ItemState::Enabled);
        nd.launch = None;
        nd.no_delay_reason = Some("nope");
        assert_eq!(
            set_state(&sys, &mut store, &nd, ItemState::Delayed(30)),
            Err(ChangeError::CantDelay("nope"))
        );
    }

    #[test]
    fn admin_changes_share_one_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let sys = FakeSystem::default();
        *sys.task_needs_admin.lock().unwrap() = true;
        let results = apply_switches(
            &sys,
            &[
                (
                    Switch::Approved {
                        scope: Scope::Machine,
                        list: ApprovedList::Run32,
                        name: "m".into(),
                    },
                    true,
                ),
                (Switch::Task { path: r"\T".into() }, false),
                (
                    Switch::Approved {
                        scope: Scope::User,
                        list: ApprovedList::Run,
                        name: "u".into(),
                    },
                    true,
                ),
            ],
        );
        assert!(results.iter().all(Result::is_ok));
        let log = sys.log();
        assert_eq!(log.len(), 2, "{log:?}");
        assert_eq!(log[0], "approved Run u true");
        assert!(log[1].starts_with("elevated ["), "{}", log[1]);
        assert!(log[1].contains(r#""op":"setApproved","list":"run32","name":"m","enabled":true"#));
        assert!(log[1].contains(r#""op":"setTaskEnabled","path":"\\T","enabled":false"#));

        // Restore all: cancelled prompt keeps the machine item listed.
        let mut store = Store::load(dir.path());
        set_state(
            &sys,
            &mut store,
            &item("u", Scope::User, ItemState::Enabled),
            ItemState::Delayed(30),
        )
        .unwrap();
        set_state(
            &sys,
            &mut store,
            &item("m", Scope::Machine, ItemState::Enabled),
            ItemState::Delayed(30),
        )
        .unwrap();
        *sys.cancel_elevation.lock().unwrap() = true;
        assert_eq!(restore_all(&sys, &mut store), Ok(1));
        assert_eq!(store.delays().keys().collect::<Vec<_>>(), vec!["m"]);
        *sys.cancel_elevation.lock().unwrap() = false;
        assert_eq!(restore_all(&sys, &mut store), Ok(1));
        assert!(Store::load(dir.path()).delayed.items.is_empty());
    }
}
