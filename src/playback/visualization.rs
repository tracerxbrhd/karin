// SPDX-License-Identifier: GPL-3.0-or-later
//! Short-lived numeric measurements of the existing decoded playback stream.

use gst::prelude::*;
use gstreamer as gst;
use kore::audio_dsp::{Analysis, MAX_BUFFER_BYTES, Pcm, presentation_due};
use std::{
    cell::OnceCell,
    sync::Mutex,
    time::{Duration, Instant},
};

use kore::audio_dsp::AudioVisualizationSample;
pub(crate) use kore::audio_dsp::{AudioVisualization, AudioVisualizationSubscription};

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
                        let due = presentation_due(
                            *observed_at,
                            timeline.as_ref().and_then(|clock| clock.delta(center_ns)),
                            center_ns,
                        );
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
        emit: impl FnMut(AudioVisualizationSample, i64),
    ) {
        if buffer.size() > MAX_BUFFER_BYTES || buffer.n_memory() != 1 {
            return;
        }
        let Some(caps) = pad.current_caps() else {
            return;
        };
        let discont = buffer.flags().contains(gst::BufferFlags::DISCONT);
        if self.caps.as_ref() != Some(&caps) || discont {
            self.analysis = pcm_from_caps(&caps).map(Analysis::new);
            self.caps = Some(caps);
        }
        let (Some(analysis), Ok(bytes)) = (self.analysis.as_mut(), buffer.map_readable()) else {
            return;
        };
        let silence = buffer.flags().contains(gst::BufferFlags::GAP);
        analysis.observe_buffer(bytes.as_slice(), silence, emit);
    }
}

fn pcm_from_caps(caps: &gst::CapsRef) -> Option<Pcm> {
    let structure = caps.structure(0)?;
    if structure.name() != "audio/x-raw" || structure.get::<&str>("layout").ok()? != "interleaved" {
        return None;
    }
    let rate = u32::try_from(structure.get::<i32>("rate").ok()?).ok()?;
    let channels = usize::try_from(structure.get::<i32>("channels").ok()?).ok()?;
    Pcm::from_interleaved(rate, channels, structure.get::<&str>("format").ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_segment_projects_the_center_relative_to_the_sink_clock() {
        let center = -8_000_000;
        gst::init().unwrap();
        let observed_at = Instant::now();
        let clock = StreamClock {
            pts: gst::ClockTime::from_mseconds(28),
            segment: gst::FormattedSegment::new(),
            running_time: gst::ClockTime::from_mseconds(10),
        };
        assert_eq!(
            presentation_due(observed_at, clock.delta(center), center),
            observed_at + Duration::from_millis(10)
        );
    }
}
