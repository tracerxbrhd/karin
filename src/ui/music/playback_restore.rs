// SPDX-License-Identifier: GPL-3.0-or-later
//! Account-bound continuation of the ordinary queue. This never prepares audio.
use super::*;
use crate::i18n::tr;
use crate::{
    audio_cache::{AudioCache, Lease as AudioLease, ResourceKey},
    cache::{AccountScope, CacheLease},
    catalog_cache::CachedCatalog,
    playback_session::{LoadStatus, PlaybackSessionStore, PlaybackSnapshot, SaveTicket},
};
use std::{
    collections::BTreeMap,
    sync::mpsc,
    time::{Duration, Instant},
};

const SAVE_INTERVAL: Duration = Duration::from_secs(5);

struct OfflineProjection {
    durable: PlaybackSnapshot,
    original_occurrence: Option<crate::queue::OccurrenceId>,
}

// An absent write keeps storage untouched. A write without a snapshot
// removes the continuation.
struct ContinuationWrite(Option<PlaybackSnapshot>);

pub(super) struct State {
    store: Option<PlaybackSessionStore>,
    scope: Option<AccountScope>,
    generation: u64,
    loading: bool,
    cancellation: Option<gio::Cancellable>,
    restore_disallowed: bool,
    writes: usize,
    closing: bool,
    suppressed: bool,
    checked: Instant,
    event_due: Option<Instant>,
    last: Option<PlaybackSnapshot>,
    offline_projection: Option<OfflineProjection>,
    write_retry: bool,
    pub(super) message: Option<&'static str>,
    pub(super) retry: bool,
    delete_retry: bool,
    deletion: Option<(u64, mpsc::Receiver<Result<(), ()>>)>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            store: None,
            scope: None,
            generation: 0,
            loading: false,
            cancellation: None,
            restore_disallowed: false,
            writes: 0,
            closing: false,
            suppressed: false,
            checked: Instant::now(),
            event_due: None,
            last: None,
            offline_projection: None,
            write_retry: false,
            message: None,
            retry: false,
            delete_retry: false,
            deletion: None,
        }
    }
}
impl State {
    /// Native fixtures share their own path across reopen, never ambient XDG
    /// application data. Production construction and restore remain unchanged.
    #[cfg(test)]
    pub(super) fn set_store_for_test(&mut self, store: PlaybackSessionStore) {
        self.store = Some(store);
    }

    pub(super) fn loading(&self) -> bool {
        self.loading
    }

    fn cancel_load(&mut self) {
        if let Some(cancellation) = self.cancellation.take() {
            cancellation.cancel();
        }
        self.generation = self.generation.wrapping_add(1);
        self.loading = false;
    }
}

pub(super) enum Deletion {
    Account {
        store: PlaybackSessionStore,
        ticket: SaveTicket,
    },
    UnknownAccount(PlaybackSessionStore),
}
impl Deletion {
    pub(super) fn run(self) -> Result<(), ()> {
        match self {
            Self::UnknownAccount(store) => store.clear_all().map_err(|_| ()),
            Self::Account { store, ticket } => store
                .save_if_current(&ticket, None)
                .and_then(|current| {
                    current
                        .then_some(())
                        .ok_or(crate::playback_session::SnapshotError::Superseded)
                })
                .map_err(|_| ()),
        }
    }
}

