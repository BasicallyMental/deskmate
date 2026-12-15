//! Reading text in copied pictures, so search finds a screenshot by the
//! words in it and Shift+Enter pastes those words.
//!
//! The app supplies the recogniser (Windows' own OCR, which runs on the PC);
//! the clipboard worker hands it one picture at a time on its own thread.

use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OcrError {
    /// No OCR on this PC (or none for the user's languages): stop trying.
    #[error("text recognition isn't available: {0}")]
    Unavailable(String),
    /// This picture couldn't be read; it's not tried again.
    #[error("{0}")]
    Failed(String),
}

pub trait Ocr: Send + Sync {
    /// The text in a PNG, one line per line of text (empty if none).
    fn recognize(&self, png: &[u8]) -> Result<String, OcrError>;
}

pub type SharedOcr = Arc<dyn Ocr>;

/// The text read from a picture item, from its stored text (whose first line
/// is "Image 400 × 100").
pub fn picture_text(item_text: &str) -> Option<&str> {
    let (_, rest) = item_text.split_once('\n')?;
    let rest = rest.trim();
    (!rest.is_empty()).then_some(rest)
}

#[cfg(test)]
mod tests {
    #[test]
    fn picture_text() {
        assert_eq!(super::picture_text("Image 1 × 1"), None);
        assert_eq!(super::picture_text("Image 1 × 1\n"), None);
        assert_eq!(
            super::picture_text("Image 1 × 1\nHi\nthere"),
            Some("Hi\nthere")
        );
    }
}
