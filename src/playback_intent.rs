// SPDX-License-Identifier: GPL-3.0-or-later
//! Playback decisions over admitted queue identity and user intent.

use std::time::Duration;

use crate::{music::Track, queue::OccurrenceId, settings::AudioQuality};

#[derive(Clone, Copy)]
pub(crate) enum Action {
    PlayNew,
    RetryCurrent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlaybackPlan {
    pub(crate) quality: AudioQuality,
    pub(crate) autoplay: bool,
    pub(crate) position: Option<Duration>,
}

impl Action {
    pub(crate) fn plan(
        self,
        occurrence: &OccurrenceId,
        captured: Option<(&OccurrenceId, AudioQuality)>,
        preferred: AudioQuality,
        autoplay: bool,
        position: Option<Duration>,
    ) -> PlaybackPlan {
        let quality = match (self, captured) {
            (Self::RetryCurrent, Some((source, quality))) if source == occurrence => quality,
            _ => preferred,
        };
        PlaybackPlan {
            quality,
            autoplay,
            position,
        }
    }
}

pub(crate) fn restored_start(
    original: Option<&Track>,
    mut position: Duration,
    was_playing: bool,
) -> (Duration, bool) {
    let Some(original) = original else {
        return (Duration::ZERO, false);
    };
    if let Some(duration) = original.duration_ms {
        position = position.min(Duration::from_millis(duration.saturating_sub(250)));
    }
    (position, was_playing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::MusicQueue;

    fn track(duration_ms: Option<u64>) -> Track {
        Track {
            id: "42".into(),
            title: "Synthetic track".into(),
            artists: Vec::new(),
            artist_links: Vec::new(),
            album_id: None,
            album_title: None,
            duration_ms,
            cover: None,
            explicit: false,
            available: true,
        }
    }

    #[test]
    fn only_a_retry_of_the_same_occurrence_keeps_captured_quality() {
        let mut queue = MusicQueue::new();
        queue.append(track(None)).unwrap();
        queue.append(track(None)).unwrap();
        let first = queue.occurrence_id(0).unwrap();
        let second = queue.occurrence_id(1).unwrap();
        let position = Some(Duration::from_secs(3));
        let captured = Some((first, AudioQuality::High));
        for (action, occurrence, captured, quality) in [
            (Action::RetryCurrent, first, captured, AudioQuality::High),
            (
                Action::RetryCurrent,
                second,
                captured,
                AudioQuality::Economy,
            ),
            (Action::RetryCurrent, first, None, AudioQuality::Economy),
            (Action::PlayNew, first, captured, AudioQuality::Economy),
            (Action::PlayNew, second, captured, AudioQuality::Economy),
        ] {
            assert_eq!(
                action.plan(occurrence, captured, AudioQuality::Economy, false, position),
                PlaybackPlan {
                    quality,
                    position,
                    autoplay: false,
                }
            );
        }
    }

    #[test]
    fn restored_selection_uses_a_saved_position_only_for_the_original_occurrence() {
        let position = Duration::from_secs(3);
        assert_eq!(
            restored_start(None, position, true),
            (Duration::ZERO, false)
        );
        assert_eq!(
            restored_start(Some(&track(None)), position, false),
            (position, false)
        );
        assert_eq!(
            restored_start(Some(&track(Some(2_000))), position, true),
            (Duration::from_millis(1_750), true),
        );
        assert_eq!(
            restored_start(Some(&track(Some(100))), position, true),
            (Duration::ZERO, true),
        );
    }
}
