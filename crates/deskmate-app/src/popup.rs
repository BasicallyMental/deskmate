//! The clipboard history popup and the paste engine's UI side.
//!
//! The popup is created once and kept hidden between uses. Opening it records
//! the window the user was in; choosing an item puts it on the clipboard, gives
//! that window the focus back and presses Ctrl+V in it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use deskmate_clipboard::capture::format;
use deskmate_clipboard::{FullItem, ItemSummary, Kind, formats, image, picture_text};
use deskmate_platform::clipboard::{ClipFormat, WriteOptions, names};
use deskmate_platform::process;
use deskmate_platform::window::{self, WindowRef};
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::winit::platform::windows::WindowExtWindows;
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, Model, ModelRc, SharedPixelBuffer, VecModel};

use crate::app::{App, apply_theme, with_app};
use crate::ui::{ClipRow, ClipboardPopup, Toast};

/// Logical size of the popup (must match popup.slint).
const POPUP_WIDTH: f32 = 400.0;
const POPUP_HEIGHT: f32 = 500.0;
/// How many items the popup lists; searching reaches everything.
const LIST_LIMIT: usize = 300;
/// Pause length offered in the tray and settings.
pub const PAUSE_FOR: Duration = Duration::from_secs(10 * 60);

pub struct Popup {
    window: ClipboardPopup,
    model: Rc<VecModel<ClipRow>>,
    /// Item ids, parallel to the rows.
    ids: Vec<i64>,
    thumbs: HashMap<i64, slint::Image>,
    /// The window to paste into: the one in front when the hotkey was pressed.
    target: Option<WindowRef>,
    visible: bool,
    /// Items picked for the paste queue, in order.
    picked: Vec<i64>,
}

impl Popup {
    pub fn is_visible(&self) -> bool {
        self.visible
    }
}

/// Creates the (hidden) popup and connects its callbacks.
pub fn create() -> anyhow::Result<Popup> {
    let window = ClipboardPopup::new()?;
    let model = Rc::new(VecModel::default());
    window.set_rows(ModelRc::from(model.clone()));

    window.on_search(|_| with_app(refresh).unwrap_or(()));
    window.on_tab_changed(|_| {
        with_app(|app| {
            if let Some(p) = &app.popup {
                p.window.set_selected(0);
            }
            refresh(app);
        });
    });
    window.on_activate(|index, plain| {
        with_app(|app| activate(app, index, plain));
    });
    window.on_toggle_pin(|index| {
        with_app(|app| {
            if let Some((id, pinned)) = app.popup.as_ref().and_then(|p| {
                let id = *p.ids.get(usize::try_from(index).ok()?)?;
                Some((id, p.model.row_data(index as usize)?.pinned))
            }) {
                app.clipboard.set_pinned(id, !pinned);
            }
        });
    });
    window.on_remove(|index| {
        with_app(|app| {
            if let Some(id) = row_id(app, index) {
                app.clipboard.delete(id);
            }
        });
    });
    window.on_keep(|index| {
        with_app(|app| {
            if let Some(id) = row_id(app, index) {
                app.clipboard.keep(id);
            }
        });
    });
    window.on_dismiss(|| with_app(hide).unwrap_or(()));
    window.on_notice_clicked(|| {
        with_app(|app| {
            if app.paste_queue.is_some() {
                crate::paste_queue::cancel(app);
                refresh(app);
            } else {
                app.clipboard.pause(None);
                app.refresh_window();
            }
        });
    });
    window.on_toggle_queue(|index| {
        with_app(|app| {
            let Some(id) = row_id(app, index).filter(|id| *id > 0) else {
                return;
            };
            if let Some(p) = app.popup.as_mut() {
                match p.picked.iter().position(|x| *x == id) {
                    Some(at) => {
                        p.picked.remove(at);
                    }
                    None => p.picked.push(id),
                }
            }
            refresh(app);
        });
    });
    window.on_clear_queue(|| {
        with_app(|app| {
            if let Some(p) = app.popup.as_mut() {
                p.picked.clear();
            }
            refresh(app);
        });
    });
    window.on_open_settings(|| {
        with_app(hide);
        crate::app::open_settings(Some(crate::app::PAGE_CLIPBOARD));
    });

    // Clicking anywhere else closes the popup, like Windows' own.
    window.window().on_winit_window_event(|_, event| {
        if let WindowEvent::Focused(false) = event {
            slint::Timer::single_shot(Duration::ZERO, || with_app(hide).unwrap_or(()));
        }
        slint::winit_030::EventResult::Propagate
    });

    Ok(Popup {
        window,
        model,
        ids: Vec::new(),
        thumbs: HashMap::new(),
        target: None,
        visible: false,
        picked: Vec::new(),
    })
}

