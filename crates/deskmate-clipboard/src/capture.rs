//! Deciding what to do with a new clipboard snapshot: record it, keep it in
//! memory only (a likely secret), ignore it, or treat it as "the clipboard was
//! cleared".

use std::path::PathBuf;

use crate::formats::{self, Rgba};
use crate::image::{self, THUMB_MAX_HEIGHT, THUMB_MAX_WIDTH};
use crate::secret;

/// Text larger than this isn't recorded (it would make the history slow and huge).
pub const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;
/// HTML or RTF larger than this is dropped; the plain text is still kept.
pub const MAX_RICH_BYTES: usize = 16 * 1024 * 1024;
/// Images above this many pixels are ignored.
pub const MAX_IMAGE_PIXELS: u64 = 100_000_000;

/// The app that put something on the clipboard.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceApp {
    /// Full path of the executable.
    pub path: Option<String>,
    /// AppUserModelID, for packaged (Store) apps.
    pub aumid: Option<String>,
    /// Friendly name from the executable's version info, e.g. "Microsoft Edge".
    pub name: Option<String>,
}

impl SourceApp {
    /// A name to show the user: the friendly name, or the exe name without `.exe`.
    pub fn display_name(&self) -> Option<String> {
        if let Some(name) = self.name.as_ref().filter(|n| !n.trim().is_empty()) {
            return Some(name.trim().to_string());
        }
        let path = self.path.as_ref()?;
        let file = path.rsplit(['\\', '/']).next()?;
        Some(
            file.strip_suffix(".exe")
                .or_else(|| file.strip_suffix(".EXE"))
                .unwrap_or(file)
                .to_string(),
        )
    }

    /// Whether this app matches an entry of the exclusion list: an exe name,
    /// a full path, or an AppUserModelID (all case-insensitive).
    pub fn matches(&self, entry: &str) -> bool {
        let entry = entry.trim();
        if entry.is_empty() {
            return false;
        }
        let eq = |s: &str| s.eq_ignore_ascii_case(entry);
        self.aumid.as_deref().is_some_and(eq)
            || self
                .path
                .as_deref()
                .is_some_and(|p| eq(p) || p.rsplit(['\\', '/']).next().is_some_and(eq))
    }
}

/// Markers apps put on the clipboard to say "don't record this".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrivacyFlags {
    /// `ExcludeClipboardContentFromMonitorProcessing` or `Clipboard Viewer Ignore`.
    pub excluded: bool,
    /// `CanIncludeInClipboardHistory` set to 0.
    pub history_disallowed: bool,
    /// Deskmate's own marker: this is Deskmate pasting an item back.
    pub from_deskmate: bool,
}

/// What was on the clipboard, read straight after it changed.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// `CF_UNICODETEXT`.
    pub text: Option<String>,
    /// `HTML Format` (CF_HTML), raw.
    pub html: Option<Vec<u8>>,
    /// `Rich Text Format`.
    pub rtf: Option<Vec<u8>>,
    /// `PNG`, offered by browsers and Office.
    pub png: Option<Vec<u8>>,
    /// `CF_DIBV5` or `CF_DIB`.
    pub dib: Option<Vec<u8>>,
    /// `CF_HDROP` (copied files).
    pub hdrop: Option<Vec<u8>>,
    /// No formats at all: the clipboard was emptied.
    pub empty: bool,
    pub privacy: PrivacyFlags,
    pub source: SourceApp,
}

/// Settings that affect recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    pub excluded_apps: Vec<String>,
    pub secret_rule: bool,
    pub max_image_bytes: u64,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            excluded_apps: Vec::new(),
            secret_rule: true,
            max_image_bytes: 20 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Plain text.
    Text,
    /// Text with HTML and/or RTF versions.
    Rich,
    Image,
    Files,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Rich => "rich",
            Self::Image => "image",
            Self::Files => "files",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "rich" => Self::Rich,
            "image" => Self::Image,
            "files" => Self::Files,
            _ => Self::Text,
        }
    }
}

/// Names of the extra formats stored with an item.
pub mod format {
    pub const HTML: &str = "html";
    pub const RTF: &str = "rtf";
    pub const PNG: &str = "png";
}

