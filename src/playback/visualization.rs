// SPDX-License-Identifier: GPL-3.0-or-later
//! Short-lived numeric measurements of the existing decoded playback stream.

use gst::prelude::*;
use gstreamer as gst;
use std::{
    cell::OnceCell,
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const WINDOW_MS: u32 = 40;
const MAX_AGE: Duration = Duration::from_millis(250);
const MAX_SINK_LEAD: Duration = Duration::from_millis(400);
const HISTORY_LIMIT: usize = 16;
const MAX_BUFFER_BYTES: usize = 1024 * 1024;
const CHANNELS_MEASURED: usize = 2;
const WAVE_BLOCKS_PER_WINDOW: usize = 4;
pub(crate) const WAVE_SECTORS: usize = 12;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct AudioVisualizationSample {
    pub(crate) energy: f32,
    pub(crate) bass: f32,
    pub(crate) mid: f32,
    pub(crate) treble: f32,
    /// Energy in consecutive short pieces of the decoded signal, oldest first.
    pub(crate) wave: [f32; WAVE_SECTORS],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PresentedAudioSample {
    pub(crate) revision: u64,
    pub(crate) sample: AudioVisualizationSample,
}

#[derive(Clone, Default)]
pub(crate) struct AudioVisualization(Arc<Mutex<VisualizationState>>);

/// One mapped presentation's request for the shared measurements.
pub(crate) struct AudioVisualizationSubscription(AudioVisualization);

#[derive(Default)]
struct VisualizationState {
    subscribers: usize,
    epoch: u64,
    revision: u64,
    history: VecDeque<(Instant, PresentedAudioSample)>,
}

impl PartialEq for AudioVisualization {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl AudioVisualization {
    pub(crate) fn subscribe(&self) -> AudioVisualizationSubscription {
        let mut state = self.state();
        if state.subscribers == 0 {
            state.clear();
        }
        state.subscribers += 1;
        AudioVisualizationSubscription(self.clone())
    }

    #[cfg(test)]
    pub(crate) fn subscriber_count(&self) -> usize {
        self.state().subscribers
    }

    #[cfg(test)]
    pub(crate) fn sample(&self) -> Option<AudioVisualizationSample> {
        self.sample_at(Instant::now())
    }

    #[cfg(test)]
    fn sample_at(&self, now: Instant) -> Option<AudioVisualizationSample> {
        self.presented_at(now).map(|presented| presented.sample)
    }

    fn presented_at(&self, now: Instant) -> Option<PresentedAudioSample> {
        let state = self.0.try_lock().ok()?;
        if state.subscribers == 0 {
            return None;
        }
        let &(due, sample) = state
            .history
            .iter()
            .filter(|(due, _)| *due <= now)
            .max_by_key(|(due, _)| *due)?;
        (now.duration_since(due) <= MAX_AGE).then_some(sample)
    }

    fn state(&self) -> MutexGuard<'_, VisualizationState> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn epoch(&self) -> Option<u64> {
        let state = self.state();
        (state.subscribers != 0).then_some(state.epoch)
    }

    fn retire(&self, epoch: u64) {
        let mut state = self.state();
        if state.epoch == epoch {
            state.clear();
        }
    }

    fn publish(&self, epoch: u64, due: Instant, sample: AudioVisualizationSample) {
        // Measurements are best-effort. The streaming thread never waits for UI
        // reads or for the worker to retire a request.
        if let Ok(mut state) = self.0.try_lock()
            && state.subscribers != 0
            && state.epoch == epoch
        {
            if state.history.len() == HISTORY_LIMIT {
                state.history.pop_front();
            }
            state.revision = state.revision.wrapping_add(1);
            let presented = PresentedAudioSample {
                revision: state.revision,
                sample,
            };
            state.history.push_back((due, presented));
        }
    }
}

impl AudioVisualizationSubscription {
    pub(crate) fn presented_sample(&self) -> Option<PresentedAudioSample> {
        self.0.presented_at(Instant::now())
    }

    #[cfg(test)]
    pub(crate) fn sample(&self) -> Option<AudioVisualizationSample> {
        self.presented_sample().map(|presented| presented.sample)
    }
}

impl Drop for AudioVisualizationSubscription {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.subscribers -= 1;
        if state.subscribers == 0 {
            state.clear();
        }
    }
}

impl VisualizationState {
    fn clear(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.history.clear();
    }
}

pub(super) struct AudioTap {
    destination: AudioVisualization,
    probe: Option<(u64, gst::Pad, gst::PadProbeId)>,
}

impl AudioTap {
    pub(super) fn new(destination: AudioVisualization) -> Self {
        Self {
            destination,
            probe: None,
        }
    }

    pub(super) fn set_playing(&mut self, player: &gst::Element, playing: bool) {
        let epoch = playing.then(|| self.destination.epoch()).flatten();
        if epoch == self.probe.as_ref().map(|(epoch, _, _)| *epoch) {
            return;
        }
        self.detach();
        let Some(epoch) = epoch else {
            return;
        };
        // After preroll, playbin's getter returns the actual audio sink. Read
        // from its input after playbin's queue, with no change to the pipeline.
        let Some(pad) = player
            .property::<Option<gst::Element>>("audio-sink")
            .and_then(|sink| sink.static_pad("sink"))
        else {
            return;
        };
        let destination = self.destination.clone();
        let stream = Mutex::new(StreamAnalysis::default());
        self.probe = pad
            .add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
                if let Some(buffer) = info.buffer()
                    && let Ok(mut stream) = stream.try_lock()
                {
                    let clock = OnceCell::new();
                    stream.observe(pad, buffer, |sample, center_ns| {
                        let (observed_at, timeline) = clock
                            .get_or_init(|| (Instant::now(), StreamClock::for_buffer(pad, buffer)));
                        let due = presentation_due(*observed_at, timeline.as_ref(), center_ns);
                        destination.publish(epoch, due, sample);
                    });
                }
                gst::PadProbeReturn::Ok
            })
            .map(|probe| (epoch, pad, probe));
    }

    fn detach(&mut self) {
        if let Some((epoch, pad, probe)) = self.probe.take() {
            self.destination.retire(epoch);
            pad.remove_probe(probe);
        }
    }
}

