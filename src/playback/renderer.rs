// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded local decoders feeding one clocked PCM output stream.

use std::collections::VecDeque;

use super::*;

const RATE: u64 = 44_100;
const PACKET: usize = 441;
const LEAD: u64 = 8 * PACKET as u64;
const FRAME_BYTES: usize = 2 * size_of::<f32>();
const MAX_DECODER_PACKET: usize = 16 * PACKET;
const NANOS: u64 = 1_000_000_000;
const CAPS: &str = if cfg!(target_endian = "little") {
    "audio/x-raw,format=F32LE,layout=interleaved,channels=2,rate=44100"
} else {
    "audio/x-raw,format=F32BE,layout=interleaved,channels=2,rate=44100"
};

type Frame = [f32; 2];

fn frames_at(time: Duration) -> u64 {
    (time.as_nanos() * u128::from(RATE) / u128::from(NANOS)) as u64
}

fn time_at(frame: u64) -> Duration {
    Duration::from_nanos(((u128::from(frame) * u128::from(NANOS)) / u128::from(RATE)) as u64)
}

fn element(name: &str) -> Result<gst::Element, PlaybackError> {
    gst::ElementFactory::make(name)
        .build()
        .map_err(|_| PlaybackError::Pipeline)
}

struct Decoder {
    native: ActivePipeline,
    // Pin the original file for the entire lifetime of its native decoder.
    source: PlaybackSource,
    sink: gst::Element,
    frames: VecDeque<Frame>,
    eos: bool,
    decoded: u64,
}

impl Decoder {
    fn new(source: PlaybackSource) -> Result<Self, PlaybackError> {
        if source.remote.is_some() || source.cache_needs_online_resolution() {
            return Err(PlaybackError::SourceUnavailable);
        }
        let uri = gst::glib::filename_to_uri(&source.path, None)
            .map_err(|_| PlaybackError::SourceUnavailable)?;
        let audio_sink = gst::parse::bin_from_description(
            &format!(
                "audioconvert ! audioresample ! {CAPS} ! appsink name=decoded sync=false max-buffers=8"
            ),
            true,
        )
        .map_err(|_| PlaybackError::Pipeline)?;
        let sink = audio_sink
            .by_name("decoded")
            .ok_or(PlaybackError::Pipeline)?;
        let element = element("playbin")?;
        let bus = element.bus().ok_or(PlaybackError::Pipeline)?;
        let transport_refused = source
            .cached_file
            .is_some()
            .then(|| remote::guard_cached_pipeline(&element, &uri))
            .transpose()?;
        element.set_property_from_str("flags", "audio");
        element.set_property("audio-sink", &audio_sink);
        element.set_property("uri", uri.as_str());
        let native = ActivePipeline {
            element,
            bus,
            transport_refused,
        };
        native
            .element
            .set_state(gst::State::Playing)
            .map_err(|_| PlaybackError::StateChange)?;
        Ok(Self {
            source,
            native,
            sink,
            frames: VecDeque::new(),
            eos: false,
            decoded: 0,
        })
    }

    fn read(&mut self, target: usize) -> Result<(), PlaybackError> {
        if self
            .native
            .transport_refused
            .as_ref()
            .is_some_and(|refused| refused.load(Ordering::Acquire))
        {
            return Err(PlaybackError::SourcePolicy);
        }
        for _ in 0..64 {
            if self.frames.len() >= target {
                break;
            }
            let Some(sample) = self
                .sink
                .emit_by_name::<Option<gst::Sample>>("try-pull-sample", &[&0u64])
            else {
                break;
            };
            let buffer = sample.buffer().ok_or(PlaybackError::Playback)?;
            let map = buffer.map_readable().map_err(|_| PlaybackError::Playback)?;
            let bytes = map.as_slice();
            if !bytes.len().is_multiple_of(FRAME_BYTES)
                || bytes.len() / FRAME_BYTES > MAX_DECODER_PACKET
            {
                return Err(PlaybackError::Playback);
            }
            self.decoded += (bytes.len() / FRAME_BYTES) as u64;
            self.frames
                .extend(bytes.as_chunks::<FRAME_BYTES>().0.iter().map(|frame| {
                    let left = f32::from_ne_bytes(frame[..4].try_into().expect("left sample"));
                    let right = f32::from_ne_bytes(frame[4..].try_into().expect("right sample"));
                    [left, right]
                }));
        }
        for _ in 0..64 {
            let Some(message) = self.native.bus.pop() else {
                break;
            };
            match message.view() {
                gst::MessageView::Error(_) => return Err(PlaybackError::Playback),
                gst::MessageView::Eos(_) => self.eos = true,
                _ => {}
            }
        }
        Ok(())
    }