fn row_id(app: &App, index: i32) -> Option<i64> {
    let p = app.popup.as_ref()?;
    p.ids.get(usize::try_from(index).ok()?).copied()
}

/// The native window handle of a shown Slint window.
fn hwnd_of(window: &slint::Window) -> Option<isize> {
    window
        .with_winit_window(|w| {
            w.set_skip_taskbar(true);
            match w.window_handle().ok()?.as_raw() {
                RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
                _ => None,
            }
        })
        .flatten()
}

/// Opens the popup (or closes it if it's already open). `from_hotkey` means
/// the user was typing somewhere, so Enter will paste there.
pub fn toggle(app: &mut App, from_hotkey: bool, pressed_at: Option<Instant>) {
    if app.popup.is_none() {
        match create() {
            Ok(p) => app.popup = Some(p),
            Err(e) => {
                tracing::error!("couldn't create the clipboard popup: {e}");
                return;
            }
        }
    }
    if app.popup.as_ref().is_some_and(Popup::is_visible) {
        hide(app);
        return;
    }
    let target = if from_hotkey {
        window::foreground_window()
    } else {
        None
    };
    let anchor = window::popup_anchor(target);
    let (work, scale) = window::monitor_at(anchor.left, anchor.top);
    let (w, h) = (
        (POPUP_WIDTH * scale).round() as i32,
        (POPUP_HEIGHT * scale).round() as i32,
    );
    let (x, y) = window::place(anchor, w, h, work);
    let hotkey = app.settings.clipboard.effective_popup_hotkey().to_string();
    let appearance = app.settings.appearance;
    {
        let Some(p) = app.popup.as_mut() else { return };
        p.target = target;
        let win = &p.window;
        apply_theme(&win.global::<crate::ui::Theme>());
        win.set_appearance(appearance.index());
        win.set_hotkey_hint(hotkey.into());
        win.set_tab(0);
        win.set_selected(0);
        win.invoke_reset();
        win.window()
            .set_position(slint::PhysicalPosition::new(x, y));
    }
    refresh(app);
    let Some(p) = app.popup.as_mut() else { return };
    if let Err(e) = p.window.show() {
        tracing::error!("couldn't show the clipboard popup: {e}");
        return;
    }
    p.visible = true;
    if let Some(hwnd) = hwnd_of(p.window.window()) {
        let me = WindowRef::from_raw(hwnd);
        window::style_as_popup(me);
        window::bring_to_front(me);
    }
    p.window.invoke_reset();
    if let Some(pressed_at) = pressed_at {
        log_latency(pressed_at);
    }
}

/// How long from the key press until the popup is drawn (plan target: 100 ms).
fn log_latency(pressed_at: Instant) {
    let shown_ms = pressed_at.elapsed().as_secs_f64() * 1000.0;
    slint::Timer::single_shot(Duration::ZERO, move || {
        let painted_ms = pressed_at.elapsed().as_secs_f64() * 1000.0;
        tracing::info!(
            shown_ms = format_args!("{shown_ms:.1}"),
            painted_ms = format_args!("{painted_ms:.1}"),
            "clipboard popup latency"
        );
    });
}

