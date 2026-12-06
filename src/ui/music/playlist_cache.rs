// SPDX-License-Identifier: GPL-3.0-or-later
//! Playback-source caching preferences and one bounded, explicit collection download.

use super::*;
use crate::i18n::{Text, tr, tr_format};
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

const DOWNLOAD_LABEL: Text = Text::new("Скачать всё", "Download All");
const DOWNLOAD_TOOLTIP: Text = Text::new(
    "Скачать доступные треки для офлайн-воспроизведения в пределах лимита кеша",
    "Download available tracks for offline playback within the cache limit",
);

#[derive(Default)]
pub(super) struct State {
    active: RefCell<Option<Arc<Job>>>,
    views: RefCell<Vec<View>>,
    result: RefCell<Option<(CollectionSource, String)>>,
}

struct View {
    source: CollectionSource,
    action: glib::WeakRef<gtk::Button>,
    content: glib::WeakRef<adw::ButtonContent>,
    status: glib::WeakRef<gtk::Label>,
}

struct Job {
    source: CollectionSource,
    stopped: AtomicBool,
    delivery: DeliveryCancellation,
    fill: Mutex<Option<bridge::FillControl>>,
    progress: Mutex<Option<(usize, usize)>>,
}

impl Job {
    fn new(source: CollectionSource) -> Self {
        Self {
            source,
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

    fn offline_available(
        &self,
        cache: &AudioCache,
        lease: &Lease,
        token: &AccessToken,
        key: ResourceKey,
    ) -> Result<bool, Failure> {
        self.check(cache, lease, token)?;
        match cache.offline_availability(lease, key) {
            Ok(available) => Ok(available),
            Err(CacheError::Cancelled) => Err(Failure::Stopped),
            Err(_) => Err(Failure::Storage),
        }
    }
}

#[derive(Clone, Copy)]
enum Failure {
    Stopped,
    Catalog,
    NotInCollection,
    Service,
    WriterBusy,
    Storage,
}

struct Summary {
    total: usize,
    stored: usize,
    offline: usize,
    truncated: bool,
}

fn store_collection(
    job: Arc<Job>,
    service: MusicService,
    token: AccessToken,
    (cache, lease): (AudioCache, Lease),
    quality: AudioQuality,
    fixture_resolver: Option<StreamResolver>,
) -> Result<Summary, Failure> {
    job.check(&cache, &lease, &token)?;
    if let CollectionSource::Playlist(playlist) = &job.source
        && !service
            .owns_playlist(&token, playlist)
            .and_then(|owned| {
                if owned {
                    Ok(true)
                } else {
                    service.is_playlist_liked(&token, playlist)
                }
            })
            .map_err(|_| Failure::Catalog)?
    {
        return Err(Failure::NotInCollection);
    }
    job.check(&cache, &lease, &token)?;
    let snapshot = service
        .collection_snapshot(&token, &job.source)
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
                if !job.offline_available(&cache, &lease, &token, key)? {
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
    let mut stored = 0;
    let mut offline = 0;
    for keys in keys.chunks(128) {
        let presence = job.presence(&cache, &lease, &token, keys)?;
        for (&key, state) in keys.iter().zip(presence) {
            if state == Presence::Stored {
                stored += 1;
                offline += usize::from(job.offline_available(&cache, &lease, &token, key)?);
            }
        }
    }
    job.check(&cache, &lease, &token)?;
    Ok(Summary {
        total: snapshot.len(),
        stored,
        offline,
        truncated: snapshot.is_truncated(),
    })
}

fn result_text(result: Result<Summary, Failure>) -> String {
    match result {
        Ok(Summary { total: 0, .. }) => {
            tr!("Здесь пока нет треков.", "There are no tracks here yet.").into()
        }
        Ok(Summary {
            total,
            stored,
            offline,
            truncated,
        }) => {
            let coverage = if truncated {
                tr!(
                    "Обработана доступная часть списка.",
                    "The available part of the list was processed."
                )
            } else {
                tr!("Список обработан.", "The list was processed.")
            };
            tr_format!(
                "{coverage} Проверено позиций: {total}. Треков в кеше: {stored}. Доступно без сети: {offline}.",
                "{coverage} Items checked: {total}. Tracks cached: {stored}. Available offline: {offline}."
            )
        }
        Err(Failure::Stopped) => tr!("Сохранение остановлено.", "Download stopped.").into(),
        Err(Failure::Catalog) => tr!(
            "Не удалось получить список треков. Повторите при доступе к сети.",
            "Could not load the track list. Try again when online."
        )
        .into(),
        Err(Failure::NotInCollection) => tr!(
            "Добавьте плейлист в «Мою коллекцию» и повторите.",
            "Add the playlist to My Collection and try again."
        )
        .into(),
        Err(Failure::Service) => tr!(
            "Скачивание прервалось. Повторите попытку позже.",
            "The download was interrupted. Try again later."
        )
        .into(),
        Err(Failure::WriterBusy) => tr!(
            "Кеш занят другим сохранением. Повторите попытку, когда оно закончится.",
            "Another download is using the cache. Try again when it finishes."
        )
        .into(),
        Err(Failure::Storage) => tr!(
            "Не удалось завершить сохранение. Проверьте кеш в настройках.",
            "Could not finish the download. Check Cache in Preferences."
        )
        .into(),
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

fn is_saved_playlist(model: &Model, owner: &str, kind: &str) -> bool {
    model
        .liked_playlists
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .is_some_and(|page| {
            page.items
                .iter()
                .any(|playlist| playlist.id.owner == owner && playlist.id.kind == kind)
        })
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
            is_saved_playlist(&model, owner, kind)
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

    pub(super) fn playlist_header_actions(
        self: &Rc<Self>,
        play: gtk::Button,
        playlist: &PlaylistId,
    ) {
        let eligible = {
            let model = self.model.borrow();
            is_saved_playlist(&model, &playlist.owner, &playlist.kind)
                || self.service.as_ref().zip(model.token.as_ref()).is_some_and(
                    |(service, token)| service.owns_playlist(token, playlist) == Ok(true),
                )
        };
        if !eligible {
            self.detail_primary(Some(play));
            return;
        }
        let (download, status) =
            self.collection_cache_controls(CollectionSource::Playlist(playlist.clone()));
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        actions.set_layout_manager(Some(super::wrap_row::WrapRow::new(
            super::wrap_row::RowAlignment::Start,
            8,
            6,
        )));
        actions.add_css_class("music-collection-actions");
        actions.append(&play);
        actions.append(&download);
        let group = gtk::Box::new(gtk::Orientation::Vertical, 6);
        group.append(&actions);
        group.append(&status);
        self.place_detail_actions(&group);
    }

    pub(super) fn collection_cache_controls(
        self: &Rc<Self>,
        source: CollectionSource,
    ) -> (gtk::Button, gtk::Label) {
        let action = gtk::Button::new();
        let content = adw::ButtonContent::builder()
            .icon_name("karin-download-symbolic")
            .label(DOWNLOAD_LABEL.get())
            .build();
        action.set_child(Some(&content));
        action.set_widget_name(match source {
            CollectionSource::Liked => "music-liked-cache",
            CollectionSource::Playlist(_) => "music-playlist-cache",
        });
        action.add_css_class("pill");
        action.set_valign(gtk::Align::Center);
        let status = gtk::Label::builder()
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .width_chars(1)
            .xalign(0.0)
            .build();
        status.set_widget_name(match source {
            CollectionSource::Liked => "music-liked-cache-status",
            CollectionSource::Playlist(_) => "music-playlist-cache-status",
        });
        status.add_css_class("dim-label");
        self.playlist_cache.views.borrow_mut().push(View {
            source: source.clone(),
            action: action.downgrade(),
            content: content.downgrade(),
            status: status.downgrade(),
        });
        let weak = Rc::downgrade(self);
        let generation = self.model.borrow().generation;
        action.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade().filter(|this| {
                let model = this.model.borrow();
                model.account_valid && !model.closed && model.generation == generation
            }) && button.is_mapped()
            {
                this.toggle_collection_cache(&source, generation);
            }
        });
        self.render_playlist_cache();
        (action, status)
    }

    pub(super) fn cancel_playlist_cache(&self) {
        self.playlist_cache.result.take();
        if let Some(job) = self.playlist_cache.active.borrow().as_ref() {
            job.cancel();
        }
    }

    fn toggle_collection_cache(self: &Rc<Self>, source: &CollectionSource, generation: u64) {
        if let Some(job) = self.playlist_cache.active.borrow().as_ref() {
            if job.source == *source {
                job.cancel();
            }
            self.render_playlist_cache();
            return;
        }
        if self.offline_session() {
            self.playlist_cache.result.replace(Some((
                source.clone(),
                tr!(
                    "Для скачивания нужна сеть.",
                    "Downloads require an internet connection."
                )
                .into(),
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
                source.clone(),
                tr!(
                    "Кеш сейчас недоступен. Проверьте его в настройках Karin.",
                    "The cache is unavailable. Check Cache in Preferences."
                )
                .into(),
            )));
            self.render_playlist_cache();
            return;
        };
        let quality = self.persistence.borrow().values.audio_quality;
        let fixture_resolver = self.player.borrow().fixture_resolver.clone();
        let job = Arc::new(Job::new(source.clone()));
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
                store_collection(worker, service, token, binding, quality, fixture_resolver)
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
                    .replace(Some((job.source.clone(), result_text(result))));
                this.tick_cache_presence();
                this.refresh_downloads_if_visible();
            }
            this.render_playlist_cache();
        });
    }

