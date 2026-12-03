// SPDX-License-Identifier: GPL-3.0-or-later
//! Paints compact audio visualization in Karin Mini's existing content area.

use std::f32::consts::TAU;

use gtk::{gdk, graphene, gsk, prelude::*};

use crate::settings::NowPlayingVisualization;

use super::{motion::Motion, visualization::with_alpha};

const FREQUENCIES: [f32; 3] = [1.35, 2.15, 3.25];
const CURVE_STEPS: u8 = 18;

impl Motion {
    pub(super) fn snapshot_compact(
        self,
        snapshot: &gtk::Snapshot,
        mode: NowPlayingVisualization,
        bounds: &graphene::Rect,
        artwork: &graphene::Rect,
        wave_area: Option<&graphene::Rect>,
        colors: [gdk::RGBA; 3],
    ) {
        match mode {
            NowPlayingVisualization::Wave => {
                let Some(area) = wave_area.and_then(|area| area.intersection(bounds)) else {
                    return;
                };
                if area.width() < 36.0 || area.height() < 16.0 {
                    return;
                }
                snapshot.push_clip(&area);
                for (band, color) in colors.into_iter().enumerate() {
                    let trace = Trace::new(self, band, &area);
                    let path = trace.path(area.x() + 2.0, area.width() - 4.0);
                    let stroke = gsk::Stroke::new(trace.width);
                    stroke.set_line_cap(gsk::LineCap::Round);
                    snapshot.append_stroke(&path, &stroke, &with_alpha(color, trace.opacity));
                }
                snapshot.pop();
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
                snapshot.push_clip(bounds);
                self.bars(
                    snapshot,
                    &region,
                    colors.map(|color| with_alpha(color, 0.60)),
                    false,
                );
                snapshot.pop();
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Trace {
    baseline: f32,
    amplitude: f32,
    frequency: f32,
    phase: f32,
    width: f32,
    opacity: f32,
}

impl Trace {
    fn new(motion: Motion, band: usize, area: &graphene::Rect) -> Self {
        let level = motion.bands[band].clamp(0.0, 1.0).sqrt();
        let pulse = motion.pulses[band].clamp(0.0, 1.0);
        let lane = area.height() / 3.0;
        let drive = 0.58 * level + 0.42 * pulse;
        Self {
            baseline: area.y() + lane * (band as f32 + 0.5),
            amplitude: (lane * 0.30).min(3.2) * drive,
            frequency: TAU * FREQUENCIES[band],
            phase: motion.phases[band],
            width: 0.9 + 0.34 * level + 0.24 * pulse,
            opacity: 0.33 + 0.39 * level + 0.25 * pulse,
        }
    }

    fn sample(self, position: f32) -> (f32, f32) {
        let (sine, cosine) = (self.frequency * position - self.phase).sin_cos();
        // Pin both ends to the lane. The derivative lets the curve stay
        // smooth at each Bézier knot, even across a loud high-frequency pulse.
        let envelope = 4.0 * position * (1.0 - position);
        let slope = self.frequency * cosine * envelope + sine * 4.0 * (1.0 - 2.0 * position);
        (
            self.baseline + self.amplitude * sine * envelope,
            self.amplitude * slope,
        )
    }

    fn path(self, x: f32, width: f32) -> gsk::Path {
        let curve = gsk::PathBuilder::new();
        curve.move_to(x, self.baseline);
        if self.amplitude == 0.0 {
            curve.line_to(x + width, self.baseline);
        } else {
            let step = 1.0 / f32::from(CURVE_STEPS);
            let handle = step / 3.0;
            let (mut y, mut slope) = self.sample(0.0);
            let mut start = x;
            for index in 1..=CURVE_STEPS {
                let position = f32::from(index) / f32::from(CURVE_STEPS);
                let end = x + width * position;
                let (next_y, next_slope) = self.sample(position);
                curve.cubic_to(
                    start + width * handle,
                    y + slope * handle,
                    end - width * handle,
                    next_y - next_slope * handle,
                    end,
                    next_y,
                );
                y = next_y;
                slope = next_slope;
                start = end;
            }
        }
        curve.to_path()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mini_wave_has_three_visible_flat_traces_while_quiet() {
        let area = graphene::Rect::new(220.0, 10.0, 96.0, 30.0);
        let traces =
            std::array::from_fn::<_, 3, _>(|band| Trace::new(Motion::default(), band, &area));
        assert_eq!(traces.map(|trace| trace.baseline), [15.0, 25.0, 35.0]);
        for trace in traces {
            assert!(trace.opacity >= 0.3);
            assert_eq!(trace.sample(0.5), (trace.baseline, 0.0));
        }
    }

    #[test]
    fn mini_wave_pulses_remain_independent_and_inside_their_lanes() {
        let area = graphene::Rect::new(220.0, 10.0, 96.0, 30.0);
        let steady = Motion {
            bands: [0.8, 0.5, 0.7],
            ..Motion::default()
        };
        let accent = Motion {
            pulses: [0.0, 0.0, 1.0],
            phases: [0.0, 0.0, 1.4],
            ..steady
        };
        for band in [0, 1] {
            assert_eq!(
                Trace::new(steady, band, &area),
                Trace::new(accent, band, &area)
            );
        }
        let high = Trace::new(accent, 2, &area);
        let prior = Trace::new(steady, 2, &area);
        assert!(high.amplitude > prior.amplitude && high.opacity > prior.opacity);
        assert_ne!(high.sample(0.45), prior.sample(0.45));
        for band in 0..3 {
            let trace = Trace::new(accent, band, &area);
            assert_eq!(trace.sample(0.0).0, trace.baseline);
            assert_eq!(trace.sample(1.0).0, trace.baseline);
            assert!(trace.amplitude + trace.width / 2.0 < area.height() / 6.0);
        }
    }
}
