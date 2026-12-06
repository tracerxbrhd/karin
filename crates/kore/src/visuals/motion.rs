// SPDX-License-Identifier: GPL-3.0-or-later
//! Interpolates clocked measurements into a lightweight visual state.

use std::f32::consts::TAU;

use crate::audio_dsp::{PresentedAudioSample, WAVE_SECTORS};

const SAMPLE_HOLD_US: i64 = 150_000;
const MAX_REST_US: i64 = 500_000;
const SNAP_THRESHOLD: f32 = 0.002;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    pub bands: [f32; 3],
    pub wave: [f32; WAVE_SECTORS],
    pub pulse: f32,
    pub energy: f32,
    pub glow: f32,
    pub flow_phase: f32,
}

#[derive(Default)]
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
        if rise < 0.018 + floor * 0.045 || prominence < 0.025 + floor * 0.05 {
            return 0.0;
        }
        let weight = 0.22 + 0.78 * level.sqrt();
        ((rise * 3.2 + prominence * 1.55) * weight / (0.68 + floor * 0.54)).min(1.0)
    }
}

#[derive(Default)]
pub struct Animator {
    previous_frame: Option<i64>,
    last_sample: Option<(u64, i64)>,
    wave_enabled: bool,
    onset: Onset,
    glow_reference: f32,
    target: Motion,
    rest_started: Option<i64>,
    drawn: Motion,
}

impl Animator {
    pub fn frame(
        &mut self,
        frame_time: i64,
        sample: Option<PresentedAudioSample>,
        wave_enabled: bool,
    ) -> Motion {
        self.rest_started = None;
        let seconds = self.elapsed_seconds(frame_time);
        if self.wave_enabled != wave_enabled {
            self.wave_enabled = wave_enabled;
            self.last_sample = None;
            self.release();
        }
        if self
            .last_sample
            .is_some_and(|(_, seen)| frame_time.saturating_sub(seen) > SAMPLE_HOLD_US)
        {
            self.release();
        }
        self.target.pulse *= (-seconds / 0.12).exp();
        if self.target.pulse < SNAP_THRESHOLD {
            self.target.pulse = 0.0;
        }
        if let Some(sample) = sample
            && self
                .last_sample
                .is_none_or(|(last, _)| last != sample.revision)
        {
            let levels = sample.sample;
            self.last_sample = Some((sample.revision, frame_time));
            if wave_enabled {
                self.target.energy = levels.energy.clamp(0.0, 1.0);
                self.target.pulse = self
                    .target
                    .pulse
                    .max(self.onset.observe(self.target.energy));
                let local = levels.wave.map(|level| level.clamp(0.0, 1.0).sqrt());
                let average = local.iter().sum::<f32>() / WAVE_SECTORS as f32;
                let texture = local
                    .iter()
                    .map(|level| (level - average).abs())
                    .sum::<f32>()
                    / WAVE_SECTORS as f32;
                self.target.wave = local.map(|level| ((level - average) * 2.8).clamp(-1.0, 1.0));
                // A held note can light the contour on its own. Variation
                // within the envelope and rises over several measurements
                // add light independently of the short attack detector.
                let difference = self.target.energy - self.glow_reference;
                self.glow_reference += difference * 0.095;
                self.target.glow =
                    (0.80 * self.target.energy + 0.88 * difference.max(0.0) + 2.0 * texture)
                        .min(1.0);
            } else {
                self.target.bands =
                    [levels.bass, levels.mid, levels.treble].map(|level| level.clamp(0.0, 1.0));
            }
        }
        self.draw(seconds, 0.14, 0.29)
    }

    pub fn rest(&mut self, frame_time: i64) -> Motion {
        let seconds = self.elapsed_seconds(frame_time);
        let started = *self.rest_started.get_or_insert(frame_time);
        self.last_sample = None;
        self.release();
        if frame_time.saturating_sub(started) >= MAX_REST_US {
            self.drawn = Motion::default();
            return self.drawn;
        }
        self.draw(seconds, 0.075, 0.078)
    }

    fn release(&mut self) {
        self.target = Motion::default();
        self.onset = Onset::default();
        self.glow_reference = 0.0;
    }

    fn elapsed_seconds(&mut self, frame_time: i64) -> f32 {
        let elapsed = self
            .previous_frame
            .replace(frame_time)
            .map_or(16_667, |previous| frame_time.saturating_sub(previous));
        elapsed.clamp(0, 100_000) as f32 * 0.000_001
    }

