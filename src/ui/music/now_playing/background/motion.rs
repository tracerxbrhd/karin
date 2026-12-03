// SPDX-License-Identifier: GPL-3.0-or-later
//! Converts decoded samples into smoothly timed visual levels and onsets.

use std::f32::consts::TAU;

use crate::{playback::PresentedAudioSample, settings::NowPlayingWaveSync};

const SAMPLE_HOLD_US: i64 = 150_000;
const MAX_REST_US: i64 = 500_000;
const SNAP_THRESHOLD: f32 = 0.002;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Motion {
    pub(super) bands: [f32; 3],
    pub(super) pulses: [f32; 3],
    pub(super) phases: [f32; 3],
}

#[derive(Clone, Copy, Default)]
struct Onset {
    previous: f32,
    baseline: f32,
}

impl Onset {
    fn observe(&mut self, level: f32) -> f32 {
        let rise = level - self.previous;
        let prominence = level - self.baseline;
        let floor = self.baseline;
        self.previous = level;
        let smoothing = if prominence > 0.0 { 0.16 } else { 0.43 };
        self.baseline += prominence * smoothing;
        if rise < 0.017 + floor * 0.045 || prominence < 0.026 + floor * 0.05 {
            return 0.0;
        }
        ((rise * 3.2 + prominence * 1.55) / (0.68 + floor * 0.54)).min(1.0)
    }
}

#[derive(Default)]
pub(super) struct Animator {
    previous_frame: Option<i64>,
    last_sample: Option<(u64, i64)>,
    target: [f32; 3],
    onset: [Onset; 3],
    wave: bool,
    pulses: [f32; 3],
    phases: [f32; 3],
    rest_started: Option<i64>,
    drawn: Motion,
}

impl Animator {
    pub(super) fn frame(
        &mut self,
        frame_time: i64,
        sample: Option<PresentedAudioSample>,
        sync: Option<NowPlayingWaveSync>,
    ) -> Motion {
        self.rest_started = None;
        let seconds = self.elapsed_seconds(frame_time);
        if self.wave != sync.is_some() {
            self.pulses = [0.0; 3];
            self.phases = self.drawn.phases;
            self.onset = [Onset::default(); 3];
        }
        self.wave = sync.is_some();
        if self
            .last_sample
            .is_some_and(|(_, seen)| frame_time.saturating_sub(seen) > SAMPLE_HOLD_US)
        {
            // A missed read leaves the current targets alone. Only an aged
            // measurement begins a release and resets the onset reference.
            self.target = [0.0; 3];
            self.onset = [Onset::default(); 3];
        }
        let decay = (-seconds / 0.11).exp();
        self.pulses = self.pulses.map(|pulse| {
            let level = pulse * decay;
            if level < SNAP_THRESHOLD { 0.0 } else { level }
        });
        if let Some(sample) = sample
            && self
                .last_sample
                .is_none_or(|(last, _)| last != sample.revision)
        {
            let levels = sample.sample;
            self.last_sample = Some((sample.revision, frame_time));
            self.target =
                [levels.bass, levels.mid, levels.treble].map(|value| value.clamp(0.0, 1.0));
            if let Some(sync) = sync {
                self.observe_attacks(sync);
            }
        }

        self.draw(seconds, 0.14)
    }

    pub(super) fn rest(&mut self, frame_time: i64) -> Motion {
        let seconds = self.elapsed_seconds(frame_time);
        let started = *self.rest_started.get_or_insert_with(|| {
            self.last_sample = None;
            self.target = [0.0; 3];
            self.onset = [Onset::default(); 3];
            self.pulses = [0.0; 3];
            self.phases = self.drawn.phases;
            frame_time
        });
        if frame_time.saturating_sub(started) >= MAX_REST_US {
            self.drawn = Motion::default();
            self.phases = [0.0; 3];
            return self.drawn;
        }
        self.draw(seconds, 0.075)
    }

    fn elapsed_seconds(&mut self, frame_time: i64) -> f32 {
        let elapsed = self
            .previous_frame
            .replace(frame_time)
            .map_or(16_667, |previous| frame_time.saturating_sub(previous));
        elapsed.clamp(0, 100_000) as f32 * 0.000_001
    }

    fn observe_attacks(&mut self, sync: NowPlayingWaveSync) {
        let emphasized = match sync {
            NowPlayingWaveSync::All => None,
            NowPlayingWaveSync::Bass => Some(0),
            NowPlayingWaveSync::Mid => Some(1),
            NowPlayingWaveSync::Treble => Some(2),
        };
        for (index, onset) in self.onset.iter_mut().enumerate() {
            let level = self.target[index];
            let accent = if emphasized == Some(index) { 1.18 } else { 1.0 };
            // A large relative change within a quiet passage should still
            // be gentler than a similarly sharp strike at a higher level.
            let weight = 0.20 + 0.80 * level.sqrt();
            let attack = (onset.observe(level) * weight * accent).min(1.0);
            if attack > 0.08 && attack > 0.8 * self.pulses[index] {
                self.phases[index] += 0.22 + 0.54 * attack;
            }
            self.pulses[index] = self.pulses[index].max(attack);
        }
    }

