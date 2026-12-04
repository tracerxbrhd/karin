// SPDX-License-Identifier: GPL-3.0-or-later
//! Playback-source caching preferences and one bounded, explicit playlist save.

use super::*;
use crate::{
    audio_cache::{
        AudioCache, CacheError, Lease, Presence, ResourceKey, bridge, diagnostic::Cause,
    },
    music::{PlaylistId, library_index::CollectionSource},
    queue::PlaybackOrigin,
    settings::{AudioQuality, AutoCacheSource},
    stream::{DeliveryCancellation, DeliveryCategory, StreamResolver},
};
use std::{
    collections::BTreeSet,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct State {
    active: RefCell<Option<Arc<Job>>>,
    view: RefCell<Option<View>>,
    result: RefCell<Option<(PlaylistId, String)>>,
}

struct View {
    playlist: PlaylistId,
    action: glib::WeakRef<gtk::Button>,
    status: glib::WeakRef<gtk::Label>,
}

struct Job {
    playlist: PlaylistId,
    stopped: AtomicBool,
    delivery: DeliveryCancellation,
    fill: Mutex<Option<bridge::FillControl>>,
    progress: Mutex<Option<(usize, usize)>>,
}

impl Job {
    fn new(playlist: PlaylistId) -> Self {
        Self {
            playlist,
            stopped: AtomicBool::new(false),
            delivery: DeliveryCancellation::new(),
            fill: Mutex::default(),
            progress: Mutex::default(),
        }
    }

    fn cancel(&self) {
        self.stopped.store(true, Ordering::Release);
        self.delivery.cancel();
        if let Ok(active) = self.fill.lock()
            && let Some(control) = &*active
        {
            control.cancel(Cause::Policy(
                crate::audio_cache::http_policy::Reason::Cancelled,
            ));
        }
    }

    fn check(&self, cache: &AudioCache, lease: &Lease, token: &AccessToken) -> Result<(), Failure> {
        if self.delivery.cancelled(token) || !cache.presence_current(lease) {
            Err(Failure::Stopped)
        } else {
            Ok(())
        }
    }

    fn presence(
        &self,
        cache: &AudioCache,
        lease: &Lease,
        token: &AccessToken,
        keys: &[ResourceKey],
    ) -> Result<Vec<Presence>, Failure> {
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            self.check(cache, lease, token)?;
            match cache.presence(lease, keys) {
                Ok(presence) => return Ok(presence),
                Err(CacheError::Busy) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => return Err(Failure::Storage),
            }
        }
    }

    fn store(
        &self,
        cache: &AudioCache,
        lease: &Lease,
        token: &AccessToken,
        fill: bridge::Fill,
    ) -> Result<(), Failure> {
        {
            let mut active = self.fill.lock().map_err(|_| Failure::Storage)?;
            self.check(cache, lease, token)?;
            active.replace(fill.control());
        }
        // Per-track cache refusals leave the rest of the playlist usable.
        let result = fill.run();
        self.fill.lock().map_err(|_| Failure::Storage)?.take();
        if result == Err(CacheError::Busy) {
            Err(Failure::WriterBusy)
        } else {
            self.check(cache, lease, token)
        }
    }
}

#[derive(Clone, Copy)]
enum Failure {
    Stopped,
    Catalog,
    Service,
    WriterBusy,
    Storage,
}

struct Summary {
    total: usize,
    stored: usize,
    truncated: bool,
}

