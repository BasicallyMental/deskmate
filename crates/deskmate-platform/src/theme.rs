//! The user's Windows accent colour, so Deskmate's controls match the rest of
//! Windows. Changes arrive as [`PlatformEvent::ThemeChanged`](crate::platform_thread::PlatformEvent).

use windows_registry::CURRENT_USER;

/// An sRGB colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// Text/knob colour that stays readable on this colour (black or white).
    pub fn readable_foreground(self) -> Rgb {
        // Relative luminance (sRGB approximation is enough to pick black or white).
        let l =
            0.2126 * f64::from(self.0) + 0.7152 * f64::from(self.1) + 0.0722 * f64::from(self.2);
        if l > 150.0 {
            Rgb(0, 0, 0)
        } else {
            Rgb(255, 255, 255)
        }
    }
}

/// The accent shades Windows itself uses for controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accent {
    /// For light mode (Windows uses the "Dark 1" shade).
    pub light_mode: Rgb,
    /// For dark mode (Windows uses the "Light 2" shade).
    pub dark_mode: Rgb,
}

impl Default for Accent {
    /// Windows' default blue.
    fn default() -> Self {
        Self {
            light_mode: Rgb(0x00, 0x5F, 0xB8),
            dark_mode: Rgb(0x60, 0xCD, 0xFF),
        }
    }
}

/// Reads the current accent palette, falling back to Windows' default blue.
pub fn accent() -> Accent {
    CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent")
        .and_then(|k| k.get_bytes("AccentPalette"))
        .ok()
        .and_then(|bytes| parse_accent_palette(&bytes))
        .unwrap_or_default()
}

/// `AccentPalette` is 8 RGBA entries: Light 3, Light 2, Light 1, Base, Dark 1,
/// Dark 2, Dark 3, and one unused.
fn parse_accent_palette(bytes: &[u8]) -> Option<Accent> {
    if bytes.len() < 32 {
        return None;
    }
    let entry = |i: usize| Rgb(bytes[i * 4], bytes[i * 4 + 1], bytes[i * 4 + 2]);
    Some(Accent {
        light_mode: entry(4),
        dark_mode: entry(1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_palette() {
        let mut bytes = vec![0u8; 32];
        bytes[4..8].copy_from_slice(&[0x99, 0xEB, 0xFF, 0]); // Light 2
        bytes[16..20].copy_from_slice(&[0x00, 0x5A, 0x9E, 0]); // Dark 1
        let a = parse_accent_palette(&bytes).unwrap();
        assert_eq!(a.dark_mode, Rgb(0x99, 0xEB, 0xFF));
        assert_eq!(a.light_mode, Rgb(0x00, 0x5A, 0x9E));
        assert_eq!(parse_accent_palette(&[0; 8]), None);
    }

    #[test]
    fn readable_foreground() {
        assert_eq!(Rgb(0x60, 0xCD, 0xFF).readable_foreground(), Rgb(0, 0, 0));
        assert_eq!(
            Rgb(0x00, 0x5F, 0xB8).readable_foreground(),
            Rgb(255, 255, 255)
        );
    }
}