/// An item ready to be recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewItem {
    pub kind: Kind,
    /// Plain text, the image description, or one file path per line. This is
    /// what search looks at.
    pub text: String,
    /// Extra formats, by the names in [`format`].
    pub formats: Vec<(String, Vec<u8>)>,
    /// Thumbnail PNG for images.
    pub preview: Option<Vec<u8>>,
    pub source_path: Option<String>,
    pub source_name: Option<String>,
    /// Identifies identical content, so copying the same thing twice moves it
    /// to the top instead of adding a duplicate.
    pub hash: Vec<u8>,
    pub size_bytes: u64,
}

impl NewItem {
    pub fn format(&self, name: &str) -> Option<&[u8]> {
        self.formats
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, d)| d.as_slice())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IgnoreReason {
    OwnPaste,
    MarkedPrivate,
    ExcludedApp,
    TooLarge,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Ignore(IgnoreReason),
    /// The clipboard was emptied (or set to empty text) by `source`.
    Cleared(SourceApp),
    Store(NewItem),
    /// Looks like a password copied from a browser: memory only, for 30 seconds.
    Secret(NewItem),
}

pub fn decide(snapshot: Snapshot, rules: &Rules) -> Decision {
    let privacy = snapshot.privacy;
    if privacy.from_deskmate {
        return Decision::Ignore(IgnoreReason::OwnPaste);
    }
    if privacy.excluded || privacy.history_disallowed {
        return Decision::Ignore(IgnoreReason::MarkedPrivate);
    }
    if rules
        .excluded_apps
        .iter()
        .any(|e| snapshot.source.matches(e))
    {
        return Decision::Ignore(IgnoreReason::ExcludedApp);
    }
    let text = snapshot
        .text
        .as_deref()
        .map(|t| t.trim_end_matches('\0'))
        .filter(|t| !t.is_empty());
    let nothing_else = snapshot.html.is_none()
        && snapshot.rtf.is_none()
        && snapshot.png.is_none()
        && snapshot.dib.is_none()
        && snapshot.hdrop.is_none();
    if snapshot.empty || (text.is_none() && nothing_else) {
        return Decision::Cleared(snapshot.source);
    }

    let source = &snapshot.source;
    let built = if let Some(paths) = snapshot.hdrop.as_deref().and_then(formats::parse_hdrop) {
        Ok(files_item(&paths))
    } else if let Some(text) = text {
        text_item(text, &snapshot)
    } else if snapshot.png.is_some() || snapshot.dib.is_some() {
        image_item(&snapshot, rules)
    } else if let Some(text) = snapshot
        .html
        .as_deref()
        .and_then(formats::html_fragment)
        .map(|h| formats::html_to_text(&h))
        .filter(|t| !t.is_empty())
    {
        text_item(&text, &snapshot)
    } else {
        Err(IgnoreReason::Unsupported)
    };
    let mut item = match built {
        Ok(item) => item,
        Err(reason) => return Decision::Ignore(reason),
    };
    item.source_path = source.path.clone().or_else(|| source.aumid.clone());
    item.source_name = source.display_name();

    let from_browser = source.path.as_deref().is_some_and(secret::is_browser);
    if rules.secret_rule
        && from_browser
        && matches!(item.kind, Kind::Text | Kind::Rich)
        && secret::looks_like_secret(&item.text)
    {
        return Decision::Secret(item);
    }
    Decision::Store(item)
}

fn files_item(paths: &[PathBuf]) -> NewItem {
    let text = paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    finish(Kind::Files, text, Vec::new(), None)
}

fn text_item(text: &str, snapshot: &Snapshot) -> Result<NewItem, IgnoreReason> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(IgnoreReason::TooLarge);
    }
    let mut extra = Vec::new();
    for (name, data) in [(format::HTML, &snapshot.html), (format::RTF, &snapshot.rtf)] {
        if let Some(d) = data.as_ref().filter(|d| d.len() <= MAX_RICH_BYTES) {
            extra.push((name.to_string(), d.clone()));
        }
    }
    let kind = if extra.is_empty() {
        Kind::Text
    } else {
        Kind::Rich
    };
    Ok(finish(kind, text.to_string(), extra, None))
}