fn store_playlist(
    job: Arc<Job>,
    service: MusicService,
    token: AccessToken,
    (cache, lease): (AudioCache, Lease),
    quality: AudioQuality,
    fixture_resolver: Option<StreamResolver>,
) -> Result<Summary, Failure> {
    job.check(&cache, &lease, &token)?;
    if !service
        .owns_playlist(&token, &job.playlist)
        .map_err(|_| Failure::Catalog)?
    {
        return Err(Failure::Catalog);
    }
    let source = CollectionSource::Playlist(job.playlist.clone());
    let snapshot = service
        .collection_snapshot(&token, &source)
        .map_err(|_| Failure::Catalog)?;
    let resolver = match fixture_resolver {
        Some(resolver) => resolver,
        None => StreamResolver::new().map_err(|_| Failure::Storage)?,
    }
    .with_audio_quality(quality);
    let mut keys = Vec::new();
    let mut known = BTreeSet::new();
    let mut next = 0;
    *job.progress.lock().map_err(|_| Failure::Storage)? = Some((next, snapshot.len()));
    while next < snapshot.len() {
        job.check(&cache, &lease, &token)?;
        let batch = service
            .collection_index_batch(&token, &snapshot, next)
            .map_err(|_| Failure::Catalog)?;
        for (position, track) in batch.tracks {
            job.check(&cache, &lease, &token)?;
            if track.available
                && known.insert(track.id.clone())
                && let Ok(key) = ResourceKey::track(&track.id)
            {
                keys.push(key);
                let presence = job.presence(&cache, &lease, &token, &[key])?;
                if presence != [Presence::Stored] {
                    match bridge::resolve_explicit_fill(
                        resolver.clone(),
                        &service,
                        &token,
                        &track.id,
                        &job.delivery,
                        (cache.clone(), lease.clone()),
                    ) {
                        Ok(Some(fill)) => {
                            job.store(&cache, &lease, &token, fill.with_track(&track))?
                        }
                        Ok(None) => {}
                        Err(report) => match report.category {
                            DeliveryCategory::Cancelled => return Err(Failure::Stopped),
                            DeliveryCategory::SessionRequired
                            | DeliveryCategory::AccessDenied
                            | DeliveryCategory::MissingScopes
                            | DeliveryCategory::Network
                            | DeliveryCategory::Timeout
                            | DeliveryCategory::RateLimited => return Err(Failure::Service),
                            _ => {}
                        },
                    }
                }
            }
            *job.progress.lock().map_err(|_| Failure::Storage)? =
                Some((position + 1, snapshot.len()));
        }
        next = batch.next_position;
        *job.progress.lock().map_err(|_| Failure::Storage)? = Some((next, snapshot.len()));
    }
    // Earlier entries may have been evicted by the shared cache budget.
    // Count the records still present, not the number of transfers started.
    let stored = keys.chunks(128).try_fold(0, |stored, keys| {
        let presence = job.presence(&cache, &lease, &token, keys)?;
        Ok(stored
            + presence
                .into_iter()
                .filter(|state| *state == Presence::Stored)
                .count())
    })?;
    job.check(&cache, &lease, &token)?;
    Ok(Summary {
        total: snapshot.len(),
        stored,
        truncated: snapshot.is_truncated(),
    })
}

fn result_text(result: Result<Summary, Failure>) -> String {
    match result {
        Ok(Summary { total: 0, .. }) => "В плейлисте пока нет треков.".into(),
        Ok(Summary {
            total,
            stored,
            truncated,
        }) => {
            let coverage = if truncated {
                "Обработана доступная часть плейлиста."
            } else {
                "Плейлист обработан."
            };
            format!("{coverage} Позиций проверено: {total}. Разных треков в кеше: {stored}.")
        }
        Err(Failure::Stopped) => "Сохранение остановлено.".into(),
        Err(Failure::Catalog) => {
            "Не удалось получить состав плейлиста. Повторите при доступе к сети.".into()
        }
        Err(Failure::Service) => {
            "Сервис прервал сохранение. Попробуйте позже. Уже сохранённые треки остались в кеше."
                .into()
        }
        Err(Failure::WriterBusy) => {
            "Кеш занят другим сохранением. Повторите попытку, когда оно закончится.".into()
        }
        Err(Failure::Storage) => {
            "Не удалось завершить сохранение. Проверьте кеш в настройках.".into()
        }
    }
}

fn source_category(
    context: &PlaybackContext,
    saved_playlist: impl FnOnce(&str, &str) -> bool,
) -> AutoCacheSource {
    if context.source_position(context.current_index()).is_none() {
        return AutoCacheSource::Other;
    }
    match context.source_kind() {
        ContextKind::LikedTracks => AutoCacheSource::Collection,
        ContextKind::Wave => AutoCacheSource::Wave,
        ContextKind::Search => AutoCacheSource::Search,
        ContextKind::Playlist => match context.origin() {
            PlaybackOrigin::Playlist { owner, kind } if saved_playlist(owner, kind) => {
                AutoCacheSource::Collection
            }
            _ => AutoCacheSource::Catalog,
        },
        ContextKind::Album | ContextKind::Artist => AutoCacheSource::Catalog,
        ContextKind::Queue | ContextKind::SingleTrack => AutoCacheSource::Other,
    }
}

