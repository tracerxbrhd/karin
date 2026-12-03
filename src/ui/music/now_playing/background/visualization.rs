// SPDX-License-Identifier: GPL-3.0-or-later
//! Paints a continuous waveform contour or the three measured spectrum bands.

use std::f32::consts::TAU;

use gtk::{gdk, graphene, gsk, prelude::*};

use crate::settings::NowPlayingVisualization;

use super::motion::{Motion, WAVE_SECTORS};

impl Motion {
    pub(super) fn snapshot(
        self,
        snapshot: &gtk::Snapshot,
        mode: NowPlayingVisualization,
        bounds: &graphene::Rect,
        artwork: &graphene::Rect,
        colors: [gdk::RGBA; 3],
    ) {
        snapshot.push_clip(bounds);
        match mode {
            NowPlayingVisualization::Off => {}
            NowPlayingVisualization::Wave => self.wave(snapshot, bounds, artwork, colors),
            NowPlayingVisualization::Spectrum => match spectrum_layout(bounds, artwork) {
                Some(SpectrumLayout::Sides { left, right }) => {
                    self.bars(snapshot, &left, colors, true);
                    self.bars(snapshot, &right, colors, false);
                }
                Some(SpectrumLayout::Meter(meter)) => self.meter(snapshot, &meter, colors),
                None => {}
            },
        }
        snapshot.pop();
    }

    fn wave(
        self,
        snapshot: &gtk::Snapshot,
        bounds: &graphene::Rect,
        artwork: &graphene::Rect,
        colors: [gdk::RGBA; 3],
    ) {
        let Some(fit) = WaveFit::new(bounds, artwork) else {
            return;
        };
        let appearance = WaveAppearance::new(self, fit.max_halo_width);
        let path = fit.path(self.wave, &appearance);
        for (width, opacity) in [(1.0, 0.035), (0.86, 0.073), (0.71, 0.115), (0.55, 0.168)] {
            let halo = gsk::Stroke::new(appearance.halo_width * width);
            snapshot.append_stroke(
                &path,
                &halo,
                &with_alpha(colors[1], appearance.glow * opacity),
            );
        }

        // The tint moves through the same illuminated edge as the shape.
        let (sin, cos) = (0.78 + 0.36 * appearance.flow * appearance.phase.sin()).sin_cos();
        let radius = fit.radius * 1.12;
        let start =
            graphene::Point::new(fit.center.x() - cos * radius, fit.center.y() - sin * radius);
        let end =
            graphene::Point::new(fit.center.x() + cos * radius, fit.center.y() + sin * radius);
        for (width, opacity) in [
            (appearance.halo_width * 0.36, appearance.glow * 0.38),
            (appearance.core_width, appearance.core_opacity),
        ] {
            let stroke = gsk::Stroke::new(width);
            let fill = path
                .stroke_bounds(&stroke)
                .map_or(*bounds, |rect| rect.inset_r(-1.0, -1.0));
            snapshot.push_stroke(&path, &stroke);
            snapshot.append_linear_gradient(
                &fill,
                &start,
                &end,
                &[
                    gsk::ColorStop::new(0.0, with_alpha(colors[0], opacity)),
                    gsk::ColorStop::new(0.54, with_alpha(colors[1], opacity)),
                    gsk::ColorStop::new(1.0, with_alpha(colors[2], opacity)),
                ],
            );
            snapshot.pop();
        }
    }

