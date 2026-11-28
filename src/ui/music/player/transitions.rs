// SPDX-License-Identifier: GPL-3.0-or-later
//! Admit one already cached queue successor and commit on the native handoff.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::*;
use crate::settings::TrackTransition;

const PREPARE_WITHIN: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct Transitions {
    pub(super) overlap: Option<Duration>,
    attempt: Option<Attempt>,
    running: bool,
    sequence: u64,
    confirmed: Option<u64>,
    observed: Option<PlaybackSnapshot>,
}

struct Attempt {
    id: u64,
    serial: u64,
    current: OccurrenceId,
    next: OccurrenceId,
    session: u64,
    cancellation: DeliveryCancellation,
    valid: Arc<AtomicBool>,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.cancellation.cancel();
        self.valid.store(false, Ordering::Release);
    }
}

impl Transitions {
    pub(super) fn reset(&mut self) {
        self.cancel();
        self.overlap = None;
        self.confirmed = None;
        self.observed = None;
    }

    pub(super) fn cancel(&mut self) {
        self.attempt = None;
    }

    pub(super) fn presenting(&self, snapshot: PlaybackSnapshot) -> Option<PlaybackSnapshot> {
        if snapshot.handoff == self.confirmed {
            Some(snapshot)
        } else {
            self.observed.clone()
        }
    }
}

impl Controller {
    pub(in crate::ui::music) fn transition_preference(&self) -> Option<Duration> {
        let prefs = &self.persistence.borrow().values;
        if !prefs.cache_enabled {
            return None;
        }
        match prefs.track_transition {
            TrackTransition::Standard => None,
            TrackTransition::Gapless => Some(Duration::ZERO),
            TrackTransition::Crossfade => Some(Duration::from_secs(prefs.crossfade_seconds.into())),
        }
    }

    pub(in crate::ui::music) fn invalidate_outdated_transition(&self) {
        let configured = self.transition_preference();
        let model = self.model.borrow();
        let mut player = self.player.borrow_mut();
        if let Some(attempt) = &player.transitions.attempt
            && (player.transitions.overlap != configured
                || attempt.serial != player.serial
                || attempt.session != model.generation
                || !model.account_valid
                || model.queue.current_occurrence_id() != Some(&attempt.current)
                || model.queue.transition_next().map(|(id, _)| id) != Some(&attempt.next))
        {
            player.transitions.cancel();
        }
    }

    pub(super) fn tick_transition(self: &Rc<Self>, snapshot: &PlaybackSnapshot) {
        self.invalidate_outdated_transition();
        if !snapshot.transitions_active
            || snapshot.state != PlaybackState::Playing
            || snapshot
                .position
                .zip(snapshot.duration)
                .is_none_or(|(pos, total)| total.saturating_sub(pos) > PREPARE_WITHIN)
        {
            return;
        }
        let configured = self.transition_preference();
        let Some((cache, lease)) = self.audio_cache_binding() else {
            return;
        };
        let (Some(service), Some(app)) = (self.service.clone(), self.app.upgrade()) else {
            return;
        };
        let (cancellation, id, track, token, fixture, valid) = {
            let model = self.model.borrow();
            let mut player = self.player.borrow_mut();
            if player.transitions.running
                || player.transitions.attempt.is_some()
                || player.transitions.overlap != configured
                || !model.account_valid
                || model.closed
            {
                return;
            }
            let (Some(token), Some((next, track)), Some(current)) = (
                model.token.clone(),
                model.queue.transition_next(),
                model.queue.current_occurrence_id(),
            ) else {
                return;
            };
            if player.source_occurrence.as_ref() != Some(current) {
                return;
            }
            let cancellation = DeliveryCancellation::new();
            let valid = Arc::new(AtomicBool::new(true));
            player.transitions.sequence = player.transitions.sequence.wrapping_add(1);
            let id = player.transitions.sequence;
            player.transitions.attempt = Some(Attempt {
                id,
                serial: player.serial,
                current: current.clone(),
                next: next.clone(),
                session: model.generation,
                cancellation: cancellation.clone(),
                valid: valid.clone(),
            });
            player.transitions.running = true;
            (
                cancellation,
                id,
                track.id.clone(),
                token,
                player.fixture_resolver.clone(),
                valid,
            )
        };
        let generation = snapshot.generation;
        let hold = app.hold();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let _hold = hold;
            let source = gio::spawn_blocking(move || {
                let resolver = fixture.or_else(|| StreamResolver::new().ok())?;
                crate::audio_cache::bridge::transition_source(
                    resolver,
                    &service,
                    &token,
                    &track,
                    &cancellation,
                    (cache, lease),
                )
            })
            .await
            .ok()
            .flatten();
            let Some(this) = weak.upgrade() else {
                return;
            };
            this.invalidate_outdated_transition();
            let mut player = this.player.borrow_mut();
            player.transitions.running = false;
            if let Some(source) = source
                && valid.load(Ordering::Acquire)
                && let Some(controller) = &player.controller
            {
                // A full or retired command lane leaves ordinary EOS intact.
                let _ = controller.stage_transition(generation, id, source, valid);
            }
        });
    }

    /// Called before reading the public transport snapshot. The queue and its
    /// metadata advance only for the exact successor acknowledged by output.
    pub(super) fn accept_transition(self: &Rc<Self>) -> bool {
        let handoff = {
            let mut player = self.player.borrow_mut();
            let Some(snapshot) = player.controller.as_ref().map(PlaybackController::snapshot)
            else {
                return false;
            };
            if snapshot.handoff == player.transitions.confirmed {
                player.transitions.observed = snapshot.transitions_active.then_some(snapshot);
                return false;
            }
            snapshot.handoff
        };
        self.invalidate_outdated_transition();
        let changed = {
            let mut model = self.model.borrow_mut();
            let mut player = self.player.borrow_mut();
            let attempt = player.transitions.attempt.take();
            player.transitions.confirmed = handoff;
            player.transitions.observed = None;
            if let Some(attempt) = attempt
                && Some(attempt.id) == handoff
                && model.queue.advance_eos().is_some()
            {
                debug_assert_eq!(model.queue.current_occurrence_id(), Some(&attempt.next));
                player.serial = player.serial.wrapping_add(1);
                player.track = model.queue.current().map(|track| track.id.clone());
                player.source_occurrence = Some(attempt.next.clone());
                player.cache_retry_used = false;
                player.reported_error = None;
                player.failure = None;
                player.stopped = false;
                player.ended_handled = false;
                true
            } else {
                false
            }
        };
        if changed {
            self.note_playback_intent();
            self.follow_current_occurrence();
            self.render_queue();
            false
        } else {
            // A queue/setting edit can race the final native observation.
            // Retire that output, then allow only ordinary current queue EOS.
            let serial = self.music_serial();
            self.skip_music(true, true);
            if self.music_serial() == serial {
                self.stop_music_engine();
            }
            true
        }
    }
}