pub fn hide(app: &mut App) {
    if let Some(p) = app.popup.as_mut()
        && p.visible
    {
        p.visible = false;
        p.picked.clear();
        let _ = p.window.hide();
        // Thumbnails are cheap to rebuild; don't hold them while hidden.
        p.thumbs.clear();
    }
}

/// Reloads the list from the history (after a search, or a change).
pub fn refresh(app: &mut App) {
    let running = app.clipboard.is_running();
    let paused_for = app.clipboard.paused_for();
    let Some(p) = app.popup.as_mut() else { return };
    let query = p.window.get_query().to_string();
    let pinned_only = p.window.get_tab() == 1;
    let items = if running {
        app.clipboard
            .list(&query, pinned_only, LIST_LIMIT)
            .unwrap_or_else(|e| {
                tracing::error!("couldn't read clipboard history: {e}");
                Vec::new()
            })
    } else {
        Vec::new()
    };
    let now = deskmate_core::fsutil::unix_seconds() as i64 * 1000;
    let mut rows = Vec::with_capacity(items.len());
    let mut thumbs = HashMap::new();
    for item in &items {
        let thumb = item.thumbnail.as_deref().and_then(|png| {
            p.thumbs
                .get(&item.id)
                .cloned()
                .or_else(|| to_slint_image(png))
        });
        if let Some(t) = &thumb {
            thumbs.insert(item.id, t.clone());
        }
        rows.push(ClipRow {
            id: item.id.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            kind: item.kind.as_str().into(),
            title: title_for(item).into(),
            meta: meta_for(item, now).into(),
            pinned: item.pinned,
            secret: item.secret,
            has_thumb: thumb.is_some(),
            thumb: thumb.unwrap_or_default(),
            queue_pos: p
                .picked
                .iter()
                .position(|x| *x == item.id)
                .map_or(0, |at| at as i32 + 1),
        });
    }
    p.ids = items.iter().map(|i| i.id).collect();
    p.thumbs = thumbs;
    let count = rows.len() as i32;
    p.model.set_vec(rows);
    let w = &p.window;
    if w.get_selected() >= count {
        w.set_selected((count - 1).max(0));
    }
    let (title, text) = if !running {
        (
            "Clipboard history is off",
            "Switch it on in Deskmate's settings.",
        )
    } else if !query.trim().is_empty() {
        ("No matches", "Nothing in your history contains that.")
    } else if pinned_only {
        (
            "No pinned items",
            "Pin things you paste often with Ctrl+P. Pinned items are never deleted.",
        )
    } else {
        (
            "Nothing copied yet",
            "Copy some text or a picture and it shows up here.",
        )
    };
    w.set_empty_title(title.into());
    w.set_empty_text(text.into());
    let (notice, action) = match (&app.paste_queue, paused_for) {
        (Some(q), _) => (format!("Paste queue · {}", q.progress()), "Cancel"),
        (None, Some(d)) => (
            format!("Recording paused · {} min left", d.as_secs().div_ceil(60)),
            "Resume",
        ),
        (None, None) => (String::new(), ""),
    };
    w.set_notice(notice.into());
    w.set_notice_action(action.into());
    w.set_queued(p.picked.len() as i32);
    w.set_paste_next_hint(app.settings.clipboard.paste_next_hotkey.to_string().into());
}

fn to_slint_image(png: &[u8]) -> Option<slint::Image> {
    let rgba = image::decode_png(png, 1_000_000).ok()?;
    let buffer = SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
        &rgba.pixels,
        rgba.width,
        rgba.height,
    );
    Some(slint::Image::from_rgba8(buffer))
}

