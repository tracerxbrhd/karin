// SPDX-License-Identifier: GPL-3.0-or-later
//! Paints decor from three measured band envelopes and overall energy.

use gtk::{gdk, graphene, gsk, prelude::*};

use crate::{playback::AudioVisualizationSample, settings::NowPlayingVisualization};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Motion {
    bands: [f32; 3],
    energy: f32,
    phase: f32,
}

impl Motion {
    pub(super) fn follow(self, sample: Option<AudioVisualizationSample>) -> Self {
        let target = sample.map_or([0.0; 4], |sample| {
            [sample.bass, sample.mid, sample.treble, sample.energy]
                .map(|level| level.clamp(0.0, 1.0))
        });
        let bands = std::array::from_fn(|band| follow(self.bands[band], target[band]));
        let energy = follow(self.energy, target[3]);
        if energy == 0.0 && bands == [0.0; 3] {
            return Self::default();
        }
        let phase = if target[3] > 0.002 {
            (self.phase + 0.055 + target[3].sqrt() * 0.06) % std::f32::consts::TAU
        } else {
            self.phase
        };
        Self {
            bands,
            energy,
            phase,
        }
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
        match mode {
            NowPlayingVisualization::Off => {}
            NowPlayingVisualization::Wave => self.wave(snapshot, bounds, artwork, colors),
            NowPlayingVisualization::Spectrum => self.spectrum(snapshot, bounds, artwork, colors),
        }
    }

    fn wave(
        self,
        snapshot: &gtk::Snapshot,
        bounds: &graphene::Rect,
        artwork: &graphene::Rect,
        colors: [gdk::RGBA; 3],
    ) {
        let cx = artwork.x() + artwork.width() / 2.0;
        let cy = artwork.y() + artwork.height() / 2.0;
        let gain = self.energy.sqrt();
        for (index, color) in colors.into_iter().enumerate() {
            let band = self.bands[index].sqrt();
            if band == 0.0 {
                continue;
            }
            let index = index as f32;
            let spread = 8.0 + index * 6.0;
            let rx = (artwork.width() / 2.0 + spread + 23.0 * gain).min(bounds.width() * 0.48);
            let ry = (artwork.height() / 2.0 + spread + 19.0 * gain).min(bounds.height() * 0.37);
            let phase = self.phase * (1.0 + index * 0.09) + index * 1.4;
            let points = std::array::from_fn::<_, 8, _>(|point| {
                let angle = point as f32 * std::f32::consts::TAU / 8.0;
                let drift = (angle * 2.0 + phase).sin() * (0.08 + 0.24 * band);
                let detail = (angle * 3.0 - phase).cos() * gain * 0.09;
                let scale = 1.0 + drift + detail;
                [cx + angle.cos() * rx * scale, cy + angle.sin() * ry * scale]
            });
            let path = closed_curve(&points);
            let halo = gsk::Stroke::new(8.0 + 14.0 * band);
            let outline = gsk::Stroke::new(1.7 + 4.0 * band);
            snapshot.append_stroke(&path, &halo, &with_alpha(color, 0.16 * band));
            snapshot.append_stroke(&path, &outline, &with_alpha(color, 0.78 * band));
        }
    }

    fn spectrum(
        self,
        snapshot: &gtk::Snapshot,
        bounds: &graphene::Rect,
        artwork: &graphene::Rect,
        colors: [gdk::RGBA; 3],
    ) {
        let gap = 9.0;
        let baseline = (artwork.y() + artwork.height() * 0.88).min(bounds.height() * 0.76);
        let height = (artwork.height() * 0.77).min(bounds.height() * 0.44);
        let left = artwork.x() - gap;
        let right = artwork.x() + artwork.width() + gap;
        for (edge, room, direction) in [(left, left, -1.0), (right, bounds.width() - right, 1.0)] {
            let width = room.min(bounds.width() * 0.23) - gap;
            if width < 15.0 {
                continue;
            }
            let spacing = (width * 0.07).clamp(2.0, 13.0);
            let bar = (width - spacing * 2.0) / 3.0;
            for (index, (amplitude, color)) in self.bands.into_iter().zip(colors).enumerate() {
                let level = amplitude.sqrt();
                if level == 0.0 {
                    continue;
                }
                let length = height * level;
                let center = edge + direction * (bar / 2.0 + index as f32 * (bar + spacing));
                let y = baseline - length;
                let rect = graphene::Rect::new(center - bar / 2.0, y, bar, length);
                snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(
                    rect,
                    (bar * 0.28).min(length / 2.0),
                ));
                snapshot.append_linear_gradient(
                    &rect,
                    &graphene::Point::new(center, y),
                    &graphene::Point::new(center, baseline),
                    &[
                        gsk::ColorStop::new(0.0, with_alpha(color, 0.61 * level)),
                        gsk::ColorStop::new(0.32, with_alpha(color, 0.33 * level)),
                        gsk::ColorStop::new(1.0, with_alpha(color, 0.04 * level)),
                    ],
                );
                snapshot.pop();
            }
        }
    }
}

fn follow(current: f32, target: f32) -> f32 {
    let delta = target - current;
    if delta.abs() < 0.002 {
        target
    } else {
        current + delta * if delta > 0.0 { 0.59 } else { 0.20 }
    }
}

fn with_alpha(mut color: gdk::RGBA, opacity: f32) -> gdk::RGBA {
    color.set_alpha(opacity);
    color
}

fn closed_curve(points: &[[f32; 2]; 8]) -> gsk::Path {
    let builder = gsk::PathBuilder::new();
    builder.move_to(points[0][0], points[0][1]);
    for (index, from) in points.iter().enumerate() {
        let size = points.len();
        let to = points[(index + 1) % size];
        let previous = points[(index + size - 1) % size];
        let following = points[(index + 2) % size];
        builder.cubic_to(
            from[0] + (to[0] - previous[0]) / 6.0,
            from[1] + (to[1] - previous[1]) / 6.0,
            to[0] - (following[0] - from[0]) / 6.0,
            to[1] - (following[1] - from[1]) / 6.0,
            to[0],
            to[1],
        );
    }
    builder.close();
    builder.to_path()
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