    fn draw(&mut self, seconds: f32, release: f32, glow_release: f32) -> Motion {
        let follow = |current: f32, target: f32, attack: f32, fall: f32| {
            let delta = target - current;
            if delta.abs() < SNAP_THRESHOLD {
                return target;
            }
            let time_constant = if target.abs() > current.abs() {
                attack
            } else {
                fall
            };
            current - delta * (-seconds / time_constant).exp_m1()
        };
        let energy = follow(self.drawn.energy, self.target.energy, 0.038, release);
        let drive = (self.target.energy - 0.035).max(0.0);
        let speed = 0.68 * drive.sqrt() + 2.35 * drive;
        let flow_phase = if energy == 0.0 {
            0.0
        } else {
            (self.drawn.flow_phase + seconds * speed).rem_euclid(TAU)
        };
        self.drawn = Motion {
            bands: std::array::from_fn(|i| {
                follow(self.drawn.bands[i], self.target.bands[i], 0.035, release)
            }),
            wave: std::array::from_fn(|i| {
                follow(
                    self.drawn.wave[i],
                    self.target.wave[i],
                    0.052,
                    release.min(0.082),
                )
            }),
            energy,
            pulse: follow(self.drawn.pulse, self.target.pulse, 0.023, 0.062),
            glow: follow(self.drawn.glow, self.target.glow, 0.12, glow_release),
            flow_phase,
        };
        self.drawn
    }
}

pub fn spectrum_level(amplitude: f32) -> f32 {
    0.07 + 0.93 * amplitude.sqrt()
}

pub struct WaveAppearance {
    pub expansion: f32,
    pub flow: f32,
    pub phase: f32,
    pub halo_width: f32,
    pub glow: f32,
    pub core_width: f32,
    pub core_opacity: f32,
}

