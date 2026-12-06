// SPDX-License-Identifier: GPL-3.0-or-later
//! A bounded static color field with dither applied at RGB8 quantization.

use super::{AccentColor, NowPlayingBackground};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tint {
    pub color: [f32; 3],
    pub opacity: f32,
}

impl Tint {
    fn new(color: AccentColor, opacity: f32, dark: bool) -> Self {
        // A single affine transform per theme preserves hue. The opacity of
        // each gradient keeps these colors away from the text contrast limit.
        let (base, strength) = if dark { (0.07, 0.63) } else { (0.67, 0.33) };
        let color = color
            .channels()
            .map(|channel| base + f32::from(channel) / 255.0 * strength);
        Self { color, opacity }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Paint {
    pub wash: Tint,
    pub cover: Tint,
    pub opposite: Tint,
    pub lower: Tint,
}

impl Paint {
    pub fn from_colors(mode: NowPlayingBackground, colors: [AccentColor; 3], dark: bool) -> Self {
        let tint = |color, opacity| Tint::new(color, opacity, dark);
        let [primary, secondary, tertiary] = colors;
        match mode {
            NowPlayingBackground::System => Self::default(),
            NowPlayingBackground::Gradient => Self {
                wash: tint(primary, 0.44),
                ..Self::default()
            },
            NowPlayingBackground::Glow => Self {
                cover: tint(primary, 0.46),
                ..Self::default()
            },
            NowPlayingBackground::Atmosphere => Self {
                wash: tint(primary, 0.23),
                cover: tint(primary, 0.35),
                opposite: tint(secondary, 0.32),
                lower: tint(tertiary, 0.19),
            },
        }
    }
}

const PIXEL_LIMIT: f32 = 3_145_728.0;
const DITHER_EDGE: usize = 64;

#[derive(Clone, Copy, PartialEq)]
pub struct Field {
    pub paint: Paint,
    pub width: i32,
    pub height: i32,
    pub scale: i32,
    pub cover: [f32; 2],
    pub base: [f32; 3],
    pub accent: [f32; 3],
}

pub struct Raster {
    pub width: i32,
    pub height: i32,
    pub rgba: Vec<u8>,
}

pub fn falloff(distance: f32) -> f32 {
    let tail = 1.0 - distance.clamp(0.0, 1.0);
    tail * tail * (3.0 - 2.0 * tail)
}

pub fn radii() -> [[f32; 2]; 3] {
    [[0.56, 0.66], [0.72, 0.72], [0.71, 0.60]]
}

pub fn centers(cover: [f32; 2]) -> [[f32; 2]; 3] {
    [cover, [0.89, 0.25], [0.60, 0.95]]
}

impl Field {
    fn dimensions(self) -> (i32, i32) {
        let width = self.width.max(1) as f32;
        let height = self.height.max(1) as f32;
        let scale = self.scale.max(1) as f32;
        let scale = scale.min((PIXEL_LIMIT / (width * height)).sqrt());
        let width = (width * scale).floor().clamp(1.0, PIXEL_LIMIT) as i32;
        let height = ((height * scale).floor().max(1.0) as i32).min(PIXEL_LIMIT as i32 / width);
        (width, height)
    }

    pub fn raster(self) -> Raster {
        let (width, height) = self.dimensions();
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        let tile = dither_tile();
        let x_step = 1.0 / width as f32;
        let y_step = 1.0 / height as f32;
        let centers = centers(self.cover);
        let radii = radii();
        let radials = [self.paint.cover, self.paint.opposite, self.paint.lower];
        let radials = radials
            .into_iter()
            .zip(centers)
            .zip(radii)
            .filter_map(|((tint, center), radius)| {
                (tint.opacity > 0.0).then_some((tint, center, radius))
            })
            .collect::<Vec<_>>();
        let columns = (0..width)
            .map(|column| {
                let x = (column as f32 + 0.5) * x_step;
                let mut squared = [0.0; 3];
                for (value, (_, center, radius)) in squared.iter_mut().zip(&radials) {
                    *value = ((x - center[0]) / radius[0]).powi(2);
                }
                (x, squared)
            })
            .collect::<Vec<_>>();
        let wash_vector = [0.36 * self.width as f32, 0.96 * self.height as f32];
        let wash_length = wash_vector[0].powi(2) + wash_vector[1].powi(2);
        let wash_x = wash_vector[0] * self.width as f32 / wash_length;
        let wash_y = wash_vector[1] * self.height as f32 / wash_length;
        for row in 0..height {
            let y = (row as f32 + 0.5) * y_step;
            let base = blend(self.base, self.accent, 0.14 * (1.0 - y / 0.72).max(0.0));
            let mut rows = [0.0; 3];
            for (value, (_, center, radius)) in rows.iter_mut().zip(&radials) {
                *value = ((y - center[1]) / radius[1]).powi(2);
            }
            for (column, (x, squared)) in columns.iter().enumerate() {
                let mut color = base;
                let wash = self.paint.wash;
                if wash.opacity > 0.0 {
                    color = layer(color, wash, falloff((x - 0.27) * wash_x + y * wash_y));
                }
                for (index, (tint, _, _)) in radials.iter().enumerate() {
                    let radius = squared[index] + rows[index];
                    if radius < 1.0 {
                        color = layer(color, *tint, falloff(radius.sqrt()));
                    }
                }
                let threshold =
                    tile[(row as usize % DITHER_EDGE) * DITHER_EDGE + column % DITHER_EDGE];
                rgba.extend(color.map(|channel| quantize(channel, threshold)));
                rgba.push(255);
            }
        }
        Raster {
            width,
            height,
            rgba,
        }
    }
}

fn layer(base: [f32; 3], tint: Tint, falloff: f32) -> [f32; 3] {
    blend(base, tint.color, tint.opacity * falloff)
}

fn blend(base: [f32; 3], color: [f32; 3], opacity: f32) -> [f32; 3] {
    std::array::from_fn(|channel| base[channel] + (color[channel] - base[channel]) * opacity)
}

fn quantize(channel: f32, threshold: f32) -> u8 {
    (channel * 255.0 + threshold).floor() as u8
}

fn dither_tile() -> [f32; DITHER_EDGE * DITHER_EDGE] {
    let mut random = 0x7f4a_7c15_u32;
    std::array::from_fn(|_| {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        (random >> 8) as f32 / 16_777_216.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smooth_falloff_is_flat_at_center_and_edges() {
        assert_eq!(falloff(0.0), 1.0);
        assert_eq!(falloff(0.5), 0.5);
        assert_eq!(falloff(1.0), 0.0);
        assert!(falloff(0.99) < 0.001 && 1.0 - falloff(0.01) < 0.001);
    }

    #[test]
    fn dither_distributes_fractional_colors_without_shifting_their_mean() {
        let tile = dither_tile();
        let input = 100.25 / 255.0;
        let encoded = tile.map(|threshold| quantize(input, threshold));
        let mean = encoded.iter().map(|&code| f32::from(code)).sum::<f32>() / encoded.len() as f32;
        assert!((mean - 100.25).abs() < 0.025);
        assert!(encoded.contains(&100) && encoded.contains(&101));
    }

    #[test]
    fn raster_is_device_scaled_and_bounded() {
        let mut field = Field {
            paint: Paint::default(),
            width: 100,
            height: 50,
            scale: 2,
            cover: [0.5, 0.5],
            base: [0.1; 3],
            accent: [0.3; 3],
        };
        let raster = field.raster();
        assert_eq!(
            (raster.width, raster.height, raster.rgba.len()),
            (200, 100, 80_000)
        );
        field.width = 3_840;
        field.height = 2_160;
        let (width, height) = field.dimensions();
        assert!((width * height) as f32 <= PIXEL_LIMIT);
        for (requested_width, requested_height) in [(i32::MAX, 1), (1, i32::MAX)] {
            field.width = requested_width;
            field.height = requested_height;
            let (width, height) = field.dimensions();
            assert!(width > 0 && height > 0);
            assert!((width * height) as f32 <= PIXEL_LIMIT);
        }
    }
}
