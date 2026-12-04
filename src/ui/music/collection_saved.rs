// SPDX-License-Identifier: GPL-3.0-or-later
//! Additional collection views and read-only access to the saved library.

use std::collections::BTreeMap;

use super::*;
use crate::{
    audio_cache::{AudioCache, Lease, Presence, ResourceKey},
    cache::CacheLease,
    catalog_cache::CachedCatalog,
};

const DOWNLOADS: &str = "Скачанное";
const DISLIKES: &str = "Мои дизлайки";
const DOWNLOADS_PAGE: usize = 50;
const LEGACY_READS: usize = 128;
const PRESENCE_BATCH: usize = 512;

pub(super) struct CollectionSaved {
    pub(super) offline: gtk::Box,
    pub(super) links: gtk::Box,
    pub(super) disliked: gtk::Button,
    downloads: gtk::Button,
    banner: adw::Banner,
    offline_liked: gtk::Button,
    offline_playlists: gtk::Button,
    return_focus: glib::WeakRef<gtk::Button>,
    downloads_view: RefCell<Option<(glib::WeakRef<gtk::Box>, usize)>>,
    downloads_running: Cell<bool>,
    downloads_dirty: Cell<bool>,
}

impl CollectionSaved {
    pub(super) fn set_login_available(&self, available: bool) {
        self.banner.set_title(if available {
            "Сохранённая коллекция доступна. Подключитесь к Яндекс Музыке снова."
        } else {
            "Нет подключения. Доступна сохранённая коллекция."
        });
        self.banner.set_button_label(Some(if available {
            "Войти"
        } else {
            "Проверить подключение"
        }));
    }

    pub(super) fn new() -> Self {
        let offline = gtk::Box::new(gtk::Orientation::Vertical, 10);
        offline.set_visible(false);
        let banner = adw::Banner::new("Нет подключения. Доступна сохранённая коллекция.");
        banner.set_button_label(Some("Проверить подключение"));
        banner.set_revealed(true);
        offline.append(&banner);
        let offline_liked = collection_overview::section_link(
            "Мне нравится",
            "karin-heart-symbolic",
            "music-offline-open-liked",
            Some("win.music-library"),
        );
        offline.append(&offline_liked);
        let offline_playlists = collection_overview::section_link(
            "Мои плейлисты",
            "karin-playlist-symbolic",
            "music-offline-open-playlists",
            Some("win.music-playlists"),
        );
        offline.append(&offline_playlists);
        let links = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let downloads = collection_overview::section_link(
            DOWNLOADS,
            "karin-download-symbolic",
            "music-collection-open-downloads",
            None,
        );
        let disliked = collection_overview::section_link(
            DISLIKES,
            "karin-thumb-down-symbolic",
            "music-collection-open-disliked",
            None,
        );
        links.append(&downloads);
        links.append(&disliked);
        Self {
            offline,
            links,
            disliked,
            downloads,
            banner,
            offline_liked,
            offline_playlists,
            return_focus: glib::WeakRef::new(),
            downloads_view: RefCell::new(None),
            downloads_running: Cell::new(false),
            downloads_dirty: Cell::new(false),
        }
    }
}

#[derive(Clone)]
enum SavedPage {
    Liked,
    Playlists(bool),
    Playlist(Playlist),
}

impl SavedPage {
    fn title(&self) -> &str {
        match self {
            Self::Liked => "Мне нравится",
            Self::Playlists(false) => "Мои плейлисты",
            Self::Playlists(true) => "Понравившиеся плейлисты",
            Self::Playlist(playlist) => &playlist.title,
        }
    }
}

#[derive(Clone)]
struct LocalTrack {
    track: Track,
    stored: bool,
    offline: bool,
}

