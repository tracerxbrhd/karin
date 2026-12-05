// SPDX-License-Identifier: GPL-3.0-or-later
//! Music transport controls. Provider resolution and native media stay off GTK.

use crate::i18n::{tr, tr_format};
use std::{
    collections::VecDeque,
    thread,
    time::{Duration, Instant},
};

use super::*;
use crate::audio_cache::{AudioCache, Lease as AudioLease, bridge::OnlineCachePolicy};
use crate::settings::AudioQuality;
use crate::{
    playback::{
        PlaybackController, PlaybackError, PlaybackOutput, PlaybackSnapshot, PlaybackSource,
        PlaybackState,
    },
    playback_intent::{Action as PlaybackAction, PlaybackPlan},
    queue::{OccurrenceId, PlaybackContext},
    stream::{DeliveryCancellation, DeliveryCategory, DeliveryReport, StreamResolver},
};

mod source_renewal;

/// One timeline projection for both the label and the native adjustment.
/// Native position/duration queries can settle independently during preroll.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ProgressPresentation {
    position: Option<Duration>,
    duration: Option<Duration>,
}

impl ProgressPresentation {
    fn new(
        snapshot: Option<&PlaybackSnapshot>,
        metadata_duration_ms: Option<u64>,
        initial_position: Option<Duration>,
    ) -> Self {
        let duration = snapshot
            .and_then(|snapshot| snapshot.duration)
            .filter(|duration| !duration.is_zero())
            .or_else(|| {
                metadata_duration_ms
                    .filter(|ms| *ms > 0)
                    .map(Duration::from_millis)
            });
        let position = snapshot
            .and_then(|snapshot| snapshot.position)
            .or(initial_position)
            .map(|position| duration.map_or(position, |duration| position.min(duration)));
        Self { position, duration }
    }

    fn apply(&self, scale: &gtk::Scale, label: &gtk::Label, can_seek: bool) {
        // An unknown duration has no meaningful fraction or slider seek target.
        // In particular, 150 ms is not 15% of an invented one-second track.
        let value = self.duration.map_or(0.0, |_| {
            self.position.map_or(0.0, |position| position.as_secs_f64())
        });
        scale.set_sensitive(can_seek && self.duration.is_some());
        scale.adjustment().configure(
            value,
            0.0,
            self.duration.map_or(1.0, |duration| duration.as_secs_f64()),
            0.01,
            0.1,
            0.0,
        );
        label.set_text(&format!(
            "{} / {}",
            self.position.map_or_else(|| "—".into(), music_time),
            self.duration.map_or_else(|| "—".into(), music_time),
        ));
    }
}

struct TransportControls {
    ready: bool,
    loading: bool,
    play_pause: bool,
    previous: bool,
    next: bool,
    seek: bool,
    volume: bool,
}

struct Intent {
    serial: u64,
    session: u64,
    track: String,
    occurrence: OccurrenceId,
    playback: PlaybackPlan,
    force_online: bool,
}

#[derive(Clone, Copy)]
enum Failure {
    Offline,
    Delivery(DeliveryReport),
    Engine(PlaybackError),
}

pub(super) struct MusicPlayback {
    controller: Option<PlaybackController>,
    retired: Vec<PlaybackController>,
    serial: u64,
    track: Option<String>,
    source_occurrence: Option<OccurrenceId>,
    source_quality: AudioQuality,
    source_requested_offline: bool,
    resolving: bool,
    requested: bool,
    cancellation: Option<DeliveryCancellation>,
    pending: Option<Intent>,
    preparing: Option<(bool, Option<Duration>)>,
    // A restored continuation is presentation only, never a fabricated native
    // player state. The occurrence binding keeps duplicate service IDs distinct.
    restored_position: Option<Duration>,
    restored_occurrence: Option<OccurrenceId>,
    requested_position: Option<Duration>,
    play_intent: bool,
    cache_retry_used: bool,
    failure: Option<Failure>,
    owned_error: Option<String>,
    reported_error: Option<(u64, PlaybackError)>,
    ended_handled: bool,
    stopped: bool,
    volume: f64,
    output: PlaybackOutput,
    cache_fill_running: bool,
    cache_fill_cancel: Option<crate::audio_cache::bridge::FillControl>,
    cache_fill_pending: VecDeque<crate::audio_cache::bridge::Fill>,
    // Prepared without a Play intent: never start a background download yet.
    cache_fill_prepared: Option<crate::audio_cache::bridge::Fill>,
    pub(super) fixture_resolver: Option<StreamResolver>,
    renewal: Option<source_renewal::Renewal>,
    renewal_serial: u64,
}

impl Default for MusicPlayback {
    fn default() -> Self {
        Self {
            controller: None,
            retired: Vec::new(),
            serial: 0,
            track: None,
            source_occurrence: None,
            source_quality: AudioQuality::default(),
            source_requested_offline: false,
            resolving: false,
            requested: false,
            cancellation: None,
            pending: None,
            preparing: None,
            restored_position: None,
            restored_occurrence: None,
            requested_position: None,
            play_intent: false,
            cache_retry_used: false,
            failure: None,
            owned_error: None,
            reported_error: None,
            ended_handled: false,
            stopped: false,
            volume: f64::from(crate::settings::DEFAULT_VOLUME_PERCENT) / 100.0,
            output: PlaybackOutput::System,
            cache_fill_running: false,
            cache_fill_cancel: None,
            cache_fill_pending: VecDeque::new(),
            cache_fill_prepared: None,
            fixture_resolver: None,
            renewal: None,
            renewal_serial: 0,
        }
    }
}

impl Controller {
    pub(super) fn set_fixture_resolver(&self, resolver: StreamResolver) {
        let mut player = self.player.borrow_mut();
        player.fixture_resolver = Some(resolver);
        player.output = PlaybackOutput::Fakesink;
    }

