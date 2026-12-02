// SPDX-License-Identifier: GPL-3.0-or-later
//! Paints decor from three measured band envelopes and overall energy.

use gtk::{gdk, graphene, gsk, prelude::*};

use crate::{playback::AudioVisualizationSample, settings::NowPlayingVisualization};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Motion {
    bands: [f32; 3],
    energy: f32,
    previous_level: f32,
    background_level: f32,
    pulse: f32,
    phase: f32,
}

impl Motion {
    pub(super) fn follow(self, sample: Option<AudioVisualizationSample>) -> Self {
        let target = sample.map_or([0.0; 4], |sample| {
            [sample.bass, sample.mid, sample.treble, sample.energy]
                .map(|level| level.clamp(0.0, 1.0))
        });
        let bands =
            std::array::from_fn(|band| approach(self.bands[band], target[band], 0.59, 0.20));
        let energy = approach(self.energy, target[3], 0.59, 0.20);
        let (previous_level, background_level, attack) = if sample.is_some() {
            let level = target[0] * 0.68 + target[3] * 0.32;
            let rise = level - self.previous_level;
            let above_background = level - self.background_level;
            let attack = if rise >= 0.025 && above_background >= 0.035 {
                (rise * 3.2 + above_background * 1.6).min(1.0)
            } else {
                0.0
            };
            let background_level = approach(self.background_level, level, 0.12, 0.44);
            (level, background_level, attack)
        } else {
            // A temporarily missing measurement must not turn a sustained
            // note into another attack when the same level is read again.
            (self.previous_level, self.background_level, 0.0)
        };
        let decayed = self.pulse * 0.76;
        let pulse = attack.max(if decayed < 0.003 { 0.0 } else { decayed });
        if energy == 0.0 && bands == [0.0; 3] && pulse == 0.0 {
            return Self::default();
        }
        let phase = if attack > 0.08 && attack > self.pulse * 0.8 {
            (self.phase + 0.23 + attack * 0.58) % std::f32::consts::TAU
        } else {
            self.phase
        };
        Self {
            bands,
            energy,
            previous_level,
            background_level,
            pulse,
            phase,
        }
    }

