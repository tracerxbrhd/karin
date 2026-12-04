// SPDX-License-Identifier: GPL-3.0-or-later
//! Publicly displayable encoding metadata. Raw media tags stay in the worker.

use gstreamer as gst;

const MP3_BITRATES: std::ops::RangeInclusive<u32> = 8..=320;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackBitrate {
    Selected(u32),
    Approximate(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackFormat {
    Mp3(Option<PlaybackBitrate>),
}

impl PlaybackFormat {
    pub(super) fn selected_mp3(bitrate: u32) -> Self {
        Self::Mp3(
            MP3_BITRATES
                .contains(&bitrate)
                .then_some(PlaybackBitrate::Selected(bitrate)),
        )
    }

    pub(super) fn observed_mp3(tags: &gst::TagList) -> Option<Self> {
        let codec = tags.get::<gst::tags::AudioCodec>()?;
        let name = codec.get();
        if name != "MP3" && !name.ends_with(" Layer 3 (MP3)") {
            return None;
        }
        let bitrate = tags
            .get::<gst::tags::NominalBitrate>()
            .map(|tag| tag.get())
            .or_else(|| tags.get::<gst::tags::Bitrate>().map(|tag| tag.get()))
            .map(|bits| bits.saturating_add(500) / 1000)
            .filter(|kbps| MP3_BITRATES.contains(kbps))
            .map(PlaybackBitrate::Approximate);
        Some(Self::Mp3(bitrate))
    }

    pub(super) fn with_known_bitrate(self, previous: Option<Self>) -> Self {
        // Keep a selected bitrate or the first available estimate for this
        // pipeline. Periodic decoder tags must not make the caption flicker.
        previous
            .filter(|format| matches!(format, Self::Mp3(Some(_))))
            .unwrap_or(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_does_not_claim_invalid_or_unknown_bitrates() {
        for invalid in [0, 7, 321, u32::MAX] {
            assert_eq!(
                PlaybackFormat::selected_mp3(invalid),
                PlaybackFormat::Mp3(None)
            );
        }
        let selected = PlaybackFormat::selected_mp3(320);
        let measured = PlaybackFormat::Mp3(Some(PlaybackBitrate::Approximate(126)));
        assert_eq!(measured.with_known_bitrate(Some(selected)), selected);
        assert_eq!(
            measured.with_known_bitrate(Some(PlaybackFormat::Mp3(None))),
            measured
        );
        assert_eq!(
            PlaybackFormat::Mp3(None).with_known_bitrate(Some(measured)),
            measured
        );
    }
}
