//! Pairing saved windows with open ones.
//!
//! Rules, strongest first: the same window (handle and process, while it stays
//! open); then the app, which must always match; then the window class; then
//! the title (a required pattern if the user set one, otherwise the closest
//! title wins). Each open window is used at most once.

use crate::model::{LiveWindow, SavedWindow, TitleMatch};

/// Pairs of (index into `saved`, index into `live`).
pub fn assign(saved: &[SavedWindow], live: &[LiveWindow]) -> Vec<(usize, usize)> {
    let mut candidates: Vec<(i32, usize, usize)> = Vec::new();
    for (si, s) in saved.iter().enumerate() {
        let regex = match &s.title_match {
            TitleMatch::Regex(p) => regex_lite::Regex::new(p).ok(),
            _ => None,
        };
        for (li, l) in live.iter().enumerate() {
            if let Some(score) = score(s, l, regex.as_ref()) {
                candidates.push((score, si, li));
            }
        }
    }
    // Best scores first; ties keep the saved order, then the open-window order
    // (front to back), so results are stable.
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut saved_used = vec![false; saved.len()];
    let mut live_used = vec![false; live.len()];
    let mut pairs = Vec::new();
    for (_, si, li) in candidates {
        if !saved_used[si] && !live_used[li] {
            saved_used[si] = true;
            live_used[li] = true;
            pairs.push((si, li));
        }
    }
    pairs.sort_unstable();
    pairs
}

/// How well `live` fits `saved`, or `None` if it can't be that window.
fn score(saved: &SavedWindow, live: &LiveWindow, regex: Option<&regex_lite::Regex>) -> Option<i32> {
    if !saved.app.same_app(&live.app) {
        return None;
    }
    let mut score = 0;
    if let Some(hint) = saved.hint
        && hint.handle == live.handle as i64
        && hint.pid == live.pid
    {
        score += 1000;
    }
    if !saved.class.is_empty() && saved.class == live.class {
        score += 100;
    }
    match &saved.title_match {
        TitleMatch::Any => score += title_similarity(&saved.title, &live.title),
        TitleMatch::Contains(text) => {
            if !live.title.to_lowercase().contains(&text.to_lowercase()) {
                return None;
            }
            score += 50;
        }
        TitleMatch::Regex(_) => {
            // An invalid pattern (edited by hand) matches nothing rather than everything.
            if !regex.is_some_and(|r| r.is_match(&live.title)) {
                return None;
            }
            score += 50;
        }
    }
    Some(score)
}

/// 0–40: 40 for the same title, otherwise the share of words in common.
fn title_similarity(a: &str, b: &str) -> i32 {
    if a == b {
        return 40;
    }
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let (wa, wb) = (words(a), words(b));
    if wa.is_empty() || wb.is_empty() {
        return 0;
    }
    let common = wa.iter().filter(|w| wb.contains(w)).count();
    (common * 30 / wa.len().max(wb.len())) as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AppIdentity, Placement, WindowHint};

    fn app(exe: &str) -> AppIdentity {
        AppIdentity {
            path: Some(format!(r"C:\Apps\{exe}")),
            aumid: None,
            name: exe.into(),
        }
    }

    fn live(handle: isize, exe: &str, class: &str, title: &str) -> LiveWindow {
        LiveWindow {
            handle,
            pid: handle as u32,
            app: app(exe),
            class: class.into(),
            title: title.into(),
            placement: Placement::default(),
            monitor: "M".into(),
            elevated: false,
            hung: false,
        }
    }

    fn saved(exe: &str, class: &str, title: &str) -> SavedWindow {
        SavedWindow::from_live(&live(0, exe, class, title), false)
    }

    #[test]
    fn app_must_match_and_titles_break_ties() {
        let saved = [
            saved(
                "Code.exe",
                "Chrome_WidgetWin_1",
                "main.rs - deskmate - Visual Studio Code",
            ),
            saved(
                "Code.exe",
                "Chrome_WidgetWin_1",
                "notes.md - blog - Visual Studio Code",
            ),
            saved("spotify.exe", "Chrome_WidgetWin_1", "Spotify"),
        ];
        let open = [
            live(
                1,
                "Code.exe",
                "Chrome_WidgetWin_1",
                "post.md - blog - Visual Studio Code",
            ),
            live(
                2,
                "Code.exe",
                "Chrome_WidgetWin_1",
                "lib.rs - deskmate - Visual Studio Code",
            ),
            live(
                3,
                "chrome.exe",
                "Chrome_WidgetWin_1",
                "Spotify - Web Player",
            ),
        ];
        // Spotify's saved window can't take Chrome's, whatever the title.
        assert_eq!(assign(&saved, &open), [(0, 1), (1, 0)]);
    }

    #[test]
    fn same_window_wins_over_title() {
        let mut s = saved("Code.exe", "C", "A");
        s.hint = Some(WindowHint { handle: 7, pid: 7 });
        let open = [live(5, "Code.exe", "C", "A"), live(7, "Code.exe", "C", "B")];
        assert_eq!(assign(&[s.clone()], &open), [(0, 1)]);
        // A reused handle in another process is not the same window.
        let open = [
            live(5, "Code.exe", "C", "A"),
            LiveWindow {
                pid: 99,
                ..live(7, "Code.exe", "C", "B")
            },
        ];
        assert_eq!(assign(&[s], &open), [(0, 0)]);
    }

    #[test]
    fn title_rules_are_required() {
        let mut inbox = saved("OUTLOOK.EXE", "rctrl_renwnd32", "Inbox - Outlook");
        inbox.title_match = TitleMatch::Contains("inbox".into());
        let mut calendar = saved("OUTLOOK.EXE", "rctrl_renwnd32", "Calendar - Outlook");
        calendar.title_match = TitleMatch::Regex("^Calendar".into());
        let open = [
            live(1, "OUTLOOK.EXE", "rctrl_renwnd32", "Calendar - Outlook"),
            live(2, "OUTLOOK.EXE", "rctrl_renwnd32", "Re: lunch - Message"),
        ];
        assert_eq!(assign(&[inbox, calendar], &open), [(1, 0)]);
    }

    #[test]
    fn class_beats_title() {
        let s = saved("explorer.exe", "CabinetWClass", "Downloads");
        let open = [
            live(1, "explorer.exe", "Shell_TrayWnd", "Downloads"),
            live(2, "explorer.exe", "CabinetWClass", "Documents"),
        ];
        assert_eq!(assign(&[s], &open), [(0, 1)]);
    }

    #[test]
    fn similarity() {
        assert_eq!(title_similarity("a b", "a b"), 40);
        assert_eq!(title_similarity("", "x"), 0);
        assert!(title_similarity("x - Visual Studio Code", "y - Visual Studio Code") > 0);
    }
}
