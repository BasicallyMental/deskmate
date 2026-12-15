//! The paste queue: pick several items in the popup (Ctrl+Space or
//! Ctrl+click), press Enter to paste the first, then press the "paste next"
//! hotkey (Ctrl+Alt+Shift+V by default) to paste each of the rest in order.
//!
//! The hotkey is registered only while a queue is running, so it doesn't
//! take the key combination away from other apps the rest of the time. The
//! tray shows how far it has got and can cancel it.

use deskmate_core::hotkey::HotkeyAction;
use deskmate_platform::clipboard::WriteOptions;
use deskmate_platform::process;
use deskmate_platform::window::{self, WindowRef};

use crate::app::App;
use crate::popup::{self, clip_formats, show_toast};

pub(crate) const HOTKEY_ID_PASTE_NEXT: i32 = 3;

/// Items waiting to be pasted, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PasteQueue {
    ids: Vec<i64>,
    /// How many have been pasted.
    done: usize,
    /// Paste them as plain text.
    plain: bool,
}

impl PasteQueue {
    pub(crate) fn new(ids: Vec<i64>, plain: bool) -> Self {
        Self {
            ids,
            done: 0,
            plain,
        }
    }

    /// The next item to paste, if any.
    pub(crate) fn next(&self) -> Option<i64> {
        self.ids.get(self.done).copied()
    }

    pub(crate) fn advance(&mut self) {
        self.done = (self.done + 1).min(self.ids.len());
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.done >= self.ids.len()
    }

    /// "2 of 5 pasted".
    pub(crate) fn progress(&self) -> String {
        format!("{} of {} pasted", self.done, self.ids.len())
    }
}

/// Starts a queue: pastes the first item into `target` and arms the hotkey
/// for the rest.
pub(crate) fn start(app: &mut App, ids: Vec<i64>, plain: bool, target: Option<WindowRef>) {
    if ids.is_empty() {
        return;
    }
    let total = ids.len();
    app.paste_queue = Some(PasteQueue::new(ids, plain));
    let hotkey = app.settings.clipboard.paste_next_hotkey;
    if total > 1
        && let Err(e) = app.register(HOTKEY_ID_PASTE_NEXT, HotkeyAction::PasteNext, Some(hotkey))
    {
        tracing::warn!("paste queue hotkey not available: {e}");
        app.paste_queue = None;
        update_tray(app);
        show_toast(
            app,
            &format!(
                "Couldn't start the paste queue: {e}. Change the \"Paste next\" shortcut in settings."
            ),
            target,
        );
        return;
    }
    tracing::info!(items = total, "paste queue started");
    paste_next_into(app, target);
    if total > 1 && app.paste_queue.is_some() {
        show_toast(
            app,
            &format!("Pasted 1 of {total}. Press {hotkey} to paste the next."),
            target,
        );
    }
}

/// The "paste next" hotkey was pressed: pastes the next item into the window
/// in front.
pub(crate) fn hotkey_pressed(app: &mut App) {
    if app.paste_queue.is_none() {
        stop(app);
        return;
    }
    let target = window::foreground_window();
    paste_next_into(app, target);
}

fn paste_next_into(app: &mut App, target: Option<WindowRef>) {
    let Some((id, plain)) = app
        .paste_queue
        .as_ref()
        .and_then(|q| Some((q.next()?, q.plain)))
    else {
        return stop(app);
    };
    let item = match app.clipboard.get(id) {
        Ok(Some(item)) => item,
        Ok(None) => {
            // Deleted meanwhile: skip it.
            advance(app);
            return paste_next_into(app, target);
        }
        Err(e) => {
            tracing::error!("paste queue: {e}");
            return stop(app);
        }
    };
    let options = WriteOptions {
        hide_from_windows_history: app.settings.clipboard.replace_win_v,
        private: false,
    };
    if let Err(e) = app
        .platform
        .write_clipboard(clip_formats(&item, plain), options)
    {
        tracing::warn!("paste queue: couldn't put the item on the clipboard: {e}");
        show_toast(app, &format!("Couldn't copy: {e}"), target);
        return;
    }
    app.clipboard.touch(id);
    advance(app);
    match target {
        // Started from the popup: give the focus back first.
        Some(t) if window::foreground_window() != Some(t) => popup::paste_into(app, Some(t)),
        Some(t) if process::runs_above_us(t.process_id()) => show_toast(
            app,
            "Copied. Press Ctrl+V to paste: that window is running as administrator.",
            Some(t),
        ),
        Some(_) => {
            if let Err(e) = window::send_paste() {
                tracing::warn!("paste queue: {e}");
                show_toast(app, "Copied. Press Ctrl+V to paste it.", target);
            }
        }
        None => show_toast(app, "Copied. Press Ctrl+V to paste it.", None),
    }
}

fn advance(app: &mut App) {
    let finished = match app.paste_queue.as_mut() {
        Some(q) => {
            q.advance();
            q.is_finished()
        }
        None => true,
    };
    if finished {
        tracing::info!("paste queue finished");
        stop(app);
    } else {
        update_tray(app);
    }
}

/// Ends the queue (finished or cancelled) and frees the hotkey.
pub(crate) fn stop(app: &mut App) {
    app.paste_queue = None;
    let _ = app.register(HOTKEY_ID_PASTE_NEXT, HotkeyAction::PasteNext, None);
    update_tray(app);
}

/// Cancels from the tray or the popup.
pub(crate) fn cancel(app: &mut App) {
    if let Some(q) = &app.paste_queue {
        tracing::info!(progress = %q.progress(), "paste queue cancelled");
    }
    stop(app);
}

fn update_tray(app: &App) {
    app.tray.set_queue_text(
        app.paste_queue
            .as_ref()
            .map(PasteQueue::progress)
            .unwrap_or_default()
            .into(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_moves_on_and_finishes() {
        let mut q = PasteQueue::new(vec![5, 7, 9], false);
        assert_eq!(
            (q.next(), q.progress().as_str()),
            (Some(5), "0 of 3 pasted")
        );
        q.advance();
        q.advance();
        assert_eq!(q.next(), Some(9));
        assert!(!q.is_finished());
        q.advance();
        q.advance();
        assert!(q.is_finished());
        assert_eq!((q.next(), q.progress().as_str()), (None, "3 of 3 pasted"));
    }
}
