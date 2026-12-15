//! Working out where a saved window goes on the monitors connected now.

use crate::model::{Monitor, Placement, Rect, SavedWindow, ShowState};

/// Where a window should end up, and on which monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub placement: Placement,
    pub monitor: String,
}

/// Maps `saved` (saved while `saved_monitors` were connected) onto `current`.
///
/// - Its monitor is still connected: the same spot, scaled if that monitor's
///   resolution or taskbar changed.
/// - Its monitor is gone: the same relative spot on the primary monitor.
///
/// Either way the window ends up with its title bar on screen.
pub fn target_for(
    saved: &SavedWindow,
    saved_monitors: &[Monitor],
    current: &[Monitor],
) -> Option<Target> {
    let old = saved_monitors.iter().find(|m| m.id == saved.monitor);
    let (monitor, rect) = match current.iter().find(|m| m.id == saved.monitor) {
        Some(now) => {
            let rect = match old {
                Some(old) if old.work != now.work => map(saved.placement.rect, old.work, now.work),
                _ => saved.placement.rect,
            };
            (now, rect)
        }
        None => {
            let to = current.iter().find(|m| m.primary).or(current.first())?;
            let rect = match old {
                Some(old) => map(saved.placement.rect, old.work, to.work),
                None => saved.placement.rect,
            };
            (to, rect)
        }
    };
    let rect = match saved.placement.state {
        // Windows maximises (and later restores) a window on the monitor its
        // restored rectangle is on, so that must be inside the right monitor.
        ShowState::Maximized | ShowState::Minimized => fit_inside(rect, monitor.work),
        ShowState::Normal
            if !title_bar_visible(&rect, current)
                || rect.width() > monitor.work.width()
                || rect.height() > monitor.work.height() =>
        {
            fit_inside(rect, monitor.work)
        }
        ShowState::Normal => rect,
    };
    Some(Target {
        placement: Placement {
            rect,
            ..saved.placement
        },
        monitor: monitor.id.clone(),
    })
}

/// Moves `rect` from `from` to the same relative spot in `to`, scaling it if
/// the two differ in size.
pub fn map(rect: Rect, from: Rect, to: Rect) -> Rect {
    if from.width() == to.width() && from.height() == to.height() {
        return rect.offset(to.left - from.left, to.top - from.top);
    }
    if from.is_empty() {
        return rect;
    }
    let x = |v: i32| to.left + scale(v - from.left, to.width(), from.width());
    let y = |v: i32| to.top + scale(v - from.top, to.height(), from.height());
    Rect::new(x(rect.left), y(rect.top), x(rect.right), y(rect.bottom))
}

fn scale(v: i32, num: i32, den: i32) -> i32 {
    (i64::from(v) * i64::from(num) / i64::from(den)) as i32
}

/// `rect` moved (and shrunk if needed) to lie inside `area`.
pub fn fit_inside(rect: Rect, area: Rect) -> Rect {
    let w = rect.width().min(area.width()).max(1);
    let h = rect.height().min(area.height()).max(1);
    let left = rect.left.clamp(area.left, (area.right - w).max(area.left));
    let top = rect.top.clamp(area.top, (area.bottom - h).max(area.top));
    Rect::new(left, top, left + w, top + h)
}

/// Whether the top of the window, where it can be dragged, is on some monitor.
fn title_bar_visible(rect: &Rect, monitors: &[Monitor]) -> bool {
    let grip = (rect.left + (rect.width() / 2).min(100), rect.top + 12);
    monitors.iter().any(|m| m.work.contains(grip))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AppIdentity, TitleMatch};

    fn monitor(id: &str, rect: Rect, primary: bool) -> Monitor {
        Monitor {
            id: id.into(),
            name: id.into(),
            rect,
            work: Rect::new(rect.left, rect.top, rect.right, rect.bottom - 40),
            dpi: 96,
            primary,
        }
    }

    fn window(monitor: &str, rect: Rect, state: ShowState) -> SavedWindow {
        SavedWindow {
            app: AppIdentity::default(),
            class: String::new(),
            title: String::new(),
            title_match: TitleMatch::Any,
            monitor: monitor.into(),
            placement: Placement {
                rect,
                state,
                restore_maximized: false,
            },
            hint: None,
        }
    }

    const LAPTOP: Rect = Rect::new(0, 0, 1920, 1080);
    const EXTERNAL: Rect = Rect::new(1920, 0, 4480, 1440);

    #[test]
    fn same_monitors_same_place() {
        let mons = [monitor("L", LAPTOP, true), monitor("E", EXTERNAL, false)];
        let w = window("E", Rect::new(2000, 100, 3000, 900), ShowState::Normal);
        let t = target_for(&w, &mons, &mons).unwrap();
        assert_eq!(t.placement, w.placement);
        assert_eq!(t.monitor, "E");
    }

    #[test]
    fn missing_monitor_goes_to_primary() {
        let saved = [monitor("L", LAPTOP, true), monitor("E", EXTERNAL, false)];
        let now = [monitor("L", LAPTOP, true)];
        // Right half of the external screen → right half of the laptop.
        let w = window("E", Rect::new(3200, 0, 4480, 1400), ShowState::Normal);
        let t = target_for(&w, &saved, &now).unwrap();
        assert_eq!(t.monitor, "L");
        assert_eq!(t.placement.rect, Rect::new(960, 0, 1920, 1040));
        // Maximised windows stay maximised, now on the laptop.
        let w = window("E", Rect::new(2100, 100, 3000, 800), ShowState::Maximized);
        let t = target_for(&w, &saved, &now).unwrap();
        assert_eq!(t.placement.state, ShowState::Maximized);
        assert!(now[0].work.contains(t.placement.rect.center()));
    }

    #[test]
    fn moved_monitor_keeps_relative_spot() {
        let saved = [monitor("L", LAPTOP, true), monitor("E", EXTERNAL, false)];
        // The external screen is now on the left.
        let now = [
            monitor("L", LAPTOP, true),
            monitor("E", Rect::new(-2560, 0, 0, 1440), false),
        ];
        let w = window("E", Rect::new(2000, 100, 3000, 900), ShowState::Normal);
        let t = target_for(&w, &saved, &now).unwrap();
        assert_eq!(t.placement.rect, Rect::new(-2480, 100, -1480, 900));
    }

    #[test]
    fn offscreen_windows_are_pulled_back() {
        let mons = [monitor("L", LAPTOP, true)];
        let w = window("L", Rect::new(1900, -500, 2600, 100), ShowState::Normal);
        let t = target_for(&w, &mons, &mons).unwrap();
        assert_eq!(t.placement.rect, Rect::new(1220, 0, 1920, 600));
        assert!(target_for(&w, &mons, &[]).is_none());
    }

    #[test]
    fn fit_shrinks_big_windows() {
        let area = Rect::new(0, 0, 800, 600);
        assert_eq!(fit_inside(Rect::new(-50, -50, 2000, 2000), area), area);
    }
}
