// SPDX-License-Identifier: GPL-3.0-or-later
//! Paints decor from three measured band envelopes and overall energy.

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
        if self == Self::default() {
            return;
        }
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

    pub(super) fn snapshot_compact(
        self,
        snapshot: &gtk::Snapshot,
        mode: NowPlayingVisualization,
        bounds: &graphene::Rect,
        artwork: &graphene::Rect,
        colors: [gdk::RGBA; 3],
    ) {
        if self == Self::default() {
            return;
        }
        let colors = colors.map(|color| with_alpha(color, 0.60));
        snapshot.push_clip(bounds);
        match mode {
            NowPlayingVisualization::Off => {}
            NowPlayingVisualization::Wave => {
                let ring_anchor = compact_wave_anchor(bounds);
                self.wave(snapshot, bounds, &ring_anchor, colors);
            }
            NowPlayingVisualization::Spectrum => {
                let right = bounds.x() + bounds.width() - 12.0;
                let left = (right - bounds.width() * 0.38).max(artwork.x() + artwork.width() + 8.0);
                let region = graphene::Rect::new(
                    left,
                    bounds.y() + bounds.height() * 0.20,
                    (right - left).max(0.0),
                    bounds.height() * 0.60,
                );
                self.bars(snapshot, &region, colors, false);
            }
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
            if self.bands[index] == 0.0 {
                continue;
            }
            let ring = fit.ring(self, index);
            let path = gsk::PathBuilder::new();
            path.add_circle(&fit.center, ring.radius);
            let path = path.to_path();
            let halo = gsk::Stroke::new(ring.halo_width);
            let outline = gsk::Stroke::new(ring.outline_width);
            snapshot.append_stroke(&path, &halo, &with_alpha(color, ring.halo_opacity));
            snapshot.append_stroke(&path, &outline, &with_alpha(color, ring.outline_opacity));
        }
    }

    fn bars(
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
            let level = amplitude.sqrt();
            if level == 0.0 {
                continue;
            }
            let slot = if mirrored { 2 - index } else { index };
            let x = region.x() + slot as f32 * (bar + spacing);
            let length = region.height() * level;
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
                    gsk::ColorStop::new(0.0, with_alpha(color, 0.61 * level)),
                    gsk::ColorStop::new(0.32, with_alpha(color, 0.33 * level)),
                    gsk::ColorStop::new(1.0, with_alpha(color, 0.04 * level)),
                ],
            );
            snapshot.pop();
        }
    }

    fn meter(self, snapshot: &gtk::Snapshot, region: &graphene::Rect, colors: [gdk::RGBA; 3]) {
        let spacing = (region.width() * 0.035).clamp(3.0, 7.0);
        let slot = (region.width() - 2.0 * spacing) / 3.0;
        for (index, (amplitude, color)) in self.bands.into_iter().zip(colors).enumerate() {
            let level = amplitude.sqrt();
            let width = slot * level;
            if width < 0.5 {
                continue;
            }
            let center = region.x() + slot / 2.0 + index as f32 * (slot + spacing);
            let rect =
                graphene::Rect::new(center - width / 2.0, region.y(), width, region.height());
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(
                rect,
                region.height().min(width) / 2.0,
            ));
            snapshot.append_color(&with_alpha(color, 0.86 * level), &rect);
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

fn compact_wave_anchor(bounds: &graphene::Rect) -> graphene::Rect {
    let side = bounds.height().min(bounds.width()) * 0.43;
    graphene::Rect::new(
        bounds.x() + (bounds.width() - side) / 2.0,
        bounds.y() + (bounds.height() - side) / 2.0,
        side,
        side,
    )
}

struct WaveRing {
    radius: f32,
    halo_width: f32,
    halo_opacity: f32,
    outline_width: f32,
    outline_opacity: f32,
}

struct WaveFit {
    center: graphene::Point,
    first_radius: f32,
    radius_room: f32,
}

impl WaveFit {
    fn new(bounds: &graphene::Rect, artwork: &graphene::Rect) -> Option<Self> {
        // Keep the entire halo inside the player, including the loudest pulse.
        // The fit stays fixed while the radius and brightness respond to audio.
        let margin = 13.0;
        let cover_radius = artwork.width().hypot(artwork.height()) / 2.0;
        let limit = (bounds.width().min(bounds.height()) / 2.0 - margin).min(cover_radius + 44.0);
        if limit < 6.0 {
            return None;
        }
        let edge = (limit + margin).min(bounds.width().min(bounds.height()) / 2.0);
        let fit_center = |position: f32, origin: f32, length: f32| {
            let minimum = origin + edge;
            position.clamp(minimum, (origin + length - edge).max(minimum))
        };
        let center = graphene::Point::new(
            fit_center(
                artwork.x() + artwork.width() / 2.0,
                bounds.x(),
                bounds.width(),
            ),
            fit_center(
                artwork.y() + artwork.height() / 2.0,
                bounds.y(),
                bounds.height(),
            ),
        );
        let first_radius = (cover_radius + 1.0).min(limit * 0.93);
        Some(Self {
            center,
            first_radius,
            radius_room: limit - first_radius,
        })
    }

    fn ring(&self, motion: Motion, index: usize) -> WaveRing {
        let band = motion.bands[index].sqrt();
        let gain = motion.energy.sqrt();
        let pulse = motion.pulse;
        let index = index as f32;
        let drift = (motion.phase + index * 1.25).sin() * 0.04 * pulse;
        let movement = 0.16 + 0.14 * index + 0.12 * gain + 0.31 * pulse + drift;
        WaveRing {
            radius: self.first_radius + self.radius_room * movement,
            halo_width: 5.0 + 8.0 * band + 7.0 * pulse,
            halo_opacity: 0.16 * band + 0.28 * pulse,
            outline_width: 1.7 + 4.0 * band + 3.0 * pulse,
            outline_opacity: (0.72 * band + 0.30 * pulse).min(0.94),
        }
    }
}

fn with_alpha(mut color: gdk::RGBA, opacity: f32) -> gdk::RGBA {
    color.set_alpha(color.alpha() * opacity);
    color
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pulse_changes_the_stroke_and_shape_in_narrow_and_mini_layouts() {
        let steady = Motion {
            bands: [0.42, 0.38, 0.32],
            energy: 0.48,
            phase: 0.9,
            ..Motion::default()
        };
        let beat = Motion {
            pulse: 0.9,
            ..steady
        };
        let mini = graphene::Rect::new(0.0, 0.0, 320.0, 150.0);
        for (area, art) in [
            (
                graphene::Rect::new(21.0, 112.0, 414.0, 375.0),
                graphene::Rect::new(99.0, 177.0, 246.0, 246.0),
            ),
            (mini, compact_wave_anchor(&mini)),
        ] {
            let fit = WaveFit::new(&area, &art).unwrap();
            let idle = fit.ring(steady, 0);
            let active = fit.ring(beat, 0);
            assert!(active.outline_width - idle.outline_width > 2.5);
            assert!(active.halo_opacity - idle.halo_opacity > 0.24);
            assert!(active.outline_opacity - idle.outline_opacity > 0.25);
            assert!(active.radius - idle.radius > 1.0);
        }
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
    fn loud_wave_keeps_its_circles_and_strokes_inside_the_player() {
        let player = graphene::Rect::new(21.0, 112.0, 414.0, 375.0);
        let cover = graphene::Rect::new(41.0, 119.0, 362.0, 362.0);
        let mini = graphene::Rect::new(0.0, 0.0, 320.0, 150.0);
        let fits = [
            (player, WaveFit::new(&player, &cover).unwrap()),
            (
                mini,
                WaveFit::new(&mini, &compact_wave_anchor(&mini)).unwrap(),
            ),
        ];
        for frame in 0..64 {
            let motion = Motion {
                bands: [1.0; 3],
                energy: 1.0,
                pulse: 1.0,
                phase: frame as f32 * std::f32::consts::TAU / 64.0,
            };
            for (bounds, fit) in &fits {
                for index in 0..3 {
                    let ring = fit.ring(motion, index);
                    let extent = ring.radius + ring.halo_width / 2.0;
                    let stroke = graphene::Rect::new(
                        fit.center.x() - extent,
                        fit.center.y() - extent,
                        extent * 2.0,
                        extent * 2.0,
                    );
                    assert!(bounds.contains_rect(&stroke));
                }
            }
        }
    }

    #[test]
    fn a_tight_wave_uses_the_same_radius_on_both_axes_and_crosses_phase_wrap() {
        let wide = graphene::Rect::new(0.0, 0.0, 342.0, 206.0);
        let tall = graphene::Rect::new(0.0, 0.0, 206.0, 342.0);
        let wide_art = graphene::Rect::new(84.0, 49.0, 108.0, 108.0);
        let tall_art = graphene::Rect::new(49.0, 84.0, 108.0, 108.0);
        let wide = WaveFit::new(&wide, &wide_art).unwrap();
        let tall = WaveFit::new(&tall, &tall_art).unwrap();
        assert_eq!(wide.center.x(), tall.center.y());
        assert_eq!(wide.center.y(), tall.center.x());
        let motion = Motion {
            bands: [1.0; 3],
            energy: 1.0,
            pulse: 1.0,
            ..Motion::default()
        };
        for index in 0..3 {
            let radius = wide.ring(motion, index).radius;
            assert_eq!(radius, tall.ring(motion, index).radius);
            let wrapped = wide.ring(
                Motion {
                    phase: std::f32::consts::TAU,
                    ..motion
                },
                index,
            );
            assert!((radius - wrapped.radius).abs() < 0.001);
        }
    }
}