    pub(super) fn connect_music_player(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.widgets.play.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.toggle_music();
            }
        });
        // GtkToggleButton's activation owns the active-state transition.
        // A matching render/MPRIS update can emit toggled while model is
        // immutably borrowed: compare first and never re-enter mutation then.
        let weak = Rc::downgrade(self);
        self.widgets.shuffle.connect_toggled(move |button| {
            if let Some(this) = weak.upgrade() {
                let enabled = button.is_active();
                let matches = this.model.borrow().queue.shuffle() == enabled;
                if !matches {
                    this.set_music_shuffle(enabled);
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets.repeat.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let mode = this.model.borrow().queue.repeat_mode().next_mode();
                this.set_music_repeat(mode);
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets.stop.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.stop_music();
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets
            .progress
            .connect_change_value(move |_, _, value| {
                if let Some(this) = weak.upgrade()
                    && value.is_finite()
                    && value >= 0.0
                {
                    this.seek_music(Duration::from_secs_f64(value));
                }
                glib::Propagation::Proceed
            });
        let weak = Rc::downgrade(self);
        self.widgets
            .volume
            .connect_change_value(move |_, _, value| {
                if let Some(this) = weak.upgrade()
                    && value.is_finite()
                    && (0.0..=1.0).contains(&value)
                {
                    this.set_music_volume(value);
                }
                glib::Propagation::Proceed
            });
        // No strong widget/controller capture: closing the host ends polling.
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(80), move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if this.model.borrow().closed {
                return glib::ControlFlow::Break;
            }
            this.tick_music();
            this.tick_cache_presence();
            this.tick_playback_restore();
            glib::ControlFlow::Continue
        });
    }

    pub(super) fn play_music_context(self: &Rc<Self>, context: PlaybackContext) {
        self.retain_expired_local_account();
        if context.source_kind() == crate::queue::ContextKind::Wave {
            self.widgets.status.set_title(tr!(
                "Запустите «Мою волну» из меню трека или из «Мне нравится».",
                "Start My Wave from the track menu or from Liked Tracks."
            ));
            return;
        }
        if !context.items()[context.current_index()].available {
            self.widgets.status.set_title(tr!(
                "Сервис пометил трек как недоступный.",
                "The service marked this track unavailable."
            ));
            return;
        }
        {
            let model = self.model.borrow();
            if model.closed || !model.account_valid {
                return;
            }
            if !token_allows_playback(&model) {
                drop(model);
                self.show_error(MusicError::Unauthenticated);
                return;
            }
            drop(model);
            let Some(context) = self.limit_unfinished_liked_shuffle(context) else {
                return;
            };
            self.leave_wave();
            let mut model = self.model.borrow_mut();
            // A context contains one already loaded, bounded list. Replace it
            // atomically and keep the exact clicked occurrence, including IDs
            // repeated within a playlist or a search page. No catalog fetch is
            // implied, and manually appended extras belong to the old context.
            model.queue.replace_context(context);
        }
        self.note_playback_queue_edit();
        self.follow_current_occurrence();
        self.render_queue();
        self.request_music(true, None);
    }

    pub(super) fn play_music_queue(self: &Rc<Self>, index: usize) {
        if self.is_wave_queue() && !self.wave_current_allowed() {
            self.widgets.status.set_title(
                tr!("Радиосессия завершена. Запустите волну из меню трека или из «Мне нравится».", "The radio session has ended. Start My Wave from the track menu or from Liked Tracks."),
            );
            return;
        }
        let changed_selection = {
            let mut model = self.model.borrow_mut();
            if model.closed || !model.account_valid {
                return;
            }
            let before = model.queue.current_index();
            if model
                .queue
                .items()
                .get(index)
                .is_none_or(|track| !track.available)
            {
                return;
            }
            let changed = before != Some(index);
            model.queue.select(index);
            changed
        };
        if changed_selection {
            self.note_playback_queue_edit();
        }
        self.cancel_pending_wave_for_ordinary_action();
        self.follow_current_occurrence();
        self.render_queue();
        self.request_music(true, None);
    }

    pub(super) fn play_music_track(self: &Rc<Self>, track: Track) {
        if self.is_wave_queue() {
            if let Ok(context) = PlaybackContext::new(
                crate::queue::ContextKind::SingleTrack,
                None,
                vec![track],
                0,
                false,
            ) {
                self.play_music_context(context);
            }
            return;
        }
        if !track.available {
            self.widgets.status.set_title(tr!(
                "Сервис пометил трек как недоступный.",
                "The service marked this track unavailable."
            ));
            return;
        }
        let changed_selection = {
            let mut model = self.model.borrow_mut();
            if model.closed || !model.account_valid {
                return;
            }
            let before = model.queue.current_index();
            // Prefer the already queued occurrence; never clear the user's queue.
            let index = model
                .queue
                .items()
                .iter()
                .position(|item| item.id == track.id);
            let index = match index {
                Some(index) => index,
                None => {
                    let index = model.queue.items().len();
                    if model.queue.append(track).is_err() {
                        drop(model);
                        self.widgets.status.set_title(tr!(
                            "Очередь заполнена. Удалите ненужные треки.",
                            "The queue is full. Remove tracks to make room."
                        ));
                        return;
                    }
                    index
                }
            };
            let changed = before != Some(index);
            model.queue.select(index);
            changed
        };
        if changed_selection {
            self.note_playback_queue_edit();
        }
        self.cancel_pending_wave_for_ordinary_action();
        self.follow_current_occurrence();
        self.render_queue();
        self.request_music(true, None);
    }

    pub(super) fn toggle_music(self: &Rc<Self>) {
        if self.music_requested() {
            if self.source_renewal_active() {
                self.pause_music();
            }
            return;
        }
        let snapshot = self.music_snapshot();
        match snapshot.as_ref().map(|snapshot| snapshot.state) {
            Some(PlaybackState::Playing) => self.pause_music(),
            Some(PlaybackState::Paused) => self.resume_current_source(),
            Some(PlaybackState::Ready) => {
                if let Some(snapshot) = &snapshot {
                    self.play_prepared_music(snapshot);
                }
            }
            Some(PlaybackState::Loading) => {}
            Some(PlaybackState::Error)
                if snapshot
                    .as_ref()
                    .is_some_and(|s| s.last_error == Some(PlaybackError::SourceExpired)) =>
            {
                self.resume_current_source()
            }
            _ => self.play_selected_music(snapshot),
        }
    }

    pub(super) fn play_music(self: &Rc<Self>) {
        if self.play_pending_source_renewal() {
            return;
        }
        {
            let mut player = self.player.borrow_mut();
            player.play_intent = true;
            if let Some(intent) = &mut player.pending {
                intent.playback.autoplay = true;
            }
            if let Some((autoplay, _)) = &mut player.preparing {
                *autoplay = true;
            }
        }
        self.arm_prepared_cache_fill();
        if self.music_requested() {
            return;
        }
        let snapshot = self.music_snapshot();
        match snapshot.as_ref().map(|snapshot| snapshot.state) {
            Some(PlaybackState::Playing | PlaybackState::Loading) => {}
            Some(PlaybackState::Paused) => self.resume_current_source(),
            Some(PlaybackState::Ready) => {
                if let Some(snapshot) = &snapshot {
                    self.play_prepared_music(snapshot);
                }
            }
            Some(PlaybackState::Error)
                if snapshot
                    .as_ref()
                    .is_some_and(|s| s.last_error == Some(PlaybackError::SourceExpired)) =>
            {
                self.resume_current_source()
            }
            _ => self.play_selected_music(snapshot),
        }
    }

    fn play_selected_music(self: &Rc<Self>, snapshot: Option<PlaybackSnapshot>) {
        let failed = self.player.borrow().failure.is_some()
            || snapshot
                .as_ref()
                .is_some_and(|s| s.state == PlaybackState::Error);
        let position = snapshot
            .and_then(|snapshot| snapshot.position)
            .or_else(|| self.continuation_position());
        if failed {
            self.retry_current_music(true, position);
        } else {
            self.request_music(true, position);
        }
    }

    pub(super) fn pause_music(&self) {
        if self.pause_source_renewal() {
            return;
        }
        if self
            .music_snapshot()
            .is_some_and(|snapshot| snapshot.state == PlaybackState::Playing)
        {
            let result = self
                .player
                .borrow()
                .controller
                .as_ref()
                .map(PlaybackController::pause);
            if self.music_command_result(result) {
                self.player.borrow_mut().play_intent = false;
                self.note_playback_intent();
            }
        }
    }

    fn play_prepared_music(self: &Rc<Self>, snapshot: &PlaybackSnapshot) {
        if snapshot.source_expired {
            self.resume_current_source();
            return;
        }
        self.arm_prepared_cache_fill();
        // The worker can reach Ready between GUI polls. Explicit Play must
        // consume that preparation before the worker leaves Ready; otherwise
        // its already-completed preparation would keep the UI buffering. Apply
        // the same pending resume position that the ordinary poll would use.
        let preparation = self.player.borrow_mut().preparing.take();
        if let Some((_, position)) = preparation {
            self.apply_music_resume_position(position, snapshot);
        }
        self.music_command(PlaybackController::play);
    }

    fn apply_music_resume_position(&self, position: Option<Duration>, snapshot: &PlaybackSnapshot) {
        if let Some(position) = position.filter(|value| !value.is_zero())
            && snapshot.seekable
            && snapshot.duration.is_none_or(|duration| position < duration)
        {
            self.seek_music(position);
        } else if position.is_some_and(|value| !value.is_zero()) {
            self.persistence.borrow_mut().playback.message = Some(tr!(
                "Этот источник не поддерживает сохранённую позицию. Воспроизведение начнётся сначала.",
                "The source does not support the saved position. Playback will start from the beginning."
            ));
            self.render_persistence();
        }
    }

    pub(super) fn seek_music(&self, position: Duration) {
        if position.as_nanos() > i64::MAX as u128 {
            return;
        }
        if self.seek_source_renewal(position) {
            return;
        }
        let before = self
            .music_snapshot()
            .map_or(0, |snapshot| snapshot.seek_serial);
        let result = self
            .player
            .borrow()
            .controller
            .as_ref()
            .map(|controller| controller.seek(position));
        if self.music_command_result(result) {
            // Acceptance only arms the bridge. It emits Seeked after a later
            // actual worker snapshot acknowledges this position/track binding.
            self.note_music_seek_from(position, before);
            self.note_playback_intent();
        }
    }

    pub(super) fn set_music_volume(self: &Rc<Self>, volume: f64) {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return;
        }
        self.apply_music_volume(volume);
        self.remember_music_volume((volume * 100.0).round() as u8);
    }

    pub(super) fn apply_music_volume(&self, volume: f64) {
        self.player.borrow_mut().volume = volume;
        self.music_command(|controller| controller.set_volume(volume));
        self.render_music_player();
    }

    pub(super) fn request_music(self: &Rc<Self>, autoplay: bool, position: Option<Duration>) {
        self.request_music_with_intent(PlaybackAction::PlayNew, autoplay, position);
    }

    pub(super) fn retry_current_music(self: &Rc<Self>, autoplay: bool, position: Option<Duration>) {
        self.request_music_with_intent(PlaybackAction::RetryCurrent, autoplay, position);
    }

    fn request_music_with_intent(
        self: &Rc<Self>,
        action: PlaybackAction,
        autoplay: bool,
        position: Option<Duration>,
    ) {
        self.retain_expired_local_account();
        if !self.wave_current_allowed() {
            self.widgets.status.set_title(
                tr!("Радиосессия завершена. Запустите волну из меню трека или из «Мне нравится».", "The radio session has ended. Start My Wave from the track menu or from Liked Tracks."),
            );
            return;
        }
        self.observe_wave_snapshot(self.music_snapshot().as_ref());
        let (session, track, occurrence) = {
            let model = self.model.borrow();
            if model.closed || !model.account_valid {
                return;
            }
            if !token_allows_playback(&model) {
                drop(model);
                self.show_error(MusicError::Unauthenticated);
                return;
            }
            let (Some(track), Some(occurrence)) =
                (model.queue.current(), model.queue.current_occurrence_id())
            else {
                return;
            };
            if !track.available {
                drop(model);
                self.widgets.status.set_title(tr!(
                    "Сервис пометил трек как недоступный.",
                    "The service marked this track unavailable."
                ));
                return;
            }
            (model.generation, track.id.clone(), occurrence.clone())
        };
        let playback = {
            let player = self.player.borrow();
            action.plan(
                &occurrence,
                player
                    .source_occurrence
                    .as_ref()
                    .map(|source| (source, player.source_quality)),
                self.persistence.borrow().values.audio_quality,
                autoplay,
                position,
            )
        };
        self.allow_playback_continuation();
        self.stop_music_engine();
        self.widgets
            .status
            .set_title(tr!("Получаем источник аудио…", "Loading audio source…"));
        self.widgets.status.set_subtitle("");
        {
            let mut player = self.player.borrow_mut();
            player.serial = player.serial.wrapping_add(1);
            player.track = Some(track.clone());
            player.source_occurrence = Some(occurrence.clone());
            player.source_quality = playback.quality;
            player.play_intent = playback.autoplay;
            player.requested_position = playback.position;
            player.pending = Some(Intent {
                serial: player.serial,
                session,
                track,
                occurrence,
                playback,
                force_online: false,
            });
            player.requested = true;
            player.stopped = false;
        }
        self.select_wave_cycle(self.music_serial());
        self.render_music_player();
        self.begin_music_resolution();
    }

    fn begin_music_resolution(self: &Rc<Self>) {
        let (intent, cancellation, retired) = {
            let mut player = self.player.borrow_mut();
            if player.resolving {
                return;
            }
            let Some(intent) = player.pending.take() else {
                return;
            };
            let cancellation = DeliveryCancellation::new();
            player.cancellation = Some(cancellation.clone());
            player.resolving = true;
            (intent, cancellation, player.retired.clone())
        };
        let (Some(app), Some(token)) = (self.app.upgrade(), self.model.borrow().token.clone())
        else {
            let mut player = self.player.borrow_mut();
            player.resolving = false;
            player.requested = false;
            player.failure = Some(Failure::Engine(PlaybackError::WorkerUnavailable));
            drop(player);
            self.render_music_player();
            return;
        };
        let offline = self.offline_session();
        let service = self.service.clone();
        let fixture_resolver = self.player.borrow().fixture_resolver.clone();
        let (cache_binding, cache_policy) = if offline {
            (self.audio_cache_binding(), OnlineCachePolicy::NetworkOnly)
        } else {
            self.online_cache_resolution(intent.force_online)
        };
        let hold = app.hold();
        let weak = Rc::downgrade(self);
        let track = intent.track.clone();
        let playback = intent.playback;
        glib::spawn_future_local(async move {
            let _hold_until_work_finishes = hold;
            let result = gio::spawn_blocking(move || {
                // A replacement cannot overlap an old native pipeline. Neither
                // this wait nor bounded HTTP resolution occupies GTK.
                if !wait_for_music_cleanup(&retired) {
                    return Err(Failure::Engine(PlaybackError::Timeout));
                }
                if offline {
                    let (cache, lease) = cache_binding.ok_or(Failure::Offline)?;
                    let key = crate::audio_cache::ResourceKey::track(&track)
                        .map_err(|_| Failure::Offline)?;
                    let hit = cache
                        .get_offline(&lease, key)
                        .map_err(|_| Failure::Offline)?
                        .ok_or(Failure::Offline)?;
                    if cancellation.is_cancelled() || token.is_invalidated() {
                        return Err(Failure::Offline);
                    }
                    let source =
                        PlaybackSource::cached_file_local(hit).map_err(|_| Failure::Offline)?;
                    return Ok(crate::audio_cache::bridge::Selection { source, fill: None });
                }
                let service = service.ok_or(Failure::Engine(PlaybackError::WorkerUnavailable))?;
                let resolver = match fixture_resolver {
                    Some(resolver) => resolver,
                    None => StreamResolver::new().map_err(Failure::Delivery)?,
                };
                crate::audio_cache::bridge::resolve_with_policy(
                    resolver.with_audio_quality(playback.quality),
                    &service,
                    &token,
                    &track,
                    &cancellation,
                    cache_binding,
                    cache_policy,
                )
                .map_err(Failure::Delivery)
            })
            .await
            .unwrap_or(Err(Failure::Engine(PlaybackError::WorkerUnavailable)));
            let Some(this) = weak.upgrade() else {
                return;
            };
            let current = {
                let model = this.model.borrow();
                !model.closed
                    && model.account_valid
                    && model.generation == intent.session
                    && this.player.borrow().serial == intent.serial
                    && model.queue.current_occurrence_id() == Some(&intent.occurrence)
                    && token_allows_playback(&model)
            };
            {
                let mut player = this.player.borrow_mut();
                player.resolving = false;
                player.cancellation = None;
                player
                    .retired
                    .retain(|controller| controller.snapshot().worker_running);
                if current {
                    player.requested = false;
                }
            }
            if current {
                match result {
                    Ok(selection) => {
                        let source = selection.source.admit_cache_or_online();
                        if source.cache_needs_online_resolution()
                            && this.retry_cached_music_online(playback.position)
                        {
                            crate::audio_cache::diagnostic::report(
                                crate::audio_cache::diagnostic::Event::Stale,
                                crate::audio_cache::diagnostic::Cause::AdmissionRevoked,
                            );
                            this.render_music_player();
                            this.begin_music_resolution();
                            return;
                        }
                        let output = this.player.borrow().output;
                        let volume = this.player.borrow().volume;
                        let prepared = PlaybackController::new(output).and_then(|controller| {
                            controller.set_volume(volume)?;
                            controller.prepare(source)?;
                            Ok(controller)
                        });
                        match prepared {
                            Ok(controller) => {
                                let mut player = this.player.borrow_mut();
                                player.controller = Some(controller);
                                player.source_requested_offline = offline;
                                let autoplay = playback.autoplay || player.play_intent;
                                player.preparing = Some((autoplay, playback.position));
                                player.failure = None;
                                player.ended_handled = false;
                                drop(player);
                                if let Some(fill) = selection.fill {
                                    this.queue_cache_fill(fill, autoplay);
                                }
                                if this.widgets.status.title()
                                    == tr!("Получаем источник аудио…", "Loading audio source…")
                                {
                                    this.widgets.status.set_title(tr!(
                                        "Источник получен. Готовим воспроизведение…",
                                        "Audio source loaded. Preparing playback…"
                                    ));
                                }
                            }
                            Err(error) => this.music_failure(Failure::Engine(error)),
                        }
                    }
                    Err(Failure::Delivery(report)) if this.delivery_lost_connectivity(report) => {
                        let autoplay = playback.autoplay || this.player.borrow().play_intent;
                        this.retry_current_music(autoplay, playback.position);
                        return;
                    }
                    Err(failure) => this.music_failure(failure),
                }
            }
            this.render_music_player();
            // One running resolution and only the latest pending intent.
            this.begin_music_resolution();
            this.begin_source_renewal();
        });
    }

    pub(super) fn stop_music(&self) {
        self.stop_playback_continuation();
        self.leave_wave_for_stop();
        self.cancel_music_cache(crate::audio_cache::diagnostic::Cause::UserStop);
        self.stop_music_engine();
    }

    /// Keep the queue occurrence, player serial and Wave cycle unchanged. The
    /// failed cached worker never reached actual Playing, so replacing it here
    /// cannot reset an audible listening interval. All network work still runs
    /// through begin_music_resolution after the old native worker is cleaned up.
    fn retry_cached_music_online(self: &Rc<Self>, position: Option<Duration>) -> bool {
        let model = self.model.borrow();
        if model.closed
            || model.offline
            || !model.account_valid
            || model.token.as_ref().is_none_or(AccessToken::is_expired)
        {
            return false;
        }
        let Some(track) = model.queue.current().filter(|track| track.available) else {
            return false;
        };
        let Some(occurrence) = model.queue.current_occurrence_id().cloned() else {
            return false;
        };
        let mut player = self.player.borrow_mut();
        if player.cache_retry_used
            || player.resolving
            || player.source_occurrence.as_ref() != Some(&occurrence)
        {
            return false;
        }
        if let Some(controller) = &player.controller
            && !controller.snapshot().playing_time.is_zero()
        {
            return false;
        }
        player.cache_retry_used = true;
        if let Some(old) = player.controller.take() {
            old.shutdown();
            player.retired.push(old);
        }
        let autoplay = player.play_intent;
        player.preparing = None;
        player.pending = Some(Intent {
            serial: player.serial,
            session: model.generation,
            track: track.id.clone(),
            occurrence,
            playback: PlaybackPlan {
                quality: player.source_quality,
                autoplay,
                position,
            },
            force_online: true,
        });
        player.requested = true;
        player.failure = None;
        player.reported_error = None;
        player.ended_handled = false;
        drop(player);
        drop(model);
        self.widgets
            .status
            .set_title(tr!("Получаем источник аудио…", "Loading audio source…"));
        self.widgets.status.set_subtitle("");
        true
    }

    fn online_cache_resolution(
        &self,
        force_online: bool,
    ) -> (Option<(AudioCache, AudioLease)>, OnlineCachePolicy) {
        if !force_online && let Some(binding) = self.audio_cache_binding() {
            return (
                Some(binding),
                OnlineCachePolicy::Reuse {
                    fill: self.automatic_audio_cache_allowed(),
                },
            );
        }
        // A disabled cache must still protect previously saved media from
        // a confirmed refusal. A configured but inaccessible store cannot
        // certify that a rollback would reject the same resource.
        let binding = self.audio_cache_scope_binding();
        let policy = if binding.is_none() && self.persistence.borrow().has_audio_store() {
            OnlineCachePolicy::StoreUnavailable
        } else {
            OnlineCachePolicy::NetworkOnly
        };
        (binding, policy)
    }

    fn delivery_lost_connectivity(self: &Rc<Self>, report: DeliveryReport) -> bool {
        matches!(
            report.category,
            DeliveryCategory::Network | DeliveryCategory::Timeout
        ) && self.enter_offline_after_delivery_loss()
    }

    pub(super) fn retire_online_playback_requests(&self) -> Option<(bool, Option<Duration>)> {
        let interrupted = self.interrupted_source_renewal().or_else(|| {
            let player = self.player.borrow();
            if let Some(intent) = &player.pending {
                Some((
                    player.play_intent || intent.playback.autoplay,
                    intent.playback.position,
                ))
            } else if let Some(preparation) = player.preparing {
                Some(preparation)
            } else if player.resolving && player.requested {
                Some((player.play_intent, player.requested_position))
            } else {
                None
            }
        });
        self.cancel_source_renewal();
        let mut player = self.player.borrow_mut();
        player.requested = false;
        player.pending.take();
        if let Some(cancellation) = player.cancellation.as_ref() {
            cancellation.cancel();
        }
        interrupted
    }

    /// Ordinary source replacement stops only the one native player. Already
    /// requested independent cache downloads retain their bounded tickets.
    pub(super) fn stop_music_engine(&self) {
        self.cancel_source_renewal();
        let (old, owned_error) = {
            let mut player = self.player.borrow_mut();
            player.serial = player.serial.wrapping_add(1);
            // An unarmed preparation belongs only to this player selection.
            // Armed downloads are independent and survive ordinary changes.
            if let Some(fill) = player.cache_fill_prepared.take() {
                fill.control()
                    .cancel(crate::audio_cache::diagnostic::Cause::Policy(
                        crate::audio_cache::http_policy::Reason::Cancelled,
                    ));
            }
            if let Some(cancellation) = player.cancellation.take() {
                cancellation.cancel();
            }
            player.pending = None;
            player.track = None;
            player.source_occurrence = None;
            player.requested = false;
            player.preparing = None;
            player.restored_position = None;
            player.restored_occurrence = None;
            player.requested_position = None;
            player.play_intent = false;
            player.cache_retry_used = false;
            player.failure = None;
            let owned_error = player.owned_error.take();
            player.reported_error = None;
            player.ended_handled = false;
            player.stopped = true;
            let old = player.controller.take();
            if let Some(controller) = &old {
                controller.shutdown();
                player.retired.push(controller.clone());
            }
            (old, owned_error)
        };
        if owned_error
            .as_deref()
            .is_some_and(|message| self.widgets.status.subtitle().as_deref() == Some(message))
        {
            self.widgets
                .status
                .set_title(tr!("Воспроизведение остановлено.", "Playback stopped."));
            self.widgets.status.set_subtitle("");
        }
        self.widgets.player_status.set_tooltip_text(None);
        if let Some(old) = old
            && let Some(app) = self.app.upgrade()
        {
            let hold = app.hold();
            glib::spawn_future_local(async move {
                let _hold_until_cleanup = hold;
                let cleaned = gio::spawn_blocking(move || wait_for_music_cleanup(&[old]))
                    .await
                    .unwrap_or(false);
                if !cleaned {
                    eprintln!("Karin playback: event=cleanup category=deadline");
                }
            });
        }
        self.render_controls();
        self.render_music_player();
    }

    /// Explicit global retirement never touches the native audio pipeline.
    /// Keep the running flag until its worker has actually returned, so a new
    /// selection cannot create a second background HTTP writer in parallel.
    pub(super) fn cancel_music_cache(&self, why: crate::audio_cache::diagnostic::Cause) {
        if matches!(
            why,
            crate::audio_cache::diagnostic::Cause::AccountChanged
                | crate::audio_cache::diagnostic::Cause::CacheCleared
                | crate::audio_cache::diagnostic::Cause::CacheDisabled
        ) {
            self.cancel_playlist_cache();
        }
        let mut player = self.player.borrow_mut();
        if let Some(control) = &player.cache_fill_cancel {
            control.cancel(why);
        }
        for fill in player.cache_fill_pending.drain(..) {
            fill.control().cancel(why);
        }
        if let Some(fill) = player.cache_fill_prepared.take() {
            fill.control().cancel(why);
        }
    }

    #[cfg(test)]
    pub(super) fn cache_work_settled_for_test(&self) -> bool {
        let player = self.player.borrow();
        !player.resolving && !player.cache_fill_running && player.cache_fill_pending.is_empty()
    }

    /// Fixed flags and a count only; native acceptance receipts must not expose
    /// queue identities, account data or resolved media addresses.
    #[cfg(test)]
    pub(super) fn playback_phase_for_test(&self) -> (bool, bool, bool, bool, bool, usize, bool) {
        let player = self.player.borrow();
        (
            player.requested,
            player.resolving,
            player.pending.is_some(),
            player.preparing.is_some(),
            player.stopped,
            player
                .retired
                .iter()
                .filter(|engine| engine.snapshot().worker_running)
                .count(),
            self.source_renewal_active(),
        )
    }

    #[cfg(test)]
    pub(super) fn music_cleanup_observer_for_test(&self) -> impl Fn() -> bool {
        let player = self.player.borrow();
        let controllers = player
            .controller
            .iter()
            .chain(player.retired.iter())
            .cloned()
            .collect::<Vec<_>>();
        move || {
            let player = self.player.borrow();
            !player.resolving
                && !player.cache_fill_running
                && controllers
                    .iter()
                    .all(|controller| !controller.snapshot().worker_running)
        }
    }

    pub(super) fn music_serial(&self) -> u64 {
        self.player.borrow().serial
    }

    pub(super) fn music_snapshot(&self) -> Option<PlaybackSnapshot> {
        let snapshot = self
            .player
            .borrow()
            .controller
            .as_ref()
            .map(PlaybackController::snapshot);
        self.resume_presentation(snapshot)
    }

    pub(super) fn music_audio_visualization(&self) -> Option<crate::playback::AudioVisualization> {
        self.player
            .borrow()
            .controller
            .as_ref()
            .map(PlaybackController::audio_visualization)
    }

    /// Native tests retain the actual worker handle to observe its shutdown;
    /// this exposes no engine accessor in the production application.
    #[cfg(test)]
    pub(super) fn music_controller_for_test(&self) -> Option<PlaybackController> {
        self.player.borrow().controller.clone()
    }

    pub(super) fn continuation_position(&self) -> Option<Duration> {
        let model = self.model.borrow();
        let player = self.player.borrow();
        let occurrence = model.queue.current_occurrence_id()?;
        if player.source_occurrence.as_ref() == Some(occurrence) {
            player.requested_position
        } else if player.restored_occurrence.as_ref() == Some(occurrence) {
            player.restored_position
        } else {
            None
        }
    }

    pub(super) fn present_restored_playback(&self, position: Duration) {
        let model = self.model.borrow();
        let mut player = self.player.borrow_mut();
        player.restored_position = model.queue.current().map(|_| position);
        player.restored_occurrence = model.queue.current_occurrence_id().cloned();
        player.track = model.queue.current().map(|track| track.id.clone());
        player.stopped = model.queue.current().is_none();
    }

    pub(super) fn music_playing_at_exit(&self) -> bool {
        self.player.borrow().play_intent
            && self
                .music_snapshot()
                .is_some_and(|snapshot| snapshot.state == PlaybackState::Playing)
    }

    pub(super) fn music_requested(&self) -> bool {
        self.player.borrow().requested
    }

    pub(super) fn music_matches_occurrence(&self, occurrence: Option<&OccurrenceId>) -> bool {
        occurrence.is_some() && self.player.borrow().source_occurrence.as_ref() == occurrence
    }

    pub(super) fn music_volume(&self) -> f64 {
        self.player.borrow().volume
    }

    fn music_command(
        &self,
        command: impl FnOnce(&PlaybackController) -> Result<(), PlaybackError>,
    ) {
        let result = self.player.borrow().controller.as_ref().map(command);
        self.music_command_result(result);
    }

    fn music_command_result(&self, result: Option<Result<(), PlaybackError>>) -> bool {
        match result {
            Some(Err(error)) => {
                self.music_failure(Failure::Engine(error));
                false
            }
            Some(Ok(())) => {
                let owned_error = {
                    let mut player = self.player.borrow_mut();
                    player.failure = None;
                    player.owned_error.take()
                };
                if owned_error.as_deref().is_some_and(|message| {
                    self.widgets.status.subtitle().as_deref() == Some(message)
                }) {
                    self.widgets
                        .status
                        .set_title(tr!("Управление воспроизведением.", "Playback controls."));
                    self.widgets.status.set_subtitle("");
                }
                self.widgets.player_status.set_tooltip_text(None);
                self.render_controls();
                true
            }
            None => false,
        }
    }

    fn music_failure(&self, failure: Failure) {
        self.player.borrow_mut().failure = Some(failure);
        let (title, message) = match failure {
            Failure::Offline => (
                tr!(
                    "Трек недоступен без подключения",
                    "Track unavailable offline"
                ),
                tr!(
                    "Для этого трека нет аудио, доступного для воспроизведения офлайн.",
                    "This track has no audio available for offline playback."
                )
                .into(),
            ),
            Failure::Delivery(report) => {
                eprintln!("Karin playback: event=resolution-result {report}");
                (
                    tr!(
                        "Не удалось получить источник аудио",
                        "Could not load the audio source"
                    ),
                    report.to_string(),
                )
            }
            Failure::Engine(PlaybackError::RemoteHttp(status)) => {
                eprintln!("Karin playback: stage=media category=http-rejected http={status}");
                (
                    tr!(
                        "Сервер аудио отклонил запрос",
                        "Audio server rejected the request"
                    ),
                    tr_format!(
                        "HTTP {status}. Нажмите воспроизведение, чтобы заново проверить доступ и получить источник. Запрос не повторяется автоматически.",
                        "HTTP {status}. Select Play to check access again and load the source. Karin will not retry automatically."
                    ),
                )
            }
            Failure::Engine(error) => {
                eprintln!(
                    "Karin playback: stage=media category={} http=none",
                    music_playback_category(error)
                );
                (
                    if music_command_failure(error) {
                        tr!(
                            "Не удалось выполнить действие",
                            "Could not complete the action"
                        )
                    } else {
                        tr!("Не удалось воспроизвести трек", "Could not play track")
                    },
                    music_playback_error(error).to_owned(),
                )
            }
        };
        self.player.borrow_mut().owned_error = Some(message.clone());
        self.widgets.player_status.set_tooltip_text(Some(&message));
        self.widgets.status.set_title(title);
        self.widgets.status.set_subtitle(&message);
        self.render_controls();
    }

    fn observe_playback_refusal(self: &Rc<Self>, error: PlaybackError) {
        if !matches!(error, PlaybackError::RemoteHttp(401 | 403 | 451)) {
            return;
        }
        let track = {
            let model = self.model.borrow();
            let occurrence = model.queue.current_occurrence_id();
            if !self.music_matches_occurrence(occurrence) {
                return;
            }
            model
                .queue
                .current()
                .and_then(|track| crate::audio_cache::ResourceKey::track(&track.id).ok())
        };
        let (Some(track), Some((cache, lease)), Some(app)) =
            (track, self.audio_cache_scope_binding(), self.app.upgrade())
        else {
            return;
        };
        let Some(refusal) = cache.fence_playback_refusal(&lease, track) else {
            return;
        };
        let weak = Rc::downgrade(self);
        let hold = app.hold();
        glib::spawn_future_local(async move {
            let _hold = hold;
            let _ = gio::spawn_blocking(move || cache.retire_playback_refusal(refusal)).await;
            if let Some(this) = weak.upgrade() {
                this.refresh_downloads_if_visible();
            }
        });
    }

    fn tick_music(self: &Rc<Self>) {
        self.guard_music_binding();
        let has_activity = {
            let player = self.player.borrow();
            player.requested || player.controller.is_some()
        };
        let lost_identity = {
            let model = self.model.borrow();
            (has_activity || model.offline) && !token_allows_playback(&model)
        };
        if lost_identity
            && !self.retain_expired_local_account()
            && !self.enter_offline_after_delivery_loss()
        {
            self.show_error(MusicError::Unauthenticated);
            return;
        }
        let snapshot = self.music_snapshot();
        if self.tick_source_renewal() {
            self.render_music_player();
            return;
        }
        if snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.state == PlaybackState::Error
                && snapshot.last_error == Some(PlaybackError::CachedSourceUnavailable)
                && snapshot.playing_time.is_zero()
        }) {
            let position = self
                .player
                .borrow()
                .preparing
                .and_then(|(_, position)| position)
                .or_else(|| snapshot.as_ref().and_then(|snapshot| snapshot.position));
            if self.retry_cached_music_online(position) {
                self.render_music_player();
                self.begin_music_resolution();
                return;
            }
        }
        // Confirm native listening and EOS before the ordinary queue advances.
        self.tick_radio(snapshot.as_ref());
        let mut ready = None;
        let mut ended = false;
        let mut failure = None;
        {
            let mut player = self.player.borrow_mut();
            player
                .retired
                .retain(|controller| controller.snapshot().worker_running);
            if let Some(snapshot) = &snapshot {
                if snapshot.state == PlaybackState::Ready {
                    ready = player.preparing.take();
                }
                if snapshot.state == PlaybackState::Error {
                    player.preparing = None;
                }
                if let Some(error) = snapshot.last_error
                    && player.reported_error != Some((player.serial, error))
                {
                    player.reported_error = Some((player.serial, error));
                    failure = Some(Failure::Engine(error));
                }
                if snapshot.state == PlaybackState::Ended && !player.ended_handled {
                    player.ended_handled = true;
                    ended = true;
                }
            }
        }
        if let Some((autoplay, position)) = ready {
            if let Some(snapshot) = &snapshot {
                self.apply_music_resume_position(position, snapshot);
            }
            if autoplay {
                self.music_command(PlaybackController::play);
            }
        }
        if let Some(failure) = failure {
            if let Failure::Engine(error) = failure {
                self.observe_playback_refusal(error);
                if self.offline_session()
                    && matches!(
                        error,
                        PlaybackError::Playback
                            | PlaybackError::Timeout
                            | PlaybackError::SourceUnavailable
                            | PlaybackError::CachedSourceUnavailable
                            | PlaybackError::SourceExpired
                    )
                    && !self.player.borrow().source_requested_offline
                {
                    // A remote source may keep playing buffered audio after a
                    // disconnect. Switch only if that source actually stops.
                    let (autoplay, position) = {
                        let player = self.player.borrow();
                        (
                            player.play_intent,
                            snapshot
                                .as_ref()
                                .and_then(|snapshot| snapshot.position)
                                .or(player.requested_position),
                        )
                    };
                    self.retry_current_music(autoplay, position);
                    return;
                }
            }
            self.music_failure(failure);
        }
        self.begin_cache_fill();
        if ended {
            self.skip_music(true, true);
        }
        self.render_music_player();
    }

    fn queue_cache_fill(self: &Rc<Self>, fill: crate::audio_cache::bridge::Fill, armed: bool) {
        if !self.automatic_audio_cache_allowed() {
            fill.control()
                .cancel(crate::audio_cache::diagnostic::Cause::PolicyChanged);
            return;
        }
        let fill = if let Some(track) = self.model.borrow().queue.current() {
            fill.with_track(track)
        } else {
            fill
        };
        let mut player = self.player.borrow_mut();
        let contexts = usize::from(player.cache_fill_running)
            + player.cache_fill_pending.len()
            + usize::from(player.cache_fill_prepared.is_some());
        if contexts >= 4 {
            fill.control()
                .cancel(crate::audio_cache::diagnostic::Cause::Limit);
            return;
        }
        if armed {
            crate::audio_cache::diagnostic::report(
                crate::audio_cache::diagnostic::Event::Queued,
                crate::audio_cache::diagnostic::Cause::PlayRequested,
            );
            player.cache_fill_pending.push_back(fill);
        } else {
            player.cache_fill_prepared = Some(fill);
        }
        drop(player);
        if armed {
            self.begin_cache_fill();
        }
    }

    fn arm_prepared_cache_fill(self: &Rc<Self>) {
        let mut player = self.player.borrow_mut();
        if let Some(fill) = player.cache_fill_prepared.take() {
            crate::audio_cache::diagnostic::report(
                crate::audio_cache::diagnostic::Event::Queued,
                crate::audio_cache::diagnostic::Cause::PlayRequested,
            );
            player.cache_fill_pending.push_back(fill);
        }
        drop(player);
        self.begin_cache_fill();
    }

    fn begin_cache_fill(self: &Rc<Self>) {
        if self.model.borrow().closed || !self.model.borrow().account_valid {
            return;
        }
        let fill = {
            let mut player = self.player.borrow_mut();
            if player.cache_fill_running {
                return;
            }
            let Some(fill) = player.cache_fill_pending.pop_front() else {
                return;
            };
            player.cache_fill_cancel = Some(fill.control());
            player.cache_fill_running = true;
            fill
        };
        let Some(app) = self.app.upgrade() else {
            let mut player = self.player.borrow_mut();
            player.cache_fill_running = false;
            player.cache_fill_cancel = None;
            return;
        };
        let hold = app.hold();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let _hold = hold;
            // Cache failures never mutate the online player, queue or Wave.
            let result = gio::spawn_blocking(move || fill.run()).await;
            if let Some(this) = weak.upgrade() {
                let mut player = this.player.borrow_mut();
                player.cache_fill_running = false;
                player.cache_fill_cancel = None;
                drop(player);
                if matches!(result, Ok(Ok(()))) {
                    this.refresh_downloads_if_visible();
                }
                this.begin_cache_fill();
            }
        });
    }

    fn continuation(&self) -> (bool, bool) {
        let player = self.player.borrow();
        let state = player
            .controller
            .as_ref()
            .map(|controller| controller.snapshot().state);
        let active = player.requested || player.controller.is_some();
        let autoplay = player.requested
            || matches!(
                state,
                Some(PlaybackState::Playing | PlaybackState::Loading | PlaybackState::Ended)
            );
        (active, autoplay)
    }

    pub(super) fn guard_music_binding(&self) {
        {
            let model = self.model.borrow();
            let mut player = self.player.borrow_mut();
            if player.restored_position.is_some()
                && player.restored_occurrence.as_ref() != model.queue.current_occurrence_id()
            {
                player.restored_occurrence = model.queue.current_occurrence_id().cloned();
                player.restored_position = model.queue.current().map(|_| Duration::ZERO);
                player.track = model.queue.current().map(|track| track.id.clone());
                player.stopped = model.queue.current().is_none();
            }
        }
        // This method also runs from render_queue, before the periodic poll.
        // Binding repair stops only the player, never independent cache work.
        let mismatched = {
            let model = self.model.borrow();
            let player = self.player.borrow();
            player
                .source_occurrence
                .as_ref()
                .is_some_and(|occurrence| model.queue.current_occurrence_id() != Some(occurrence))
        };
        if mismatched {
            if !self.is_wave_queue() {
                // A natural ordinary EOS is older than a pending Wave start.
                // Explicit ordinary actions cancel that pending intent in
                // their own handlers; binding repair only retires the engine.
                self.stop_music_engine();
            } else if self.wave_current_allowed() {
                self.observe_wave_snapshot(self.music_snapshot().as_ref());
                self.stop_music_engine();
            } else {
                self.stop_music();
            }
        }
    }

    pub(super) fn skip_music(self: &Rc<Self>, forward: bool, eos: bool) {
        if self.is_wave_queue() && !self.wave_current_allowed() {
            return;
        }
        self.note_playback_intent();
        self.observe_wave_snapshot(self.music_snapshot().as_ref());
        let (active, autoplay) = self.continuation();
        if !eos {
            self.cancel_source_renewal();
        }
        let (advanced, changed_occurrence) = {
            let mut model = self.model.borrow_mut();
            let before = model.queue.current_index();
            let advanced = if eos {
                model.queue.advance_eos().is_some()
            } else if forward {
                model.queue.next_track().is_some()
            } else {
                model.queue.previous_track().is_some()
            };
            (advanced, before != model.queue.current_index())
        };
        if !advanced {
            if forward {
                self.wave_wait_for_next(eos);
            }
            return;
        }
        if !eos {
            if changed_occurrence {
                self.note_playback_queue_edit();
            }
            self.cancel_pending_wave_for_ordinary_action();
        }
        // Repeat One is another resource/playback cycle of the same position,
        // not a new occurrence: explicit metadata must stay selected.
        if changed_occurrence {
            self.follow_current_occurrence();
        }
        self.render_queue();
        if active {
            self.request_music(autoplay || eos, None);
            if !changed_occurrence {
                self.note_repeat_restart(self.music_serial());
            }
        }
    }

    #[cfg(test)]
    pub(super) fn select_music_queue(self: &Rc<Self>, index: usize) {
        let (active, autoplay) = self.continuation();
        let changed = {
            let mut model = self.model.borrow_mut();
            let changed = model.queue.current_index() != Some(index);
            changed && model.queue.select(index).is_some()
        };
        if !changed {
            return;
        }
        self.follow_current_occurrence();
        self.render_queue();
        if active {
            self.request_music(autoplay, None);
        }
    }

    pub(super) fn remove_music_queue(self: &Rc<Self>, index: usize) {
        if index >= self.model.borrow().queue.items().len() {
            return;
        }
        self.note_playback_queue_edit();
        self.cancel_pending_wave_for_ordinary_action();
        let was_wave = self.is_wave_queue();
        self.observe_wave_snapshot(self.music_snapshot().as_ref());
        let (active, autoplay) = self.continuation();
        let removed_current = {
            let mut model = self.model.borrow_mut();
            let current = model.queue.current_index() == Some(index);
            model.queue.remove(index);
            current
        };
        if was_wave && !self.is_wave_queue() {
            self.leave_wave();
        }
        if removed_current {
            self.follow_current_occurrence();
        } else {
            self.observe_current_occurrence();
        }
        self.render_queue();
        if active && removed_current {
            self.stop_music_engine();
            if self
                .model
                .borrow()
                .queue
                .current()
                .is_some_and(|track| track.available)
            {
                self.request_music(autoplay, None);
            }
        }
    }

    pub(super) fn set_music_shuffle(self: &Rc<Self>, enabled: bool) {
        if self.is_wave_queue() || self.model.borrow().closed {
            return;
        }
        let mut model = self.model.borrow_mut();
        if model.closed || model.queue.shuffle() == enabled {
            return;
        }
        model.queue.set_shuffle(enabled);
        drop(model);
        self.note_playback_queue_edit();
        self.render_queue();
        self.publish_mpris();
    }

    pub(super) fn set_music_repeat(self: &Rc<Self>, mode: crate::queue::RepeatMode) {
        if self.is_wave_queue() || self.model.borrow().closed {
            return;
        }
        let mut model = self.model.borrow_mut();
        if model.closed || model.queue.repeat_mode() == mode {
            return;
        }
        model.queue.set_repeat_mode(mode);
        drop(model);
        self.note_playback_queue_edit();
        self.render_queue();
        self.publish_mpris();
    }

    pub(super) fn wave_playback_failure(
        &self,
    ) -> Option<(super::radio::RadioStage, super::radio::RadioFailure)> {
        use super::radio::{RadioFailure, RadioStage};
        let player = self.player.borrow();
        match player.failure? {
            Failure::Delivery(report) => {
                use crate::stream::DeliveryCategory;
                let category = match report.category {
                    DeliveryCategory::Network => RadioFailure::Network,
                    DeliveryCategory::Timeout => RadioFailure::Timeout,
                    DeliveryCategory::AccessDenied | DeliveryCategory::SessionRequired => {
                        RadioFailure::Authentication
                    }
                    DeliveryCategory::Forbidden => RadioFailure::Forbidden,
                    DeliveryCategory::Restricted => RadioFailure::Restricted,
                    DeliveryCategory::RateLimited => RadioFailure::RateLimited,
                    DeliveryCategory::HttpRejected => RadioFailure::Http,
                    _ => RadioFailure::Unsupported,
                };
                Some((RadioStage::Delivery, category))
            }
            Failure::Engine(_)
                if player
                    .controller
                    .as_ref()
                    .is_some_and(|p| p.snapshot().state == PlaybackState::Error) =>
            {
                Some((RadioStage::Playback, RadioFailure::Unavailable))
            }
            _ => None,
        }
    }

    fn transport_controls(
        &self,
        model: &Model,
        player: &MusicPlayback,
        snapshot: Option<&PlaybackSnapshot>,
    ) -> TransportControls {
        let state = snapshot.map_or(PlaybackState::Idle, |snapshot| snapshot.state);
        let ready = model.account_valid && !model.closed && token_allows_playback(model);
        let loading =
            player.requested || player.preparing.is_some() || state == PlaybackState::Loading;
        let can_navigate = self.wave_current_allowed();
        let playable_state = matches!(
            state,
            PlaybackState::Ready | PlaybackState::Playing | PlaybackState::Paused
        );
        TransportControls {
            ready,
            loading,
            play_pause: ready
                && model.queue.current().is_some_and(|track| track.available)
                && (!loading || self.source_renewal_active())
                && (can_navigate || playable_state),
            previous: ready && can_navigate && model.queue.can_go_previous(),
            next: ready && can_navigate && (model.queue.can_go_next() || self.is_wave_queue()),
            seek: ready && playable_state && snapshot.is_some_and(|snapshot| snapshot.seekable),
            volume: ready && player.controller.is_some() && state != PlaybackState::Error,
        }
    }

    pub(super) fn mini_snapshot(&self) -> Option<MiniSnapshot> {
        let model = self.model.borrow();
        if model.closed {
            return None;
        }
        let player = self.player.borrow();
        let occurrence = model.queue.current_occurrence_id();
        let playback = occurrence
            .filter(|occurrence| player.source_occurrence.as_ref() == Some(*occurrence))
            .and_then(|_| self.music_snapshot());
        let controls = self.transport_controls(&model, &player, playback.as_ref());
        let selected = model.queue.current().filter(|_| controls.ready);
        let restored_position = occurrence
            .filter(|occurrence| player.restored_occurrence.as_ref() == Some(*occurrence))
            .and(player.restored_position);
        let progress = ProgressPresentation::new(
            playback.as_ref().filter(|_| selected.is_some()),
            selected.and_then(|track| track.duration_ms),
            restored_position.filter(|_| selected.is_some()),
        );
        Some(MiniSnapshot {
            title: selected.map(|track| track.title.clone()),
            artist: selected
                .filter(|track| !track.artists.is_empty())
                .map(|track| track.artists.join(", ")),
            cover: selected
                .and(occurrence)
                .and_then(|occurrence| self.mini_cover(model.generation, occurrence)),
            position: progress.position,
            duration: progress.duration,
            volume: player.volume,
            playback_state: playback
                .filter(|_| selected.is_some())
                .map_or(PlaybackState::Idle, |snapshot| snapshot.state),
            loading: selected.is_some() && controls.loading && player.failure.is_none(),
            can_previous: controls.previous,
            can_play_pause: controls.play_pause,
            can_next: controls.next,
            can_seek: controls.seek && progress.duration.is_some(),
            can_volume: controls.volume,
            shuffle: model.queue.shuffle(),
            repeat: model.queue.repeat_mode(),
            can_change_order: selected.is_some() && !self.is_wave_queue(),
            visualization: Default::default(),
        })
    }

    pub(super) fn render_music_player(&self) {
        let model = self.model.borrow();
        let player = self.player.borrow();
        let snapshot =
            self.resume_presentation(player.controller.as_ref().map(PlaybackController::snapshot));
        let state = snapshot
            .as_ref()
            .map_or(PlaybackState::Idle, |snapshot| snapshot.state);
        let selected = model.queue.current();
        let controls = self.transport_controls(&model, &player, snapshot.as_ref());
        // Presentation follows an actual playback attempt/owned pipeline, not
        // the presence of a selected queue entry or a retired/cancelled job.
        // Errors remain reachable for Retry; pause/ready keep the same footer.
        let active_footer = model.account_valid
            && !model.closed
            && selected.is_some()
            && !player.stopped
            && (player.requested
                || player.pending.is_some()
                || player.preparing.is_some()
                || player.failure.is_some()
                || player.controller.is_some()
                || player.restored_position.is_some());
        self.widgets.player_revealer.set_reveal_child(active_footer);
        let caption = if let Some(failure) = player.failure {
            match failure {
                Failure::Offline => tr!(
                    "Нет аудио для воспроизведения офлайн",
                    "No audio available offline"
                ),
                Failure::Delivery(_) => {
                    tr!("Источник аудио недоступен", "Audio source unavailable")
                }
                Failure::Engine(PlaybackError::SourceExpired) => {
                    tr!("Источник аудио истёк", "Audio source expired")
                }
                Failure::Engine(error) if music_command_failure(error) => {
                    tr!("Действие недоступно", "Action unavailable")
                }
                Failure::Engine(_) => tr!("Ошибка воспроизведения", "Playback error"),
            }
        } else if player.requested && self.source_renewal_active() {
            tr!("Возобновляем воспроизведение…", "Resuming playback…")
        } else if player.requested {
            tr!("Получаем аудио…", "Loading audio…")
        } else if player.preparing.is_some() {
            tr!("Буферизация…", "Buffering…")
        } else if player.controller.is_none()
            && player
                .retired
                .iter()
                .any(|controller| controller.snapshot().worker_running)
        {
            tr!("Останавливаем…", "Stopping…")
        } else if player.restored_position.is_some() {
            tr!(
                "Сохранённая очередь · нажмите «Воспроизвести», чтобы продолжить",
                "Saved queue · Select Play to continue"
            )
        } else {
            match state {
                PlaybackState::Loading => tr!("Буферизация…", "Buffering…"),
                PlaybackState::Ready => tr!("Готово к воспроизведению", "Ready to play"),
                PlaybackState::Playing => tr!("Воспроизведение", "Playing"),
                PlaybackState::Paused => tr!("Пауза", "Pause"),
                PlaybackState::Ended => tr!("Трек завершён", "Track ended"),
                PlaybackState::Stopped => tr!("Остановлено", "Stopped"),
                PlaybackState::Error => tr!("Ошибка воспроизведения", "Playback error"),
                PlaybackState::Idle if player.stopped && selected.is_some() => {
                    tr!("Остановлено", "Stopped")
                }
                _ => "",
            }
        };
        self.widgets.player_status.set_text(caption);
        self.widgets
            .player_status
            .set_visible(player.failure.is_some() || state == PlaybackState::Error);
        // Loading has the stable native Play-button surface: removing a text
        // row at the end of resolution must not move the footer mid-reveal.
        // Errors retain their full-width readable feedback and real Retry.
        let spinner_loading = controls.loading
            && active_footer
            && player.failure.is_none()
            && (self.source_renewal_active()
                || !matches!(state, PlaybackState::Paused | PlaybackState::Error));
        player_bar::set_play_presentation(
            &self.widgets.play,
            state == PlaybackState::Playing,
            spinner_loading,
        );
        let play_label = if spinner_loading {
            caption
        } else {
            match state {
                PlaybackState::Playing => tr!("Пауза", "Pause"),
                PlaybackState::Paused => tr!("Продолжить", "Resume"),
                PlaybackState::Error => tr!(
                    "Получить источник заново и повторить",
                    "Reload Audio and Retry"
                ),
                _ => tr!("Воспроизвести выбранный трек", "Play Selected Track"),
            }
        };
        self.widgets.play.set_tooltip_text(Some(play_label));
        self.widgets
            .play
            .update_property(&[gtk::accessible::Property::Label(play_label)]);
        self.widgets.play.set_sensitive(controls.play_pause);
        self.widgets.stop.set_sensitive(
            player.requested || player.controller.is_some() || player.restored_position.is_some(),
        );
        self.widgets.volume.set_sensitive(controls.volume);
        self.widgets.volume.set_value(player.volume);
        self.widgets.shuffle.set_active(model.queue.shuffle());
        self.widgets
            .shuffle
            .set_sensitive(controls.ready && !self.is_wave_queue());
        let shuffle_label = if model.queue.shuffle() {
            tr!("Перемешивание включено", "Shuffle On")
        } else {
            tr!("Перемешивание выключено", "Shuffle Off")
        };
        self.widgets
            .shuffle
            .set_tooltip_text(Some(if self.is_wave_queue() {
                tr!(
                    "В «Моей волне» порядок определяет сервис",
                    "My Wave uses the order provided by the service"
                )
            } else {
                shuffle_label
            }));
        self.widgets
            .shuffle
            .update_property(&[gtk::accessible::Property::Label(shuffle_label)]);
        let repeat_label = match model.queue.repeat_mode() {
            crate::queue::RepeatMode::Off => tr!("Повтор выключен", "Repeat Off"),
            crate::queue::RepeatMode::Queue => tr!("Повтор очереди", "Repeat Queue"),
            crate::queue::RepeatMode::One => tr!("Повтор одного трека", "Repeat One"),
        };
        player_bar::set_repeat_one_badge(
            &self.widgets.repeat,
            model.queue.repeat_mode() == crate::queue::RepeatMode::One,
        );
        self.widgets
            .repeat
            .set_sensitive(controls.ready && !self.is_wave_queue());
        self.widgets
            .repeat
            .set_tooltip_text(Some(if self.is_wave_queue() {
                tr!(
                    "Повтор не применяется к непрерывной «Моей волне»",
                    "Continuous My Wave playback does not support Repeat"
                )
            } else {
                repeat_label
            }));
        self.widgets
            .repeat
            .update_property(&[gtk::accessible::Property::Label(repeat_label)]);
        if model.queue.repeat_mode() == crate::queue::RepeatMode::Off {
            self.widgets.repeat.remove_css_class("active");
        } else {
            self.widgets.repeat.add_css_class("active");
        }
        self.widgets.previous.set_sensitive(controls.previous);
        self.widgets.next.set_sensitive(controls.next);
        let progress = ProgressPresentation::new(
            snapshot.as_ref(),
            selected.and_then(|track| track.duration_ms),
            player.restored_position.or_else(|| {
                // Delivery or an early worker failure never established a time.
                // A fresh Error snapshot may precede the UI's failure flag.
                selected
                    .filter(|_| player.failure.is_none() && state != PlaybackState::Error)
                    .map(|_| Duration::ZERO)
            }),
        );
        progress.apply(
            &self.widgets.progress,
            &self.widgets.position,
            controls.seek,
        );
        self.widgets.home_player.render(
            selected.filter(|_| controls.ready && active_footer),
            self.artwork.as_ref(),
        );
        drop(player);
        drop(model);
        self.publish_mpris();
        self.render_now_playing();
        self.sync_track_pane();
        self.sync_track_extras_position();
        self.sync_cache_presence_targets();
        self.sync_cache_source_tooltip();
        self.sync_catalog_rows_if_current_changed();
        self.sync_wave_queue_controls();
    }
}