impl Controller {
    pub(super) fn connect_collection_saved(self: &Rc<Self>) {
        let saved = &self.collection_overview.saved;
        let weak = Rc::downgrade(self);
        saved.banner.connect_button_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.retry_offline_session_manually();
            }
        });
        let weak = Rc::downgrade(self);
        saved.downloads.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade() {
                this.collection_overview
                    .saved
                    .return_focus
                    .set(Some(button));
                this.open_downloads(0);
            }
        });
        let weak = Rc::downgrade(self);
        saved.disliked.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade().filter(|this| !this.offline_session()) {
                this.collection_overview
                    .saved
                    .return_focus
                    .set(Some(button));
                this.open_disliked(false);
            }
        });
    }

    pub(super) fn restore_saved_collection_focus(&self) -> bool {
        let target = self.collection_overview.saved.return_focus.upgrade();
        self.collection_overview.saved.return_focus.set(None);
        target.is_some_and(|target| target.grab_focus())
    }

    pub(super) fn offline_mode_changed(self: &Rc<Self>) {
        let offline = self.offline_session();
        self.collection_overview.set_offline(offline);
        self.close_global_search(false);
        self.retire_navigation_history();
        self.clear_track_feeds();
        self.detail_refresh.take();
        self.collection_overview.saved.return_focus.set(None);
        self.widgets.stack.set_visible_child_name("collection");
        self.render_controls();
        self.show_collection_overview();
    }

    pub(super) fn show_offline_section(self: &Rc<Self>, page: &str) {
        let saved = &self.collection_overview.saved;
        match page {
            "library" => {
                saved.return_focus.set(Some(&saved.offline_liked));
                self.open_saved_page(SavedPage::Liked, 0);
            }
            "playlists" => {
                saved.return_focus.set(Some(&saved.offline_playlists));
                self.open_saved_page(SavedPage::Playlists(false), 0);
            }
            "collection" => navigation::select_stack_page(&self.widgets.stack, "collection"),
            _ => {}
        }
    }

    pub(super) fn refresh_disliked_if_visible(self: &Rc<Self>) {
        if self.widgets.stack.visible_child_name().as_deref() == Some("detail")
            && self
                .widgets
                .detail
                .last_child()
                .and_then(|status| status.prev_sibling())
                .is_some_and(|rows| rows.widget_name() == "music-disliked-tracks")
        {
            let scroll = self.music_scroll();
            let previous = self.refreshing_detail.replace(true);
            self.open_disliked(true);
            self.refreshing_detail.set(previous);
            self.restore_music_scroll(scroll);
        }
    }

    fn open_disliked(self: &Rc<Self>, force: bool) {
        self.detail_loading(DISLIKES, "");
        self.detail_refresh
            .replace(Some(Rc::new(|this, force| this.open_disliked(force))));
        self.detail_header(DISLIKES, "Треки с отметкой «Не рекомендовать»");
        let rows = list();
        rows.set_widget_name("music-disliked-tracks");
        let status = gtk::Box::new(gtk::Orientation::Vertical, 6);
        self.widgets.detail.append(&rows);
        self.widgets.detail.append(&status);
        let feed = self.new_track_feed(
            continuous_loading::FeedSource::Disliked,
            ContextKind::Queue,
            None,
            &rows,
            &status,
        );
        self.request_track_feed(&feed, force);
    }

    fn open_downloads(self: &Rc<Self>, page: usize) {
        let view = self.collection_saved_detail(DOWNLOADS, "Треки, сохранённые в кеше Karin");
        self.detail_refresh
            .replace(Some(Rc::new(move |this, _| this.open_downloads(page))));
        self.collection_overview
            .saved
            .downloads_view
            .replace(Some((view.downgrade(), page)));
        view.append(&text("Проверяем кеш…", "dim-label"));
        self.refresh_downloads_if_visible();
    }

    pub(super) fn refresh_downloads_if_visible(self: &Rc<Self>) {
        let saved = &self.collection_overview.saved;
        let Some((view, page)) = saved
            .downloads_view
            .borrow()
            .as_ref()
            .and_then(|(view, page)| Some((view.upgrade()?, *page)))
        else {
            return;
        };
        if self.widgets.stack.visible_child_name().as_deref() != Some("detail")
            || !view.is_ancestor(&self.widgets.detail)
        {
            return;
        }
        if saved.downloads_running.replace(true) {
            saved.downloads_dirty.set(true);
            return;
        }
        let Some((cache, lease)) = self.audio_cache_binding() else {
            saved.downloads_running.set(false);
            clear_box(&view);
            view.append(&text("Нет треков в доступном кеше.", "dim-label"));
            return;
        };
        let catalog = self.saved_catalog_binding();
        let generation = self.model.borrow().generation;
        let weak = Rc::downgrade(self);
        let admitted = (cache.clone(), lease.clone());
        glib::spawn_future_local(async move {
            let result =
                gio::spawn_blocking(move || downloaded_tracks(&cache, &lease, catalog)).await;
            let Some(this) = weak.upgrade() else { return };
            let saved = &this.collection_overview.saved;
            saved.downloads_running.set(false);
            if this.model.borrow().generation == generation
                && admitted.0.presence_current(&admitted.1)
                && this.widgets.stack.visible_child_name().as_deref() == Some("detail")
                && view.is_ancestor(&this.widgets.detail)
            {
                this.render_downloads(&view, page, result.ok().flatten());
            }
            if saved.downloads_dirty.replace(false) {
                this.refresh_downloads_if_visible();
            }
        });
    }

    fn render_downloads(
        self: &Rc<Self>,
        view: &gtk::Box,
        page: usize,
        tracks: Option<Vec<LocalTrack>>,
    ) {
        clear_box(view);
        let Some(tracks) = tracks else {
            view.append(&text(
                "Не удалось прочитать кеш. Обновите список, чтобы повторить.",
                "dim-label",
            ));
            return;
        };
        if tracks.is_empty() {
            view.append(&text("В кеше пока нет треков.", "dim-label"));
            return;
        }
        let page = page.min((tracks.len() - 1) / DOWNLOADS_PAGE);
        let start = page * DOWNLOADS_PAGE;
        let end = (start + DOWNLOADS_PAGE).min(tracks.len());
        self.saved_pager(view, page > 0, end < tracks.len(), move |this, next| {
            this.open_downloads(if next {
                page + 1
            } else {
                page.saturating_sub(1)
            });
        });
        self.append_saved_track_rows(view, DOWNLOADS, &tracks[start..end], true);
    }

    pub(super) fn saved_catalog_binding(&self) -> Option<(CachedCatalog, CacheLease)> {
        let catalog = self.cached_catalog()?;
        let lease = catalog.cache().lease()?;
        Some((catalog, lease))
    }

    fn collection_saved_detail(self: &Rc<Self>, title: &str, subtitle: &str) -> gtk::Box {
        self.detail_loading(title, "");
        self.detail_header(title, subtitle);
        let view = gtk::Box::new(gtk::Orientation::Vertical, 10);
        self.widgets.detail.append(&view);
        view
    }

    fn open_saved_page(self: &Rc<Self>, page: SavedPage, index: u32) {
        if !self.offline_session() {
            return;
        }
        let view = self.collection_saved_detail(page.title(), "Сохранённая копия");
        let refresh = page.clone();
        self.detail_refresh.replace(Some(Rc::new(move |this, _| {
            this.open_saved_page(refresh.clone(), index)
        })));
        let Some((catalog, lease)) = self.saved_catalog_binding() else {
            view.append(&text("Нет сохранённой копии этого раздела.", "dim-label"));
            return;
        };
        let audio = self.audio_cache_binding();
        let current = lease.clone();
        let query = page.clone();
        view.append(&text("Загрузка сохранённой копии…", "dim-label"));
        self.run(
            Operation::SavedCollection,
            move |_, _| Ok(saved_page(&catalog, &lease, audio.as_ref(), &query, index)),
            move |this, result| {
                if this.offline_session()
                    && this.widgets.stack.visible_child_name().as_deref() == Some("detail")
                    && view.is_ancestor(&this.widgets.detail)
                {
                    let result = current
                        .is_current()
                        .then(|| result.ok().flatten())
                        .flatten();
                    this.render_saved_page(&view, page, index, result);
                }
            },
        );
    }

    fn render_saved_page(
        self: &Rc<Self>,
        view: &gtk::Box,
        page: SavedPage,
        index: u32,
        result: Option<LocalPage>,
    ) {
        clear_box(view);
        if let SavedPage::Playlists(liked) = page {
            let other = gtk::Button::with_label(if liked {
                "Созданные"
            } else {
                "Понравившиеся"
            });
            other.set_halign(gtk::Align::Start);
            let weak = Rc::downgrade(self);
            other.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.open_saved_page(SavedPage::Playlists(!liked), 0);
                }
            });
            view.append(&other);
        }
        let Some(result) = result else {
            view.append(&text("Нет сохранённой копии этой страницы.", "dim-label"));
            self.saved_pager(view, index > 0, false, move |this, _| {
                this.open_saved_page(page.clone(), index.saturating_sub(1));
            });
            return;
        };
        let more = match result {
            LocalPage::Tracks(tracks) => {
                if tracks.items.is_empty() {
                    view.append(&text("В сохранённой копии нет треков.", "dim-label"));
                } else {
                    self.append_saved_track_rows(view, page.title(), &tracks.items, false);
                }
                tracks.has_more
            }
            LocalPage::Playlists(playlists) => {
                if playlists.items.is_empty() {
                    view.append(&text("В сохранённой копии нет плейлистов.", "dim-label"));
                }
                for playlist in playlists.items {
                    let button = collection_overview::section_link(
                        &playlist.title,
                        "karin-playlist-symbolic",
                        "music-offline-playlist",
                        None,
                    );
                    let weak = Rc::downgrade(self);
                    button.connect_clicked(move |_| {
                        if let Some(this) = weak.upgrade() {
                            this.remember_detail();
                            this.open_saved_page(SavedPage::Playlist(playlist.clone()), 0);
                        }
                    });
                    view.append(&button);
                }
                playlists.has_more
            }
        };
        self.saved_pager(view, index > 0, more, move |this, next| {
            this.open_saved_page(
                page.clone(),
                if next {
                    index + 1
                } else {
                    index.saturating_sub(1)
                },
            );
        });
    }

    fn saved_pager(
        self: &Rc<Self>,
        view: &gtk::Box,
        previous: bool,
        next: bool,
        action: impl Fn(&Rc<Self>, bool) + 'static,
    ) {
        if !previous && !next {
            return;
        }
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let action = Rc::new(action);
        for (next_page, visible, label) in [
            (false, previous, "Предыдущая страница"),
            (true, next, "Следующая страница"),
        ] {
            if visible {
                let button = gtk::Button::with_label(label);
                let action = action.clone();
                let weak = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        action(&this, next_page);
                    }
                });
                controls.append(&button);
            }
        }
        view.append(&controls);
    }

    fn append_saved_track_rows(
        self: &Rc<Self>,
        view: &gtk::Box,
        title: &str,
        tracks: &[LocalTrack],
        downloads: bool,
    ) {
        let rows = list();
        let offline = self.offline_session();
        let playable = tracks
            .iter()
            .filter(|item| item.track.available && (!offline || item.offline))
            .map(|item| item.track.clone())
            .collect();
        let context = PlaybackContext::new(ContextKind::Queue, None, playable, 0, false)
            .ok()
            .map(|context| context.with_display_name(Some(Arc::from(title))));
        let mut position = 0;
        for item in tracks {
            let plays = item.track.available && (!offline || item.offline);
            if plays
                && let Some(context) = context
                    .as_ref()
                    .and_then(|context| context.with_current_index(position))
            {
                self.track_row_context(&rows, item.track.clone(), context);
                position += 1;
            } else {
                let (row, _) =
                    catalog_layout::catalog_item(&item.track.title, &item.track.artists.join(", "));
                row.add_css_class("music-unavailable");
                row.set_activatable(false);
                row.set_focusable(false);
                rows.append(&row);
            }
            let status = if !item.track.available {
                Some("Трек недоступен")
            } else if downloads && item.offline {
                Some("Доступен офлайн")
            } else if (offline || downloads) && item.stored && !item.offline {
                Some("Для воспроизведения нужен интернет")
            } else if offline && !item.stored {
                Some("Трек не сохранён")
            } else {
                None
            };
            if let (Some(status), Some(body)) = (
                status,
                rows.last_child()
                    .and_downcast::<gtk::ListBoxRow>()
                    .and_then(|row| row.child())
                    .and_downcast::<gtk::Box>(),
            ) {
                let label = text(status, "dim-label");
                label.set_hexpand(false);
                label.set_wrap(true);
                label.set_max_width_chars(20);
                label.add_css_class("caption");
                body.append(&label);
            }
        }
        view.append(&rows);
    }
}

