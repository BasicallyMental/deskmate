//! The Layouts worker thread: restores layouts off the UI thread (moving a
//! window can block while its app is busy), and handles monitor changes.
//!
//! **Monitor changes.** Every [`RECORD_EVERY`] while the monitors are stable,
//! the worker records where windows are, keyed by the exact set of monitors
//! and their arrangement. When the monitors change, it waits for the change to
//! settle ([`SETTLE`]), and if the new set is one it has seen before, puts
//! windows back where they were then. Windows 11 may move windows itself at the
//! same time ("Remember window locations based on monitor connection"), so the
//! worker only moves windows that aren't already in place, and checks again
//! [`RECHECK`] later in case Windows moved something after it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError};
use deskmate_core::fsutil::unix_seconds;

use crate::Shared;
use crate::model::{MonitorSetSnapshot, monitor_set_key};
use crate::restore::{self, RestoreReport};

/// Quiet time after the last display change before acting on it.
pub const SETTLE: Duration = Duration::from_secs(1);
/// A second look after an automatic restore.
pub const RECHECK: Duration = Duration::from_secs(3);
/// How often window positions are recorded while nothing changes.
pub const RECORD_EVERY: Duration = Duration::from_secs(15);
/// The first recording after start or after the monitors changed.
pub const RECORD_FIRST: Duration = Duration::from_secs(5);

pub(crate) enum Command {
    Restore(String),
    DisplayChanged,
}

/// What the monitor-change timers say is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Due {
    /// The monitors stopped changing: compare the set with the last one.
    Settled,
    /// Look again after an automatic restore.
    Recheck,
    /// Record where windows are.
    Record,
}

/// The timers behind monitor-change handling, kept apart from Windows so they
/// can be tested.
#[derive(Debug)]
pub struct AutoTimers {
    settle_at: Option<Instant>,
    recheck_at: Option<Instant>,
    record_at: Instant,
}

impl AutoTimers {
    pub fn new(now: Instant) -> Self {
        Self {
            settle_at: None,
            recheck_at: None,
            record_at: now + RECORD_FIRST,
        }
    }

    /// A display change: (re)start the settle wait, and don't record until
    /// it's over, so positions Windows forced on windows aren't remembered.
    pub fn display_changed(&mut self, now: Instant) {
        self.settle_at = Some(now + SETTLE);
        self.recheck_at = None;
    }

    pub fn next_deadline(&self) -> Instant {
        [self.settle_at, self.recheck_at, Some(self.record_at)]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(self.record_at)
    }

    /// What's due at `now`, if anything, and moves the timers on.
    pub fn poll(&mut self, now: Instant) -> Option<Due> {
        if let Some(at) = self.settle_at {
            if now >= at {
                self.settle_at = None;
                self.record_at = now + RECORD_FIRST;
                return Some(Due::Settled);
            }
            return None;
        }
        if let Some(at) = self.recheck_at {
            if now >= at {
                self.recheck_at = None;
                self.record_at = now + RECORD_FIRST;
                return Some(Due::Recheck);
            }
            return None;
        }
        if now >= self.record_at {
            self.record_at = now + RECORD_EVERY;
            return Some(Due::Record);
        }
        None
    }

    /// Schedules the second look after an automatic restore.
    pub fn restored(&mut self, now: Instant) {
        self.recheck_at = Some(now + RECHECK);
    }
}