pub(super) fn token_allows_playback(model: &Model) -> bool {
    model.token.as_ref().is_some_and(|token| {
        if model.offline {
            !token.is_invalidated()
        } else {
            !token.is_expired()
        }
    })
}

fn wait_for_music_cleanup(controllers: &[PlaybackController]) -> bool {
    let deadline = Instant::now() + Duration::from_secs(6);
    while controllers
        .iter()
        .any(|controller| controller.snapshot().worker_running)
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(10));
    }
    controllers
        .iter()
        .all(|controller| !controller.snapshot().worker_running)
}

pub(in crate::ui) fn music_time(value: Duration) -> String {
    format!("{}:{:02}", value.as_secs() / 60, value.as_secs() % 60)
}

fn music_playback_error(error: PlaybackError) -> &'static str {
    match error {
        PlaybackError::RemoteHttp(_) => tr!(
            "Сервер аудио отклонил запрос. Получите источник заново.",
            "The audio server rejected the request. Reload the source."
        ),
        PlaybackError::SourceExpired => {
            tr!(
                "Адрес аудио истёк. Нажмите воспроизведение, чтобы получить источник заново.",
                "The audio link expired. Select Play to load the source again."
            )
        }
        PlaybackError::SourcePolicy => tr!(
            "Источник аудио не прошёл безопасную проверку.",
            "The audio source failed the safety check."
        ),
        PlaybackError::NotSeekable | PlaybackError::SeekFailed | PlaybackError::InvalidSeek => {
            tr!("Перемотка сейчас недоступна.", "Seeking is unavailable.")
        }
        PlaybackError::InvalidVolume => tr!(
            "Укажите громкость от 0 до 100%.",
            "Enter a volume between 0 and 100%."
        ),
        PlaybackError::QueueFull => tr!(
            "Слишком много команд. Повторите действие.",
            "Too many commands. Try again."
        ),
        PlaybackError::Timeout | PlaybackError::StateChange => {
            tr!(
                "Аудиодвижок не завершил переход. Нажмите воспроизведение для повторной попытки.",
                "The audio engine could not change state. Select Play to try again."
            )
        }
        PlaybackError::Pipeline | PlaybackError::Initialization => {
            tr!(
                "Проверьте установку GStreamer и системный аудиовыход.",
                "Check GStreamer and your system audio output."
            )
        }
        PlaybackError::Playback
        | PlaybackError::SourceUnavailable
        | PlaybackError::CachedSourceUnavailable
        | PlaybackError::DiagnosticMedia => {
            tr!(
                "Не удалось прочитать аудио или открыть аудиовыход. Нажмите воспроизведение для повторной попытки.",
                "Could not read the audio or open the audio output. Select Play to try again."
            )
        }
        PlaybackError::InvalidState => tr!(
            "Дождитесь готовности аудио и повторите действие.",
            "Wait for the audio to be ready and try again."
        ),
        PlaybackError::WorkerUnavailable | PlaybackError::ShuttingDown => {
            tr!(
                "Проигрыватель завершает работу. Нажмите воспроизведение для повторной попытки.",
                "The player is shutting down. Select Play to try again."
            )
        }
    }
}