fn image_item(snapshot: &Snapshot, rules: &Rules) -> Result<NewItem, IgnoreReason> {
    // Prefer the app's own PNG: it keeps transparency and needs no re-encoding.
    let (png, rgba) = match &snapshot.png {
        Some(png) => {
            if png.len() as u64 > rules.max_image_bytes {
                return Err(IgnoreReason::TooLarge);
            }
            let rgba =
                image::decode_png(png, MAX_IMAGE_PIXELS).map_err(|_| IgnoreReason::Unsupported)?;
            (png.clone(), rgba)
        }
        None => {
            let dib = snapshot.dib.as_deref().ok_or(IgnoreReason::Unsupported)?;
            let rgba: Rgba = formats::dib_to_rgba(dib).ok_or(IgnoreReason::Unsupported)?;
            if u64::from(rgba.width) * u64::from(rgba.height) > MAX_IMAGE_PIXELS {
                return Err(IgnoreReason::TooLarge);
            }
            let png = image::encode_png(&rgba).map_err(|_| IgnoreReason::Unsupported)?;
            if png.len() as u64 > rules.max_image_bytes {
                return Err(IgnoreReason::TooLarge);
            }
            (png, rgba)
        }
    };
    let thumb = image::thumbnail(&rgba, THUMB_MAX_WIDTH, THUMB_MAX_HEIGHT);
    let preview = image::encode_png(&thumb).ok();
    let text = format!("Image {} × {}", rgba.width, rgba.height);
    Ok(finish(
        Kind::Image,
        text,
        vec![(format::PNG.to_string(), png)],
        preview,
    ))
}

fn finish(
    kind: Kind,
    text: String,
    formats: Vec<(String, Vec<u8>)>,
    preview: Option<Vec<u8>>,
) -> NewItem {
    // Text and rich text with the same words count as the same item; the
    // newest copy's formats replace the old ones.
    let hash = match kind {
        Kind::Image => fnv1a(&[b"image", formats[0].1.as_slice()]),
        Kind::Files => fnv1a(&[b"files", text.as_bytes()]),
        Kind::Text | Kind::Rich => fnv1a(&[b"text", text.as_bytes()]),
    };
    let size_bytes = (text.len()
        + formats.iter().map(|(_, d)| d.len()).sum::<usize>()
        + preview.as_ref().map_or(0, Vec::len)) as u64;
    NewItem {
        kind,
        text,
        formats,
        preview,
        source_path: None,
        source_name: None,
        hash: hash.to_le_bytes().to_vec(),
        size_bytes,
    }
}

