// SPDX-License-Identifier: GPL-3.0-or-later
//! Paints decor from three measured band envelopes and overall energy.

use std::f32::consts::TAU;

use gtk::{gdk, graphene, gsk, prelude::*};

use crate::settings::NowPlayingVisualization;

use super::motion::Motion;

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
        for (index, color) in colors.into_iter().enumerate() {
            let contour = fit.contour(self, index);
            let path = contour.path(fit.center);
            let halo = gsk::Stroke::new(contour.halo_width);
            let outline = gsk::Stroke::new(contour.outline_width);
            snapshot.append_stroke(&path, &halo, &with_alpha(color, contour.halo_opacity));
            snapshot.append_stroke(&path, &outline, &with_alpha(color, contour.outline_opacity));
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

#[derive(Clone, Copy, PartialEq, Debug)]
struct WaveContour {
    radius: f32,
    resting_deformation: f32,
    deformation: f32,
    outline_depth: f32,
    harmonic: f32,
    offset: f32,
    phase: f32,
    halo_width: f32,
    halo_opacity: f32,
    outline_width: f32,
    outline_opacity: f32,
}

impl WaveContour {
    fn radius_at(self, angle: f32) -> f32 {
        // A shared organic silhouette keeps the curves related. Each contour
        // deforms within its own strip using just the corresponding band.
        let silhouette = 0.51
            + 0.22 * (2.0 * angle + 0.55).cos()
            + 0.17 * (3.0 * angle - 0.75).sin()
            + 0.11 * (5.0 * angle + 0.40).cos();
        let ridge = self.harmonic * angle + self.offset;
        let ripple = 0.73 * (ridge + self.phase).sin()
            + 0.27 * ((self.harmonic - 1.0) * angle - self.offset - self.phase).cos();
        self.radius - self.outline_depth * silhouette
            + self.resting_deformation * ridge.sin()
            + self.deformation * ripple
    }

    fn path(self, center: graphene::Point) -> gsk::Path {
        const POINTS: usize = 32;
        let points: [(f32, f32); POINTS] = std::array::from_fn(|index| {
            let angle = index as f32 * TAU / POINTS as f32;
            let (sin, cos) = angle.sin_cos();
            let radius = self.radius_at(angle);
            (center.x() + radius * cos, center.y() + radius * sin)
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

struct WaveFit {
    center: graphene::Point,
    inner_radius: f32,
    spacing: f32,
    outline_depth: f32,
}

impl WaveFit {
    fn new(bounds: &graphene::Rect, artwork: &graphene::Rect) -> Option<Self> {
        // Reserve space for the outer stroke and spline controls even when the
        // loudest band takes up its entire range of movement.
        let margin = 10.0;
        let cover_radius = artwork.width().hypot(artwork.height()) / 2.0;
        let center = graphene::Point::new(
            artwork.x() + artwork.width() / 2.0,
            artwork.y() + artwork.height() / 2.0,
        );
        let available = (center.x() - bounds.x())
            .min(bounds.x() + bounds.width() - center.x())
            .min(center.y() - bounds.y())
            .min(bounds.y() + bounds.height() - center.y());
        let limit = (available - margin).min(cover_radius + 65.0);
        if limit < 18.0 {
            return None;
        }
        let inner_radius = (cover_radius + 1.0).min(limit * 0.82);
        Some(Self {
            center,
            inner_radius,
            spacing: (limit - inner_radius) / 3.0,
            outline_depth: (limit * 0.13).clamp(4.0, 28.0),
        })
    }

    fn contour(&self, motion: Motion, index: usize) -> WaveContour {
        let band = motion.bands[index].sqrt();
        let pulse = motion.pulses[index];
        let phase = motion.phases[index];
        let index = index as f32;
        let expansion = 0.37 + 0.06 * band + 0.12 * pulse;
        let outline_width = (1.0 + 0.75 * band + 0.90 * pulse).min(self.spacing * 0.31);
        WaveContour {
            radius: self.inner_radius + self.spacing * (index + expansion),
            resting_deformation: self.spacing * 0.14,
            deformation: self.spacing * (0.12 * band + 0.31 * pulse),
            outline_depth: self.outline_depth,
            harmonic: 3.0 + index,
            offset: index * 1.55,
            phase,
            halo_width: (outline_width + 1.7 + 2.2 * pulse).min(self.spacing * 0.75),
            halo_opacity: 0.045 + 0.10 * band + 0.13 * pulse,
            outline_width,
            outline_opacity: 0.31 + 0.025 * index + 0.28 * band + 0.26 * pulse,
        }
    }
}

pub(super) fn with_alpha(mut color: gdk::RGBA, opacity: f32) -> gdk::RGBA {
    color.set_alpha(color.alpha() * opacity);
    color
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_wave_contour_responds_to_its_own_band() {
        let area = graphene::Rect::new(20.0, 90.0, 420.0, 245.0);
        let cover = graphene::Rect::new(159.0, 133.0, 142.0, 142.0);
        let fit = WaveFit::new(&area, &cover).unwrap();
        let quiet: [_; 3] = std::array::from_fn(|index| fit.contour(Motion::default(), index));
        for (index, baseline) in quiet.into_iter().enumerate() {
            assert!(baseline.outline_opacity >= 0.30);
            let (smallest, largest) = (0..32)
                .map(|step| baseline.radius_at(step as f32 * TAU / 32.0))
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), radius| {
                    (low.min(radius), high.max(radius))
                });
            assert!(largest - smallest > 2.0);
            let mut beat = Motion::default();
            beat.bands[index] = 0.8;
            beat.pulses[index] = 0.9;
            beat.phases[index] = 2.0;
            let active = fit.contour(beat, index);
            assert!(active.radius - baseline.radius > 0.9);
            assert!(active.deformation > baseline.deformation);
            assert!(active.outline_opacity - baseline.outline_opacity > 0.40);
            for (other, quiet) in quiet
                .into_iter()
                .enumerate()
                .filter(|(other, _)| *other != index)
            {
                assert_eq!(fit.contour(beat, other), quiet);
            }
        }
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
    fn wave_outlines_keep_their_spacing_and_stay_inside_the_player() {
        let player = graphene::Rect::new(21.0, 112.0, 414.0, 245.0);
        let narrow_cover = graphene::Rect::new(155.0, 164.0, 145.0, 145.0);
        let split = graphene::Rect::new(15.0, 105.0, 530.0, 370.0);
        let split_cover = graphene::Rect::new(165.0, 172.0, 226.0, 226.0);
        for (bounds, cover) in [(player, narrow_cover), (split, split_cover)] {
            let fit = WaveFit::new(&bounds, &cover).unwrap();
            assert_eq!(fit.center.x(), cover.x() + cover.width() / 2.0);
            assert_eq!(fit.center.y(), cover.y() + cover.height() / 2.0);
            for mask in 0..8 {
                let bands = std::array::from_fn(|index| ((mask >> index) & 1) as f32);
                for frame in 0..64 {
                    let phase = frame as f32 * TAU / 64.0;
                    let motion = Motion {
                        bands,
                        pulses: bands,
                        phases: [phase, phase + 1.0, phase + 2.0],
                    };
                    let contours =
                        std::array::from_fn::<_, 3, _>(|index| fit.contour(motion, index));
                    let mut visible_gaps = 0;
                    for point in 0..64 {
                        let angle = point as f32 * TAU / 64.0;
                        let (sin, cos) = angle.sin_cos();
                        for contour in contours {
                            let radius = contour.radius_at(angle);
                            let x = fit.center.x() + radius * cos;
                            let y = fit.center.y() + radius * sin;
                            let halo = contour.halo_width / 2.0;
                            let stroke =
                                graphene::Rect::new(x - halo, y - halo, halo * 2.0, halo * 2.0);
                            assert!(bounds.contains_rect(&stroke));
                        }
                        for pair in contours.windows(2) {
                            let gap = pair[1].radius_at(angle) - pair[0].radius_at(angle);
                            visible_gaps += i32::from(
                                gap > (pair[0].outline_width + pair[1].outline_width) / 2.0,
                            );
                        }
                    }
                    assert!(visible_gaps >= if mask == 0 { 128 } else { 114 });
                }
            }
        }
    }

    #[test]
    fn the_contours_move_continuously_across_a_phase_wrap() {
        let bounds = graphene::Rect::new(0.0, 0.0, 342.0, 206.0);
        let cover = graphene::Rect::new(84.0, 49.0, 108.0, 108.0);
        let fit = WaveFit::new(&bounds, &cover).unwrap();
        let motion = Motion {
            bands: [1.0; 3],
            pulses: [1.0; 3],
            phases: [0.0; 3],
        };
        let wrapped = Motion {
            phases: [TAU; 3],
            ..motion
        };
        for index in 0..3 {
            for step in 0..64 {
                let angle = step as f32 * TAU / 64.0;
                let before = fit.contour(motion, index).radius_at(angle);
                let after = fit.contour(wrapped, index).radius_at(angle);
                assert!((before - after).abs() < 0.001);
            }
        }
    }

    #[test]
    fn resetting_the_audio_phase_does_not_change_the_resting_contour() {
        let bounds = graphene::Rect::new(0.0, 0.0, 342.0, 206.0);
        let cover = graphene::Rect::new(84.0, 49.0, 108.0, 108.0);
        let fit = WaveFit::new(&bounds, &cover).unwrap();
        let rest = Motion::default();
        let last_phase = Motion {
            phases: [0.7, 2.1, 4.2],
            ..rest
        };
        for index in 0..3 {
            for step in 0..64 {
                let angle = step as f32 * TAU / 64.0;
                assert_eq!(
                    fit.contour(rest, index).radius_at(angle),
                    fit.contour(last_phase, index).radius_at(angle)
                );
            }
        }
    }
}