    pub(super) fn bars(
        self,
        snapshot: &gtk::Snapshot,
        region: &graphene::Rect,
        colors: [gdk::RGBA; 3],
        mirrored: bool,
    ) {
        if region.width() < 15.0 || region.height() < 8.0 {
            return;
        }
        let spacing = (region.width() * 0.07).clamp(2.0, 13.0);
        let bar = (region.width() - spacing * 2.0) / 3.0;
        let baseline = region.y() + region.height();
        for (index, (amplitude, color)) in self.bands.into_iter().zip(colors).enumerate() {
            let level = spectrum_level(amplitude);
            let slot = if mirrored { 2 - index } else { index };
            let x = region.x() + slot as f32 * (bar + spacing);
            let length = (region.height() * level).max(2.5);
            let y = baseline - length;
            let rect = graphene::Rect::new(x, y, bar, length);
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(
                rect,
                (bar * 0.28).min(length / 2.0),
            ));
            snapshot.append_linear_gradient(
                &rect,
                &graphene::Point::new(x, y),
                &graphene::Point::new(x, baseline),
                &[
                    gsk::ColorStop::new(0.0, with_alpha(color, 0.23 + 0.42 * level)),
                    gsk::ColorStop::new(0.32, with_alpha(color, 0.13 + 0.26 * level)),
                    gsk::ColorStop::new(1.0, with_alpha(color, 0.08 + 0.02 * level)),
                ],
            );
            snapshot.pop();
        }
    }

    fn meter(self, snapshot: &gtk::Snapshot, region: &graphene::Rect, colors: [gdk::RGBA; 3]) {
        let spacing = (region.width() * 0.035).clamp(3.0, 7.0);
        let slot = (region.width() - 2.0 * spacing) / 3.0;
        for (index, (amplitude, color)) in self.bands.into_iter().zip(colors).enumerate() {
            let level = spectrum_level(amplitude);
            let width = (slot * level).clamp(2.5, slot);
            let center = region.x() + slot / 2.0 + index as f32 * (slot + spacing);
            let rect =
                graphene::Rect::new(center - width / 2.0, region.y(), width, region.height());
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(
                rect,
                region.height().min(width) / 2.0,
            ));
            snapshot.append_color(&with_alpha(color, 0.28 + 0.54 * level), &rect);
            snapshot.pop();
        }
    }
}

#[derive(Debug)]
enum SpectrumLayout {
    Sides {
        left: graphene::Rect,
        right: graphene::Rect,
    },
    Meter(graphene::Rect),
}

fn spectrum_layout(bounds: &graphene::Rect, artwork: &graphene::Rect) -> Option<SpectrumLayout> {
    let edge = 8.0;
    let gap = 7.0;
    let left = artwork.x() - gap;
    let right = artwork.x() + artwork.width() + gap;
    let width = (left - bounds.x() - edge)
        .min(bounds.x() + bounds.width() - right - edge)
        .min(bounds.width() * 0.23);
    let baseline = (artwork.y() + artwork.height() * 0.88).min(bounds.y() + bounds.height() - edge);
    let height = (artwork.height() * 0.77)
        .min(bounds.height() * 0.76)
        .min(baseline - bounds.y() - edge);
    if width >= 32.0 && height >= 24.0 {
        return Some(SpectrumLayout::Sides {
            left: graphene::Rect::new(left - width, baseline - height, width, height),
            right: graphene::Rect::new(right, baseline - height, width, height),
        });
    }
    // Compact windows keep three frequency bands in the existing gap.
    let bottom = artwork.y() + artwork.height();
    let below = bottom.max(bounds.y())..(bounds.y() + bounds.height());
    let above = bounds.y()..artwork.y().min(bounds.y() + bounds.height());
    let space = if below.end - below.start >= 5.0 {
        below
    } else {
        above
    };
    let height = (space.end - space.start - 2.0).clamp(0.0, 6.0);
    let width = (artwork.width() * 0.60)
        .min(bounds.width() * 0.64)
        .min(210.0);
    if height < 3.0 || width < 24.0 {
        return None;
    }
    let x = (artwork.x() + (artwork.width() - width) / 2.0)
        .clamp(bounds.x(), bounds.x() + bounds.width() - width);
    Some(SpectrumLayout::Meter(graphene::Rect::new(
        x,
        (space.start + space.end - height) / 2.0,
        width,
        height,
    )))
}

fn spectrum_level(amplitude: f32) -> f32 {
    0.07 + 0.93 * amplitude.sqrt()
}

struct WaveAppearance {
    expansion: f32,
    flow: f32,
    phase: f32,
    halo_width: f32,
    glow: f32,
    core_width: f32,
    core_opacity: f32,
}

impl WaveAppearance {
    fn new(motion: Motion, max_halo_width: f32) -> Self {
        let level = motion.energy.sqrt();
        let pulse = motion.pulse;
        let glow = 0.13 + 0.74 * motion.glow.sqrt() + 0.13 * pulse;
        Self {
            expansion: 0.15 * level + 0.27 * pulse,
            flow: 0.69 * level,
            phase: motion.flow_phase,
            halo_width: max_halo_width * (0.48 + 0.52 * glow),
            glow,
            core_width: 1.2 + 1.25 * level + 1.05 * glow + 0.5 * pulse,
            core_opacity: 0.39 + 0.29 * level + 0.25 * glow + 0.07 * pulse,
        }
    }
}

