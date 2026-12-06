// SPDX-License-Identifier: GPL-3.0-or-later
//! Cover palettes, backdrop rasters and frame interpolation.

use serde::{Deserialize, Serialize};

pub mod gradient;
pub mod motion;
mod palette;
pub use palette::{ArtworkPalette, PixelView};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NowPlayingBackground {
    #[default]
    System,
    Gradient,
    Glow,
    Atmosphere,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NowPlayingVisualization {
    #[default]
    #[serde(alias = "static")]
    Off,
    #[serde(alias = "audio-reactive")]
    Wave,
    Spectrum,
}

/// An opaque, bounded sRGB color. The settings file uses #rrggbb, without alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AccentColor([u8; 3]);

impl AccentColor {
    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self([red, green, blue])
    }

    pub const fn channels(self) -> [u8; 3] {
        self.0
    }
}

impl Default for AccentColor {
    fn default() -> Self {
        Self::new(0x35, 0x84, 0xe4)
    }
}

impl TryFrom<String> for AccentColor {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let bytes = value.as_bytes();
        if bytes.len() != 7 || bytes[0] != b'#' || !bytes[1..].iter().all(u8::is_ascii_hexdigit) {
            return Err("expected an opaque sRGB color in #rrggbb notation");
        }
        let component = |start| u8::from_str_radix(&value[start..start + 2], 16).unwrap();
        Ok(Self::new(component(1), component(3), component(5)))
    }
}

impl From<AccentColor> for String {
    fn from(value: AccentColor) -> Self {
        let [red, green, blue] = value.channels();
        format!("#{red:02x}{green:02x}{blue:02x}")
    }
}