    fn seek(&mut self, position: Duration) -> Result<(), PlaybackError> {
        self.native
            .element
            .seek_simple(
                gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                gst::ClockTime::from_nseconds(position.as_nanos() as u64),
            )
            .map_err(|_| PlaybackError::SeekFailed)?;
        self.frames.clear();
        self.eos = false;
        self.decoded = 0;
        Ok(())
    }

    fn duration(&self) -> Option<Duration> {
        self.native
            .element
            .query_duration::<gst::ClockTime>()
            .map(|value| Duration::from_nanos(value.nseconds()))
    }

    fn seekable(&self) -> bool {
        let mut query = gst::query::Seeking::new(gst::Format::Time);
        self.native.element.query(&mut query) && query.result().0
    }
}

struct Output {
    native: ActivePipeline,
    source: gst::Element,
    volume: gst::Element,
    submitted: u64,
    rendered: u64,
    sent_eos: bool,
}

impl Output {
    fn new(output: PlaybackOutput, volume: f64) -> Result<Self, PlaybackError> {
        let sink = match output {
            PlaybackOutput::System => "autoaudiosink",
            PlaybackOutput::Fakesink => "fakesink",
        };
        let element = gst::parse::launch(&format!(
            "appsrc name=pcm format=time ! volume name=gain ! audioconvert ! audioresample ! {sink} name=output sync=true"
        ))
        .map_err(|_| PlaybackError::Pipeline)?
        .downcast::<gst::Pipeline>()
        .map_err(|_| PlaybackError::Pipeline)?;
        let source = element.by_name("pcm").ok_or(PlaybackError::Pipeline)?;
        let gain = element.by_name("gain").ok_or(PlaybackError::Pipeline)?;
        let bus = element.bus().ok_or(PlaybackError::Pipeline)?;
        let caps = CAPS
            .parse::<gst::Caps>()
            .map_err(|_| PlaybackError::Pipeline)?;
        source.set_property("caps", caps);
        gain.set_property("volume", volume);
        Ok(Self {
            native: ActivePipeline {
                element: element.upcast(),
                bus,
                transport_refused: None,
            },
            source,
            volume: gain,
            submitted: 0,
            rendered: 0,
            sent_eos: false,
        })
    }

    fn push(
        &mut self,
        samples: impl Iterator<Item = Frame>,
        count: usize,
    ) -> Result<(), PlaybackError> {
        let mut buffer =
            gst::Buffer::with_size(count * FRAME_BYTES).map_err(|_| PlaybackError::Playback)?;
        let buffer_ref = buffer.get_mut().ok_or(PlaybackError::Playback)?;
        let end = self.submitted + count as u64;
        let pts = time_at(self.submitted);
        buffer_ref.set_pts(gst::ClockTime::from_nseconds(pts.as_nanos() as u64));
        buffer_ref.set_duration(gst::ClockTime::from_nseconds(
            (time_at(end) - pts).as_nanos() as u64,
        ));
        {
            let mut map = buffer_ref
                .map_writable()
                .map_err(|_| PlaybackError::Playback)?;
            for (frame, sample) in map
                .as_mut_slice()
                .as_chunks_mut::<FRAME_BYTES>()
                .0
                .iter_mut()
                .zip(samples)
            {
                frame[..4].copy_from_slice(&sample[0].to_ne_bytes());
                frame[4..].copy_from_slice(&sample[1].to_ne_bytes());
            }
        }
        if self
            .source
            .emit_by_name::<gst::FlowReturn>("push-buffer", &[&buffer])
            .into_result()
            .is_err()
        {
            return Err(PlaybackError::Playback);
        }
        self.submitted = end;
        Ok(())
    }

    fn finish(&mut self) -> Result<(), PlaybackError> {
        self.source
            .emit_by_name::<gst::FlowReturn>("end-of-stream", &[])
            .into_result()
            .map_err(|_| PlaybackError::Playback)?;
        self.sent_eos = true;
        Ok(())
    }