struct WaveFit {
    center: graphene::Point,
    available_width: f32,
    available_height: f32,
    radius: f32,
    max_halo_width: f32,
}

impl WaveFit {
    fn new(bounds: &graphene::Rect, artwork: &graphene::Rect) -> Option<Self> {
        // Reserve the broadest halo and keep the original artwork center even
        // when the artwork sits near the edge of a narrow or split view.
        let center = graphene::Point::new(
            artwork.x() + artwork.width() / 2.0,
            artwork.y() + artwork.height() / 2.0,
        );
        let half_width = (center.x() - bounds.x()).min(bounds.x() + bounds.width() - center.x());
        let half_height = (center.y() - bounds.y()).min(bounds.y() + bounds.height() - center.y());
        let max_halo_width = (half_width.min(half_height) * 0.20).clamp(10.0, 42.0);
        let margin = max_halo_width / 2.0 + 4.0;
        let available_width = half_width - margin;
        let available_height = half_height - margin;
        let cover_radius = artwork.width().hypot(artwork.height()) / 2.0;
        let radius = available_width
            .min(available_height)
            .min(cover_radius + 54.0);
        (radius >= 18.0).then_some(Self {
            center,
            available_width,
            available_height,
            radius,
            max_halo_width,
        })
    }

    fn point(&self, angle: f32, sample: f32, appearance: &WaveAppearance) -> (f32, f32) {
        let (sin, cos) = angle.sin_cos();
        let edge = (self.available_width / cos.abs()).min(self.available_height / sin.abs());
        let bend = (self.radius * 0.18).clamp(9.0, 43.0);
        // The gentle diagonal bulge lets the soft organic outline clear more
        // of a square cover without borrowing space above neighboring text.
        let diagonal = (2.0 * sin * cos).powi(2) * (self.radius * 0.08).min(18.0);
        let silhouette = 0.44 * (2.0 * angle + 0.70).cos()
            + 0.37 * (3.0 * angle - 0.85).sin()
            + 0.19 * (5.0 * angle + 0.70).cos();
        let silhouette_depth = (self.radius * 0.069).clamp(3.2, 15.6);
        let resting = (self.radius * 0.91 + diagonal + silhouette_depth * silhouette).min(edge);
        let phase = appearance.phase;
        let flow = 0.58 * (2.0 * angle + phase + 0.30).sin()
            + 0.30 * (3.0 * angle - phase - 1.20).cos()
            + 0.12 * (5.0 * angle + 2.0 * phase).sin();
        let reading = appearance.expansion + 0.63 * sample + appearance.flow * flow;
        // Softly limit combined PCM peaks and flow without flattening either.
        let reading = reading / (1.0 + 0.45 * reading.abs());
        let depth = if reading < 0.0 {
            bend
        } else {
            (edge - resting).min(bend)
        };
        let radius = resting + depth * reading;
        (
            self.center.x() + radius * cos,
            self.center.y() + radius * sin,
        )
    }

    fn path(&self, wave: [f32; WAVE_SECTORS], appearance: &WaveAppearance) -> gsk::Path {
        const POINTS: usize = WAVE_SECTORS * 3;
        let points: [(f32, f32); POINTS] = std::array::from_fn(|index| {
            let cycle = index as f32 / POINTS as f32;
            self.point(cycle * TAU, waveform_at(&wave, cycle), appearance)
        });
        let builder = gsk::PathBuilder::new();
        builder.move_to(points[0].0, points[0].1);
        for (index, &(from_x, from_y)) in points.iter().enumerate() {
            let (previous_x, previous_y) = points[(index + POINTS - 1) % POINTS];
            let (to_x, to_y) = points[(index + 1) % POINTS];
            let (next_x, next_y) = points[(index + 2) % POINTS];
            builder.cubic_to(
                from_x + (to_x - previous_x) / 6.0,
                from_y + (to_y - previous_y) / 6.0,
                to_x - (next_x - from_x) / 6.0,
                to_y - (next_y - from_y) / 6.0,
                to_x,
                to_y,
            );
        }
        builder.close();
        builder.to_path()
    }
}

