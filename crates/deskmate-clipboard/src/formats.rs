//! Converting the Windows clipboard's binary formats, in plain Rust so it can be
//! tested anywhere:
//!
//! - `CF_DIB` / `CF_DIBV5` bitmaps ([`dib_to_rgba`], [`rgba_to_dib`])
//! - `CF_HDROP` file lists ([`parse_hdrop`], [`build_hdrop`])
//! - the `HTML Format` (CF_HTML) wrapper ([`html_fragment`], [`html_to_text`])

use std::path::PathBuf;

/// A decoded image: `width * height` pixels, 4 bytes each (RGBA, not premultiplied).
#[derive(Clone, PartialEq, Eq)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl std::fmt::Debug for Rgba {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Rgba({}x{})", self.width, self.height)
    }
}

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
/// Refuse bitmaps above this many pixels (about a 16K × 16K screenshot).
const MAX_PIXELS: u64 = 268_435_456;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn i32_at(b: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Decodes a packed DIB (a `BITMAPINFOHEADER`, `BITMAPV4HEADER` or
/// `BITMAPV5HEADER` followed by the pixels). Supports 24- and 32-bit pixels,
/// which is what screenshots and browsers put on the clipboard. Returns `None`
/// for anything else.
pub fn dib_to_rgba(dib: &[u8]) -> Option<Rgba> {
    let header_size = u32_at(dib, 0)? as usize;
    if header_size < 40 {
        return None;
    }
    let width = i32_at(dib, 4)?;
    let raw_height = i32_at(dib, 8)?;
    let bit_count = u16_at(dib, 14)?;
    let compression = u32_at(dib, 16)?;
    let colors_used = u32_at(dib, 32)? as usize;
    if width <= 0 || raw_height == 0 {
        return None;
    }
    let width = width as u32;
    let top_down = raw_height < 0;
    let height = raw_height.unsigned_abs();
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return None;
    }

    // Channel masks: in the header for V4/V5, after it for a plain header with BI_BITFIELDS.
    let (masks, mut offset) = match (compression, bit_count) {
        (BI_RGB, 32) => (
            [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000],
            header_size,
        ),
        (BI_RGB, 24) => ([0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0], header_size),
        (BI_BITFIELDS, 32) => {
            let alpha = if header_size >= 56 {
                u32_at(dib, 52)?
            } else {
                0
            };
            let masks = [u32_at(dib, 40)?, u32_at(dib, 44)?, u32_at(dib, 48)?, alpha];
            (masks, if header_size == 40 { 52 } else { header_size })
        }
        _ => return None,
    };
    // A colour table can still be present (`biClrUsed`) even for 24/32-bit images.
    offset += colors_used * 4;

    let bytes_per_pixel = usize::from(bit_count / 8);
    let stride = (width as usize * bytes_per_pixel).div_ceil(4) * 4;
    let data = dib.get(offset..offset + stride * height as usize)?;

    let channel = |px: u32, mask: u32| -> u8 {
        if mask == 0 {
            return 0;
        }
        let shift = mask.trailing_zeros();
        let max = mask >> shift;
        (((px & mask) >> shift) * 255 / max) as u8
    };

    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    let mut any_alpha = false;
    for row in 0..height as usize {
        let src_row = if top_down {
            row
        } else {
            height as usize - 1 - row
        };
        let line = &data[src_row * stride..src_row * stride + width as usize * bytes_per_pixel];
        for px in line.chunks_exact(bytes_per_pixel) {
            let value = match bytes_per_pixel {
                4 => u32::from_le_bytes([px[0], px[1], px[2], px[3]]),
                _ => u32::from_le_bytes([px[0], px[1], px[2], 0]),
            };
            let a = channel(value, masks[3]);
            any_alpha |= a != 0;
            pixels.extend_from_slice(&[
                channel(value, masks[0]),
                channel(value, masks[1]),
                channel(value, masks[2]),
                a,
            ]);
        }
    }
    // Most 32-bit clipboard bitmaps leave alpha at zero, meaning "opaque".
    if !any_alpha {
        pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|p| p[3] = 255);
    }
    Some(Rgba {
        width,
        height,
        pixels,
    })
}