    fn eos(&self) -> Result<bool, PlaybackError> {
        for _ in 0..64 {
            let Some(message) = self.native.bus.pop() else {
                break;
            };
            match message.view() {
                gst::MessageView::Error(_) => return Err(PlaybackError::Playback),
                gst::MessageView::Eos(_) => return Ok(true),
                _ => {}
            }
        }
        Ok(false)
    }

    fn rendered(&mut self, state: gst::State) -> u64 {
        let time = match state {
            gst::State::Playing => self.native.element.current_running_time(),
            gst::State::Paused => self.native.element.start_time(),
            _ => None,
        };
        if let Some(time) = time {
            self.rendered = self
                .rendered
                .max(frames_at(Duration::from_nanos(time.nseconds())).min(self.submitted));
        }
        self.rendered
    }
}

pub(super) struct Staged {
    pub id: u64,
    pub source: PlaybackSource,
    pub valid: Arc<AtomicBool>,
}

struct Successor {
    id: u64,
    decoder: Decoder,
    valid: Arc<AtomicBool>,
}

impl Successor {
    fn valid(&self) -> bool {
        self.valid.load(Ordering::Acquire)
            && !self.decoder.source.cache_needs_online_resolution()
            && !self.decoder.source.admission_expired(Instant::now())
    }
}

pub(super) struct Handoff {
    pub id: u64,
    pub source: PlaybackSource,
}

#[derive(Default)]
struct Tail {
    fade: Option<(usize, usize)>,
    boundary: Option<u64>,
}

pub(super) struct Rendered {
    pub state: gst::State,
    pub position: Duration,
    pub playing: Duration,
    pub duration: Option<Duration>,
    pub seekable: bool,
    pub ended: bool,
    pub handoff: Option<Handoff>,
}

pub(super) struct Renderer {
    sink_kind: PlaybackOutput,
    output: Output,
    current: Decoder,
    next: Option<Successor>,
    max_fade: usize,
    start: u64,
    seeked: Duration,
    played_before_seek: Duration,
    tail: Tail,
}

impl Renderer {
    pub(super) fn fakesink_pad(&self) -> Option<gst::Pad> {
        if self.sink_kind != PlaybackOutput::Fakesink {
            return None;
        }
        self.output
            .native
            .element
            .dynamic_cast_ref::<gst::Bin>()?
            .by_name("output")?
            .static_pad("sink")
    }

    pub fn new(
        source: PlaybackSource,
        sink_kind: PlaybackOutput,
        volume: f64,
        overlap: Duration,
    ) -> Result<Self, PlaybackError> {
        Ok(Self {
            sink_kind,
            output: Output::new(sink_kind, volume)?,
            current: Decoder::new(source)?,
            next: None,
            max_fade: frames_at(overlap) as usize,
            start: 0,
            seeked: Duration::ZERO,
            played_before_seek: Duration::ZERO,
            tail: Tail::default(),
        })
    }

    pub fn stage(&mut self, staged: Staged) {
        if self.next.as_ref().is_some_and(Successor::valid)
            || self.tail.boundary.is_some()
            || self.output.sent_eos
            || !staged.valid.load(Ordering::Acquire)
        {
            return;
        }
        self.tail.fade = None;
        if let Ok(decoder) = Decoder::new(staged.source) {
            self.next = Some(Successor {
                id: staged.id,
                decoder,
                valid: staged.valid,
            });
        }
    }

    pub fn transition(&self, target: gst::State) -> Result<(), PlaybackError> {
        self.output
            .native
            .element
            .set_state(target)
            .map_err(|_| PlaybackError::StateChange)
            .map(|_| ())
    }

    pub fn volume(&self, volume: f64) {
        self.output.volume.set_property("volume", volume);
    }

    pub fn seek(
        &mut self,
        position: Duration,
        playing: Duration,
        target: gst::State,
    ) -> Result<(), PlaybackError> {
        let output = Output::new(self.sink_kind, self.output.volume.property("volume"))?;
        self.current.seek(position)?;
        self.output = output;
        self.next = None;
        self.start = 0;
        self.seeked = position;
        self.played_before_seek = playing;
        self.tail = Tail::default();
        self.transition(target)
    }

