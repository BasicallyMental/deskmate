//! Capturing where windows are, and putting them back.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::geometry;
use crate::matching;
use crate::model::{AppIdentity, LiveWindow, Monitor, Placement, SavedWindow};

/// What Layouts needs from Windows. The app implements it with
/// `deskmate-platform`; tests use a fake desktop.
pub trait Desktop: Send + Sync + 'static {
    /// The monitors connected now.
    fn monitors(&self) -> Vec<Monitor>;
    /// Ordinary app windows on the current virtual desktop, front to back.
    fn windows(&self) -> Vec<LiveWindow>;
    /// Moves `window` to `target`. `changes_monitor` says it's going to another
    /// monitor, which may have a different scale (so needs a second pass).
    fn place(
        &self,
        window: &LiveWindow,
        target: &Placement,
        changes_monitor: bool,
    ) -> Result<(), String>;
    /// Starts an app that isn't running.
    fn launch(&self, app: &AppIdentity) -> Result<(), String>;
}

/// How long to wait for apps started by a restore to open their windows.
pub const LAUNCH_WAIT: Duration = Duration::from_secs(15);
const LAUNCH_POLL: Duration = Duration::from_millis(500);

/// The outcome of a restore, for the UI and the log.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestoreReport {
    /// The layout restored, or `None` for an automatic restore after the
    /// monitors changed.
    pub layout: Option<String>,
    pub moved: usize,
    pub in_place: usize,
    /// Apps with saved windows that aren't open.
    pub not_open: Vec<String>,
    pub launched: Vec<String>,
    /// Windows running as administrator, which Deskmate can't move.
    pub admin: Vec<String>,
    pub failed: Vec<String>,
}

impl RestoreReport {
    /// One or two plain sentences.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        let windows = |n: usize| {
            if n == 1 {
                "1 window".to_string()
            } else {
                format!("{n} windows")
            }
        };
        parts.push(match (self.moved, self.in_place) {
            (0, 0) => "No matching windows are open.".to_string(),
            (0, _) => "Everything was already in place.".to_string(),
            (m, 0) => format!("Moved {}.", windows(m)),
            (m, p) => format!("Moved {}; {} already in place.", windows(m), p),
        });
        if !self.launched.is_empty() {
            parts.push(format!("Started {}.", list(&self.launched)));
        }
        if !self.not_open.is_empty() {
            parts.push(format!("Not open: {}.", list(&self.not_open)));
        }
        if !self.admin.is_empty() {
            parts.push(format!(
                "Running as administrator, not moved: {}.",
                list(&self.admin)
            ));
        }
        if !self.failed.is_empty() {
            parts.push(format!("Couldn't move: {}.", list(&self.failed)));
        }
        parts.join(" ")
    }
}

fn list(names: &[String]) -> String {
    names.join(", ")
}

fn push_unique(list: &mut Vec<String>, name: String) {
    if !list.contains(&name) {
        list.push(name);
    }
}

/// Where every window is now, with the monitors they're on. `with_hints`
/// remembers window handles, for finding the same windows again this session.
pub fn capture(desktop: &dyn Desktop, with_hints: bool) -> (Vec<Monitor>, Vec<SavedWindow>) {
    let monitors = desktop.monitors();
    let windows = desktop
        .windows()
        .iter()
        .filter(|w| !w.placement.rect.is_empty())
        .map(|w| SavedWindow::from_live(w, with_hints))
        .collect();
    (monitors, windows)
}

