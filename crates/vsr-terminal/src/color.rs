use serde::{Deserialize, Serialize};

/// Terminal cell color representation (default, 256-color indexed, or 24-bit RGB).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TerminalColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl From<vt100::Color> for TerminalColor {
    fn from(color: vt100::Color) -> Self {
        match color {
            vt100::Color::Default => Self::Default,
            vt100::Color::Idx(idx) => Self::Indexed(idx),
            vt100::Color::Rgb(r, g, b) => Self::Rgb(r, g, b),
        }
    }
}

impl TerminalColor {
    /// Converts this color to an RGB triple using the provided default foreground/background
    /// fallback for [`TerminalColor::Default`] and standard xterm-256 colors for indexed values.
    #[must_use]
    pub fn to_rgb(self, default_rgb: [u8; 3]) -> [u8; 3] {
        match self {
            Self::Default => default_rgb,
            Self::Rgb(r, g, b) => [r, g, b],
            Self::Indexed(idx) => xterm_256_to_rgb(idx),
        }
    }

    /// Returns `true` if this is the terminal default color.
    #[must_use]
    pub const fn is_default(self) -> bool {
        matches!(self, Self::Default)
    }
}

/// Converts an xterm-256 palette index (0..=255) to an approximate sRGB `[r, g, b]` triple.
#[must_use]
pub const fn xterm_256_to_rgb(idx: u8) -> [u8; 3] {
    match idx {
        // Standard 16 ANSI colors (VS Code Dark+ inspired)
        0 => [0x00, 0x00, 0x00],
        1 => [0xCD, 0x31, 0x31],
        2 => [0x0D, 0xBC, 0x79],
        3 => [0xE5, 0xE5, 0x10],
        4 => [0x24, 0x72, 0xC8],
        5 => [0xBC, 0x3F, 0xBC],
        6 => [0x11, 0xA8, 0xCD],
        7 => [0xE5, 0xE5, 0xE5],
        8 => [0x66, 0x66, 0x66],
        9 => [0xF1, 0x4C, 0x4C],
        10 => [0x23, 0xD1, 0x8B],
        11 => [0xF5, 0xF5, 0x43],
        12 => [0x3B, 0x8E, 0xEA],
        13 => [0xD6, 0x70, 0xD6],
        14 => [0x29, 0xB8, 0xDB],
        15 => [0xFF, 0xFF, 0xFF],
        // 6x6x6 color cube (16..=231)
        16..=231 => {
            let n = idx - 16;
            let r = cube_component(n / 36);
            let g = cube_component((n / 6) % 6);
            let b = cube_component(n % 6);
            [r, g, b]
        }
        // Grayscale ramp (232..=255)
        232..=255 => {
            let v = 8 + (idx - 232) * 10;
            [v, v, v]
        }
    }
}

const fn cube_component(step: u8) -> u8 {
    match step {
        0 => 0,
        1 => 95,
        2 => 135,
        3 => 175,
        4 => 215,
        _ => 255,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_vt100_colors() {
        assert_eq!(TerminalColor::from(vt100::Color::Default), TerminalColor::Default);
        assert_eq!(TerminalColor::from(vt100::Color::Idx(196)), TerminalColor::Indexed(196));
        assert_eq!(
            TerminalColor::from(vt100::Color::Rgb(10, 20, 30)),
            TerminalColor::Rgb(10, 20, 30)
        );
    }

    #[test]
    fn resolves_xterm_palette() {
        let fallback = [0xCC, 0xCC, 0xCC];
        assert_eq!(TerminalColor::Default.to_rgb(fallback), fallback);
        assert_eq!(TerminalColor::Indexed(1).to_rgb(fallback), [0xCD, 0x31, 0x31]);
        // 16 + 36*5 + 6*0 + 0 = 196 -> pure red in cube
        assert_eq!(TerminalColor::Indexed(196).to_rgb(fallback), [255, 0, 0]);
        assert_eq!(TerminalColor::Indexed(232).to_rgb(fallback), [8, 8, 8]);
        assert_eq!(TerminalColor::Indexed(255).to_rgb(fallback), [238, 238, 238]);
    }
}