    #[cfg(test)]
    pub(super) fn wave_pulse_for_test(self) -> f32 {
        self.pulse
    }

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
                let ring_anchor = graphene::Rect::new(
                    bounds.x() + bounds.width() * 0.20,
                    bounds.y() + bounds.height() * 0.22,
                    bounds.width() * 0.60,
                    bounds.height() * 0.52,
                );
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
        for (index, color) in colors.into_iter().enumerate() {
            let band = self.bands[index].sqrt();
            if band == 0.0 {
                continue;
            }
            let Some(curve) = wave_curve(bounds, artwork, self, index) else {
                continue;
            };
            let path = curve.path();
            let halo = gsk::Stroke::new(curve.halo_width);
            let outline = gsk::Stroke::new(curve.outline_width);
            halo.set_line_join(gsk::LineJoin::Round);
            outline.set_line_join(gsk::LineJoin::Round);
            snapshot.append_stroke(&path, &halo, &with_alpha(color, curve.halo_opacity));
            snapshot.append_stroke(&path, &outline, &with_alpha(color, curve.outline_opacity));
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

struct Curve {
    start: [f32; 2],
    segments: [[[f32; 2]; 3]; 8],
    halo_width: f32,
    halo_opacity: f32,
    outline_width: f32,
    outline_opacity: f32,
}

impl Curve {
    fn path(&self) -> gsk::Path {
        let builder = gsk::PathBuilder::new();
        builder.move_to(self.start[0], self.start[1]);
        for [[x1, y1], [x2, y2], [x, y]] in self.segments {
            builder.cubic_to(x1, y1, x2, y2, x, y);
        }
        builder.close();
        builder.to_path()
    }
}

fn wave_curve(
    bounds: &graphene::Rect,
    artwork: &graphene::Rect,
    motion: Motion,
    index: usize,
) -> Option<Curve> {
    let band = motion.bands[index].sqrt();
    let gain = motion.energy.sqrt();
    let index = index as f32;
    let center = [
        artwork.x() + artwork.width() / 2.0,
        artwork.y() + artwork.height() / 2.0,
    ];
    let pulse = motion.pulse;
    let halo_width = 5.0 + 8.0 * band + 7.0 * pulse;
    let margin = 3.0 + halo_width * 0.5;
    let available = [
        (center[0] - bounds.x()).min(bounds.x() + bounds.width() - center[0]) - margin,
        (center[1] - bounds.y()).min(bounds.y() + bounds.height() - center[1]) - margin,
    ];
    if available[0] < 6.0 || available[1] < 6.0 {
        return None;
    }
    let spread = 8.0 + index * 6.0;
    let target = [
        artwork.width() / 2.0 + spread + 23.0 * gain + 18.0 * pulse,
        artwork.height() / 2.0 + spread + 19.0 * gain + 13.0 * pulse,
    ];
    let phase = motion.phase * (1.0 + index * 0.09) + index * 1.4;
    let points = std::array::from_fn::<_, 8, _>(|point| {
        let angle = point as f32 * std::f32::consts::TAU / 8.0;
        let drift = (angle * 2.0 + phase).sin() * (0.05 + 0.13 * band + 0.08 * pulse);
        let detail = (angle * 3.0 - phase).cos() * gain * 0.04;
        let radius = 1.0 + drift + detail;
        let rounded_square = |coordinate: f32| coordinate.signum() * coordinate.abs().powf(0.62);
        [
            rounded_square(angle.cos()) * radius,
            rounded_square(angle.sin()) * radius,
        ]
    });
    let segments = std::array::from_fn(|index: usize| {
        let from = points[index];
        let to = points[(index + 1) % points.len()];
        let previous = points[(index + points.len() - 1) % points.len()];
        let following = points[(index + 2) % points.len()];
        [
            std::array::from_fn(|axis| from[axis] + (to[axis] - previous[axis]) / 6.0),
            std::array::from_fn(|axis| to[axis] - (following[axis] - from[axis]) / 6.0),
            to,
        ]
    });
    // A Bézier lies inside its control polygon. Fit that polygon before
    // drawing the strokes so motion cannot cross an edge at a loud moment.
    let mut size = [1.0_f32; 2];
    for point in segments.iter().flatten() {
        size[0] = size[0].max(point[0].abs());
        size[1] = size[1].max(point[1].abs());
    }
    let fit = |point: [f32; 2]| {
        std::array::from_fn(|axis| {
            center[axis] + point[axis] * target[axis].min(available[axis] / size[axis])
        })
    };
    Some(Curve {
        start: fit(points[0]),
        segments: segments.map(|segment| segment.map(fit)),
        halo_width,
        halo_opacity: 0.16 * band + 0.28 * pulse,
        outline_width: 1.7 + 4.0 * band + 3.0 * pulse,
        outline_opacity: (0.72 * band + 0.30 * pulse).min(0.94),
    })
}

fn approach(current: f32, target: f32, attack: f32, release: f32) -> f32 {
    let delta = target - current;
    if delta.abs() < 0.002 {
        target
    } else {
        current + delta * if delta > 0.0 { attack } else { release }
    }
}

fn with_alpha(mut color: gdk::RGBA, opacity: f32) -> gdk::RGBA {
    color.set_alpha(color.alpha() * opacity);
    color
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(bass: f32, energy: f32) -> AudioVisualizationSample {
        AudioVisualizationSample {
            bass,
            mid: 0.18,
            treble: 0.11,
            energy,
        }
    }

    #[test]
    fn bands_move_independently_and_release_to_silence() {
        let neutral = Motion::default();
        let bass = neutral.follow(Some(AudioVisualizationSample {
            bass: 1.0,
            mid: 0.0,
            treble: 0.0,
            energy: 0.5,
        }));
        let treble = neutral.follow(Some(AudioVisualizationSample {
            bass: 0.0,
            mid: 0.0,
            treble: 1.0,
            energy: 0.5,
        }));
        assert_eq!(bass.bands, [0.59, 0.0, 0.0]);
        assert_eq!(treble.bands, [0.0, 0.0, 0.59]);
        assert_eq!(bass.energy, treble.energy);
        let released = bass.follow(None);
        assert!(released.bands[0] < bass.bands[0]);
        assert_eq!(released.phase, bass.phase);
        assert_eq!((0..32).fold(bass, |motion, _| motion.follow(None)), neutral);
    }

    #[test]
    fn sustained_sound_settles_without_turning_or_false_attacks_from_missing_samples() {
        let tone = Some(sample(0.52, 0.63));
        let started = Motion::default().follow(tone);
        assert!(started.pulse > 0.9);
        let steady = (0..64).fold(started, |motion, _| motion.follow(tone));
        assert_eq!(steady.pulse, 0.0);
        assert_eq!(steady.phase, started.phase);
        assert_eq!(steady.follow(tone), steady);

        let resumed = steady.follow(None).follow(tone);
        assert_eq!(resumed.pulse, 0.0);
        assert_eq!(resumed.phase, steady.phase);
    }

    #[test]
    fn new_bass_and_energy_attacks_pulse_immediately_and_decay() {
        let resting = Some(sample(0.10, 0.20));
        let loud = Some(sample(0.78, 0.84));
        let quiet = (0..48).fold(Motion::default(), |motion, _| motion.follow(resting));
        let beat = quiet.follow(loud);
        assert!(beat.pulse > 0.9 && beat.phase != quiet.phase);
        let released = beat.follow(loud);
        assert!(released.pulse < beat.pulse && released.pulse > 0.7);
        assert_eq!(released.phase, beat.phase);
        let after_five = (0..5).fold(beat, |motion, _| motion.follow(loud));
        assert!((0.2..0.35).contains(&after_five.pulse));
        let sustained = (0..32).fold(beat, |motion, _| motion.follow(loud));
        assert_eq!(sustained.pulse, 0.0);
        let next_beat = sustained.follow(resting).follow(loud);
        assert!(next_beat.pulse > 0.9 && next_beat.phase != beat.phase);
    }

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
        for (area, art) in [
            (
                graphene::Rect::new(21.0, 112.0, 414.0, 375.0),
                graphene::Rect::new(41.0, 119.0, 362.0, 362.0),
            ),
            (
                graphene::Rect::new(0.0, 0.0, 320.0, 150.0),
                graphene::Rect::new(64.0, 33.0, 192.0, 78.0),
            ),
        ] {
            let idle = wave_curve(&area, &art, steady, 0).unwrap();
            let active = wave_curve(&area, &art, beat, 0).unwrap();
            assert!(active.outline_width - idle.outline_width > 2.5);
            assert!(active.halo_opacity - idle.halo_opacity > 0.24);
            assert!(active.outline_opacity - idle.outline_opacity > 0.25);
            assert!(
                active
                    .segments
                    .iter()
                    .flatten()
                    .zip(idle.segments.iter().flatten())
                    .any(|(active, idle)| (active[0] - idle[0]).abs() > 2.0)
            );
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
    fn loud_wave_keeps_its_curves_and_strokes_inside_the_player() {
        let player = graphene::Rect::new(21.0, 112.0, 414.0, 375.0);
        let cover = graphene::Rect::new(41.0, 119.0, 362.0, 362.0);
        for frame in 0..64 {
            let motion = Motion {
                bands: [1.0; 3],
                energy: 1.0,
                pulse: 1.0,
                phase: frame as f32 * std::f32::consts::TAU / 64.0,
                ..Motion::default()
            };
            for index in 0..3 {
                let curve = wave_curve(&player, &cover, motion, index).expect("an arc fits");
                let half = curve.halo_width / 2.0;
                for &[x, y] in std::iter::once(&curve.start).chain(curve.segments.iter().flatten())
                {
                    let stroke = graphene::Rect::new(x - half, y - half, half * 2.0, half * 2.0);
                    assert!(player.contains_rect(&stroke));
                }
            }
        }
    }
}