/// 64-bit FNV-1a: stable across Rust versions (unlike `DefaultHasher`), so
/// hashes stored in the database stay comparable.
fn fnv1a(parts: &[&[u8]]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for byte in part.iter().chain(&[0xff]) {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(path: &str) -> SourceApp {
        SourceApp {
            path: Some(path.into()),
            ..Default::default()
        }
    }

    fn text(t: &str, source: SourceApp) -> Snapshot {
        Snapshot {
            text: Some(t.into()),
            source,
            ..Default::default()
        }
    }

    fn stored(d: Decision) -> NewItem {
        match d {
            Decision::Store(i) => i,
            other => panic!("expected Store, got {other:?}"),
        }
    }

    #[test]
    fn plain_and_rich_text() {
        let item = stored(decide(
            text("hello\0", from(r"C:\Windows\notepad.exe")),
            &Rules::default(),
        ));
        assert_eq!(item.kind, Kind::Text);
        assert_eq!(item.text, "hello");
        assert_eq!(item.source_name.as_deref(), Some("notepad"));

        let mut snap = text("hello", from("word.exe"));
        snap.html = Some(b"<b>hello</b>".to_vec());
        snap.rtf = Some(b"{\\rtf1 hello}".to_vec());
        let rich = stored(decide(snap, &Rules::default()));
        assert_eq!(rich.kind, Kind::Rich);
        assert_eq!(rich.format(format::HTML), Some(&b"<b>hello</b>"[..]));
        assert_eq!(rich.hash, item.hash, "same words, same item");
    }

    #[test]
    fn privacy_markers_and_exclusions() {
        let rules = Rules {
            excluded_apps: vec!["keepass.exe".into(), "Some.App_123!App".into()],
            ..Rules::default()
        };
        let mut snap = text("x", from("notepad.exe"));
        snap.privacy.excluded = true;
        assert_eq!(
            decide(snap, &rules),
            Decision::Ignore(IgnoreReason::MarkedPrivate)
        );
        let mut snap = text("x", from("notepad.exe"));
        snap.privacy.history_disallowed = true;
        assert_eq!(
            decide(snap, &rules),
            Decision::Ignore(IgnoreReason::MarkedPrivate)
        );
        let mut snap = text("x", from("notepad.exe"));
        snap.privacy.from_deskmate = true;
        assert_eq!(
            decide(snap, &rules),
            Decision::Ignore(IgnoreReason::OwnPaste)
        );
        assert_eq!(
            decide(text("x", from(r"C:\Apps\KeePass.EXE")), &rules),
            Decision::Ignore(IgnoreReason::ExcludedApp)
        );
        let packaged = SourceApp {
            aumid: Some("Some.App_123!App".into()),
            ..Default::default()
        };
        assert_eq!(
            decide(text("x", packaged), &rules),
            Decision::Ignore(IgnoreReason::ExcludedApp)
        );
    }

    #[test]
    fn secrets_from_browsers_only() {
        let chrome = from(r"C:\Program Files\Google\Chrome\Application\chrome.exe");
        assert!(matches!(
            decide(text("x9#Lq2!vRt8z", chrome.clone()), &Rules::default()),
            Decision::Secret(_)
        ));
        assert!(matches!(
            decide(text("x9#Lq2!vRt8z", from("notepad.exe")), &Rules::default()),
            Decision::Store(_)
        ));
        assert!(matches!(
            decide(text("hello there", chrome.clone()), &Rules::default()),
            Decision::Store(_)
        ));
        let off = Rules {
            secret_rule: false,
            ..Rules::default()
        };
        assert!(matches!(
            decide(text("x9#Lq2!vRt8z", chrome), &off),
            Decision::Store(_)
        ));
    }

    #[test]
    fn cleared_clipboard() {
        let chrome = from("chrome.exe");
        assert_eq!(
            decide(
                Snapshot {
                    empty: true,
                    source: chrome.clone(),
                    ..Default::default()
                },
                &Rules::default()
            ),
            Decision::Cleared(chrome.clone())
        );
        assert_eq!(
            decide(text("", chrome.clone()), &Rules::default()),
            Decision::Cleared(chrome)
        );
    }

    #[test]
    fn files_win_over_text() {
        let paths = vec![PathBuf::from(r"C:\a.txt"), PathBuf::from(r"C:\b.txt")];
        let snap = Snapshot {
            text: Some("ignored".into()),
            hdrop: Some(formats::build_hdrop(&paths)),
            ..Default::default()
        };
        let item = stored(decide(snap, &Rules::default()));
        assert_eq!(item.kind, Kind::Files);
        assert_eq!(item.text, "C:\\a.txt\nC:\\b.txt");
    }

    #[test]
    fn images_from_dib_or_png() {
        let rgba = Rgba {
            width: 400,
            height: 100,
            pixels: vec![200; 400 * 100 * 4],
        };
        let item = stored(decide(
            Snapshot {
                dib: Some(formats::rgba_to_dib(&rgba)),
                ..Default::default()
            },
            &Rules::default(),
        ));
        assert_eq!(item.kind, Kind::Image);
        assert_eq!(item.text, "Image 400 × 100");
        let png = item.format(format::PNG).unwrap();
        assert_eq!(image::png_size(png), Some((400, 100)));
        assert_eq!(
            image::png_size(item.preview.as_deref().unwrap()),
            Some((192, 48))
        );

        // The app's own PNG is kept as it is.
        let item2 = stored(decide(
            Snapshot {
                png: Some(png.to_vec()),
                dib: Some(vec![1, 2, 3]),
                ..Default::default()
            },
            &Rules::default(),
        ));
        assert_eq!(item2.format(format::PNG), Some(png));
        assert_eq!(item2.hash, item.hash);

        let tiny = Rules {
            max_image_bytes: 10,
            ..Rules::default()
        };
        assert_eq!(
            decide(
                Snapshot {
                    png: Some(png.to_vec()),
                    ..Default::default()
                },
                &tiny
            ),
            Decision::Ignore(IgnoreReason::TooLarge)
        );
    }

    #[test]
    fn html_without_text_and_unsupported() {
        let snap = Snapshot {
            html: Some(b"<p>Only <b>html</b></p>".to_vec()),
            ..Default::default()
        };
        let item = stored(decide(snap, &Rules::default()));
        assert_eq!(item.kind, Kind::Rich);
        assert_eq!(item.text, "Only html");
        let snap = Snapshot {
            dib: Some(vec![0; 10]),
            ..Default::default()
        };
        assert_eq!(
            decide(snap, &Rules::default()),
            Decision::Ignore(IgnoreReason::Unsupported)
        );
    }
}
