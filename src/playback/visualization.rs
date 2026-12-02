// SPDX-License-Identifier: GPL-3.0-or-later
//! Short-lived numeric measurements of the existing decoded playback stream.

use gst::prelude::*;
use gstreamer as gst;
use std::{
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AudioVisualizationSample {
    pub(crate) energy: f32,
    pub(crate) bass: f32,
    pub(crate) mid: f32,
    pub(crate) treble: f32,
}

#[derive(Clone, Default)]
pub(crate) struct AudioVisualization(Arc<Mutex<VisualizationState>>);

/// One mapped presentation's request for the shared measurements.
pub(crate) struct AudioVisualizationSubscription(AudioVisualization);

#[derive(Default)]
struct VisualizationState {
    subscribers: usize,
    epoch: u64,
    history: VecDeque<(Instant, AudioVisualizationSample)>,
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

    fn sample_at(&self, now: Instant) -> Option<AudioVisualizationSample> {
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
            state.history.push_back((due, sample));
        }
    }
}

impl AudioVisualizationSubscription {
    pub(crate) fn sample(&self) -> Option<AudioVisualizationSample> {
        self.0.sample_at(Instant::now())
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
                    && let Some((sample, offset)) = stream.observe(pad, buffer)
                {
                    let lead = presentation_lead(pad, buffer, offset).unwrap_or_default();
                    destination.publish(epoch, Instant::now() + lead, sample);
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

fn presentation_lead(
    pad: &gst::Pad,
    buffer: &gst::BufferRef,
    offset: gst::ClockTime,
) -> Option<Duration> {
    let timestamp = buffer.pts()?.checked_add(offset)?;
    let segment = pad.sticky_event::<gst::event::Segment>(0)?;
    let present_at = segment
        .segment()
        .downcast_ref::<gst::ClockTime>()?
        .to_running_time(timestamp)?;
    let now = pad.parent_element()?.current_running_time()?;
    let lead = present_at.nseconds().saturating_sub(now.nseconds());
    Some(Duration::from_nanos(lead).min(MAX_SINK_LEAD))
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
    ) -> Option<(AudioVisualizationSample, gst::ClockTime)> {
        if buffer.size() > MAX_BUFFER_BYTES || buffer.n_memory() != 1 {
            return None;
        }
        let caps = pad.current_caps()?;
        let discont = buffer.flags().contains(gst::BufferFlags::DISCONT);
        if self.caps.as_ref() != Some(&caps) || discont {
            self.analysis = Pcm::from_caps(&caps).map(Analysis::new);
            self.caps = Some(caps);
        }
        let analysis = self.analysis.as_mut()?;
        let bytes = buffer.map_readable().ok()?;
        let silence = buffer.flags().contains(gst::BufferFlags::GAP);
        let (sample, frames) = analysis.observe(bytes.as_slice(), silence)?;
        let end = (frames as u64 * 1_000_000_000) / u64::from(analysis.pcm.rate);
        let center = end.saturating_sub(u64::from(WINDOW_MS) * 500_000);
        Some((sample, gst::ClockTime::from_nseconds(center)))
    }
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
}

impl Analysis {
    fn new(pcm: Pcm) -> Self {
        let coefficient = |hz| 1.0 - f32::exp(-std::f32::consts::TAU * hz / pcm.rate as f32);
        Self {
            pcm,
            window_frames: (pcm.rate * WINDOW_MS / 1000) as usize,
            frames: 0,
            low_coefficient: coefficient(180.0),
            band_coefficient: coefficient(2_000.0),
            channels: [Channel::default(); CHANNELS_MEASURED],
            sums: [0.0; 4],
        }
    }

    fn observe(
        &mut self,
        bytes: &[u8],
        silence: bool,
    ) -> Option<(AudioVisualizationSample, usize)> {
        let mut latest = None;
        let channels_measured = self.pcm.channels.min(CHANNELS_MEASURED);
        let frame_width = self.pcm.sample_width * self.pcm.channels;
        for (index, frame) in bytes.chunks_exact(frame_width).enumerate() {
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
                self.sums[0] += value * value;
                self.sums[1] += state.low * state.low;
                self.sums[2] += state.band * state.band;
                self.sums[3] += high * high;
            }
            self.frames += 1;
            if self.frames == self.window_frames {
                latest = Some((self.finish_window(channels_measured), index + 1));
            }
        }
        latest
    }

    fn finish_window(&mut self, channels: usize) -> AudioVisualizationSample {
        let count = (self.frames * channels) as f32;
        let [energy, bass, mid, treble] = self.sums.map(|sum| {
            let rms = (sum / count).sqrt();
            (rms.sqrt() * 1.5).min(1.0)
        });
        self.frames = 0;
        self.sums = [0.0; 4];
        AudioVisualizationSample {
            energy,
            bass,
            mid,
            treble,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
