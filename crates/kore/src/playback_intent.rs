// SPDX-License-Identifier: GPL-3.0-or-later
//! Playback decisions over admitted queue identity, source facts and user intent.

use std::time::Duration;

use crate::{
    music::Track,
    queue::{ContextError, MusicQueue, OccurrenceId, QueueError, QueueSnapshot},
};

use serde::{Deserialize, Serialize};

/// Preferred bitrate for a full, unprotected MP3 offer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AudioQuality {
    Economy,
    Standard,
    #[default]
    High,
}

impl AudioQuality {
    pub const ALL: [Self; 3] = [Self::Economy, Self::Standard, Self::High];

    pub const fn index(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PlaybackState {
    #[default]
    Idle,
    Loading,
    Ready,
    Playing,
    Paused,
    Stopped,
    Ended,
    Error,
}

/// Actual worker-owned source of the current native pipeline. No resource URI,
/// account identifier or transport credential crosses the snapshot boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackSourceKind {
    #[default]
    None,
    LocalFile,
    RemoteHttps,
    CachedFile,
}

/// The effect a player adapter should perform for an explicit Play or Resume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayCommand {
    Renew,
    Restart,
    Continue,
    InvalidState,
}

impl PlayCommand {
    pub fn for_state(state: PlaybackState, source_expired: bool) -> Self {
        match state {
            state if state != PlaybackState::Playing && source_expired => Self::Renew,
            PlaybackState::Stopped | PlaybackState::Ended => Self::Restart,
            PlaybackState::Ready
            | PlaybackState::Paused
            | PlaybackState::Loading
            | PlaybackState::Playing => Self::Continue,
            _ => Self::InvalidState,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeekError {
    InvalidState,
    NotSeekable,
    InvalidPosition,
}

pub fn validate_seek(
    state: PlaybackState,
    seekable: bool,
    duration: Option<Duration>,
    position: Duration,
) -> Result<(), SeekError> {
    if !matches!(
        state,
        PlaybackState::Ready | PlaybackState::Paused | PlaybackState::Playing
    ) {
        return Err(SeekError::InvalidState);
    }
    if !seekable {
        return Err(SeekError::NotSeekable);
    }
    if duration.is_some_and(|duration| position >= duration) {
        return Err(SeekError::InvalidPosition);
    }
    Ok(())
}

/// Native seeks and MPRIS share the signed timestamp interval.
pub fn seek_fits_clock(position: Duration) -> bool {
    position.as_nanos() <= i64::MAX as u128
}

pub fn bitrate_rank(quality: AudioQuality, bitrate: u32) -> (u8, u32) {
    if bitrate == 0 {
        // Missing optional metadata remains playable as a last resort.
        return (0, 0);
    }
    let ceiling = match quality {
        AudioQuality::Economy => 128,
        AudioQuality::Standard => 192,
        AudioQuality::High => u32::MAX,
    };
    if bitrate <= ceiling {
        (2, bitrate)
    } else {
        // If every known offer exceeds the preference, choose the smallest.
        (1, u32::MAX - bitrate)
    }
}

pub enum Action {
    PlayNew {
        autoplay: bool,
        position: Option<Duration>,
    },
    RetryCurrent {
        autoplay: bool,
        position: Option<Duration>,
    },
    Restore {
        occurrence: OccurrenceId,
        position: Duration,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaybackPlan {
    pub quality: AudioQuality,
    pub autoplay: bool,
    pub position: Option<Duration>,
}

pub struct SelectedPlayback<'a> {
    pub occurrence: &'a OccurrenceId,
    pub track_id: &'a str,
    pub plan: PlaybackPlan,
}

#[derive(Debug)]
pub enum PlanError {
    NoCurrentSelection,
    Unavailable,
}

impl Action {
    pub fn play_selected(
        failed: bool,
        actual_position: Option<Duration>,
        continuation: Option<Duration>,
    ) -> Self {
        let position = actual_position.or(continuation);
        if failed {
            Self::RetryCurrent {
                autoplay: true,
                position,
            }
        } else {
            Self::PlayNew {
                autoplay: true,
                position,
            }
        }
    }

    pub fn plan<'a>(
        self,
        queue: &'a MusicQueue,
        captured: Option<(&OccurrenceId, AudioQuality)>,
        preferred: AudioQuality,
    ) -> Result<SelectedPlayback<'a>, PlanError> {
        let (Some(track), Some(selected)) = (queue.current(), queue.current_occurrence_id()) else {
            return Err(PlanError::NoCurrentSelection);
        };
        let (quality, autoplay, position) = match self {
            Self::PlayNew { autoplay, position } => (preferred, autoplay, position),
            Self::RetryCurrent { autoplay, position } => {
                let quality = captured
                    .filter(|(source, _)| *source == selected)
                    .map_or(preferred, |(_, quality)| quality);
                (quality, autoplay, position)
            }
            Self::Restore {
                occurrence,
                position,
            } => {
                if occurrence != *selected {
                    return Err(PlanError::NoCurrentSelection);
                }
                (preferred, true, Some(position))
            }
        };
        if !track.available {
            return Err(PlanError::Unavailable);
        }
        Ok(SelectedPlayback {
            occurrence: selected,
            track_id: &track.id,
            plan: PlaybackPlan {
                quality,
                autoplay,
                position,
            },
        })
    }
}

// A row is already addressed by its occurrence in the visible queue. The
// separate convenience action for a bare track still reuses the first match.
pub fn select_queue_row(queue: &mut MusicQueue, index: usize) -> Option<bool> {
    queue.items().get(index).filter(|track| track.available)?;
    let before = queue.current_index();
    queue.select(index)?;
    Some(before != Some(index))
}

pub fn select_track(queue: &mut MusicQueue, track: Track) -> Result<bool, QueueError> {
    let before = queue.current_index();
    let index = if let Some(index) = queue.items().iter().position(|item| item.id == track.id) {
        index
    } else {
        let index = queue.items().len();
        queue.append(track)?;
        index
    };
    queue.select(index);
    Ok(before != Some(index))
}

pub fn continuation_position(
    occurrence: &OccurrenceId,
    source: Option<(&OccurrenceId, Option<Duration>)>,
    restored: Option<(&OccurrenceId, Option<Duration>)>,
) -> Option<Duration> {
    // A selected source with an unknown position supersedes the older restore.
    source
        .filter(|(bound, _)| *bound == occurrence)
        .or_else(|| restored.filter(|(bound, _)| *bound == occurrence))
        .and_then(|(_, position)| position)
}

#[derive(Debug, PartialEq, Eq)]
pub enum ResumePosition {
    Beginning,
    Seek(Duration),
    Unsupported,
}

impl ResumePosition {
    pub fn for_source(
        position: Option<Duration>,
        seekable: bool,
        duration: Option<Duration>,
    ) -> Self {
        match position.filter(|position| !position.is_zero()) {
            None => Self::Beginning,
            Some(position) if seekable && duration.is_none_or(|duration| position < duration) => {
                Self::Seek(position)
            }
            Some(_) => Self::Unsupported,
        }
    }
}

pub struct RestoreOutcome {
    pub queue: MusicQueue,
    pub position: Duration,
    pub omitted: usize,
    pub current_changed: bool,
    pub resume_playing: bool,
}

impl RestoreOutcome {
    pub fn autoplay_action(&self) -> Option<Action> {
        if self.resume_playing {
            Some(Action::Restore {
                occurrence: self.queue.current_occurrence_id()?.clone(),
                position: self.position,
            })
        } else {
            None
        }
    }
}

pub fn restore(
    saved: &QueueSnapshot,
    normalized: &[Track],
    position: Duration,
    was_playing: bool,
) -> Result<RestoreOutcome, ContextError> {
    let restored = saved.restore(normalized)?;
    let original = restored
        .queue
        .current()
        .filter(|_| !restored.current_changed);
    let (position, resume_playing) = restored_start(original, position, was_playing);
    Ok(RestoreOutcome {
        queue: restored.queue,
        position,
        omitted: restored.omitted,
        current_changed: restored.current_changed,
        resume_playing,
    })
}

fn restored_start(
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
        let mut queue = MusicQueue::with_seed(42);
        queue.append(track(None)).unwrap();
        queue.append(track(None)).unwrap();
        let first = queue.occurrence_id(0).unwrap().clone();
        let position = Some(Duration::from_secs(3));
        let captured = Some((&first, AudioQuality::High));
        let retry = || Action::RetryCurrent {
            autoplay: false,
            position,
        };
        let play = || Action::PlayNew {
            autoplay: false,
            position,
        };
        for (action, index, captured, quality) in [
            (retry(), 0, captured, AudioQuality::High),
            (retry(), 1, captured, AudioQuality::Economy),
            (retry(), 0, None, AudioQuality::Economy),
            (play(), 0, captured, AudioQuality::Economy),
            (play(), 1, captured, AudioQuality::Economy),
        ] {
            assert!(select_queue_row(&mut queue, index).is_some());
            let selected = action
                .plan(&queue, captured, AudioQuality::Economy)
                .unwrap();
            assert_eq!(selected.occurrence, queue.occurrence_id(index).unwrap());
            assert_eq!(selected.track_id, "42");
            assert_eq!(
                selected.plan,
                PlaybackPlan {
                    quality,
                    position,
                    autoplay: false,
                }
            );
        }
    }

    #[test]
    fn bare_track_and_exact_queue_row_keep_their_distinct_selection_rules() {
        let mut queue = MusicQueue::with_seed(42);
        let duplicate = track(None);
        let mut unavailable = track(None);
        unavailable.id = "43".into();
        unavailable.available = false;
        let play = || Action::play_selected(false, None, None);
        assert!(matches!(
            play().plan(&queue, None, AudioQuality::High),
            Err(PlanError::NoCurrentSelection)
        ));
        assert!(select_track(&mut queue, duplicate.clone()).unwrap());
        queue.append(duplicate.clone()).unwrap();
        queue.append(unavailable).unwrap();

        assert_eq!(select_queue_row(&mut queue, 1), Some(true));
        assert_eq!(select_queue_row(&mut queue, 2), None);
        assert_eq!(select_queue_row(&mut queue, 99), None);
        assert_eq!(select_queue_row(&mut queue, 1), Some(false));
        assert_eq!(
            play()
                .plan(&queue, None, AudioQuality::High)
                .unwrap()
                .occurrence,
            queue.occurrence_id(1).unwrap(),
        );
        assert!(select_track(&mut queue, duplicate).unwrap());
        assert_eq!(queue.current_index(), Some(0));
        assert_eq!(queue.items().len(), 3);

        // A projected context can contain a selected track which later becomes
        // unavailable. There is no source request for such a selection.
        queue.select(2);
        assert!(matches!(
            play().plan(&queue, None, AudioQuality::High),
            Err(PlanError::Unavailable)
        ));
    }

    #[test]
    fn transport_play_retries_with_actual_position_before_bound_continuation() {
        let mut queue = MusicQueue::with_seed(42);
        queue.append(track(None)).unwrap();
        queue.append(track(None)).unwrap();
        let source = queue.occurrence_id(0).unwrap();
        let sibling = queue.occurrence_id(1).unwrap();
        let restored = Some(Duration::from_secs(2));
        let requested = Some(Duration::from_secs(3));
        let actual = Some(Duration::from_secs(4));
        assert_eq!(
            continuation_position(source, Some((source, None)), Some((source, restored))),
            None
        );
        assert_eq!(
            continuation_position(source, Some((sibling, requested)), Some((source, restored))),
            restored
        );
        assert_eq!(
            continuation_position(
                source,
                Some((sibling, requested)),
                Some((sibling, restored))
            ),
            None
        );

        let captured = Some((source, AudioQuality::High));
        for (failed, actual, expected_position, expected_quality) in [
            (true, actual, actual, AudioQuality::High),
            (true, None, requested, AudioQuality::High),
            (false, None, requested, AudioQuality::Economy),
        ] {
            let continuation = continuation_position(source, Some((source, requested)), None);
            let selected = Action::play_selected(failed, actual, continuation)
                .plan(&queue, captured, AudioQuality::Economy)
                .unwrap();
            assert_eq!(selected.occurrence, source);
            assert_eq!(
                selected.plan,
                PlaybackPlan {
                    quality: expected_quality,
                    position: expected_position,
                    autoplay: true,
                }
            );
        }
    }

    #[test]
    fn resume_and_seek_decisions_preserve_confirmed_player_state() {
        assert_eq!(
            PlayCommand::for_state(PlaybackState::Paused, true),
            PlayCommand::Renew
        );
        assert_eq!(
            PlayCommand::for_state(PlaybackState::Playing, true),
            PlayCommand::Continue
        );
        assert_eq!(
            PlayCommand::for_state(PlaybackState::Ended, false),
            PlayCommand::Restart
        );
        assert_eq!(
            PlayCommand::for_state(PlaybackState::Idle, false),
            PlayCommand::InvalidState
        );

        let duration = Some(Duration::from_secs(5));
        assert_eq!(
            validate_seek(PlaybackState::Stopped, true, duration, Duration::ZERO),
            Err(SeekError::InvalidState)
        );
        assert_eq!(
            validate_seek(PlaybackState::Paused, false, duration, Duration::ZERO),
            Err(SeekError::NotSeekable)
        );
        assert_eq!(
            validate_seek(
                PlaybackState::Paused,
                true,
                duration,
                Duration::from_secs(5)
            ),
            Err(SeekError::InvalidPosition)
        );
        assert_eq!(
            validate_seek(PlaybackState::Playing, true, duration, Duration::ZERO),
            Ok(())
        );
        assert!(seek_fits_clock(Duration::from_nanos(i64::MAX as u64)));
        assert!(!seek_fits_clock(Duration::from_nanos(i64::MAX as u64 + 1)));
    }

    #[test]
    fn resume_seek_uses_admitted_source_facts() {
        let target = Duration::from_secs(3);
        let longer = Duration::from_secs(4);
        for (position, seekable, duration, decision) in [
            (None, false, None, ResumePosition::Beginning),
            (Some(Duration::ZERO), false, None, ResumePosition::Beginning),
            (
                Some(target),
                true,
                Some(longer),
                ResumePosition::Seek(target),
            ),
            (Some(target), true, None, ResumePosition::Seek(target)),
            (
                Some(target),
                false,
                Some(longer),
                ResumePosition::Unsupported,
            ),
            (
                Some(target),
                true,
                Some(target),
                ResumePosition::Unsupported,
            ),
        ] {
            assert_eq!(
                ResumePosition::for_source(position, seekable, duration),
                decision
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

    #[test]
    fn restore_autoplay_is_bound_to_the_exact_projected_occurrence() {
        let mut queue = MusicQueue::with_seed(42);
        let duplicate = track(Some(2_000));
        let mut fallback = track(None);
        fallback.id = "43".into();
        queue.append(duplicate.clone()).unwrap();
        queue.append(duplicate.clone()).unwrap();
        queue.append(fallback.clone()).unwrap();
        select_queue_row(&mut queue, 1).unwrap();
        let saved = QueueSnapshot::capture(&queue).unwrap().unwrap();
        let position = Duration::from_secs(3);
        let normalized = [duplicate, fallback];

        let mut original = restore(&saved, &normalized, position, true).unwrap();
        let action = original.autoplay_action().unwrap();
        let selected = action
            .plan(&original.queue, None, AudioQuality::Economy)
            .unwrap();
        assert_eq!(
            selected.occurrence,
            original.queue.occurrence_id(1).unwrap()
        );
        assert_eq!(
            selected.plan,
            PlaybackPlan {
                quality: AudioQuality::Economy,
                position: Some(Duration::from_millis(1_750)),
                autoplay: true,
            }
        );
        let stale = original.autoplay_action().unwrap();
        select_queue_row(&mut original.queue, 0).unwrap();
        assert!(matches!(
            stale.plan(&original.queue, None, AudioQuality::Economy),
            Err(PlanError::NoCurrentSelection)
        ));

        let paused = restore(&saved, &normalized, position, false).unwrap();
        assert!(paused.autoplay_action().is_none());
        assert_eq!(paused.position, Duration::from_millis(1_750));
        let fallback = restore(&saved, &normalized[1..], position, true).unwrap();
        assert!(fallback.current_changed);
        assert_eq!(fallback.omitted, 2);
        assert_eq!(fallback.queue.current().unwrap().id, "43");
        assert!(fallback.autoplay_action().is_none());
        assert_eq!(fallback.position, Duration::ZERO);
        let empty = restore(&saved, &[], position, true).unwrap();
        assert!(empty.queue.current().is_none());
        assert!(empty.autoplay_action().is_none());
    }
}
