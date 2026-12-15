//! Reading text in pictures with Windows' own OCR (`Windows.Media.Ocr`), which
//! runs on the PC and uses the languages installed for the user.
//!
//! Every call blocks while Windows works, so call it from a worker thread,
//! never the UI thread.

use windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat, BitmapTransform,
    ColorManagementMode, ExifOrientationMode, SoftwareBitmap,
};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OcrError {
    /// This Windows has no OCR, or no OCR language for the user's languages.
    #[error("text recognition isn't available: {0}")]
    Unavailable(String),
    /// This picture couldn't be read.
    #[error("couldn't read the picture: {0}")]
    Failed(String),
}

fn unavailable(e: windows::core::Error) -> OcrError {
    OcrError::Unavailable(e.message())
}

fn failed(e: windows::core::Error) -> OcrError {
    OcrError::Failed(e.message())
}

/// Recognises the text in a PNG, one line of text per line.
pub fn recognize_png(png: &[u8]) -> Result<String, OcrError> {
    // SAFETY: joining this thread to the multithreaded apartment, which the
    // blocking `join` calls below need. Repeating it on the same thread is
    // harmless (S_FALSE); a thread already in a single-threaded apartment
    // fails here, and the WinRT calls below then report their own errors.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };

    let engine = OcrEngine::TryCreateFromUserProfileLanguages().map_err(unavailable)?;
    let bitmap = decode(png).map_err(failed)?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .and_then(|op| op.join())
        .map_err(failed)?;
    let mut lines = Vec::new();
    for line in result.Lines().map_err(failed)? {
        let text = line.Text().map_err(failed)?.to_string_lossy();
        if !text.trim().is_empty() {
            lines.push(text);
        }
    }
    Ok(lines.join("\n"))
}

/// Decodes a PNG into a bitmap OCR accepts, scaled down if it's larger than
/// OCR's limit.
fn decode(png: &[u8]) -> windows::core::Result<SoftwareBitmap> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(png)?;
    writer.StoreAsync()?.join()?;
    writer.FlushAsync()?.join()?;
    writer.DetachStream()?;
    stream.Seek(0)?;

    let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
    let (width, height) = (decoder.PixelWidth()?, decoder.PixelHeight()?);
    let max = OcrEngine::MaxImageDimension()?;
    if width <= max && height <= max {
        return decoder
            .GetSoftwareBitmapConvertedAsync(
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Premultiplied,
            )?
            .join();
    }
    let scale = f64::from(max) / f64::from(width.max(height));
    let transform = BitmapTransform::new()?;
    transform.SetScaledWidth(((f64::from(width) * scale) as u32).max(1))?;
    transform.SetScaledHeight(((f64::from(height) * scale) as u32).max(1))?;
    transform.SetInterpolationMode(BitmapInterpolationMode::Fant)?;
    decoder
        .GetSoftwareBitmapTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &transform,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )?
        .join()
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_rubbish_without_crashing() {
        // Wine has no Windows.Media.Ocr, so all this can check here is that
        // a failure is reported rather than a crash. On Windows the picture
        // itself is rejected.
        assert!(super::recognize_png(b"not a png").is_err());
    }
}