/// Encodes an image as a 32-bit bottom-up `CF_DIB` (`BITMAPINFOHEADER`), the
/// form every Windows app can paste.
pub fn rgba_to_dib(image: &Rgba) -> Vec<u8> {
    let (w, h) = (image.width as usize, image.height as usize);
    let mut out = Vec::with_capacity(40 + w * h * 4);
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(image.width as i32).to_le_bytes());
    out.extend_from_slice(&(image.height as i32).to_le_bytes()); // positive: bottom-up
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&BI_RGB.to_le_bytes());
    out.extend_from_slice(&((w * h * 4) as u32).to_le_bytes());
    out.extend_from_slice(&[0; 16]); // resolution and colour counts
    for row in (0..h).rev() {
        for px in image.pixels[row * w * 4..(row + 1) * w * 4]
            .as_chunks::<4>()
            .0
            .iter()
        {
            out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
    }
    out
}

/// Reads the file paths from a `CF_HDROP` (`DROPFILES` header + NUL-separated list).
pub fn parse_hdrop(data: &[u8]) -> Option<Vec<PathBuf>> {
    let offset = u32_at(data, 0)? as usize;
    let wide = u32_at(data, 16)? != 0;
    let list = data.get(offset..)?;
    let names: Vec<String> = if wide {
        let units: Vec<u16> = list
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        units
            .split(|u| *u == 0)
            .take_while(|s| !s.is_empty())
            .map(String::from_utf16_lossy)
            .collect()
    } else {
        list.split(|b| *b == 0)
            .take_while(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect()
    };
    (!names.is_empty()).then(|| names.into_iter().map(PathBuf::from).collect())
}

/// Builds a wide-character `CF_HDROP` for `paths`.
pub fn build_hdrop(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&20u32.to_le_bytes()); // pFiles: list starts after the header
    out.extend_from_slice(&[0; 12]); // pt, fNC
    out.extend_from_slice(&1u32.to_le_bytes()); // fWide
    for path in paths {
        for unit in path.to_string_lossy().encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out.extend_from_slice(&[0, 0]);
    }
    out.extend_from_slice(&[0, 0]);
    out
}

/// The HTML between `StartFragment` and `EndFragment` of a CF_HTML block (or the
/// whole HTML part if the markers are missing).
pub fn html_fragment(cf_html: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(cf_html);
    let header_value = |name: &str| -> Option<usize> {
        let at = text.find(name)? + name.len();
        let rest = &text[at..];
        let end = rest.find(['\r', '\n']).unwrap_or(rest.len());
        rest[..end].trim().parse().ok()
    };
    let bytes = cf_html;
    let slice = |a: usize, b: usize| {
        (a < b && b <= bytes.len()).then(|| String::from_utf8_lossy(&bytes[a..b]).into_owned())
    };
    if let (Some(a), Some(b)) = (header_value("StartFragment:"), header_value("EndFragment:"))
        && let Some(s) = slice(a, b)
    {
        return Some(s);
    }
    if let (Some(a), Some(b)) = (header_value("StartHTML:"), header_value("EndHTML:"))
        && let Some(s) = slice(a, b)
    {
        return Some(s);
    }
    let at = text.find('<')?;
    Some(text[at..].to_string())
}