struct StreamClock {
    pts: gst::ClockTime,
    segment: gst::FormattedSegment<gst::ClockTime>,
    running_time: gst::ClockTime,
}

impl StreamClock {
    fn for_buffer(pad: &gst::Pad, buffer: &gst::BufferRef) -> Option<Self> {
        let segment = pad.sticky_event::<gst::event::Segment>(0)?;
        Some(Self {
            pts: buffer.pts()?,
            segment: segment.segment().downcast_ref::<gst::ClockTime>()?.clone(),
            running_time: pad.parent_element()?.current_running_time()?,
        })
    }

    fn delta(&self, center_ns: i64) -> Option<(bool, Duration)> {
        // A window can finish soon after this buffer starts. Its center then
        // belongs to the preceding buffer, even though its energy is known now.
        let offset = gst::ClockTime::from_nseconds(center_ns.unsigned_abs());
        let timestamp = if center_ns < 0 {
            self.pts.checked_sub(offset)?
        } else {
            self.pts.checked_add(offset)?
        };
        let due = self.segment.to_running_time(timestamp)?.nseconds();
        let now = self.running_time.nseconds();
        Some((due < now, Duration::from_nanos(due.abs_diff(now))))
    }
}

fn presentation_due(observed_at: Instant, clock: Option<&StreamClock>, center_ns: i64) -> Instant {
    // Missing stream timing uses buffer arrival as a best-effort reference,
    // preserving the spacing between completed windows in the same buffer.
    let (in_past, delta) = clock.and_then(|clock| clock.delta(center_ns)).unwrap_or((
        center_ns < 0,
        Duration::from_nanos(center_ns.unsigned_abs()),
    ));
    if in_past {
        observed_at.checked_sub(delta).unwrap_or(observed_at)
    } else {
        observed_at + delta.min(MAX_SINK_LEAD)
    }
}

impl Drop for AudioTap {
    fn drop(&mut self) {
        self.detach();
    }
}

#[derive(Default)]
struct StreamAnalysis {
    caps: Option<gst::Caps>,
    analysis: Option<Analysis>,
}

impl StreamAnalysis {
    fn observe(
        &mut self,
        pad: &gst::Pad,
        buffer: &gst::BufferRef,
        mut emit: impl FnMut(AudioVisualizationSample, i64),
    ) {
        if buffer.size() > MAX_BUFFER_BYTES || buffer.n_memory() != 1 {
            return;
        }
        let Some(caps) = pad.current_caps() else {
            return;
        };
        let discont = buffer.flags().contains(gst::BufferFlags::DISCONT);
        if self.caps.as_ref() != Some(&caps) || discont {
            self.analysis = Pcm::from_caps(&caps).map(Analysis::new);
            self.caps = Some(caps);
        }
        let (Some(analysis), Ok(bytes)) = (self.analysis.as_mut(), buffer.map_readable()) else {
            return;
        };
        let silence = buffer.flags().contains(gst::BufferFlags::GAP);
        let rate = analysis.pcm.rate;
        analysis.observe(bytes.as_slice(), silence, |sample, frames| {
            emit(sample, center_offset_ns(frames, rate));
        });
    }
}