/// Moves open windows to where `saved` says. Windows already in place are left
/// alone, so running it twice is harmless. With `launch`, apps that aren't
/// running are started and their windows placed as they appear; `keep_waiting`
/// is asked between checks and can cut the wait short.
pub fn restore(
    desktop: &dyn Desktop,
    saved: &[SavedWindow],
    saved_monitors: &[Monitor],
    launch: bool,
    keep_waiting: &dyn Fn(Duration) -> bool,
) -> RestoreReport {
    let mut report = RestoreReport::default();
    let monitors = desktop.monitors();
    let mut used: HashSet<isize> = HashSet::new();
    let mut remaining: Vec<usize> = (0..saved.len()).collect();
    let mut round = |remaining: &mut Vec<usize>, report: &mut RestoreReport| {
        let live: Vec<LiveWindow> = desktop
            .windows()
            .into_iter()
            .filter(|w| !used.contains(&w.handle))
            .collect();
        let wanted: Vec<SavedWindow> = remaining.iter().map(|&i| saved[i].clone()).collect();
        let pairs = matching::assign(&wanted, &live);
        let mut matched = HashSet::new();
        for (wi, li) in pairs {
            let (s, w) = (&wanted[wi], &live[li]);
            matched.insert(remaining[wi]);
            used.insert(w.handle);
            let name = w.app.display_name();
            if w.elevated {
                push_unique(&mut report.admin, name);
                continue;
            }
            if w.hung {
                push_unique(&mut report.failed, format!("{name} (not responding)"));
                continue;
            }
            let Some(target) = geometry::target_for(s, saved_monitors, &monitors) else {
                continue;
            };
            if w.placement.matches(&target.placement) && w.monitor == target.monitor {
                report.in_place += 1;
                continue;
            }
            match desktop.place(w, &target.placement, w.monitor != target.monitor) {
                Ok(()) => report.moved += 1,
                Err(e) => {
                    tracing::warn!(app = %name, "couldn't move window: {e}");
                    push_unique(&mut report.failed, name);
                }
            }
        }
        remaining.retain(|i| !matched.contains(i));
    };

    round(&mut remaining, &mut report);

    if launch && !remaining.is_empty() {
        let mut started: Vec<&AppIdentity> = Vec::new();
        for &i in &remaining {
            let app = &saved[i].app;
            if started.iter().any(|a| a.same_app(app)) {
                continue;
            }
            started.push(app);
            match desktop.launch(app) {
                Ok(()) => push_unique(&mut report.launched, app.display_name()),
                Err(e) => {
                    tracing::warn!(app = %app.display_name(), "couldn't start: {e}");
                    push_unique(
                        &mut report.failed,
                        format!("{} (couldn't start)", app.display_name()),
                    );
                }
            }
        }
        let deadline = Instant::now() + LAUNCH_WAIT;
        while !remaining.is_empty() && Instant::now() < deadline && keep_waiting(LAUNCH_POLL) {
            round(&mut remaining, &mut report);
        }
    }

    for i in remaining {
        push_unique(&mut report.not_open, saved[i].app.display_name());
    }
    report
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::{Rect, ShowState};
    use std::sync::Mutex;

    /// A desktop in memory: windows move when placed; launching an app opens
    /// a window for it on the next look.
    #[derive(Default)]
    pub struct FakeDesktop {
        pub monitors: Mutex<Vec<Monitor>>,
        pub windows: Mutex<Vec<LiveWindow>>,
        pub placed: Mutex<Vec<(isize, Placement, bool)>>,
        pub launched: Mutex<Vec<String>>,
    }

    impl Desktop for FakeDesktop {
        fn monitors(&self) -> Vec<Monitor> {
            self.monitors.lock().unwrap().clone()
        }
        fn windows(&self) -> Vec<LiveWindow> {
            self.windows.lock().unwrap().clone()
        }
        fn place(
            &self,
            window: &LiveWindow,
            target: &Placement,
            changes: bool,
        ) -> Result<(), String> {
            self.placed
                .lock()
                .unwrap()
                .push((window.handle, *target, changes));
            let monitor = self
                .monitors()
                .into_iter()
                .find(|m| m.rect.contains(target.rect.center()))
                .map(|m| m.id)
                .unwrap_or_default();
            for w in self.windows.lock().unwrap().iter_mut() {
                if w.handle == window.handle {
                    w.placement = *target;
                    w.monitor = monitor.clone();
                }
            }
            Ok(())
        }
        fn launch(&self, app: &AppIdentity) -> Result<(), String> {
            self.launched.lock().unwrap().push(app.display_name());
            let mut windows = self.windows.lock().unwrap();
            let handle = 1000 + windows.len() as isize;
            windows.push(window(
                handle,
                app.exe_name().unwrap_or("x"),
                Rect::new(0, 0, 500, 400),
                "L",
            ));
            Ok(())
        }
    }

    pub fn monitor(id: &str, rect: Rect, primary: bool) -> Monitor {
        Monitor {
            id: id.into(),
            name: format!("Screen {id}"),
            rect,
            work: rect,
            dpi: 96,
            primary,
        }
    }

    pub fn window(handle: isize, exe: &str, rect: Rect, monitor: &str) -> LiveWindow {
        LiveWindow {
            handle,
            pid: handle as u32,
            app: AppIdentity {
                path: Some(format!(r"C:\Apps\{exe}")),
                aumid: None,
                name: exe.trim_end_matches(".exe").into(),
            },
            class: "Main".into(),
            title: format!("{exe} window"),
            placement: Placement {
                rect,
                state: ShowState::Normal,
                restore_maximized: false,
            },
            monitor: monitor.into(),
            elevated: false,
            hung: false,
        }
    }

    pub const LEFT: Rect = Rect::new(0, 0, 1920, 1080);
    pub const RIGHT: Rect = Rect::new(1920, 0, 3840, 1080);

    #[test]
    fn restore_moves_only_what_moved() {
        let desktop = FakeDesktop::default();
        *desktop.monitors.lock().unwrap() =
            vec![monitor("L", LEFT, true), monitor("R", RIGHT, false)];
        *desktop.windows.lock().unwrap() = vec![
            window(1, "Code.exe", Rect::new(2000, 0, 3000, 800), "R"),
            window(2, "chrome.exe", Rect::new(100, 100, 900, 900), "L"),
            LiveWindow {
                elevated: true,
                ..window(3, "Taskmgr.exe", Rect::new(10, 10, 400, 400), "L")
            },
        ];
        let (monitors, saved) = capture(&desktop, false);
        assert_eq!(saved.len(), 3);

        // Code is dragged to the left screen and Task Manager moved.
        {
            let mut w = desktop.windows.lock().unwrap();
            w[0].placement.rect = Rect::new(50, 50, 1050, 850);
            w[0].monitor = "L".into();
            w[2].placement.rect = Rect::new(500, 500, 900, 900);
        }
        let report = restore(&desktop, &saved, &monitors, false, &|_| true);
        assert_eq!(report.moved, 1);
        assert_eq!(report.in_place, 1);
        assert_eq!(report.admin, ["Taskmgr"]);
        let placed = desktop.placed.lock().unwrap().clone();
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].0, 1);
        assert!(placed[0].2, "went to another monitor");
        assert_eq!(placed[0].1.rect, Rect::new(2000, 0, 3000, 800));
        assert!(
            report
                .summary()
                .contains("Running as administrator, not moved: Taskmgr.")
        );

        // A second run finds everything in place.
        let again = restore(&desktop, &saved, &monitors, false, &|_| true);
        assert_eq!((again.moved, again.in_place), (0, 2));
    }

    #[test]
    fn missing_apps_are_started_and_placed() {
        let desktop = FakeDesktop::default();
        *desktop.monitors.lock().unwrap() = vec![monitor("L", LEFT, true)];
        *desktop.windows.lock().unwrap() =
            vec![window(1, "Spotify.exe", Rect::new(800, 0, 1900, 1000), "L")];
        let (monitors, mut saved) = capture(&desktop, false);
        // The window's title comes from a fresh start, so let the title go.
        saved[0].title = "Spotify Premium".into();
        desktop.windows.lock().unwrap().clear();

        let report = restore(&desktop, &saved, &monitors, false, &|_| true);
        assert_eq!(report.not_open, ["Spotify"]);
        assert!(desktop.launched.lock().unwrap().is_empty());

        let report = restore(&desktop, &saved, &monitors, true, &|_| true);
        assert_eq!(report.launched, ["Spotify"]);
        assert_eq!(report.moved, 1);
        assert!(report.not_open.is_empty());
        assert_eq!(
            desktop.windows.lock().unwrap()[0].placement.rect,
            Rect::new(800, 0, 1900, 1000)
        );
    }
}
