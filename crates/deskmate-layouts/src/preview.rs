//! A small map of a layout for the editor: its monitors as they were
//! arranged, and each window's outline on them, numbered like the list.

use crate::model::{Layout, Rect, ShowState};

/// A rectangle as fractions (0–1) of the map's width and height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MapMonitor {
    pub frame: Frame,
    pub name: String,
    pub primary: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MapWindow {
    pub frame: Frame,
    /// 1-based position in the layout's window list.
    pub number: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Map {
    /// Width divided by height.
    pub aspect: f32,
    pub monitors: Vec<MapMonitor>,
    /// Bottom-most first, so drawing in order puts the top window on top.
    /// Minimised windows aren't shown.
    pub windows: Vec<MapWindow>,
}

/// The map of `layout`, or `None` if it has no monitors.
pub fn map(layout: &Layout) -> Option<Map> {
    let first = layout.monitors.first()?.rect;
    let bounds = layout.monitors.iter().fold(first, |b, m| Rect {
        left: b.left.min(m.rect.left),
        top: b.top.min(m.rect.top),
        right: b.right.max(m.rect.right),
        bottom: b.bottom.max(m.rect.bottom),
    });
    if bounds.is_empty() {
        return None;
    }
    let frame = |r: Rect| {
        let clip = Rect {
            left: r.left.clamp(bounds.left, bounds.right),
            top: r.top.clamp(bounds.top, bounds.bottom),
            right: r.right.clamp(bounds.left, bounds.right),
            bottom: r.bottom.clamp(bounds.top, bounds.bottom),
        };
        Frame {
            x: (clip.left - bounds.left) as f32 / bounds.width() as f32,
            y: (clip.top - bounds.top) as f32 / bounds.height() as f32,
            w: clip.width().max(0) as f32 / bounds.width() as f32,
            h: clip.height().max(0) as f32 / bounds.height() as f32,
        }
    };
    let monitors = layout
        .monitors
        .iter()
        .map(|m| MapMonitor {
            frame: frame(m.rect),
            name: m.name.clone(),
            primary: m.primary,
        })
        .collect();
    // Windows are listed top-most first.
    let windows = layout
        .windows
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(i, w)| {
            let rect = match w.placement.state {
                ShowState::Minimized => return None,
                ShowState::Maximized => layout
                    .monitors
                    .iter()
                    .find(|m| m.id == w.monitor)
                    .map_or(w.placement.rect, |m| m.work),
                ShowState::Normal => w.placement.rect,
            };
            let f = frame(rect);
            (f.w > 0.0 && f.h > 0.0).then_some(MapWindow {
                frame: f,
                number: i + 1,
            })
        })
        .collect();
    Some(Map {
        aspect: bounds.width() as f32 / bounds.height() as f32,
        monitors,
        windows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SavedWindow;
    use crate::restore::tests::{LEFT, RIGHT, monitor, window};

    #[test]
    fn maps_monitors_and_windows() {
        let mut maxed =
            SavedWindow::from_live(&window(2, "b.exe", Rect::new(0, 0, 10, 10), "R"), false);
        maxed.placement.state = ShowState::Maximized;
        let mut mini = SavedWindow::from_live(&window(3, "c.exe", LEFT, "L"), false);
        mini.placement.state = ShowState::Minimized;
        let layout = Layout {
            name: "x".into(),
            hotkey: None,
            launch_missing: false,
            saved_at: 0,
            monitors: vec![monitor("L", LEFT, true), monitor("R", RIGHT, false)],
            windows: vec![
                SavedWindow::from_live(
                    &window(1, "a.exe", Rect::new(-100, 0, 960, 540), "L"),
                    false,
                ),
                maxed,
                mini,
            ],
        };
        let map = map(&layout).unwrap();
        assert_eq!(map.aspect, 3840.0 / 1080.0);
        assert_eq!(
            map.monitors[1].frame,
            Frame {
                x: 0.5,
                y: 0.0,
                w: 0.5,
                h: 1.0
            }
        );
        // Bottom-most first; the minimised one is left out; off-screen parts clipped.
        assert_eq!(
            map.windows.iter().map(|w| w.number).collect::<Vec<_>>(),
            [2, 1]
        );
        assert_eq!(
            map.windows[0].frame,
            Frame {
                x: 0.5,
                y: 0.0,
                w: 0.5,
                h: 1.0
            }
        );
        assert_eq!(
            map.windows[1].frame,
            Frame {
                x: 0.0,
                y: 0.0,
                w: 0.25,
                h: 0.5
            }
        );

        let empty = Layout {
            monitors: vec![],
            ..layout
        };
        assert_eq!(super::map(&empty), None);
    }
}