    fn draw(&mut self, seconds: f32, release: f32) -> Motion {
        let level = |current, target| approach(current, target, seconds, 0.035, release);
        let mut drawn = Motion {
            bands: std::array::from_fn(|i| level(self.drawn.bands[i], self.target[i])),
            pulses: std::array::from_fn(|i| {
                approach(self.drawn.pulses[i], self.pulses[i], seconds, 0.023, 0.055)
            }),
            phases: std::array::from_fn(|i| {
                approach(self.drawn.phases[i], self.phases[i], seconds, 0.095, 0.095)
            }),
        };
        for (index, phase) in drawn.phases.iter_mut().enumerate() {
            if drawn.bands[index] == 0.0
                && drawn.pulses[index] == 0.0
                && self.target[index] == 0.0
                && self.pulses[index] == 0.0
            {
                *phase = 0.0;
                self.phases[index] = 0.0;
            } else if *phase >= TAU {
                *phase -= TAU;
                self.phases[index] -= TAU;
            }
        }
        self.drawn = drawn;
        drawn
    }
}

fn approach(current: f32, target: f32, seconds: f32, rise: f32, fall: f32) -> f32 {
    let delta = target - current;
    if delta.abs() < SNAP_THRESHOLD {
        return target;
    }
    let time_constant = if delta > 0.0 { rise } else { fall };
    current - delta * (-seconds / time_constant).exp_m1()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::AudioVisualizationSample;

    fn measurement(revision: u64, bass: f32, mid: f32, treble: f32) -> PresentedAudioSample {
        PresentedAudioSample {
            revision,
            sample: AudioVisualizationSample {
                energy: 0.5,
                bass,
                mid,
                treble,
            },
        }
    }

    #[test]
    fn band_preferences_emphasize_only_the_selected_contour() {
        let run = |sync| {
            let mut animator = Animator::default();
            for revision in 0..20 {
                animator.frame(
                    revision as i64 * 40_000,
                    Some(measurement(revision, 0.06, 0.06, 0.06)),
                    Some(sync),
                );
            }
            animator.frame(800_000, Some(measurement(20, 0.18, 0.18, 0.18)), Some(sync))
        };
        let original = run(NowPlayingWaveSync::All);
        for (index, sync) in [
            NowPlayingWaveSync::Bass,
            NowPlayingWaveSync::Mid,
            NowPlayingWaveSync::Treble,
        ]
        .into_iter()
        .enumerate()
        {
            let emphasized = run(sync);
            assert_eq!(emphasized.bands, original.bands);
            for contour in 0..3 {
                assert!(original.pulses[contour] > 0.0);
                if index == contour {
                    assert!(emphasized.pulses[contour] > original.pulses[contour]);
                    assert!(emphasized.phases[contour] > original.phases[contour]);
                } else {
                    assert_eq!(emphasized.pulses[contour], original.pulses[contour]);
                    assert_eq!(emphasized.phases[contour], original.phases[contour]);
                }
            }
        }
    }

    #[test]
    fn isolated_attacks_drive_their_own_contours_and_scale_with_level() {
        for attack in 0..3 {
            let run = |amplitude, energy| {
                let mut animator = Animator::default();
                let sync = Some(NowPlayingWaveSync::All);
                animator.frame(0, None, sync);
                let mut levels = [0.0; 3];
                levels[attack] = amplitude;
                let [bass, mid, treble] = levels;
                let mut sample = measurement(0, bass, mid, treble);
                sample.sample.energy = energy;
                animator.frame(40_000, Some(sample), sync)
            };
            let quiet = run(0.10, 0.10);
            let loud = run(0.60, 0.60);
            assert_eq!(quiet, run(0.10, 0.60));
            for contour in 0..3 {
                if contour == attack {
                    assert!(loud.bands[contour] > quiet.bands[contour]);
                    assert!(loud.pulses[contour] > quiet.pulses[contour]);
                    assert!(quiet.pulses[contour] > 0.0);
                    assert!(loud.phases[contour] > quiet.phases[contour]);
                } else {
                    assert_eq!(loud.bands[contour], 0.0);
                    assert_eq!(loud.pulses[contour], 0.0);
                    assert_eq!(loud.phases[contour], 0.0);
                }
            }
        }
    }

    #[test]
    fn smoothing_is_independent_of_refresh_rate_for_sustained_signal() {
        let signal = measurement(0, 0.35, 0.3, 0.1);
        let run = |interval: i64, frames: i64| {
            let mut animator = Animator::default();
            animator.frame(0, Some(signal), None);
            for index in 1..=frames {
                animator.frame(interval * index, Some(signal), None);
            }
            animator.drawn
        };
        let quick = run(10_000, 10);
        let slow = run(20_000, 5);
        assert!((quick.bands[0] - slow.bands[0]).abs() < 0.000_01);
    }

    #[test]
    fn spectrum_levels_stay_independent_and_release_to_silence() {
        let mut bass = Animator::default();
        let mut treble = Animator::default();
        let low = bass.frame(0, Some(measurement(0, 1.0, 0.0, 0.0)), None);
        let high = treble.frame(0, Some(measurement(0, 0.0, 0.0, 1.0)), None);
        assert!(low.bands[0] > 0.0 && high.bands[2] > 0.0);
        assert_eq!(low.bands[1..], [0.0; 2]);
        assert_eq!(high.bands[..2], [0.0; 2]);

        for frame in 1..=68 {
            bass.frame(frame * 16_667, None, None);
        }
        assert_eq!(bass.drawn, Motion::default());
    }

    #[test]
    fn distinct_attacks_pulse_smoothly_after_a_steady_passage() {
        let mut animator = Animator::default();
        let sync = Some(NowPlayingWaveSync::Bass);
        let quiet = measurement(0, 0.08, 0.1, 0.1);
        let loud = measurement(1, 0.76, 0.1, 0.1);
        animator.frame(0, Some(quiet), sync);
        let attack = animator.frame(16_667, Some(loud), sync);
        assert!(attack.pulses[0] > 0.45 && attack.phases[0] > 0.0);
        let target_phase = animator.phases[0];
        let second_frame = animator.frame(33_334, Some(loud), sync);
        assert!(second_frame.phases[0] > attack.phases[0] && second_frame.phases[0] < target_phase);
        for revision in 2..=23 {
            animator.frame(
                40_000 * revision as i64,
                Some(PresentedAudioSample { revision, ..loud }),
                sync,
            );
        }
        assert_eq!(animator.drawn.pulses, [0.0; 3]);
        assert_eq!(animator.drawn.phases[0], target_phase);
        animator.frame(
            960_000,
            Some(PresentedAudioSample {
                revision: 24,
                ..quiet
            }),
            sync,
        );
        assert!(
            animator
                .frame(
                    1_000_000,
                    Some(PresentedAudioSample {
                        revision: 25,
                        ..loud
                    }),
                    sync
                )
                .pulses[0]
                > 0.45
        );
    }

    #[test]
    fn duplicate_or_missing_reads_hold_levels_without_retriggering_a_pulse() {
        let mut animator = Animator::default();
        let sync = Some(NowPlayingWaveSync::All);
        let tone = measurement(0, 0.4, 0.3, 0.2);
        let first = animator.frame(0, Some(tone), sync);
        assert!(first.pulses[0] > 0.0);
        let target_phase = animator.phases;
        let phase = animator.frame(17_000, None, sync).phases[0];
        assert!(phase > first.phases[0] && phase < target_phase[0]);
        animator.frame(34_000, Some(tone), sync);
        assert_eq!(animator.phases, target_phase);
        assert_eq!(animator.target[0], tone.sample.bass);
        animator.frame(151_000, Some(tone), sync);
        assert_eq!(animator.target, [0.0; 3]);
        for revision in 1..=20 {
            let signal = PresentedAudioSample { revision, ..tone };
            animator.frame(160_000 + 40_000 * revision as i64, Some(signal), sync);
        }
        assert_eq!(animator.drawn.pulses, [0.0; 3]);
    }

    #[test]
    fn rest_releases_all_contours_immediately_and_settles_within_the_deadline() {
        let mut animator = Animator::default();
        let sync = Some(NowPlayingWaveSync::All);
        animator.frame(0, None, sync);
        let tone = measurement(1, 0.8, 0.5, 0.3);
        let active = animator.frame(40_000, Some(tone), sync);

        assert_eq!(animator.rest(40_000), active);
        assert_eq!(animator.target, [0.0; 3]);
        assert_eq!(animator.last_sample, None);
        let easing = animator.rest(56_667);
        for contour in 0..3 {
            assert!(easing.bands[contour] > 0.0);
            assert!(easing.bands[contour] < active.bands[contour]);
            assert!(easing.pulses[contour] > 0.0);
            assert!(easing.pulses[contour] < active.pulses[contour]);
            assert_eq!(easing.phases[contour], active.phases[contour]);
        }

        let deadline = 40_000 + MAX_REST_US;
        assert_eq!(animator.rest(deadline), Motion::default());
        assert_eq!(animator.rest(deadline + 16_667), Motion::default());

        let resumed = PresentedAudioSample {
            revision: 2,
            ..tone
        };
        assert!(
            animator
                .frame(deadline + 33_334, Some(resumed), sync)
                .pulses[0]
                > 0.0
        );
    }
}