enum LocalPage {
    Tracks(Page<LocalTrack>),
    Playlists(Page<Playlist>),
}

fn saved_page(
    catalog: &CachedCatalog,
    lease: &CacheLease,
    audio: Option<&(AudioCache, Lease)>,
    page: &SavedPage,
    index: u32,
) -> Option<LocalPage> {
    let page = match page {
        SavedPage::Liked => catalog.saved_liked_tracks(lease, index)?,
        SavedPage::Playlist(playlist) => {
            catalog.saved_playlist_tracks(lease, &playlist.id, index)?
        }
        SavedPage::Playlists(liked) => {
            return catalog
                .saved_playlists(lease, *liked, index)
                .map(LocalPage::Playlists);
        }
    };
    Some(LocalPage::Tracks(Page {
        items: local_tracks(page.items, audio),
        has_more: page.has_more,
    }))
}

fn local_tracks(tracks: Vec<Track>, audio: Option<&(AudioCache, Lease)>) -> Vec<LocalTrack> {
    let mut local = Vec::with_capacity(tracks.len());
    let mut source = tracks.into_iter();
    loop {
        let chunk = source.by_ref().take(PRESENCE_BATCH).collect::<Vec<_>>();
        if chunk.is_empty() {
            break;
        }
        let keys = chunk
            .iter()
            .map(|track| ResourceKey::track(&track.id))
            .collect::<Result<Vec<_>, _>>();
        let presence = keys
            .ok()
            .and_then(|keys| audio.and_then(|(cache, lease)| cache.presence(lease, &keys).ok()));
        local.extend(chunk.into_iter().enumerate().map(|(index, track)| {
            let stored =
                presence.as_ref().and_then(|status| status.get(index)) == Some(&Presence::Stored);
            let offline = stored
                && audio.is_some_and(|(cache, lease)| {
                    ResourceKey::track(&track.id)
                        .is_ok_and(|track| cache.offline_playable(lease, track))
                });
            LocalTrack {
                track,
                stored,
                offline,
            }
        }));
    }
    local
}