/// A rough plain-text version of an HTML fragment, for previews and search when
/// an app copies HTML without plain text.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut chars = html.chars().peekable();
    let mut skip_until: Option<&str> = None;
    while let Some(c) = chars.next() {
        if c != '<' {
            if skip_until.is_none() {
                out.push(c);
            }
            continue;
        }
        let mut tag = String::new();
        for t in chars.by_ref() {
            if t == '>' {
                break;
            }
            tag.push(t);
        }
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        if let Some(end) = skip_until {
            if tag.starts_with('/') && name == end {
                skip_until = None;
            }
            continue;
        }
        match name.as_str() {
            "script" => skip_until = Some("script"),
            "style" => skip_until = Some("style"),
            "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                out.push('\n')
            }
            "td" | "th" => out.push('\t'),
            _ => {}
        }
    }
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    decoded
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Rgba {
        Rgba {
            width: 3,
            height: 2,
            pixels: vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, //
                10, 20, 30, 128, 40, 50, 60, 255, 70, 80, 90, 0,
            ],
        }
    }

    #[test]
    fn dib_round_trip_keeps_pixels_and_alpha() {
        let image = sample();
        let dib = rgba_to_dib(&image);
        assert_eq!(dib_to_rgba(&dib), Some(image));
    }

    #[test]
    fn dib_without_alpha_is_opaque() {
        let mut image = sample();
        image
            .pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|p| p[3] = 0);
        let back = dib_to_rgba(&rgba_to_dib(&image)).unwrap();
        assert!(back.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    }

    #[test]
    fn reads_24_bit_bottom_up_with_padding() {
        // 1×2 image, 24-bit: each row is 3 bytes + 1 padding byte.
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&1i32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&24u16.to_le_bytes());
        dib.extend_from_slice(&[0; 24]);
        dib.extend_from_slice(&[1, 2, 3, 0]); // bottom row, BGR
        dib.extend_from_slice(&[4, 5, 6, 0]); // top row
        let img = dib_to_rgba(&dib).unwrap();
        assert_eq!(img.pixels, vec![6, 5, 4, 255, 3, 2, 1, 255]);
    }

    #[test]
    fn reads_v5_header_with_bitfields() {
        let mut dib = vec![0u8; 124];
        dib[0..4].copy_from_slice(&124u32.to_le_bytes());
        dib[4..8].copy_from_slice(&1i32.to_le_bytes());
        dib[8..12].copy_from_slice(&(-1i32).to_le_bytes()); // top-down
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        dib[16..20].copy_from_slice(&BI_BITFIELDS.to_le_bytes());
        dib[40..44].copy_from_slice(&0x00FF_0000u32.to_le_bytes());
        dib[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes());
        dib[48..52].copy_from_slice(&0x0000_00FFu32.to_le_bytes());
        dib[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes());
        dib.extend_from_slice(&[30, 20, 10, 200]);
        let img = dib_to_rgba(&dib).unwrap();
        assert_eq!(img.pixels, vec![10, 20, 30, 200]);
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(dib_to_rgba(&[]), None);
        assert_eq!(dib_to_rgba(&[40, 0, 0, 0, 1, 0]), None);
        let mut dib = rgba_to_dib(&sample());
        dib.truncate(50);
        assert_eq!(dib_to_rgba(&dib), None, "truncated pixel data");
    }

    #[test]
    fn hdrop_round_trip() {
        let paths = vec![
            PathBuf::from(r"C:\Users\me\Documents\report.docx"),
            PathBuf::from(r"D:\Photos\café.jpg"),
        ];
        assert_eq!(parse_hdrop(&build_hdrop(&paths)), Some(paths));
        assert_eq!(parse_hdrop(&build_hdrop(&[])), None);
    }

    #[test]
    fn cf_html_fragment_and_text() {
        let fragment = "<b>Hello</b> &amp; <i>welcome</i><br>to <a href=x>Deskmate</a>";
        let header_len = 105;
        let html = format!(
            "Version:0.9\r\nStartHTML:{:010}\r\nEndHTML:{:010}\r\nStartFragment:{:010}\r\nEndFragment:{:010}\r\n",
            header_len,
            header_len + fragment.len(),
            header_len,
            header_len + fragment.len()
        );
        assert_eq!(html.len(), header_len);
        let cf = format!("{html}{fragment}");
        assert_eq!(html_fragment(cf.as_bytes()).as_deref(), Some(fragment));
        assert_eq!(html_to_text(fragment), "Hello & welcome\nto Deskmate");
        assert_eq!(
            html_to_text("<style>p{}</style><p>One</p><script>x()</script><p>Two</p>"),
            "One\nTwo"
        );
    }
}