impl WaveAppearance {
    pub fn new(motion: Motion, max_halo_width: f32) -> Self {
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

pub fn waveform_at(wave: &[f32; WAVE_SECTORS], cycle: f32) -> f32 {
    let position = (cycle * WAVE_SECTORS as f32).rem_euclid(WAVE_SECTORS as f32);
    let first = position.floor() as usize % WAVE_SECTORS;
    let next = (first + 1) % WAVE_SECTORS;
    let t = position.fract();
    let blend = t * t * (3.0 - 2.0 * t);
    wave[first] + (wave[next] - wave[first]) * blend
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_dsp::AudioVisualizationSample;

    fn measurement(revision: u64, energy: f32) -> PresentedAudioSample {
        PresentedAudioSample {
            revision,
            sample: AudioVisualizationSample {
                energy,
                bass: 0.4,
                mid: 0.3,
                treble: 0.2,
                wave: [energy * 0.15; WAVE_SECTORS],
            },
        }
    }

    #[test]
    fn local_shape_tracks_when_an_attack_occurred_and_ignores_frequency_bands() {
        let measure = |sector, loudness| {
            let mut sample = measurement(1, loudness);
            sample.sample.wave[sector] = loudness;
            let mut animator = Animator::default();
            animator.frame(0, Some(sample), true);
            animator.frame(16_667, Some(sample), true)
        };
        let early = measure(2, 0.85);
        let late = measure(8, 0.85);
        assert!(early.wave[2] > 0.30 && late.wave[8] > 0.30);
        assert!(early.wave[8] < 0.0 && late.wave[2] < 0.0);
        assert_eq!(early.wave[2], late.wave[8]);
        assert_eq!(early.pulse, late.pulse);
        assert!(early.wave[2] > measure(2, 0.18).wave[2]);
        assert_eq!(early.bands, [0.0; 3]);
    }

    #[test]
    fn spectrum_follows_only_frequency_levels() {
        let mut sample = measurement(1, 0.85);
        sample.sample.wave[0] = 1.0;
        let mut animator = Animator::default();
        let spectrum = animator.frame(0, Some(sample), false);
        assert!(spectrum.bands[0] > spectrum.bands[1] && spectrum.bands[1] > spectrum.bands[2]);
        assert_eq!(spectrum.wave, [0.0; WAVE_SECTORS]);
        assert_eq!(spectrum.pulse, 0.0);
        assert_eq!(spectrum.energy, 0.0);
        assert_eq!(spectrum.glow, 0.0);
        assert_eq!(spectrum.flow_phase, 0.0);
        let wave = animator.frame(17_000, Some(sample), true);
        assert!(wave.wave[0] > 0.0 && wave.bands[0] < spectrum.bands[0]);
    }

    #[test]
    fn only_a_fresh_attack_retriggers_a_pulse() {
        let mut animator = Animator::default();
        let mut revision = 1;
        for ms in (0..640).step_by(16) {
            animator.frame(ms * 1_000, Some(measurement(revision, 0.12)), true);
            revision += 1;
        }
        assert!(animator.drawn.pulse < 0.015);
        let hit = measurement(revision, 0.72);
        let first = animator.frame(640_000, Some(hit), true);
        assert!(first.pulse > 0.3);
        animator.frame(656_000, None, true);
        assert_eq!(animator.target.energy, 0.72);
        let target_pulse = animator.target.pulse;
        animator.frame(672_000, Some(hit), true);
        assert!(animator.target.pulse < target_pulse);
        for time in (688_000..1_200_000).step_by(16_000) {
            animator.frame(time, Some(hit), true);
        }
        assert_eq!(animator.drawn.pulse, 0.0);
        assert!(animator.drawn.energy < 0.06);
    }

    #[test]
    fn sustained_shape_is_interpolated_independently_of_display_rate() {
        let mut sample = measurement(1, 0.4);
        sample.sample.wave[3] = 0.22;
        let values = |step| {
            let mut animator = Animator::default();
            animator.frame(0, Some(sample), true);
            for time in (step..=120_000).step_by(step as usize) {
                animator.frame(time, Some(sample), true);
            }
            animator.drawn
        };
        let sixty = values(20_000);
        let fast = values(10_000);
        assert!((sixty.energy - fast.energy).abs() < 0.002);
        assert!((sixty.wave[3] - fast.wave[3]).abs() < 0.002);
        assert!((sixty.flow_phase - fast.flow_phase).abs() < 0.002);
    }

    #[test]
    fn sustained_tone_and_gradual_swell_move_and_light_the_wave_without_attacks() {
        let mut animator = Animator::default();
        let mut advance = |frame: i64, level| {
            animator.frame(
                frame * 40_000,
                Some(measurement(frame as u64 + 1, level)),
                true,
            )
        };
        for frame in 0..31 {
            advance(frame, 0.29);
        }
        let steady = advance(31, 0.29);
        let later = advance(32, 0.29);
        assert_eq!(later.pulse, 0.0);
        assert!(later.glow > 0.22);
        assert!(later.flow_phase > steady.flow_phase);
        let mut swell = later;
        for frame in 33..85 {
            swell = advance(frame, 0.29 + (frame - 32) as f32 * 0.009);
            assert_eq!(swell.pulse, 0.0);
        }
        assert!(swell.glow > later.glow + 0.30);
        for frame in 85..145 {
            swell = advance(frame, 0.0);
        }
        assert_eq!(swell, Motion::default());
    }

    #[test]
    fn pause_releases_shape_and_spectrum_to_a_fixed_rest_state() {
        let mut sample = measurement(1, 0.8);
        sample.sample.wave[4] = 0.8;
        for wave_enabled in [false, true] {
            let mut animator = Animator::default();
            let active = animator.frame(0, Some(sample), wave_enabled);
            let easing = animator.rest(16_000);
            if wave_enabled {
                assert!(easing.wave[4] < active.wave[4] && easing.wave[4] > 0.0);
                assert!(easing.pulse < active.pulse && easing.pulse > 0.0);
                assert!(easing.glow < active.glow && easing.glow > 0.0);
                assert_eq!(easing.flow_phase, active.flow_phase);
            } else {
                assert!(easing.bands[0] < active.bands[0] && easing.bands[0] > 0.0);
            }
            assert_eq!(animator.rest(516_000), Motion::default());
            assert_eq!(animator.rest(646_000), Motion::default());
            assert_ne!(
                animator.frame(662_000, Some(sample), wave_enabled),
                Motion::default()
            );
        }
    }

    #[test]
    fn the_spectrum_has_a_short_quiet_baseline() {
        assert!((0.05..0.10).contains(&spectrum_level(0.0)));
        assert!(spectrum_level(0.1) > spectrum_level(0.0));
        assert_eq!(spectrum_level(1.0), 1.0);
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
