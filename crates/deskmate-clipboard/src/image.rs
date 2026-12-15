//! PNG encoding and decoding, and thumbnails for the popup.

use crate::formats::Rgba;

/// Thumbnails fit in this box (pixels), big enough to stay sharp at 200% scaling.
pub const THUMB_MAX_WIDTH: u32 = 192;
pub const THUMB_MAX_HEIGHT: u32 = 96;

pub fn encode_png(image: &Rgba) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&image.pixels)?;
    }
    Ok(out)
}

/// Decodes a PNG to RGBA, refusing images over `max_pixels`.
pub fn decode_png(bytes: &[u8], max_pixels: u64) -> anyhow::Result<Rgba> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info()?;
    let info = reader.info();
    let (width, height) = (info.width, info.height);
    anyhow::ensure!(
        u64::from(width) * u64::from(height) <= max_pixels,
        "image too large ({width}×{height})"
    );
    let mut buf = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or_else(|| anyhow::anyhow!("image too large"))?
    ];
    let frame = reader.next_frame(&mut buf)?;
    buf.truncate(frame.buffer_size());
    let pixels = match frame.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
        png::ColorType::Indexed => anyhow::bail!("unexpected indexed PNG after expansion"),
    };
    Ok(Rgba {
        width,
        height,
        pixels,
    })
}

/// Just the dimensions of a PNG, without decoding the pixels.
pub fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .ok()?;
    let info = reader.info();
    Some((info.width, info.height))
}

/// A smaller copy that fits in `max_w` × `max_h`, averaging each source area
/// (box filter), so text in screenshots stays readable.
pub fn thumbnail(image: &Rgba, max_w: u32, max_h: u32) -> Rgba {
    let scale = (f64::from(max_w) / f64::from(image.width))
        .min(f64::from(max_h) / f64::from(image.height))
        .min(1.0);
    let w = ((f64::from(image.width) * scale).round() as u32).max(1);
    let h = ((f64::from(image.height) * scale).round() as u32).max(1);
    if (w, h) == (image.width, image.height) {
        return image.clone();
    }
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    let src_w = image.width as usize;
    for ty in 0..h {
        let y0 = (u64::from(ty) * u64::from(image.height) / u64::from(h)) as usize;
        let y1 = ((u64::from(ty + 1) * u64::from(image.height)).div_ceil(u64::from(h)) as usize)
            .max(y0 + 1);
        for tx in 0..w {
            let x0 = (u64::from(tx) * u64::from(image.width) / u64::from(w)) as usize;
            let x1 = ((u64::from(tx + 1) * u64::from(image.width)).div_ceil(u64::from(w)) as usize)
                .max(x0 + 1);
            let mut sum = [0u64; 4];
            for y in y0..y1 {
                let row = &image.pixels[(y * src_w + x0) * 4..(y * src_w + x1) * 4];
                for p in row.as_chunks::<4>().0.iter() {
                    // Weight colour by alpha so transparent pixels don't darken edges.
                    let a = u64::from(p[3]);
                    sum[0] += u64::from(p[0]) * a;
                    sum[1] += u64::from(p[1]) * a;
                    sum[2] += u64::from(p[2]) * a;
                    sum[3] += a;
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u64;
            let avg = |c: u64| c.checked_div(sum[3]).unwrap_or(0) as u8;
            pixels.extend_from_slice(&[avg(sum[0]), avg(sum[1]), avg(sum[2]), (sum[3] / n) as u8]);
        }
    }
    Rgba {
        width: w,
        height: h,
        pixels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker(w: u32, h: u32) -> Rgba {
        let pixels = (0..w * h)
            .flat_map(|i| {
                if (i % w + i / w).is_multiple_of(2) {
                    [255, 255, 255, 255]
                } else {
                    [0, 0, 0, 255]
                }
            })
            .collect();
        Rgba {
            width: w,
            height: h,
            pixels,
        }
    }

    #[test]
    fn png_round_trip() {
        let img = checker(7, 5);
        let png = encode_png(&img).unwrap();
        assert_eq!(png_size(&png), Some((7, 5)));
        assert_eq!(decode_png(&png, 1_000).unwrap(), img);
        assert!(decode_png(&png, 10).is_err(), "pixel limit");
        assert!(decode_png(b"not a png", 1_000).is_err());
    }

    #[test]
    fn thumbnail_keeps_aspect_and_averages() {
        let img = checker(800, 200);
        let t = thumbnail(&img, THUMB_MAX_WIDTH, THUMB_MAX_HEIGHT);
        assert_eq!((t.width, t.height), (192, 48));
        // A fine checkerboard averages to mid-grey.
        let p = &t.pixels[0..4];
        assert!((100..=155).contains(&p[0]), "{p:?}");
        assert_eq!(p[3], 255);
        // Small images are left alone.
        let small = checker(10, 10);
        assert_eq!(thumbnail(&small, 192, 96), small);
    }
}