/// One line describing the item.
fn title_for(item: &ItemSummary) -> String {
    match item.kind {
        Kind::Files => {
            let lines: Vec<&str> = item.preview.lines().collect();
            let first = lines
                .first()
                .map(|l| l.rsplit(['\\', '/']).next().unwrap_or(l))
                .unwrap_or_default();
            match lines.len() {
                0 | 1 => first.to_string(),
                n => format!("{first} and {} more", n - 1),
            }
        }
        // "Image 400 × 100 · Quarterly report Total 4471"
        Kind::Image => {
            let (size, text) = item.preview.split_once('\n').unwrap_or((&item.preview, ""));
            let text = flatten(text);
            if text.is_empty() {
                size.to_string()
            } else {
                format!("{size} · {text}")
            }
        }
        _ => flatten(&item.preview),
    }
}

/// Whitespace collapsed to single spaces, at most 200 characters.
fn flatten(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.chars().take(200).collect()
}

fn meta_for(item: &ItemSummary, now_ms: i64) -> String {
    let source = item.source_name.as_deref().unwrap_or("Unknown app");
    if item.secret {
        return format!("{source} · looks like a password, not saved");
    }
    format!("{source} · {}", ago(now_ms - item.last_used_at))
}

/// "Just now", "5 min ago", "3 h ago", "Yesterday", "4 days ago"…
pub fn ago(ms: i64) -> String {
    let min = ms / 60_000;
    let hours = min / 60;
    let days = hours / 24;
    match () {
        _ if min < 1 => "Just now".into(),
        _ if min < 60 => format!("{min} min ago"),
        _ if hours < 24 => format!("{hours} h ago"),
        _ if days < 2 => "Yesterday".into(),
        _ if days < 14 => format!("{days} days ago"),
        _ if days < 60 => format!("{} weeks ago", days / 7),
        _ if days < 730 => format!("{} months ago", days / 30),
        _ => format!("{} years ago", days / 365),
    }
}

/// The clipboard formats to write for an item. `plain` keeps only text.
pub fn clip_formats(item: &FullItem, plain: bool) -> Vec<ClipFormat> {
    let text = || ClipFormat::UnicodeText(item.text.clone());
    match item.kind {
        Kind::Text => vec![text()],
        Kind::Rich => {
            let mut out = vec![text()];
            if !plain {
                if let Some(html) = item.format(format::HTML) {
                    out.push(ClipFormat::Named(names::HTML, html.to_vec()));
                }
                if let Some(rtf) = item.format(format::RTF) {
                    out.push(ClipFormat::Named(names::RTF, rtf.to_vec()));
                }
            }
            out
        }
        // Shift+Enter on a picture pastes the text read from it.
        Kind::Image if plain && picture_text(&item.text).is_some() => {
            vec![ClipFormat::UnicodeText(
                picture_text(&item.text).unwrap_or_default().to_string(),
            )]
        }
        Kind::Image => {
            let Some(png) = item.format(format::PNG) else {
                return Vec::new();
            };
            let mut out = Vec::new();
            match image::decode_png(png, 200_000_000) {
                Ok(rgba) => out.push(ClipFormat::Dib(formats::rgba_to_dib(&rgba))),
                Err(e) => tracing::warn!("stored image unreadable: {e}"),
            }
            out.push(ClipFormat::Named(names::PNG, png.to_vec()));
            out
        }
        Kind::Files if plain => vec![text()],
        Kind::Files => {
            let paths: Vec<PathBuf> = item.text.lines().map(PathBuf::from).collect();
            vec![
                ClipFormat::HDrop(formats::build_hdrop(&paths)),
                ClipFormat::Named(names::DROP_EFFECT, 1u32.to_le_bytes().to_vec()),
                text(),
            ]
        }
    }
}