fn downloaded_tracks(
    cache: &AudioCache,
    lease: &Lease,
    catalog: Option<(CachedCatalog, CacheLease)>,
) -> Option<Vec<LocalTrack>> {
    let library = cache.stored_track_metadata(lease).ok()?;
    let mut tracks: BTreeMap<String, Track> = library
        .tracks
        .into_iter()
        .map(|track| (track.id.clone(), track))
        .collect();
    if library.has_legacy
        && let Some((catalog, catalog_lease)) = catalog
    {
        // Older files have no description. Look for corresponding track
        // names in a bounded set of saved collection pages and verify their
        // media below. New records do not trigger this compatibility scan.
        collect_legacy_candidates(&catalog, &catalog_lease, &mut tracks);
    }
    let audio = (cache.clone(), lease.clone());
    let mut tracks = local_tracks(tracks.into_values().collect(), Some(&audio));
    tracks.retain(|track| track.stored);
    tracks.sort_by_cached_key(|track| (track.track.title.to_lowercase(), track.track.id.clone()));
    cache.presence_current(lease).then_some(tracks)
}

pub(super) fn collect_legacy_candidates(
    catalog: &CachedCatalog,
    lease: &CacheLease,
    tracks: &mut BTreeMap<String, Track>,
) {
    let mut remaining = 0..LEGACY_READS;
    let mut add_tracks = |page: Page<Track>| {
        for track in page.items {
            tracks.entry(track.id.clone()).or_insert(track);
        }
        page.has_more
    };
    for page in 0.. {
        if remaining.next().is_none()
            || !catalog
                .saved_liked_tracks(lease, page)
                .is_some_and(&mut add_tracks)
        {
            break;
        }
    }
    for liked in [false, true] {
        for page in 0.. {
            if remaining.next().is_none() {
                return;
            }
            let Some(playlists) = catalog.saved_playlists(lease, liked, page) else {
                break;
            };
            for playlist in playlists.items {
                for page in 0.. {
                    if remaining.next().is_none() {
                        return;
                    }
                    if !catalog
                        .saved_playlist_tracks(lease, &playlist.id, page)
                        .is_some_and(&mut add_tracks)
                    {
                        break;
                    }
                }
            }
            if !playlists.has_more {
                break;
            }
        }
    }
}
