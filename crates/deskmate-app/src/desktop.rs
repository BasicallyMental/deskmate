//! Connects Layouts to Windows: the [`Desktop`] trait implemented with
//! `deskmate-platform`.

use deskmate_layouts::Desktop;
use deskmate_layouts::model::{AppIdentity, LiveWindow, Monitor, Placement, Rect, ShowState};
use deskmate_platform::desktop::{self, MonitorDesc, WindowDesc, WindowState};
use deskmate_platform::window::ScreenRect;

#[derive(Debug, Default)]
pub struct WinDesktop;

fn from_screen(r: ScreenRect) -> Rect {
    Rect::new(r.left, r.top, r.right, r.bottom)
}

fn to_screen(r: Rect) -> ScreenRect {
    ScreenRect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn monitor(m: MonitorDesc) -> Monitor {
    Monitor {
        id: m.id,
        name: m.name,
        rect: from_screen(m.rect),
        work: from_screen(m.work),
        dpi: m.dpi,
        primary: m.primary,
    }
}

fn window(w: WindowDesc) -> LiveWindow {
    LiveWindow {
        handle: w.handle,
        pid: w.pid,
        app: AppIdentity {
            path: w.app.path,
            aumid: w.app.aumid,
            name: w.app.name.unwrap_or_default(),
        },
        class: w.class,
        title: w.title,
        placement: Placement {
            rect: from_screen(w.rect),
            state: match w.state {
                WindowState::Normal => ShowState::Normal,
                WindowState::Minimized => ShowState::Minimized,
                WindowState::Maximized => ShowState::Maximized,
            },
            restore_maximized: w.restore_maximized,
        },
        monitor: w.monitor,
        elevated: w.elevated,
        hung: w.hung,
    }
}

impl Desktop for WinDesktop {
    fn monitors(&self) -> Vec<Monitor> {
        desktop::monitors().into_iter().map(monitor).collect()
    }

    fn windows(&self) -> Vec<LiveWindow> {
        let monitors = desktop::monitors();
        desktop::app_windows(&monitors)
            .into_iter()
            .map(window)
            .collect()
    }

    fn place(
        &self,
        window: &LiveWindow,
        target: &Placement,
        changes_monitor: bool,
    ) -> Result<(), String> {
        let state = match target.state {
            ShowState::Normal => WindowState::Normal,
            ShowState::Minimized => WindowState::Minimized,
            ShowState::Maximized => WindowState::Maximized,
        };
        desktop::place(
            window.handle,
            to_screen(target.rect),
            state,
            target.restore_maximized,
            changes_monitor,
        )
        .map_err(|e| e.to_string())
    }

    fn launch(&self, app: &AppIdentity) -> Result<(), String> {
        desktop::launch(app.path.as_deref(), app.aumid.as_deref()).map_err(|e| e.to_string())
    }
}