    pub fn poll(&mut self) -> Result<Rendered, PlaybackError> {
        let (result, state, _) = self.output.native.element.state(gst::ClockTime::ZERO);
        result.map_err(|_| PlaybackError::Playback)?;
        let ended = self.output.eos()?;
        let played = self.output.rendered(state);
        if let Some(next) = &mut self.next
            && (!next.valid() || next.decoder.read(self.max_fade + LEAD as usize).is_err())
        {
            self.next = None;
            if self.tail.boundary.is_none() {
                self.tail.fade = None;
            }
        }
        let mut handoff = None;
        let mut abandoned_handoff = false;
        if let Some(boundary) = self.tail.boundary {
            if self.next.is_none() {
                abandoned_handoff = true;
            } else if played >= boundary {
                let next = self.next.take().expect("scheduled successor");
                let overlap = self.tail.fade.map_or(0, |(_, done)| done as u64);
                self.start = boundary - overlap;
                self.seeked = Duration::ZERO;
                self.played_before_seek = Duration::ZERO;
                handoff = Some(Handoff {
                    id: next.id,
                    source: next.decoder.source.clone(),
                });
                self.current = next.decoder;
                self.tail = Tail::default();
            }
        }
        if !ended && !abandoned_handoff && !self.output.sent_eos {
            self.current.read(self.max_fade + LEAD as usize)?;
            for _ in 0..=LEAD as usize / PACKET {
                if self.output.submitted >= played + LEAD || !self.feed()? {
                    break;
                }
            }
        }
        let elapsed = time_at(played.saturating_sub(self.start));
        let duration = self
            .current
            .eos
            .then(|| self.seeked + time_at(self.current.decoded))
            .or_else(|| self.current.duration());
        Ok(Rendered {
            state,
            position: self.seeked + elapsed,
            playing: self.played_before_seek + elapsed,
            duration,
            seekable: self.current.seekable(),
            ended: ended || abandoned_handoff,
            handoff,
        })
    }

    fn feed(&mut self) -> Result<bool, PlaybackError> {
        if self.tail.boundary.is_some() {
            let next = self.next.as_mut().expect("scheduled successor");
            let count = PACKET.min(next.decoder.frames.len());
            if count == 0 {
                return Ok(false);
            }
            self.output
                .push(next.decoder.frames.drain(..count), count)?;
            return Ok(true);
        }
        let left = self.current.frames.len();
        if left == 0 {
            if self.current.eos {
                if self
                    .next
                    .as_ref()
                    .is_some_and(|next| !next.decoder.frames.is_empty())
                {
                    self.tail.boundary = Some(self.output.submitted);
                    return Ok(true);
                }
                self.output.finish()?;
            }
            return Ok(false);
        }
        let available = if !self.current.eos {
            left.saturating_sub(self.max_fade)
        } else {
            let room = (self.current.decoded / 2) as usize;
            let fade = self.next.as_ref().map_or(0, |next| {
                let room_next = if next.decoder.eos {
                    next.decoder.frames.len() / 2
                } else {
                    next.decoder.frames.len()
                };
                self.max_fade.min(room).min(room_next)
            });
            if self.next.is_some() && (self.tail.fade.is_some() || fade != 0 && left <= fade) {
                return self.mix(fade, left);
            }
            // With a complete tail, stop the plain PCM exactly where the
            // overlap must begin. Partial decoding and cancelled next tracks
            // simply leave the remaining outgoing signal unmodified.
            left - fade.min(left)
        };
        let count = PACKET.min(available);
        if count == 0 {
            return Ok(false);
        }
        self.output
            .push(self.current.frames.drain(..count), count)?;
        Ok(true)
    }

    fn mix(&mut self, target: usize, available: usize) -> Result<bool, PlaybackError> {
        let (fade, offset) = self.tail.fade.get_or_insert((available.min(target), 0));
        let next = self
            .next
            .as_mut()
            .expect("an admitted overlapping successor");
        let count = PACKET.min(available).min(next.decoder.frames.len());
        if count == 0 {
            return Ok(false);
        }
        let weights =
            (*offset..*offset + count).map(|index| (index + 1) as f32 / (*fade + 1) as f32);
        let frames = self
            .current
            .frames
            .drain(..count)
            .zip(next.decoder.frames.drain(..count))
            .zip(weights)
            .map(|((outgoing, incoming), gain)| {
                std::array::from_fn(|channel| {
                    outgoing[channel].clamp(-1.0, 1.0) * (1.0 - gain)
                        + incoming[channel].clamp(-1.0, 1.0) * gain
                })
            });
        self.output.push(frames, count)?;
        *offset += count;
        Ok(true)
    }
}
