//! Starting delayed items after sign-in.
//!
//! Progress is saved after each item, keyed by when Windows started, so if
//! Deskmate crashes and is started again during the same boot, it carries on
//! where it left off instead of starting things twice.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::store::{QueueProgress, Store};
use crate::system::System;

/// Boot times within this many seconds are the same boot.
const SAME_BOOT: u64 = 60;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueReport {
    pub started: Vec<String>,
    /// Already running, so left alone.
    pub skipped: Vec<String>,
    pub failed: Vec<(String, String)>,
    /// Deskmate stopped before the queue finished.
    pub interrupted: bool,
}

/// How the queue is being run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueStart {
    /// Deskmate was started at sign-in: a new queue.
    SignIn,
    /// Deskmate was started by hand: carry on with this boot's queue if it
    /// didn't finish, or start one if none ran this boot.
    Resume,
}

/// Runs the queue to the end (or until `stop`). `store` is only locked
/// briefly, so the user can keep changing items meanwhile.
pub fn run(
    system: &dyn System,
    store: &Mutex<Option<Store>>,
    start: QueueStart,
    stop: &AtomicBool,
) -> QueueReport {
    let lock = || store.lock().unwrap_or_else(|e| e.into_inner());
    let mut report = QueueReport::default();

    let (anchor, mut pending) = {
        let mut guard = lock();
        let Some(store) = guard.as_mut() else {
            return report;
        };
        if store.delayed.items.is_empty() {
            return report;
        }
        let boot = system.boot_time();
        let resumable = store
            .delayed
            .queue
            .as_ref()
            .filter(|q| start == QueueStart::Resume && q.boot.abs_diff(boot) <= SAME_BOOT);
        let progress = match resumable {
            Some(q) => q.clone(),
            None => QueueProgress {
                boot,
                anchor: system.now(),
                done: Vec::new(),
            },
        };
        let mut pending: Vec<_> = store
            .delayed
            .items
            .iter()
            .filter(|d| !progress.done.contains(&d.id))
            .cloned()
            .collect();
        pending.sort_by_key(|d| d.seconds);
        let anchor = progress.anchor;
        store.delayed.queue = Some(progress);
        if let Err(e) = store.save_delayed() {
            tracing::warn!(error = %e, "couldn't save startup queue progress");
        }
        (anchor, pending)
    };
    tracing::info!(items = pending.len(), "starting delayed startup items");

    for next in pending.drain(..) {
        let due = anchor + u64::from(next.seconds);
        loop {
            if stop.load(Ordering::Acquire) {
                report.interrupted = true;
                return report;
            }
            let now = system.now();
            if now >= due {
                break;
            }
            system.sleep(Duration::from_secs((due - now).min(1)));
        }

        let mut guard = lock();
        let Some(store) = guard.as_mut() else {
            report.interrupted = true;
            return report;
        };
        // The user may have changed it while it waited.
        let Some(item) = store.delayed_item(&next.id).cloned() else {
            continue;
        };
        let running = system.running_programs();
        if item.exe.as_ref().is_some_and(|exe| running.contains(exe)) {
            tracing::info!(item = %item.name, "delayed item already running");
            report.skipped.push(item.name.clone());
        } else {
            match system.launch(&item.launch) {
                Ok(()) => {
                    tracing::info!(item = %item.name, delay = item.seconds, "started delayed item");
                    report.started.push(item.name.clone());
                }
                Err(e) => {
                    tracing::warn!(item = %item.name, error = %e, "couldn't start delayed item");
                    report.failed.push((item.name.clone(), e.to_string()));
                }
            }
        }
        if let Some(q) = store.delayed.queue.as_mut() {
            q.done.push(item.id.clone());
        }
        if let Err(e) = store.save_delayed() {
            tracing::warn!(error = %e, "couldn't save startup queue progress");
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::tests::FakeSystem;
    use crate::store::tests::delayed;

    fn setup(dir: &std::path::Path) -> (FakeSystem, Mutex<Option<Store>>) {
        let sys = FakeSystem::default();
        *sys.clock.lock().unwrap() = 1000;
        *sys.boot.lock().unwrap() = 900;
        let mut store = Store::load(dir);
        store.put_delayed(delayed("slow", 120));
        store.put_delayed(delayed("fast", 30));
        store.put_delayed(delayed("busy", 60));
        store.save_delayed().unwrap();
        (sys, Mutex::new(Some(store)))
    }

    #[test]
    fn starts_items_in_order_after_their_delay() {
        let dir = tempfile::tempdir().unwrap();
        let (sys, store) = setup(dir.path());
        *sys.running.lock().unwrap() = vec!["busy.exe".into()];
        let report = run(&sys, &store, QueueStart::SignIn, &AtomicBool::new(false));
        assert_eq!(report.started, vec!["fast", "slow"]);
        assert_eq!(report.skipped, vec!["busy"]);
        assert_eq!(
            sys.log(),
            vec![
                r#"launch Command("fast.exe") at 1030"#,
                r#"launch Command("slow.exe") at 1120"#
            ]
        );
        let q = Store::load(dir.path()).delayed.queue.unwrap();
        assert_eq!((q.boot, q.anchor, q.done.len()), (900, 1000, 3));

        // Started again by hand in the same boot: nothing left to do.
        let report = run(&sys, &store, QueueStart::Resume, &AtomicBool::new(false));
        assert_eq!(report, QueueReport::default());
        // A new sign-in runs everything again.
        let report = run(&sys, &store, QueueStart::SignIn, &AtomicBool::new(false));
        assert_eq!(report.started.len(), 2);
    }

    #[test]
    fn resumes_after_a_crash_but_not_after_a_reboot() {
        let dir = tempfile::tempdir().unwrap();
        let (sys, store) = setup(dir.path());
        // Pretend "fast" was started before a crash.
        {
            let mut g = store.lock().unwrap();
            let s = g.as_mut().unwrap();
            s.delayed.queue = Some(QueueProgress {
                boot: 901,
                anchor: 990,
                done: vec!["fast".into()],
            });
        }
        let report = run(&sys, &store, QueueStart::Resume, &AtomicBool::new(false));
        assert_eq!(report.started, vec!["busy", "slow"]);
        assert!(sys.log()[0].ends_with("at 1050"), "{:?}", sys.log());

        // After a reboot the old progress doesn't count.
        *sys.boot.lock().unwrap() = 5000;
        let report = run(&sys, &store, QueueStart::Resume, &AtomicBool::new(false));
        assert_eq!(report.started.len(), 3);
    }

    #[test]
    fn stops_when_asked_and_respects_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (sys, store) = setup(dir.path());
        store
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .remove_delayed("fast");
        let report = run(&sys, &store, QueueStart::SignIn, &AtomicBool::new(true));
        assert!(report.interrupted && report.started.is_empty());
        let report = run(&sys, &store, QueueStart::SignIn, &AtomicBool::new(false));
        assert_eq!(report.started, vec!["busy", "slow"]);
    }
}