    fn render_playlist_cache(&self) {
        let active = self.playlist_cache.active.borrow();
        let result = self.playlist_cache.result.borrow();
        self.playlist_cache.views.borrow_mut().retain(|view| {
            let (Some(action), Some(content), Some(status)) = (
                view.action.upgrade(),
                view.content.upgrade(),
                view.status.upgrade(),
            ) else {
                return false;
            };
            let same = active.as_ref().filter(|job| job.source == view.source);
            let (label, tooltip) = if same.is_some() {
                (
                    tr!("Остановить", "Stop"),
                    tr!("Остановить скачивание треков", "Stop Download"),
                )
            } else {
                (DOWNLOAD_LABEL.get(), DOWNLOAD_TOOLTIP.get())
            };
            if content.label().as_str() != label {
                content.set_label(label);
            }
            action.set_tooltip_text(Some(tooltip));
            action.set_sensitive(
                active.is_none() || same.is_some_and(|job| !job.stopped.load(Ordering::Acquire)),
            );
            let message = if let Some(job) = same {
                if job.stopped.load(Ordering::Acquire) {
                    tr!("Останавливаем скачивание…", "Stopping download…").into()
                } else if let Some((done, total)) =
                    job.progress.lock().ok().and_then(|state| *state)
                {
                    tr_format!(
                        "Обработано {done} из {total}",
                        "Processed {done} of {total}"
                    )
                } else {
                    tr!("Получаем список треков…", "Loading track list…").into()
                }
            } else if active.is_some() {
                tr!(
                    "Уже скачиваются треки из другого списка.",
                    "Tracks from another list are already downloading."
                )
                .into()
            } else {
                result
                    .as_ref()
                    .filter(|(source, _)| *source == view.source)
                    .map_or_else(String::new, |(_, message)| message.clone())
            };
            if status.text().as_str() != message {
                status.set_text(&message);
            }
            status.set_visible(!message.is_empty());
            true
        });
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