fn waveform_at(wave: &[f32; WAVE_SECTORS], cycle: f32) -> f32 {
    let position = (cycle * WAVE_SECTORS as f32).rem_euclid(WAVE_SECTORS as f32);
    let first = position.floor() as usize % WAVE_SECTORS;
    let next = (first + 1) % WAVE_SECTORS;
    let t = position.fract();
    let blend = t * t * (3.0 - 2.0 * t);
    wave[first] + (wave[next] - wave[first]) * blend
}

pub(super) fn with_alpha(mut color: gdk::RGBA, opacity: f32) -> gdk::RGBA {
    color.set_alpha(color.alpha() * opacity);
    color
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waveform_peak_deforms_only_the_surrounding_arc() {
        let area = graphene::Rect::new(20.0, 90.0, 420.0, 245.0);
        let cover = graphene::Rect::new(159.0, 133.0, 142.0, 142.0);
        let fit = WaveFit::new(&area, &cover).unwrap();
        let appearance = WaveAppearance::new(Motion::default(), fit.max_halo_width);
        let mut wave = [0.0; WAVE_SECTORS];
        let cycle = 1.0 / WAVE_SECTORS as f32;
        let radius = |position: f32, wave| {
            let (x, y) = fit.point(position * TAU, waveform_at(&wave, position), &appearance);
            (x - fit.center.x()).hypot(y - fit.center.y())
        };
        let rest = radius(cycle, wave);
        let distant = radius(0.5, wave);
        wave[1] = 0.85;
        assert!(radius(cycle, wave) > rest + 2.0);
        assert_eq!(radius(0.5, wave), distant);
        wave[1] = -0.85;
        assert!(radius(cycle, wave) < rest - 2.0);
        assert_eq!(radius(0.5, wave), distant);
    }

    #[test]
    fn louder_music_brightens_and_expands_the_same_contour() {
        let area = graphene::Rect::new(20.0, 90.0, 420.0, 245.0);
        let cover = graphene::Rect::new(159.0, 133.0, 142.0, 142.0);
        let fit = WaveFit::new(&area, &cover).unwrap();
        let rest = WaveAppearance::new(Motion::default(), fit.max_halo_width);
        let peak = WaveAppearance::new(
            Motion {
                energy: 0.7,
                glow: 0.88,
                pulse: 0.8,
                ..Motion::default()
            },
            fit.max_halo_width,
        );
        assert!(rest.core_opacity > 0.35);
        assert!(peak.halo_width > rest.halo_width);
        assert!(peak.core_opacity > rest.core_opacity + 0.33);
        assert!(fit.point(0.0, 0.0, &peak).0 > fit.point(0.0, 0.0, &rest).0 + 2.0);
    }

    #[test]
    fn a_sustained_level_bends_and_lights_the_wave_without_an_attack() {
        let area = graphene::Rect::new(20.0, 90.0, 420.0, 245.0);
        let cover = graphene::Rect::new(159.0, 133.0, 142.0, 142.0);
        let fit = WaveFit::new(&area, &cover).unwrap();
        let rest = Motion::default();
        let music = Motion {
            energy: 0.22,
            glow: 0.39,
            ..rest
        };
        let appearance = |motion| WaveAppearance::new(motion, fit.max_halo_width);
        let resting = appearance(rest);
        let resting_late = appearance(Motion {
            flow_phase: TAU / 4.0,
            ..rest
        });
        let first = appearance(music);
        let later = appearance(Motion {
            flow_phase: TAU / 4.0,
            ..music
        });
        let wrapped = appearance(Motion {
            flow_phase: TAU,
            ..music
        });
        assert!(first.halo_width > resting.halo_width + 5.0);
        assert!(first.core_opacity > resting.core_opacity + 0.22);

        let mut greatest_movement = 0.0_f32;
        for index in 0..36 {
            let angle = index as f32 * TAU / 36.0;
            let (x, y) = fit.point(angle, 0.0, &first);
            let (later_x, later_y) = fit.point(angle, 0.0, &later);
            let (wrapped_x, wrapped_y) = fit.point(angle, 0.0, &wrapped);
            greatest_movement = greatest_movement.max((x - later_x).hypot(y - later_y));
            assert!((x - wrapped_x).hypot(y - wrapped_y) < 0.001);
            assert_eq!(
                fit.point(angle, 0.0, &resting),
                fit.point(angle, 0.0, &resting_late)
            );
        }
        assert!(greatest_movement > 5.0);
    }

    #[test]
    fn the_spectrum_has_a_short_quiet_baseline() {
        assert!((0.05..0.10).contains(&spectrum_level(0.0)));
        assert!(spectrum_level(0.1) > spectrum_level(0.0));
        assert_eq!(spectrum_level(1.0), 1.0);
    }

    #[test]
    fn spectrum_mirrors_the_tighter_side_or_uses_the_gap_above_metadata() {
        let player = graphene::Rect::new(20.0, 114.0, 520.0, 410.0);
        let cover = graphene::Rect::new(75.0, 130.0, 364.0, 364.0);
        let Some(SpectrumLayout::Sides { left, right }) = spectrum_layout(&player, &cover) else {
            panic!("both sides can show a full triplet");
        };
        assert_eq!(
            (left.width(), left.height()),
            (right.width(), right.height())
        );
        assert_eq!(
            cover.x() - left.x() - left.width(),
            right.x() - cover.x() - cover.width()
        );
        assert!(player.contains_rect(&left) && player.contains_rect(&right));

        let tight_player = graphene::Rect::new(22.0, 122.0, 404.0, 368.0);
        let tight_cover = graphene::Rect::new(42.0, 128.0, 354.0, 354.0);
        let Some(SpectrumLayout::Meter(meter)) = spectrum_layout(&tight_player, &tight_cover)
        else {
            panic!("a narrow player needs the compact spectrum");
        };
        assert!(tight_player.contains_rect(&meter));
        assert!(meter.y() > tight_cover.y() + tight_cover.height());
        assert_eq!(
            meter.x() + meter.width() / 2.0,
            tight_cover.x() + tight_cover.width() / 2.0
        );
    }

    #[test]
    fn the_wave_halo_stays_inside_narrow_and_split_player_bounds() {
        let player = graphene::Rect::new(21.0, 112.0, 414.0, 245.0);
        let narrow_cover = graphene::Rect::new(155.0, 164.0, 145.0, 145.0);
        let split = graphene::Rect::new(15.0, 105.0, 530.0, 370.0);
        let split_cover = graphene::Rect::new(165.0, 172.0, 226.0, 226.0);
        for (bounds, cover) in [(player, narrow_cover), (split, split_cover)] {
            let fit = WaveFit::new(&bounds, &cover).unwrap();
            assert_eq!(fit.center.x(), cover.x() + cover.width() / 2.0);
            assert_eq!(fit.center.y(), cover.y() + cover.height() / 2.0);
            let peak = Motion {
                wave: [1.0; WAVE_SECTORS],
                energy: 1.0,
                glow: 1.0,
                pulse: 1.0,
                ..Motion::default()
            };
            for phase in [0.0, TAU / 4.0, TAU * 0.61] {
                let appearance = WaveAppearance::new(
                    Motion {
                        flow_phase: phase,
                        ..peak
                    },
                    fit.max_halo_width,
                );
                let halo = appearance.halo_width / 2.0;
                for point in 0..144 {
                    let angle = point as f32 * TAU / 144.0;
                    let (x, y) = fit.point(angle, 1.0, &appearance);
                    let stroke = graphene::Rect::new(x - halo, y - halo, halo * 2.0, halo * 2.0);
                    assert!(bounds.contains_rect(&stroke));
                }
            }
        }
    }

    #[test]
    fn waveform_interpolation_joins_the_first_and_last_sectors_smoothly() {
        let mut wave = [0.0; WAVE_SECTORS];
        wave[WAVE_SECTORS - 1] = 1.0;
        wave[0] = -1.0;
        assert_eq!(waveform_at(&wave, 0.0), -1.0);
        assert_eq!(waveform_at(&wave, 1.0), -1.0);
        let between = 1.0 - 0.5 / WAVE_SECTORS as f32;
        assert!(waveform_at(&wave, between).abs() < 0.0001);
        assert!((waveform_at(&wave, 0.9999) - waveform_at(&wave, 0.0001)).abs() < 0.0001);
    }
}
