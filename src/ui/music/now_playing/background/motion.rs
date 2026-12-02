// SPDX-License-Identifier: GPL-3.0-or-later
//! Converts decoded samples into smoothly timed visual levels and onsets.

use std::f32::consts::TAU;

use crate::{playback::PresentedAudioSample, settings::NowPlayingWaveSync};

const SAMPLE_HOLD_US: i64 = 150_000;
const SNAP_THRESHOLD: f32 = 0.002;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Motion {
    pub(super) bands: [f32; 3],
    pub(super) energy: f32,
    pub(super) pulse: f32,
    pub(super) phase: f32,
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
    target: [f32; 4],
    onset: [Onset; 4],
    sync: Option<NowPlayingWaveSync>,
    pulse: f32,
    phase: f32,
    drawn: Motion,
}

impl Animator {
    pub(super) fn frame(
        &mut self,
        frame_time: i64,
        sample: Option<PresentedAudioSample>,
        sync: Option<NowPlayingWaveSync>,
    ) -> Motion {
        let elapsed = self
            .previous_frame
            .replace(frame_time)
            .map_or(16_667, |previous| frame_time.saturating_sub(previous));
        let seconds = elapsed.clamp(0, 100_000) as f32 * 0.000_001;
        if self.sync != sync {
            self.sync = sync;
            self.pulse = 0.0;
            self.phase = self.drawn.phase;
        }
        if self
            .last_sample
            .is_some_and(|(_, seen)| frame_time.saturating_sub(seen) > SAMPLE_HOLD_US)
        {
            // A missed read leaves the current targets alone. Only an aged
            // measurement begins a release and resets the onset reference.
            self.target = [0.0; 4];
            self.onset = [Onset::default(); 4];
        }
        self.pulse *= (-seconds / 0.11).exp();
        if self.pulse < SNAP_THRESHOLD {
            self.pulse = 0.0;
        }
        if let Some(sample) = sample
            && self
                .last_sample
                .is_none_or(|(last, _)| last != sample.revision)
        {
            let levels = sample.sample;
            self.last_sample = Some((sample.revision, frame_time));
            self.target = [levels.bass, levels.mid, levels.treble, levels.energy]
                .map(|value| value.clamp(0.0, 1.0));
            if let Some(sync) = sync {
                let [bass, mid, treble, energy] =
                    std::array::from_fn(|index| self.onset[index].observe(self.target[index]));
                let attack = match sync {
                    NowPlayingWaveSync::All => bass.max(mid).max(treble).max(0.78 * energy),
                    NowPlayingWaveSync::Bass => bass,
                    NowPlayingWaveSync::Mid => mid,
                    NowPlayingWaveSync::Treble => treble,
                };
                if attack > 0.08 && attack > 0.8 * self.pulse {
                    self.phase += 0.22 + 0.54 * attack;
                }
                self.pulse = self.pulse.max(attack);
            }
        }

        let level = |current, target| approach(current, target, seconds, 0.035, 0.14);
        let mut drawn = Motion {
            bands: std::array::from_fn(|i| level(self.drawn.bands[i], self.target[i])),
            energy: level(self.drawn.energy, self.target[3]),
            pulse: approach(self.drawn.pulse, self.pulse, seconds, 0.023, 0.055),
            phase: approach(self.drawn.phase, self.phase, seconds, 0.095, 0.095),
        };
        if drawn.energy == 0.0 && drawn.bands == [0.0; 3] && drawn.pulse == 0.0 {
            drawn.phase = 0.0;
            self.phase = 0.0;
        } else if drawn.phase >= TAU {
            self.phase -= TAU;
            drawn.phase -= TAU;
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
    fn band_preferences_change_which_attacks_drive_the_wave() {
        for (index, sync) in [
            NowPlayingWaveSync::Bass,
            NowPlayingWaveSync::Mid,
            NowPlayingWaveSync::Treble,
        ]
        .into_iter()
        .enumerate()
        {
            for attack in 0..3 {
                let mut animator = Animator::default();
                for revision in 0..20 {
                    animator.frame(
                        revision as i64 * 40_000,
                        Some(measurement(revision, 0.1, 0.1, 0.1)),
                        Some(sync),
                    );
                }
                let mut levels = [0.1; 3];
                levels[attack] = 0.64;
                let [bass, mid, treble] = levels;
                let drawn = animator.frame(
                    800_000,
                    Some(measurement(20, bass, mid, treble)),
                    Some(sync),
                );
                if index == attack {
                    assert!(drawn.pulse > 0.30);
                } else {
                    assert_eq!(drawn.pulse, 0.0);
                }
            }
        }
    }

    #[test]
    fn all_frequencies_reacts_to_an_isolated_high_frequency_attack() {
        let mut animator = Animator::default();
        let sync = Some(NowPlayingWaveSync::All);
        for sample in 0..20 {
            animator.frame(
                sample * 40_000,
                Some(measurement(sample as u64, 0.3, 0.3, 0.02)),
                sync,
            );
        }
        let drawn = animator.frame(800_000, Some(measurement(20, 0.3, 0.3, 0.44)), sync);
        assert!(drawn.pulse > 0.30);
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
        assert_eq!(low.energy, high.energy);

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
        assert!(attack.pulse > 0.45 && attack.phase > 0.0);
        let target_phase = animator.phase;
        let second_frame = animator.frame(33_334, Some(loud), sync);
        assert!(second_frame.phase > attack.phase && second_frame.phase < target_phase);
        for revision in 2..=23 {
            animator.frame(
                40_000 * revision as i64,
                Some(PresentedAudioSample { revision, ..loud }),
                sync,
            );
        }
        assert_eq!(animator.drawn.pulse, 0.0);
        assert_eq!(animator.drawn.phase, target_phase);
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
                .pulse
                > 0.45
        );
    }

    #[test]
    fn duplicate_or_missing_reads_hold_levels_without_retriggering_a_pulse() {
        let mut animator = Animator::default();
        let sync = Some(NowPlayingWaveSync::All);
        let tone = measurement(0, 0.4, 0.3, 0.2);
        let first = animator.frame(0, Some(tone), sync);
        assert!(first.pulse > 0.0);
        let target_phase = animator.phase;
        let phase = animator.frame(17_000, None, sync).phase;
        assert!(phase > first.phase && phase < target_phase);
        animator.frame(34_000, Some(tone), sync);
        assert_eq!(animator.phase, target_phase);
        assert_eq!(animator.target[0], tone.sample.bass);
        animator.frame(151_000, Some(tone), sync);
        assert_eq!(animator.target, [0.0; 4]);
        for revision in 1..=20 {
            let signal = PresentedAudioSample { revision, ..tone };
            animator.frame(160_000 + 40_000 * revision as i64, Some(signal), sync);
        }
        assert_eq!(animator.drawn.pulse, 0.0);
    }
}