impl Controller {
    pub(super) fn automatic_audio_cache_allowed(&self) -> bool {
        if self.offline_session() {
            return false;
        }
        let model = self.model.borrow();
        let Some(context) = model
            .queue
            .context()
            .filter(|_| model.account_valid && !model.closed)
        else {
            return false;
        };
        let category = source_category(context, |owner, kind| {
            model
                .liked_playlists
                .as_ref()
                .and_then(|result| result.as_ref().ok())
                .is_some_and(|page| {
                    page.items
                        .iter()
                        .any(|playlist| playlist.id.owner == owner && playlist.id.kind == kind)
                })
                || self.service.as_ref().zip(model.token.as_ref()).is_some_and(
                    |(service, token)| {
                        service
                            .owns_playlist(
                                token,
                                &PlaylistId {
                                    owner: owner.to_owned(),
                                    kind: kind.to_owned(),
                                },
                            )
                            .unwrap_or(false)
                    },
                )
        });
        self.persistence
            .borrow()
            .values
            .auto_audio_cache
            .enabled(category)
    }

    pub(super) fn append_playlist_cache_action(self: &Rc<Self>, playlist: PlaylistId) {
        let action = gtk::Button::with_label("Сохранить в кеш");
        action.set_widget_name("music-playlist-cache");
        action.set_halign(gtk::Align::Start);
        action.set_tooltip_text(Some(
            "Сохранить доступное аудио в пределах общего лимита кеша",
        ));
        let status = gtk::Label::builder().wrap(true).xalign(0.0).build();
        status.set_widget_name("music-playlist-cache-status");
        status.add_css_class("dim-label");
        let row = gtk::Box::new(gtk::Orientation::Vertical, 6);
        row.append(&action);
        row.append(&status);
        self.playlist_cache.view.replace(Some(View {
            playlist: playlist.clone(),
            action: action.downgrade(),
            status: status.downgrade(),
        }));
        let weak = Rc::downgrade(self);
        let generation = self.model.borrow().generation;
        action.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade().filter(|this| {
                let model = this.model.borrow();
                model.account_valid && !model.closed && model.generation == generation
            }) && button.is_mapped()
            {
                this.toggle_playlist_cache(&playlist, generation);
            }
        });
        self.place_detail_actions(&row);
        self.render_playlist_cache();
    }

    pub(super) fn cancel_playlist_cache(&self) {
        self.playlist_cache.result.take();
        if let Some(job) = self.playlist_cache.active.borrow().as_ref() {
            job.cancel();
        }
    }

    fn toggle_playlist_cache(self: &Rc<Self>, playlist: &PlaylistId, generation: u64) {
        if let Some(job) = self.playlist_cache.active.borrow().as_ref() {
            if job.playlist == *playlist {
                job.cancel();
            }
            self.render_playlist_cache();
            return;
        }
        if self.offline_session() {
            self.playlist_cache.result.replace(Some((
                playlist.clone(),
                "Для сохранения плейлиста нужна сеть.".into(),
            )));
            self.render_playlist_cache();
            return;
        }
        let token = self.model.borrow().token.clone();
        let (Some(service), Some(token), Some(binding), Some(app)) = (
            self.service.clone(),
            token,
            self.audio_cache_binding(),
            self.app.upgrade(),
        ) else {
            self.playlist_cache.result.replace(Some((
                playlist.clone(),
                "Кеш сейчас недоступен. Проверьте его в настройках Karin.".into(),
            )));
            self.render_playlist_cache();
            return;
        };
        let quality = self.persistence.borrow().values.audio_quality;
        let fixture_resolver = self.player.borrow().fixture_resolver.clone();
        let job = Arc::new(Job::new(playlist.clone()));
        self.playlist_cache.result.take();
        self.playlist_cache.active.replace(Some(job.clone()));
        self.render_playlist_cache();
        let weak = Rc::downgrade(self);
        let progress = Arc::downgrade(&job);
        glib::timeout_add_local(Duration::from_millis(240), move || {
            if let (Some(this), Some(job)) = (weak.upgrade(), progress.upgrade())
                && this
                    .playlist_cache
                    .active
                    .borrow()
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &job))
            {
                this.render_playlist_cache();
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
        let weak = Rc::downgrade(self);
        let hold = app.hold();
        glib::spawn_future_local(async move {
            let _hold = hold;
            let worker = job.clone();
            let result = gio::spawn_blocking(move || {
                store_playlist(worker, service, token, binding, quality, fixture_resolver)
            })
            .await
            .unwrap_or(Err(Failure::Storage));
            let Some(this) = weak.upgrade() else { return };
            this.playlist_cache.active.take();
            let current = {
                let model = this.model.borrow();
                model.generation == generation && model.account_valid && !model.closed
            };
            if current {
                let result = if job.stopped.load(Ordering::Acquire) {
                    Err(Failure::Stopped)
                } else {
                    result
                };
                this.playlist_cache
                    .result
                    .replace(Some((job.playlist.clone(), result_text(result))));
                this.tick_cache_presence();
                this.refresh_downloads_if_visible();
            }
            this.render_playlist_cache();
        });
    }

    fn render_playlist_cache(&self) {
        let view = self.playlist_cache.view.borrow();
        let Some(view) = view.as_ref() else { return };
        let (Some(action), Some(status)) = (view.action.upgrade(), view.status.upgrade()) else {
            return;
        };
        let active = self.playlist_cache.active.borrow();
        let same = active.as_ref().filter(|job| job.playlist == view.playlist);
        action.set_label(if same.is_some() {
            "Остановить сохранение"
        } else {
            "Сохранить в кеш"
        });
        action.set_sensitive(
            active.is_none() || same.is_some_and(|job| !job.stopped.load(Ordering::Acquire)),
        );
        let message = if let Some(job) = same {
            if job.stopped.load(Ordering::Acquire) {
                "Останавливаем сохранение…".into()
            } else if let Some((done, total)) = job.progress.lock().ok().and_then(|state| *state) {
                format!("Обработано {done} из {total}")
            } else {
                "Проверяем состав плейлиста…".into()
            }
        } else if active.is_some() {
            "Уже сохраняется другой плейлист.".into()
        } else {
            self.playlist_cache
                .result
                .borrow()
                .as_ref()
                .filter(|(playlist, _)| *playlist == view.playlist)
                .map_or_else(String::new, |(_, message)| message.clone())
        };
        status.set_text(&message);
        status.set_visible(!message.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track {
            id: id.into(),
            title: "Synthetic track".into(),
            artists: Vec::new(),
            artist_links: Vec::new(),
            album_id: None,
            album_title: None,
            duration_ms: None,
            cover: None,
            explicit: false,
            available: true,
        }
    }

    #[test]
    fn cache_source_uses_selected_occurrence_and_saved_playlist_membership() {
        let context = |kind| PlaybackContext::new(kind, None, vec![track("42")], 0, false).unwrap();
        for (kind, expected) in [
            (ContextKind::LikedTracks, AutoCacheSource::Collection),
            (ContextKind::Wave, AutoCacheSource::Wave),
            (ContextKind::Search, AutoCacheSource::Search),
            (ContextKind::Album, AutoCacheSource::Catalog),
            (ContextKind::Artist, AutoCacheSource::Catalog),
            (ContextKind::Queue, AutoCacheSource::Other),
            (ContextKind::SingleTrack, AutoCacheSource::Other),
        ] {
            assert_eq!(source_category(&context(kind), |_, _| false), expected);
        }
        let playlist = context(ContextKind::Playlist).with_origin(PlaybackOrigin::Playlist {
            owner: "123".into(),
            kind: "456".into(),
        });
        assert_eq!(
            source_category(&playlist, |owner, kind| owner == "123" && kind == "456"),
            AutoCacheSource::Collection
        );
        assert_eq!(
            source_category(&playlist, |_, _| false),
            AutoCacheSource::Catalog
        );
        let mut queue = MusicQueue::new();
        queue.replace_context(playlist);
        // The same song manually queued from outside the collection is a separate occurrence.
        queue.insert_next(track("42")).unwrap();
        queue.select(1).unwrap();
        assert_eq!(
            source_category(queue.context().unwrap(), |_, _| true),
            AutoCacheSource::Other
        );
    }
}