fn offline_tracks(
    snapshot: &PlaybackSnapshot,
    audio: Option<&(AudioCache, AudioLease)>,
    catalog: Option<(CachedCatalog, CacheLease)>,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<Track>, ()> {
    let Some((cache, lease)) = audio else {
        return Ok(Vec::new());
    };
    let mut tracks = Vec::new();
    let mut legacy = None;
    for id in snapshot.ids() {
        if cancelled() || !cache.presence_current(lease) {
            return Err(());
        }
        let resource = ResourceKey::track(&id).map_err(|_| ())?;
        if !cache
            .offline_availability(lease, resource)
            .map_err(|_| ())?
        {
            continue;
        }
        let description = cache
            .stored_track_description(lease, resource)
            .map_err(|_| ())?;
        let description = description.or_else(|| {
            let (catalog, lease) = catalog.as_ref()?;
            let legacy = legacy.get_or_insert_with(|| {
                let mut tracks = BTreeMap::new();
                super::collection_saved::collect_legacy_candidates(catalog, lease, &mut tracks);
                tracks
            });
            legacy.get(&id).cloned()
        });
        let mut track = description.unwrap_or_else(|| Track {
            id: id.clone(),
            title: tr!("Сохранённый трек", "Saved Track").into(),
            artists: Vec::new(),
            artist_links: Vec::new(),
            album_id: None,
            album_title: None,
            duration_ms: None,
            cover: None,
            explicit: false,
            available: true,
        });
        // The metadata can be stored under a canonical alias of this resource.
        // Keep the original validated selector for every saved occurrence.
        track.id = id;
        tracks.push(track);
    }
    (!cancelled() && cache.presence_current(lease))
        .then_some(tracks)
        .ok_or(())
}

impl Controller {
    pub(super) fn bind_playback_account(&self, scope: AccountScope) {
        let mut p = self.persistence.borrow_mut();
        p.playback.scope = Some(scope);
        p.playback.suppressed = false;
    }

    /// Retires UI work before token/account replacement. No disk I/O occurs here.
    pub(super) fn retire_playback_restore(&self) {
        self.retire_playback_binding(false);
    }

    pub(super) fn suspend_playback_restore_offline(&self) {
        self.retire_playback_binding(true);
    }

    fn retire_playback_binding(&self, preserve_projection: bool) {
        let mut p = self.persistence.borrow_mut();
        let state = &mut p.playback;
        state.cancel_load();
        state.restore_disallowed = false;
        state.last = None;
        if !preserve_projection {
            state.offline_projection = None;
        }
        state.message = None;
        state.retry = false;
        state.delete_retry = false;
        state.suppressed = true;
        // A newly opened window can share the previous window's closing
        // writer before it has admitted its own account. Do not retire it.
        if state.scope.is_some()
            && let Some(store) = &state.store
        {
            let _ = store.invalidate();
        }
    }

    pub(super) fn start_playback_restore(self: &Rc<Self>, scope: AccountScope) {
        let (offline, token, session) =
            {
                let model = self.model.borrow();
                if !model.account_valid || !model.queue.items().is_empty() {
                    return;
                }
                let Some(token) = model.token.clone().filter(|token| {
                    !token.is_invalidated() && (model.offline || !token.is_expired())
                }) else {
                    return;
                };
                (model.offline, token, model.generation)
            };
        let service = self.service.clone();
        if !offline && service.is_none() {
            return;
        }
        let audio = offline.then(|| self.audio_cache_binding()).flatten();
        let catalog = offline.then(|| self.saved_catalog_binding()).flatten();
        let cancellation = gio::Cancellable::new();
        let (store, generation, serial) = {
            let mut p = self.persistence.borrow_mut();
            if !p.enabled
                || !p.ready
                || p.closed
                || p.values.forget_pending
                || !p.values.remember_login
                || p.playback.closing
                || p.playback.loading
                || p.playback.restore_disallowed
            {
                return;
            }
            let store = match p
                .playback
                .store
                .clone()
                .map(Ok)
                .unwrap_or_else(PlaybackSessionStore::for_application)
            {
                Ok(store) => store,
                Err(_) => {
                    p.playback.message = Some(tr!(
                        "Не удалось открыть сохранённую очередь. Текущий сеанс работает без восстановления.",
                        "Could not open the saved queue. You can continue without restoring it."
                    ));
                    p.playback.retry = true;
                    drop(p);
                    self.render_persistence();
                    return;
                }
            };
            p.playback.store = Some(store.clone());
            p.playback.scope = Some(scope.clone());
            p.playback.generation = p.playback.generation.wrapping_add(1);
            p.playback.loading = true;
            p.playback.cancellation = Some(cancellation.clone());
            p.playback.suppressed = false;
            p.playback.retry = false;
            p.playback.message = Some(tr!(
                "Проверяем сохранённую очередь…",
                "Checking saved queue…"
            ));
            (store, p.playback.generation, self.music_serial())
        };
        self.render_persistence();
        let expected_scope = scope.clone();
        let check_audio = audio.clone();
        self.persistence_job(
            move || {
                let loaded = store.load(&scope).map_err(|_| ())?;
                let status = loaded.status;
                let Some(snapshot) = loaded.snapshot else { return Ok::<_, ()>((status, None)); };
                let cancelled = || cancellation.is_cancelled() || token.is_invalidated()
                    || (!offline && token.is_expired());
                if cancelled() { return Err(()); }
                let tracks = if offline {
                    offline_tracks(&snapshot, audio.as_ref(), catalog, cancelled)?
                } else {
                    service.ok_or(())?.restore_tracks(&token, &snapshot.ids()).map_err(|_| ())?
                };
                let restored = snapshot.restore(&tracks).map_err(|_| ())?;
                Ok::<_, ()>((status, Some((snapshot, restored))))
            },
            move |this, result| {
                {
                    let mut p = this.persistence.borrow_mut();
                    if p.playback.generation != generation || p.playback.scope.as_ref() != Some(&expected_scope) {
                        return;
                    }
                    p.playback.loading = false;
                    p.playback.cancellation = None;
                    p.playback.message = None;
                }
                // An explicit user selection wins over a slow restore, including
                // a new selection of the same service ID at another occurrence.
                let admissible = {
                    let model = this.model.borrow();
                    model.generation == session && model.account_valid && model.offline == offline
                        && model.token.as_ref().is_some_and(|token| !token.is_invalidated()
                            && (offline || !token.is_expired()))
                        && model.queue.items().is_empty()
                        && this.music_serial() == serial
                        && this.persistence.borrow().scope.as_ref() == Some(&expected_scope)
                        && check_audio.as_ref().is_none_or(|(cache, lease)| cache.presence_current(lease))
                };
                if !admissible { this.render_persistence(); return; }
                match result {
                    Ok(Ok((status, outcome))) => {
                        let mut p = this.persistence.borrow_mut();
                        p.playback.retry = false;
                        p.playback.checked = Instant::now();
                        if let Some((snapshot, restored)) = outcome {
                            let collection = matches!(snapshot.origin(),
                                crate::queue::PlaybackOrigin::LikedTracks
                                | crate::queue::PlaybackOrigin::Playlist { .. }
                                | crate::queue::PlaybackOrigin::Album { .. }
                                | crate::queue::PlaybackOrigin::Artist { .. });
                            let position = restored.position;
                            let autoplay = restored.autoplay_action();
                            let omitted = restored.omitted;
                            p.playback.offline_projection = (offline && omitted != 0).then(|| OfflineProjection {
                                durable: snapshot.clone(),
                                original_occurrence: restored.queue.current_occurrence_id()
                                    .filter(|_| !restored.current_changed).cloned(),
                            });
                            p.playback.last = Some(snapshot);
                            let resume_playing = restored.resume_playing;
                            let empty = restored.queue.items().is_empty();
                            p.playback.message = Some(if offline && empty {
                                tr!("Для сохранённой очереди нет доступных офлайн-треков. Она сохранена до подключения.", "The saved queue has no tracks available offline. Karin keeps it until you reconnect.")
                            } else if offline && restored.current_changed {
                                tr!("Прежний трек недоступен офлайн. Выбран другой сохранённый трек.", "The previous track is unavailable offline. Karin selected another saved track.")
                            } else if offline && omitted != 0 {
                                tr!("Восстановлены доступные офлайн-треки из сохранённой очереди.", "Restored the saved queue's offline tracks.")
                            } else if empty {
                                tr!("Сохранённые треки больше недоступны. Выберите музыку заново.", "The saved tracks are unavailable. Choose music to continue.")
                            } else if restored.current_changed {
                                tr!("Прежний трек недоступен. Восстановлена сохранённая очередь с другим выбранным треком.", "The previous track is unavailable. Karin restored the saved queue and selected a different track.")
                            } else if omitted != 0 {
                                tr!("Восстановлена сохранённая очередь. Недоступные треки пропущены; состав исходного раздела мог измениться.", "Restored the saved queue and skipped unavailable tracks. The original source may have changed.")
                            } else if resume_playing {
                                tr!("Восстановлена сохранённая очередь. Возобновляем воспроизведение.", "Restored the saved queue. Resuming playback.")
                            } else if collection {
                                tr!("Восстановлена сохранённая очередь. Нажмите «Воспроизвести», чтобы продолжить; состав исходного раздела мог измениться.", "Restored the saved queue. Select Play to continue. The original source may have changed.")
                            } else {
                                tr!("Восстановлена сохранённая очередь. Нажмите «Воспроизвести», чтобы продолжить.", "Restored the saved queue. Select Play to continue.")
                            });
                            drop(p);
                            if offline && empty {
                                this.render_persistence();
                                return;
                            }
                            this.model.borrow_mut().queue = restored.queue;
                            this.present_restored_playback(position);
                            this.follow_current_occurrence();
                            this.render_queue();
                            this.render_music_player();
                            if let Some(action) = autoplay {
                                this.request_music_with_intent(action);
                            }
                        } else {
                            p.playback.last = None;
                            p.playback.message = (status == LoadStatus::RecoveredCorrupt).then_some(
                                tr!("Повреждённая сохранённая очередь пропущена. Текущий сеанс работает как обычно.", "The saved queue was damaged. The current session continues."));
                        }
                    }
                    _ => {
                        let mut p = this.persistence.borrow_mut();
                        p.playback.message = Some(tr!("Не удалось проверить сохранённую очередь. Повторите восстановление или выберите музыку заново.", "Could not check the saved queue. Retry restore or choose music."));
                        p.playback.retry = true;
                    }
                }
                this.render_persistence();
            },
        );
    }

    pub(super) fn resume_online_playback_restore(self: &Rc<Self>, scope: AccountScope) {
        self.cancel_pending_playback_restore();
        self.start_playback_restore(scope);
    }

    pub(super) fn cancel_pending_playback_restore(&self) {
        let mut p = self.persistence.borrow_mut();
        if p.playback.loading {
            p.playback.cancel_load();
            p.playback.message = None;
        }
    }

    pub(super) fn retry_playback_restore(self: &Rc<Self>) {
        if self.persistence.borrow().playback.delete_retry {
            self.stop_playback_continuation();
            return;
        }
        let scope = self.persistence.borrow().scope.clone();
        if let Some(scope) = scope {
            self.persistence.borrow_mut().playback.restore_disallowed = false;
            self.start_playback_restore(scope);
        }
    }

    /// Reserves the durable deletion before logout clears the current account.
    pub(super) fn prepare_forget_playback(
        &self,
        forget_unknown_account: bool,
    ) -> Result<Option<Deletion>, ()> {
        self.retire_playback_restore();
        let mut p = self.persistence.borrow_mut();
        let state = &mut p.playback;
        let scope = state.scope.clone();
        if scope.is_none() && !forget_unknown_account {
            return Ok(None);
        }
        let store = state
            .store
            .clone()
            .map(Ok)
            .unwrap_or_else(PlaybackSessionStore::for_application)
            .map_err(|_| ())?;
        state.store = Some(store.clone());
        if let Some(scope) = scope {
            let ticket = store.reserve_save(&scope).map_err(|_| ())?;
            Ok(Some(Deletion::Account { store, ticket }))
        } else {
            store.invalidate().map_err(|_| ())?;
            Ok(Some(Deletion::UnknownAccount(store)))
        }
    }

    pub(super) fn allow_playback_continuation(&self) {
        self.note_playback_intent();
        {
            let mut p = self.persistence.borrow_mut();
            p.playback.generation = p.playback.generation.wrapping_add(1);
            p.playback.suppressed = false;
            p.playback.message = None;
            p.playback.delete_retry = false;
            p.playback.retry = false;
        }
        self.render_persistence();
    }

    pub(super) fn note_playback_queue_edit(&self) {
        self.persistence.borrow_mut().playback.offline_projection = None;
        self.note_playback_intent();
    }

    /// Explicit queue/mode intent supersedes an asynchronous startup read.
    /// The bounded debounce coalesces keyboard repeats and manual queue edits.
    pub(super) fn note_playback_intent(&self) {
        let mut p = self.persistence.borrow_mut();
        let cancelled = p.playback.loading || (p.playback.retry && !p.playback.delete_retry);
        p.playback.restore_disallowed = true;
        if cancelled {
            p.playback.cancel_load();
            p.playback.retry = false;
            p.playback.message = None;
        }
        p.playback.event_due = Some(Instant::now() + Duration::from_millis(750));
        drop(p);
        if cancelled {
            self.render_persistence();
        }
    }

    /// Explicit Stop deletes continuation; it does not destroy the visible queue.
    pub(super) fn stop_playback_continuation(&self) {
        {
            let p = self.persistence.borrow();
            if p.playback.closing || (p.playback.suppressed && p.playback.deletion.is_some()) {
                return;
            }
        }
        match self.prepare_forget_playback(false) {
            Ok(Some(task)) => {
                let (tx, rx) = mpsc::channel();
                let mut p = self.persistence.borrow_mut();
                p.playback.deletion = Some((p.playback.generation, rx));
                p.playback.writes += 1;
                drop(p);
                self.playback_storage_job(move || {
                    let _ = tx.send(task.run());
                });
            }
            Ok(None) => {}
            Err(()) => {
                let mut p = self.persistence.borrow_mut();
                p.playback.message = Some(tr!(
                    "Не удалось удалить сохранённую позицию. Повторите очистку сохранённого входа в настройках.",
                    "Could not remove the saved position. Retry clearing the saved sign-in in Preferences."
                ));
                p.playback.delete_retry = true;
                p.playback.retry = true;
            }
        }
        self.render_persistence();
    }

    pub(super) fn tick_playback_restore(self: &Rc<Self>) {
        let deletion = {
            let p = self.persistence.borrow();
            p.playback
                .deletion
                .as_ref()
                .and_then(|(generation, rx)| match rx.try_recv() {
                    Ok(result) => Some((*generation, result)),
                    Err(mpsc::TryRecvError::Disconnected) => Some((*generation, Err(()))),
                    Err(mpsc::TryRecvError::Empty) => None,
                })
        };
        if let Some((generation, result)) = deletion {
            let mut p = self.persistence.borrow_mut();
            p.playback.deletion = None;
            p.playback.writes = p.playback.writes.saturating_sub(1);
            if result.is_err() {
                p.playback.write_retry = true;
            }
            if generation == p.playback.generation && result.is_err() {
                p.playback.message = Some(tr!(
                    "Не удалось удалить сохранённую позицию. Повторите очистку.",
                    "Could not remove the saved position. Retry the cleanup."
                ));
                p.playback.delete_retry = true;
                p.playback.retry = true;
            }
            drop(p);
            self.render_persistence();
        }
        let due = {
            let mut p = self.persistence.borrow_mut();
            if p.playback.checked.elapsed() < SAVE_INTERVAL
                && !p
                    .playback
                    .event_due
                    .is_some_and(|due| Instant::now() >= due)
            {
                false
            } else {
                p.playback.checked = Instant::now();
                p.playback.event_due = None;
                true
            }
        };
        if due {
            self.save_playback_continuation(false);
        }
    }

    fn snapshot_for_save(&self) -> Result<Option<ContinuationWrite>, ()> {
        let model = self.model.borrow();
        let snapshot = self.music_snapshot();
        let actual = snapshot.as_ref().and_then(|snapshot| snapshot.position);
        let position = if snapshot.as_ref().is_some_and(|snapshot| {
            matches!(
                snapshot.state,
                crate::playback::PlaybackState::Playing
                    | crate::playback::PlaybackState::Paused
                    | crate::playback::PlaybackState::Ended
            )
        }) {
            actual.or_else(|| self.continuation_position())
        } else {
            self.continuation_position().or(actual)
        }
        .unwrap_or_default();
        if let Some(projection) = &self.persistence.borrow().playback.offline_projection {
            if projection
                .original_occurrence
                .as_ref()
                .is_some_and(|id| model.queue.current_occurrence_id() == Some(id))
            {
                return projection
                    .durable
                    .with_position(position)
                    .map(|saved| Some(ContinuationWrite(Some(saved.with_playing_state(false)))))
                    .map_err(|_| ());
            }
            return Ok(None);
        }
        PlaybackSnapshot::capture(&model.queue, position)
            .map(|snapshot| Some(ContinuationWrite(snapshot)))
            .map_err(|_| ())
    }

    pub(super) fn save_playback_continuation(self: &Rc<Self>, force: bool) {
        if !self.model.borrow().account_valid {
            return;
        }
        let offline_startup = self.offline_startup_pending();
        let snapshot = match self.snapshot_for_save() {
            Ok(Some(ContinuationWrite(snapshot))) => snapshot,
            Ok(None) => return,
            Err(()) => {
                self.persistence.borrow_mut().playback.message = Some(tr!(
                    "Текущая очередь не может быть сохранена. Воспроизведение продолжается.",
                    "Could not save the current queue. Playback continues."
                ));
                self.render_persistence();
                return;
            }
        };
        let task = {
            let mut p = self.persistence.borrow_mut();
            if !p.enabled
                || !p.ready
                || p.closed
                || p.values.forget_pending
                || !p.values.remember_login
                || p.playback.closing
                || p.playback.loading
                || p.playback.suppressed
                || p.playback.retry
                || (offline_startup && snapshot.is_none())
            {
                return;
            }
            if p.playback.writes != 0
                || (!force && !p.playback.write_retry && p.playback.last == snapshot)
            {
                return;
            }
            let Some(scope) = p.scope.clone() else {
                return;
            };
            let store = match p
                .playback
                .store
                .clone()
                .map(Ok)
                .unwrap_or_else(PlaybackSessionStore::for_application)
            {
                Ok(value) => value,
                Err(_) => return,
            };
            let Ok(ticket) = store.reserve_save(&scope) else {
                return;
            };
            p.playback.store = Some(store.clone());
            p.playback.scope = Some(scope);
            p.playback.last = snapshot.clone();
            p.playback.write_retry = false;
            p.playback.writes += 1;
            (store, ticket, p.playback.generation)
        };
        self.persistence_job(move || task.0.save_if_current(&task.1, snapshot.as_ref()), move |this, result| {
            let mut p = this.persistence.borrow_mut();
            p.playback.writes = p.playback.writes.saturating_sub(1);
            if !matches!(result, Ok(Ok(_))) { p.playback.write_retry = true; }
            if p.playback.generation != task.2 { return; }
            if !matches!(result, Ok(Ok(_))) {
                p.playback.last = None;
                p.playback.message = Some(tr!("Не удалось сохранить очередь. Воспроизведение продолжается; следующая попытка будет выполнена автоматически.", "Could not save the queue. Playback continues and Karin will retry automatically."));
            }
            drop(p);
            this.render_persistence();
        });
    }

    /// Capture before stop_engine/queue.clear; the application hold and work
    /// fence keep this transaction alive after the last GTK window closes.
    pub(super) fn close_playback_restore(&self) {
        let playing = self.music_playing_at_exit();
        let offline_startup = self.offline_startup_pending();
        let continuation = self.snapshot_for_save();
        let confirmation = self.pending_playback_save_confirmation();
        let task = {
            let mut p = self.persistence.borrow_mut();
            p.playback.closing = true;
            let loading = p.playback.loading;
            p.playback.cancel_load();
            if !self.model.borrow().account_valid
                || !p.enabled
                || !p.ready
                || (p.values.forget_pending && confirmation.is_none())
                || !p.values.remember_login
                || p.playback.suppressed
                || loading
                || p.playback.retry
            {
                return;
            }
            let Some(scope) = p.scope.clone() else {
                return;
            };
            let Ok(Some(ContinuationWrite(snapshot))) = continuation else {
                return;
            };
            let snapshot = snapshot.map(|snapshot| snapshot.with_playing_state(playing));
            // A startup with nothing selected has not replaced the previous
            // continuation while credential setup or online restore is pending.
            if snapshot.is_none() && (confirmation.is_some() || offline_startup) {
                return;
            }
            let store = match p
                .playback
                .store
                .clone()
                .map(Ok)
                .unwrap_or_else(PlaybackSessionStore::for_application)
            {
                Ok(value) => value,
                Err(_) => return,
            };
            let Ok(ticket) = store.reserve_save(&scope) else {
                return;
            };
            p.playback.scope = Some(scope);
            (store, ticket, snapshot)
        };
        self.confirmed_playback_storage_job(confirmation, move || {
            let _ = task.0.save_if_current(&task.1, task.2.as_ref());
        });
    }

    #[cfg(test)]
    pub(super) fn playback_storage_idle_for_test(&self) -> bool {
        let p = self.persistence.borrow();
        !p.playback.loading && p.playback.writes == 0
    }
    #[cfg(test)]
    pub(super) fn flush_playback_for_test(self: &Rc<Self>) {
        self.save_playback_continuation(true);
    }
    #[cfg(test)]
    pub(super) fn restored_playback_position_for_test(&self) -> Option<Duration> {
        self.continuation_position()
    }
    #[cfg(test)]
    pub(super) fn seed_playback_write_retry_for_test(&self) {
        self.persistence.borrow_mut().playback.write_retry = true;
    }
    #[cfg(test)]
    pub(super) fn playback_restore_retry_for_test(&self) -> bool {
        let p = self.persistence.borrow();
        p.playback.retry && !p.playback.delete_retry
    }
}