pub(crate) fn run(shared: Arc<Shared>, commands: Receiver<Command>, stop: Arc<AtomicBool>) {
    let desktop = shared.desktop.clone();
    let mut timers = AutoTimers::new(Instant::now());
    let mut current_key = monitor_set_key(&desktop.monitors());
    let keep_waiting = |d: Duration| {
        let end = Instant::now() + d;
        while Instant::now() < end {
            if stop.load(Ordering::Acquire) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50).min(end - Instant::now()));
        }
        !stop.load(Ordering::Acquire)
    };

    loop {
        let timeout = timers
            .next_deadline()
            .saturating_duration_since(Instant::now());
        match commands.recv_timeout(timeout) {
            Ok(Command::Restore(name)) => {
                let Some(layout) = shared.with_store(|s| s.layout(&name).cloned()).flatten() else {
                    continue;
                };
                let started = Instant::now();
                let mut report = restore::restore(
                    desktop.as_ref(),
                    &layout.windows,
                    &layout.monitors,
                    layout.launch_missing,
                    &keep_waiting,
                );
                report.layout = Some(layout.name.clone());
                tracing::info!(
                    layout = %layout.name,
                    moved = report.moved,
                    in_place = report.in_place,
                    ms = started.elapsed().as_millis() as u64,
                    "layout restored"
                );
                shared.report(report);
            }
            Ok(Command::DisplayChanged) => timers.display_changed(Instant::now()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if stop.load(Ordering::Acquire) {
            break;
        }
        while let Some(due) = timers.poll(Instant::now()) {
            match due {
                Due::Settled => {
                    let key = monitor_set_key(&desktop.monitors());
                    if key == current_key {
                        tracing::debug!("display change settled; same monitors");
                        continue;
                    }
                    current_key = key;
                    tracing::info!(monitors = %current_key, "monitors changed");
                    if auto_restore(&shared, &current_key, &keep_waiting) {
                        timers.restored(Instant::now());
                    }
                }
                Due::Recheck => {
                    auto_restore(&shared, &current_key, &keep_waiting);
                }
                Due::Record => {
                    let (monitors, windows) = restore::capture(desktop.as_ref(), true);
                    let key = monitor_set_key(&monitors);
                    if key != current_key {
                        // A change whose message hasn't arrived (or never will).
                        timers.display_changed(Instant::now());
                        continue;
                    }
                    if !shared.auto_restore() {
                        continue;
                    }
                    let snapshot = MonitorSetSnapshot {
                        key,
                        monitors,
                        saved_at: unix_seconds(),
                        windows,
                    };
                    shared.with_store(|s| {
                        if s.put_set(snapshot)
                            && let Err(e) = s.save_sets()
                        {
                            tracing::warn!("couldn't save window positions: {e}");
                        }
                    });
                }
            }
        }
    }
    tracing::debug!("layouts worker stopped");
}

/// Puts windows back for the monitor set `key`, if one was recorded and
/// automatic restore is on. Returns whether it ran.
fn auto_restore(shared: &Shared, key: &str, keep_waiting: &dyn Fn(Duration) -> bool) -> bool {
    if !shared.auto_restore() {
        return false;
    }
    let Some(snapshot) = shared.with_store(|s| s.set_for(key).cloned()).flatten() else {
        tracing::info!("no positions recorded for these monitors yet");
        return false;
    };
    let started = Instant::now();
    let report: RestoreReport = restore::restore(
        shared.desktop.as_ref(),
        &snapshot.windows,
        &snapshot.monitors,
        false,
        keep_waiting,
    );
    tracing::info!(
        moved = report.moved,
        in_place = report.in_place,
        ms = started.elapsed().as_millis() as u64,
        "windows put back after monitor change"
    );
    if report.moved > 0 || !report.failed.is_empty() {
        shared.report(report);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timers_wait_for_quiet_then_recheck_then_record() {
        let t0 = Instant::now();
        let mut t = AutoTimers::new(t0);
        assert_eq!(t.poll(t0), None);
        assert_eq!(t.poll(t0 + RECORD_FIRST), Some(Due::Record));
        assert_eq!(t.next_deadline(), t0 + RECORD_FIRST + RECORD_EVERY);

        // Three quick changes: only one settle, a second after the last.
        let t1 = t0 + Duration::from_secs(30);
        t.display_changed(t1);
        t.display_changed(t1 + Duration::from_millis(300));
        let last = t1 + Duration::from_millis(600);
        t.display_changed(last);
        // No recording while unsettled, even if it was due.
        assert_eq!(t.poll(last + Duration::from_millis(900)), None);
        assert_eq!(t.poll(last + SETTLE), Some(Due::Settled));
        assert_eq!(t.poll(last + SETTLE), None);

        t.restored(last + SETTLE);
        assert_eq!(t.next_deadline(), last + SETTLE + RECHECK);
        assert_eq!(t.poll(last + SETTLE + RECHECK), Some(Due::Recheck));
        let after = last + SETTLE + RECHECK;
        assert_eq!(t.poll(after + RECORD_FIRST), Some(Due::Record));
    }
}