/// Pastes the item in row `index` into the window the user came from.
fn activate(app: &mut App, index: i32, plain: bool) {
    // Items picked with Ctrl+Space: paste them one at a time.
    let picked = app
        .popup
        .as_mut()
        .map(|p| std::mem::take(&mut p.picked))
        .unwrap_or_default();
    if !picked.is_empty() {
        let target = app.popup.as_mut().and_then(|p| p.target.take());
        hide(app);
        crate::paste_queue::start(app, picked, plain, target);
        return;
    }
    let Some(id) = row_id(app, index) else { return };
    let item = match app.clipboard.get(id) {
        Ok(Some(item)) => item,
        Ok(None) => return refresh(app),
        Err(e) => {
            tracing::error!("couldn't read the item: {e}");
            return;
        }
    };
    let target = app.popup.as_mut().and_then(|p| p.target.take());
    hide(app);
    let secret = id < 0;
    let options = WriteOptions {
        hide_from_windows_history: app.settings.clipboard.replace_win_v,
        private: secret,
    };
    if let Err(e) = app
        .platform
        .write_clipboard(clip_formats(&item, plain), options)
    {
        tracing::warn!("couldn't put the item on the clipboard: {e}");
        show_toast(app, &format!("Couldn't copy: {e}"), None);
        return;
    }
    if !secret {
        app.clipboard.touch(id);
    }
    paste_into(app, target);
}

/// Gives `target` the focus back and presses Ctrl+V in it. If that isn't
/// possible, the item stays on the clipboard and the user is told to paste.
pub fn paste_into(app: &mut App, target: Option<WindowRef>) {
    let Some(target) = target.filter(|t| t.is_alive()) else {
        show_toast(app, "Copied. Press Ctrl+V to paste it.", None);
        return;
    };
    if process::runs_above_us(target.process_id()) {
        window::activate(target);
        show_toast(
            app,
            "Copied. Press Ctrl+V to paste: that window is running as administrator, so Deskmate can't paste into it.",
            Some(target),
        );
        return;
    }
    window::activate(target);
    // Give the app a moment to take the focus before the keystroke arrives.
    slint::Timer::single_shot(Duration::from_millis(60), move || {
        if window::foreground_window() != Some(target) {
            tracing::info!("paste target didn't take the focus; left the item on the clipboard");
            with_app(|app| show_toast(app, "Copied. Press Ctrl+V to paste it.", None));
            return;
        }
        if let Err(e) = window::send_paste() {
            tracing::warn!("{e}");
            with_app(|app| show_toast(app, "Copied. Press Ctrl+V to paste it.", Some(target)));
        }
    });
}

/// A short message near the mouse pointer for a few seconds. If `refocus` is
/// given, that window gets the focus back afterwards (showing the message takes it).
pub fn show_toast(app: &mut App, message: &str, refocus: Option<WindowRef>) {
    show_notice(app, message, refocus, false);
}

/// A short notification near the mouse pointer. `layouts` picks the Layouts
/// icon. `refocus` gets the keyboard focus back afterwards.
pub fn show_notice(app: &mut App, message: &str, refocus: Option<WindowRef>, layouts: bool) {
    let toast = match app.toast.take() {
        Some(t) => t,
        None => match Toast::new() {
            Ok(t) => t,
            Err(e) => {
                tracing::error!("couldn't create a notification window: {e}");
                return;
            }
        },
    };
    apply_theme(&toast.global::<crate::ui::Theme>());
    toast.set_appearance(app.settings.appearance.index());
    toast.set_message(message.into());
    toast.set_layouts(layouts);
    let anchor = window::popup_anchor(None);
    let (work, scale) = window::monitor_at(anchor.left, anchor.top);
    let (x, y) = window::place(anchor, (360.0 * scale) as i32, (64.0 * scale) as i32, work);
    toast
        .window()
        .set_position(slint::PhysicalPosition::new(x, y));
    if toast.show().is_ok()
        && let Some(hwnd) = hwnd_of(toast.window())
    {
        window::style_as_popup(WindowRef::from_raw(hwnd));
    }
    if let Some(target) = refocus {
        window::activate(target);
    }
    app.toast = Some(toast);
    app.toast_timer.start(
        slint::TimerMode::SingleShot,
        Duration::from_millis(3500),
        || {
            with_app(|app| {
                if let Some(t) = app.toast.take() {
                    let _ = t.hide();
                }
            });
        },
    );
}