fn music_playback_category(error: PlaybackError) -> &'static str {
    match error {
        PlaybackError::RemoteHttp(_) => "http-rejected",
        PlaybackError::SourceExpired => "source-expired",
        PlaybackError::SourcePolicy => "source-policy",
        PlaybackError::NotSeekable | PlaybackError::SeekFailed | PlaybackError::InvalidSeek => {
            "seek-unavailable"
        }
        PlaybackError::InvalidVolume => "invalid-volume",
        PlaybackError::QueueFull => "command-queue-full",
        PlaybackError::Timeout => "timeout",
        PlaybackError::StateChange => "state-change",
        PlaybackError::Pipeline | PlaybackError::Initialization => "audio-component-unavailable",
        PlaybackError::Playback
        | PlaybackError::SourceUnavailable
        | PlaybackError::CachedSourceUnavailable
        | PlaybackError::DiagnosticMedia => "media-or-output-failed",
        PlaybackError::InvalidState => "invalid-state",
        PlaybackError::WorkerUnavailable | PlaybackError::ShuttingDown => "worker-unavailable",
    }
}

fn music_command_failure(error: PlaybackError) -> bool {
    matches!(
        error,
        PlaybackError::NotSeekable
            | PlaybackError::SeekFailed
            | PlaybackError::InvalidSeek
            | PlaybackError::InvalidVolume
            | PlaybackError::QueueFull
            | PlaybackError::InvalidState
    )
}

#[cfg(test)]
pub(super) mod tests;
