// SPDX-License-Identifier: GPL-3.0-or-later
//! A small, deterministic RGB histogram of an already-decoded cover.

use super::CoverPixels;
use crate::settings::AccentColor;

const SAMPLE_EDGE: usize = 64;
const CHANNEL_BINS: usize = 16;
const COLOR_BINS: usize = CHANNEL_BINS * CHANNEL_BINS * CHANNEL_BINS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ArtworkPalette {
    colors: [AccentColor; 3],
    accent: Option<AccentColor>,
}

impl ArtworkPalette {
    pub(crate) fn colors(self) -> [AccentColor; 3] {
        self.colors
    }

    /// Neutral covers still have atmospheric colors, but keep the native
    /// accent when no representative chromatic color exists.
    pub(crate) fn accent(self) -> Option<AccentColor> {
        self.accent
    }

    pub(super) fn extract(image: &CoverPixels) -> Option<Self> {
        let width = usize::try_from(image.width).ok()?;
        let height = usize::try_from(image.height).ok()?;
        let channels = if image.alpha { 4 } else { 3 };
        let row_bytes = width.checked_mul(channels)?;
        let end = height
            .checked_sub(1)?
            .checked_mul(image.rowstride)?
            .checked_add(row_bytes)?;
        if width == 0 || image.rowstride < row_bytes || image.bytes.len() < end {
            return None;
        }

        let mut bins = [Bin::default(); COLOR_BINS];
        let (columns, rows) = (width.min(SAMPLE_EDGE), height.min(SAMPLE_EDGE));
        let mut total = 0;
        for y in 0..rows {
            let offset = sample_index(y, rows, height) * image.rowstride;
            for x in 0..columns {
                let start = offset + sample_index(x, columns, width) * channels;
                let pixel = &image.bytes[start..start + channels];
                let opacity = u32::from(pixel.get(3).copied().unwrap_or(u8::MAX));
                if opacity < 24 {
                    continue;
                }
                let color = [pixel[0], pixel[1], pixel[2]];
                let index = color.into_iter().fold(0, |index, channel| {
                    index * CHANNEL_BINS + usize::from(channel >> 4)
                });
                bins[index].add(color, opacity);
                total += opacity;
            }
        }
        let representative = |separated_from: &[AccentColor]| {
            bins.iter()
                .filter(|bin| bin.weight > 0)
                .map(|bin| (bin.color(), bin.weight))
                .filter(|(color, _)| {
                    separated_from
                        .iter()
                        .all(|other| distance(*color, *other) >= 45 * 45)
                })
                .max_by_key(|(_, weight)| *weight)
                .map(|(color, _)| color)
        };
        let dominant = representative(&[])?;
        let accent = bins
            .iter()
            .filter(|bin| bin.weight >= (total / 200).max(1))
            .map(|bin| (bin.color(), bin.weight))
            .filter(|(color, _)| chroma(*color) >= 24)
            .max_by_key(|(color, weight)| *weight * (64 + chroma(*color)))
            .map(|(color, _)| color);
        let first = accent.unwrap_or(dominant);
        let second = representative(&[first]).unwrap_or(first);
        let third = representative(&[first, second]).unwrap_or(second);
        Some(Self {
            colors: [first, second, third],
            accent,
        })
    }
}

fn sample_index(index: usize, samples: usize, extent: usize) -> usize {
    (((2 * index + 1) as u64 * extent as u64) / (2 * samples) as u64) as usize
}

fn chroma(color: AccentColor) -> u32 {
    let [red, green, blue] = color.channels();
    u32::from(red.max(green).max(blue) - red.min(green).min(blue))
}

fn distance(first: AccentColor, second: AccentColor) -> i32 {
    first
        .channels()
        .into_iter()
        .zip(second.channels())
        .map(|(lhs, rhs)| (i32::from(lhs) - i32::from(rhs)).pow(2))
        .sum()
}

#[derive(Clone, Copy, Default)]
struct Bin {
    weight: u32,
    sum: [u32; 3],
}

impl Bin {
    fn add(&mut self, color: [u8; 3], opacity: u32) {
        self.weight += opacity;
        for (sum, value) in self.sum.iter_mut().zip(color) {
            *sum += u32::from(value) * opacity;
        }
    }

    fn color(&self) -> AccentColor {
        let [red, green, blue] = self.sum.map(|sum| (sum / self.weight) as u8);
        AccentColor::new(red, green, blue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(width: i32, pixels: Vec<u8>) -> CoverPixels {
        CoverPixels {
            width,
            height: 1,
            rowstride: width as usize * 4,
            alpha: true,
            bytes: pixels,
            palette_cacheable: false,
        }
    }

    #[test]
    fn extraction_is_deterministic_and_keeps_representative_colors() {
        let red = AccentColor::new(212, 36, 36);
        let green = AccentColor::new(48, 184, 76);
        let blue = AccentColor::new(44, 76, 204);
        let image = rgba(
            7,
            [red, green, red, blue, red, green, red]
                .into_iter()
                .flat_map(|color| color.channels().into_iter().chain([255]))
                .collect(),
        );
        let first = ArtworkPalette::extract(&image).unwrap();
        assert_eq!(first, ArtworkPalette::extract(&image).unwrap());
        assert_eq!(first.colors(), [red, green, blue]);
        assert_eq!(first.accent(), Some(red));
    }

    #[test]
    fn neutral_covers_remain_available_for_background_without_an_accent() {
        let image = rgba(
            3,
            vec![250, 250, 250, 255, 12, 12, 12, 255, 90, 90, 90, 255],
        );
        let palette = ArtworkPalette::extract(&image).unwrap();
        assert_eq!(palette.accent(), None);
        assert!(palette.colors().iter().all(|color| chroma(*color) == 0));
    }

    #[test]
    fn transparent_pixels_and_row_padding_do_not_affect_the_palette() {
        let image = CoverPixels {
            rowstride: 16,
            ..rgba(3, vec![241, 20, 20, 0, 210, 20, 20, 3, 30, 81, 195, 255])
        };
        let blue = AccentColor::new(30, 81, 195);
        let palette = ArtworkPalette::extract(&image).unwrap();
        assert_eq!(palette.colors(), [blue; 3]);
        assert_eq!(palette.accent(), Some(blue));
    }

    #[test]
    fn missing_transparent_or_incomplete_pixels_are_ignored() {
        assert_eq!(ArtworkPalette::extract(&rgba(0, vec![])), None);
        assert_eq!(ArtworkPalette::extract(&rgba(1, vec![255, 0, 0, 0])), None);
        assert_eq!(ArtworkPalette::extract(&rgba(1, vec![0, 144, 24])), None);
    }
}