/// The "paste as plain text" hotkey: replaces the clipboard with its own plain
/// text and pastes it into the current window.
pub fn paste_plain_text(app: &mut App) {
    let Some(text) = app.platform.read_clipboard_text().filter(|t| !t.is_empty()) else {
        tracing::info!("paste as plain text: no text on the clipboard");
        return;
    };
    let options = WriteOptions {
        hide_from_windows_history: app.settings.clipboard.replace_win_v,
        private: false,
    };
    if let Err(e) = app
        .platform
        .write_clipboard(vec![ClipFormat::UnicodeText(text)], options)
    {
        tracing::warn!("paste as plain text: {e}");
        return;
    }
    if let Err(e) = window::send_paste() {
        tracing::warn!("paste as plain text: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(kind: Kind, preview: &str) -> ItemSummary {
        ItemSummary {
            id: 1,
            kind,
            preview: preview.into(),
            source_name: Some("Notepad".into()),
            created_at: 0,
            last_used_at: 0,
            pinned: false,
            thumbnail: None,
            secret: false,
        }
    }

    #[test]
    fn titles_and_times() {
        assert_eq!(
            title_for(&summary(Kind::Text, "  hello\n\n   world  ")),
            "hello world"
        );
        assert_eq!(
            title_for(&summary(
                Kind::Files,
                "C:\\a\\one.txt\nC:\\b\\two.txt\nC:\\c"
            )),
            "one.txt and 2 more"
        );
        assert_eq!(
            title_for(&summary(Kind::Image, "Image 4 × 4\nTotal\n4471")),
            "Image 4 × 4 · Total 4471"
        );
        assert_eq!(
            title_for(&summary(Kind::Image, "Image 4 × 4")),
            "Image 4 × 4"
        );
        assert_eq!(ago(10_000), "Just now");
        assert_eq!(ago(5 * 60_000), "5 min ago");
        assert_eq!(ago(3 * 3_600_000), "3 h ago");
        assert_eq!(ago(30 * 3_600_000), "Yesterday");
        assert_eq!(ago(5 * 86_400_000), "5 days ago");
        assert_eq!(
            meta_for(&summary(Kind::Text, "x"), 120_000),
            "Notepad · 2 min ago"
        );
    }

    #[test]
    fn formats_for_pasting() {
        let rich = FullItem {
            id: 1,
            kind: Kind::Rich,
            text: "hi".into(),
            formats: vec![("html".into(), b"<b>hi</b>".to_vec())],
        };
        assert_eq!(clip_formats(&rich, false).len(), 2);
        assert_eq!(
            clip_formats(&rich, true),
            vec![ClipFormat::UnicodeText("hi".into())]
        );
        let files = FullItem {
            id: 2,
            kind: Kind::Files,
            text: "C:\\a.txt\nC:\\b.txt".into(),
            formats: vec![],
        };
        let f = clip_formats(&files, false);
        let ClipFormat::HDrop(drop) = &f[0] else {
            panic!()
        };
        assert_eq!(formats::parse_hdrop(drop).unwrap().len(), 2);

        // Shift+Enter on a picture pastes its text, if any was read.
        let mut picture = FullItem {
            id: 3,
            kind: Kind::Image,
            text: "Image 4 × 4\nTotal 4471".into(),
            formats: vec![],
        };
        assert_eq!(
            clip_formats(&picture, true),
            vec![ClipFormat::UnicodeText("Total 4471".into())]
        );
        picture.text = "Image 4 × 4".into();
        assert!(clip_formats(&picture, true).is_empty(), "no PNG, no text");
    }
}