fn center_offset_ns(frames: usize, rate: u32) -> i64 {
    // The buffer byte bound and positive PCM sample width cap frames at 1 MiB.
    (frames as i64 * 1_000_000_000) / i64::from(rate) - i64::from(WINDOW_MS) * 500_000
}

#[derive(Clone, Copy)]
struct Pcm {
    rate: u32,
    channels: usize,
    sample_width: usize,
    decode: fn(&[u8]) -> f32,
}

impl Pcm {
    fn from_caps(caps: &gst::CapsRef) -> Option<Self> {
        let structure = caps.structure(0)?;
        if structure.name() != "audio/x-raw"
            || structure.get::<&str>("layout").ok()? != "interleaved"
        {
            return None;
        }
        let rate = u32::try_from(structure.get::<i32>("rate").ok()?).ok()?;
        let channels = usize::try_from(structure.get::<i32>("channels").ok()?).ok()?;
        if !(8_000..=192_000).contains(&rate) || !(1..=8).contains(&channels) {
            return None;
        }
        let (sample_width, decode): (usize, fn(&[u8]) -> f32) =
            match structure.get::<&str>("format").ok()? {
                "S16LE" => (2, |v| i16::from_le_bytes([v[0], v[1]]) as f32 / 32_768.0),
                "S16BE" => (2, |v| i16::from_be_bytes([v[0], v[1]]) as f32 / 32_768.0),
                "S24LE" => (3, |v| {
                    i32::from_le_bytes([0, v[0], v[1], v[2]]) as f32 / 2_147_483_648.0
                }),
                "S24BE" => (3, |v| {
                    i32::from_be_bytes([v[0], v[1], v[2], 0]) as f32 / 2_147_483_648.0
                }),
                "S24_32LE" => (4, |v| {
                    i32::from_le_bytes([0, v[0], v[1], v[2]]) as f32 / 2_147_483_648.0
                }),
                "S24_32BE" => (4, |v| {
                    i32::from_be_bytes([v[1], v[2], v[3], 0]) as f32 / 2_147_483_648.0
                }),
                "S32LE" => (4, |v| {
                    i32::from_le_bytes([v[0], v[1], v[2], v[3]]) as f32 / 2_147_483_648.0
                }),
                "S32BE" => (4, |v| {
                    i32::from_be_bytes([v[0], v[1], v[2], v[3]]) as f32 / 2_147_483_648.0
                }),
                "F32LE" => (4, |v| f32::from_le_bytes([v[0], v[1], v[2], v[3]])),
                "F32BE" => (4, |v| f32::from_be_bytes([v[0], v[1], v[2], v[3]])),
                "F64LE" => (8, |v| f64::from_le_bytes(v[..8].try_into().unwrap()) as f32),
                "F64BE" => (8, |v| f64::from_be_bytes(v[..8].try_into().unwrap()) as f32),
                "U8" => (1, |v| (f32::from(v[0]) - 128.0) / 128.0),
                _ => return None,
            };
        Some(Self {
            rate,
            channels,
            sample_width,
            decode,
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Channel {
    low: f32,
    band: f32,
}

struct Analysis {
    pcm: Pcm,
    window_frames: usize,
    frames: usize,
    low_coefficient: f32,
    band_coefficient: f32,
    channels: [Channel; CHANNELS_MEASURED],
    sums: [f32; 4],
    wave_ends: [usize; WAVE_BLOCKS_PER_WINDOW],
    wave_sums: [f32; WAVE_BLOCKS_PER_WINDOW],
    wave_block: usize,
    wave: [f32; WAVE_SECTORS],
}

impl Analysis {
    fn new(pcm: Pcm) -> Self {
        let coefficient = |hz| 1.0 - f32::exp(-std::f32::consts::TAU * hz / pcm.rate as f32);
        let window_frames = (pcm.rate * WINDOW_MS / 1000) as usize;
        Self {
            pcm,
            window_frames,
            frames: 0,
            low_coefficient: coefficient(180.0),
            band_coefficient: coefficient(2_000.0),
            channels: [Channel::default(); CHANNELS_MEASURED],
            sums: [0.0; 4],
            wave_ends: std::array::from_fn(|index| {
                ((index + 1) * window_frames).div_ceil(WAVE_BLOCKS_PER_WINDOW)
            }),
            wave_sums: [0.0; WAVE_BLOCKS_PER_WINDOW],
            wave_block: 0,
            wave: [0.0; WAVE_SECTORS],
        }
    }

    fn observe(
        &mut self,
        bytes: &[u8],
        silence: bool,
        mut emit: impl FnMut(AudioVisualizationSample, usize),
    ) {
        let channels_measured = self.pcm.channels.min(CHANNELS_MEASURED);
        let frame_width = self.pcm.sample_width * self.pcm.channels;
        for (index, frame) in bytes.chunks_exact(frame_width).enumerate() {
            let mut energy = 0.0;
            for (state, sample) in self.channels[..channels_measured]
                .iter_mut()
                .zip(frame.chunks_exact(self.pcm.sample_width))
            {
                let raw = if silence {
                    0.0
                } else {
                    (self.pcm.decode)(sample)
                };
                let value = if raw.is_finite() {
                    raw.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                // Low-pass first, then split its residual again. Squaring per
                // channel keeps stereo signals from cancelling in the display.
                state.low += self.low_coefficient * (value - state.low);
                let residual = value - state.low;
                state.band += self.band_coefficient * (residual - state.band);
                let high = residual - state.band;
                energy += value * value;
                self.sums[1] += state.low * state.low;
                self.sums[2] += state.band * state.band;
                self.sums[3] += high * high;
            }
            self.sums[0] += energy;
            self.wave_sums[self.wave_block] += energy;
            self.frames += 1;
            if self.frames == self.wave_ends[self.wave_block] {
                self.wave_block += 1;
            }
            if self.frames == self.window_frames {
                emit(self.finish_window(channels_measured), index + 1);
            }
        }
    }

    fn finish_window(&mut self, channels: usize) -> AudioVisualizationSample {
        let count = (self.frames * channels) as f32;
        let [energy, bass, mid, treble] = self.sums.map(|sum| {
            let rms = (sum / count).sqrt();
            (rms.sqrt() * 1.5).min(1.0)
        });
        self.wave.rotate_left(WAVE_BLOCKS_PER_WINDOW);
        let mut start = 0;
        let new_blocks = std::array::from_fn::<_, WAVE_BLOCKS_PER_WINDOW, _>(|index| {
            let end = self.wave_ends[index];
            let samples = ((end - start) * channels) as f32;
            start = end;
            (self.wave_sums[index] / samples).sqrt()
        });
        self.wave[WAVE_SECTORS - WAVE_BLOCKS_PER_WINDOW..].copy_from_slice(&new_blocks);
        self.wave_sums = [0.0; WAVE_BLOCKS_PER_WINDOW];
        self.wave_block = 0;
        self.frames = 0;
        self.sums = [0.0; 4];
        AudioVisualizationSample {
            energy,
            bass,
            mid,
            treble,
            wave: self.wave,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_pcm() -> Pcm {
        Pcm {
            rate: 8_000,
            channels: 1,
            sample_width: 2,
            decode: |v| i16::from_le_bytes([v[0], v[1]]) as f32 / 32_768.0,
        }
    }

    #[test]
    fn presented_revision_changes_only_for_a_newly_presented_window() {
        let output = AudioVisualization::default();
        let subscription = output.subscribe();
        let epoch = output.epoch().unwrap();
        let now = Instant::now();
        let future = now + Duration::from_millis(40);
        let sample = AudioVisualizationSample {
            energy: 0.4,
            bass: 0.3,
            mid: 0.2,
            treble: 0.1,
            ..AudioVisualizationSample::default()
        };
        output.publish(epoch, now, sample);
        let first = output.presented_at(now).unwrap();
        assert_eq!(output.presented_at(now), Some(first));
        output.publish(epoch, future, sample);
        assert_eq!(output.presented_at(now), Some(first));
        let second = output.presented_at(future).unwrap();
        assert_eq!(second.sample, first.sample);
        assert_eq!(second.revision, first.revision.wrapping_add(1));

        drop(subscription);
        let _subscription = output.subscribe();
        let next_epoch = output.epoch().unwrap();
        output.publish(next_epoch, future, sample);
        assert_eq!(
            output.presented_at(future).unwrap().revision,
            second.revision.wrapping_add(1)
        );
    }

    #[test]
    fn keeps_an_impulse_and_following_silence_from_one_long_buffer() {
        let pcm = test_pcm();
        let bytes_per_window = (pcm.rate * WINDOW_MS / 1000) as usize * pcm.sample_width;
        let mut bytes = vec![0; 3 * bytes_per_window];
        bytes[..2].copy_from_slice(&i16::MAX.to_le_bytes());
        let output = AudioVisualization::default();
        let _subscription = output.subscribe();
        let epoch = output.epoch().unwrap();
        let observed_at = Instant::now();
        Analysis::new(pcm).observe(&bytes, false, |sample, frames| {
            let center = center_offset_ns(frames, pcm.rate);
            output.publish(epoch, presentation_due(observed_at, None, center), sample);
        });

        assert_eq!(output.state().history.len(), 3);
        let selected = |ms| output.sample_at(observed_at + Duration::from_millis(ms));
        assert!(selected(19).is_none());
        assert!(selected(20).unwrap().energy > 0.1);
        assert!(selected(59).unwrap().energy > 0.1);
        assert_eq!(selected(60).unwrap().energy, 0.0);
        assert_eq!(selected(100).unwrap().energy, 0.0);
    }

    #[test]
    fn waveform_keeps_an_attack_in_its_time_sector_across_buffers() {
        let pcm = test_pcm();
        let bytes_per_block =
            (pcm.rate * WINDOW_MS / 1000) as usize * pcm.sample_width / WAVE_BLOCKS_PER_WINDOW;
        let mut bytes = vec![0; 3 * WAVE_BLOCKS_PER_WINDOW * bytes_per_block];
        let start = 2 * bytes_per_block;
        let (samples, _) = bytes[start..start + bytes_per_block].as_chunks_mut::<2>();
        samples.fill(i16::MIN.to_le_bytes());
        let mut frames = Vec::new();
        let mut analysis = Analysis::new(pcm);
        for buffer in bytes.chunks(bytes_per_block + 10) {
            analysis.observe(buffer, false, |sample, _| frames.push(sample.wave));
        }
        assert_eq!(frames.len(), 3);
        for (frame, peak) in frames.iter().zip([10, 6, 2]) {
            assert_eq!(frame.iter().filter(|&&value| value != 0.0).count(), 1);
            assert_eq!(frame[peak], 1.0);
        }
    }

    #[test]
    fn window_center_can_precede_the_buffer_that_completes_it() {
        let pcm = test_pcm();
        let mut analysis = Analysis::new(pcm);
        // 28 ms in the first buffer and 12 ms in the next complete one window.
        analysis.observe(&[0; 448], false, |_, _| panic!("window incomplete"));
        let mut center = None;
        analysis.observe(&[0; 192], false, |_, frames| {
            center = Some(center_offset_ns(frames, pcm.rate));
        });
        let center = center.unwrap();
        assert_eq!(center, -8_000_000);

        gst::init().unwrap();
        let observed_at = Instant::now();
        let clock = StreamClock {
            pts: gst::ClockTime::from_mseconds(28),
            segment: gst::FormattedSegment::new(),
            running_time: gst::ClockTime::from_mseconds(10),
        };
        assert_eq!(
            presentation_due(observed_at, Some(&clock), center),
            observed_at + Duration::from_millis(10)
        );
        assert_eq!(
            presentation_due(observed_at, None, center),
            observed_at - Duration::from_millis(8)
        );
    }

    #[test]
    fn exposes_only_the_current_epoch_and_presented_samples() {
        let output = AudioVisualization::default();
        let beginning = Instant::now();
        let due = beginning + Duration::from_millis(100);
        let sample = AudioVisualizationSample {
            energy: 0.6,
            bass: 0.55,
            mid: 0.3,
            treble: 0.2,
            ..AudioVisualizationSample::default()
        };
        assert_eq!(output.epoch(), None);
        let subscription = output.subscribe();
        let epoch = output.epoch().unwrap();
        output.publish(epoch, due, sample);
        assert_eq!(output.sample_at(beginning), None);
        assert_eq!(output.sample_at(due), Some(sample));
        assert_eq!(output.sample_at(due + 2 * MAX_AGE), None);

        let second = output.subscribe();
        drop(subscription);
        assert_eq!(output.epoch(), Some(epoch));
        assert_eq!(output.sample_at(due), Some(sample));
        drop(second);
        assert_eq!(output.epoch(), None);
        let _subscription = output.subscribe();
        output.publish(epoch, due, sample);
        assert_eq!(output.sample_at(due), None);
        let epoch = output.epoch().unwrap();
        output.publish(epoch, due, sample);
        output.retire(epoch);
        assert_eq!(output.sample_at(due), None);
        assert!(output.epoch().is_some(), "pause keeps the request enabled");
    }
}
