// SPDX-License-Identifier: GPL-3.0-or-later
//! Additional collection views and read-only access to the saved library.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use super::*;
use crate::{
    audio_cache::{AudioCache, CacheError, Lease, Presence, ResourceKey},
    cache::CacheLease,
    catalog_cache::CachedCatalog,
};

const DOWNLOADS: &str = "Скачанное";
const DISLIKES: &str = "Мои дизлайки";
const DOWNLOADS_SOURCE: &str = "collection-downloads";
const DOWNLOADS_STATUS: &str = "music-downloads-status";
const DOWNLOADS_BUSY: &str = "Кеш сейчас занят. Обновите список, чтобы повторить.";
const PREVIEW_ROWS: usize = 4;
const DOWNLOADS_PAGE: usize = 50;
const LEGACY_READS: usize = 128;
const PRESENCE_BATCH: usize = 512;

pub(super) struct CollectionSaved {
    pub(super) offline: gtk::Box,
    pub(super) previews: gtk::FlowBox,
    disliked: TrackPreview,
    downloads: TrackPreview,
    banner: adw::Banner,
    offline_liked: gtk::Button,
    offline_playlists: gtk::Button,
    return_focus: glib::WeakRef<gtk::Button>,
    downloads_view: RefCell<Option<(glib::WeakRef<gtk::Box>, usize)>>,
    downloads_running: Cell<bool>,
    downloads_dirty: Cell<bool>,
    disliked_dirty: Cell<bool>,
    preview_account: Cell<Option<(u64, bool)>>,
}

struct TrackPreview {
    column: gtk::Box,
    open: gtk::Button,
    rows: gtk::ListBox,
    status: gtk::Label,
}

impl TrackPreview {
    fn new(title: &str, icon: &str, name: &str) -> Self {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
        column.set_widget_name(&format!("music-collection-{name}-preview"));
        column.set_width_request(264);
        column.set_valign(gtk::Align::Start);
        let open = collection_overview::section_link(
            title,
            icon,
            &format!("music-collection-open-{name}"),
            None,
        );
        let rows = list();
        rows.set_widget_name(&format!("music-collection-{name}-preview-tracks"));
        rows.set_visible(false);
        let status = text("", "dim-label");
        status.set_margin_start(8);
        status.set_xalign(0.0);
        status.set_wrap(true);
        status.set_visible(false);
        for child in [
            open.upcast_ref::<gtk::Widget>(),
            rows.upcast_ref(),
            status.upcast_ref(),
        ] {
            column.append(child);
        }
        Self {
            column,
            open,
            rows,
            status,
        }
    }

    fn reset(&self, status: &str) {
        clear_list(&self.rows);
        self.rows.set_visible(status.is_empty());
        self.set_status(status);
    }

    fn set_status(&self, status: &str) {
        self.status.set_text(status);
        self.status.set_visible(!status.is_empty());
    }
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
        let previews = catalog_layout::tile_grid();
        previews.remove_css_class("music-catalog-grid");
        previews.set_widget_name("music-collection-saved-previews");
        previews.set_halign(gtk::Align::Fill);
        previews.set_max_children_per_line(2);
        let downloads = TrackPreview::new(DOWNLOADS, "karin-download-symbolic", "downloads");
        let disliked = TrackPreview::new(DISLIKES, "karin-thumb-down-symbolic", "disliked");
        catalog_layout::append_tile(&previews, &downloads.column);
        catalog_layout::append_tile(&previews, &disliked.column);
        Self {
            offline,
            previews,
            disliked,
            downloads,
            banner,
            offline_liked,
            offline_playlists,
            return_focus: glib::WeakRef::new(),
            downloads_view: RefCell::new(None),
            downloads_running: Cell::new(false),
            downloads_dirty: Cell::new(true),
            disliked_dirty: Cell::new(true),
            preview_account: Cell::new(None),
        }
    }

    pub(super) fn set_offline(&self, offline: bool) {
        self.previews
            .set_max_children_per_line(if offline { 1 } else { 2 });
        if let Some(wrapper) = self.disliked.column.parent() {
            wrapper.set_visible(!offline);
        }
    }

    pub(super) fn set_preview_account(&self, account: Option<(u64, bool)>) {
        if self.preview_account.replace(account) != account {
            self.downloads.reset("Проверяем кеш…");
            self.disliked.reset("Загрузка треков…");
            self.downloads_dirty.set(true);
            self.disliked_dirty.set(true);
        }
        self.previews.set_visible(account.is_some());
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

impl LocalTrack {
    fn can_play(&self, offline: bool) -> bool {
        self.track.available && (!offline || self.offline)
    }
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
        saved.downloads.open.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade() {
                this.collection_overview
                    .saved
                    .return_focus
                    .set(Some(button));
                this.open_downloads(0);
            }
        });
        let weak = Rc::downgrade(self);
        saved.disliked.open.connect_clicked(move |button| {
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
        self.collection_overview.saved.disliked_dirty.set(true);
        self.load_disliked_preview();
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
        self.detail_refresh.replace(Some(Rc::new(move |this, _| {
            if this
                .visible_downloads_detail()
                .is_some_and(|(_, current)| current == page)
            {
                this.refresh_downloads_if_visible();
            } else {
                this.open_downloads(page);
            }
        })));
        self.collection_overview
            .saved
            .downloads_view
            .replace(Some((view.downgrade(), page)));
        downloads_detail_status(&view, "Проверяем кеш…");
        self.refresh_downloads_if_visible();
    }

    pub(super) fn refresh_downloads_if_visible(self: &Rc<Self>) {
        self.collection_overview.saved.downloads_dirty.set(true);
        self.load_downloads_if_visible();
    }

    pub(super) fn load_saved_collection_previews(self: &Rc<Self>, force: bool) {
        let saved = &self.collection_overview.saved;
        if force {
            saved.downloads_dirty.set(true);
            saved.disliked_dirty.set(true);
        }
        self.load_downloads_if_visible();
        self.load_disliked_preview();
    }

    fn load_disliked_preview(self: &Rc<Self>) {
        let saved = &self.collection_overview.saved;
        let Some((_, false)) = saved.preview_account.get() else {
            return;
        };
        if self.widgets.stack.visible_child_name().as_deref() != Some("collection")
            || self.offline_session()
            || !saved.disliked_dirty.replace(false)
        {
            return;
        }
        self.run(
            Operation::DislikedPreview,
            move |service, token| service.disliked_tracks(&token, 0),
            move |this, result| {
                if this.offline_session() {
                    return;
                }
                let preview = &this.collection_overview.saved.disliked;
                let page = match result {
                    Ok(page) if page.items.is_empty() => {
                        preview.reset("В этом разделе пока нет треков.");
                        return;
                    }
                    Ok(page) => page,
                    Err(_) => {
                        preview.reset("Не удалось загрузить треки.");
                        return;
                    }
                };
                preview.reset("");
                let context =
                    PlaybackContext::new(ContextKind::Queue, None, page.items, 0, page.has_more)
                        .ok()
                        .map(|context| context.with_display_name(Some(Arc::from(DISLIKES))));
                if let Some(context) = context {
                    for (index, track) in context.items().iter().take(PREVIEW_ROWS).enumerate() {
                        this.append_collection_preview_row(
                            &preview.rows,
                            track.clone(),
                            context.with_current_index(index),
                            None,
                        );
                    }
                }
            },
        );
    }

    fn visible_downloads_detail(&self) -> Option<(gtk::Box, usize)> {
        let saved = &self.collection_overview.saved;
        if self.widgets.stack.visible_child_name().as_deref() != Some("detail") {
            return None;
        }
        let (view, page) = saved
            .downloads_view
            .borrow()
            .as_ref()
            .and_then(|(view, page)| Some((view.upgrade()?, *page)))?;
        view.is_ancestor(&self.widgets.detail)
            .then_some((view, page))
    }

    fn load_downloads_if_visible(self: &Rc<Self>) {
        let saved = &self.collection_overview.saved;
        let overview = self.widgets.stack.visible_child_name().as_deref() == Some("collection");
        let detail = self.visible_downloads_detail();
        if !(overview && saved.preview_account.get().is_some() || detail.is_some())
            || saved.downloads_running.get()
            || !saved.downloads_dirty.replace(false)
        {
            return;
        }
        let Some((cache, lease)) = self.audio_cache_binding() else {
            let message = "Нет треков в доступном кеше.";
            saved.downloads.reset(message);
            if let Some((view, _)) = detail {
                clear_box(&view);
                view.append(&text(message, "dim-label"));
            }
            return;
        };
        saved.downloads_running.set(true);
        let catalog = self.saved_catalog_binding();
        let account = saved.preview_account.get();
        let weak = Rc::downgrade(self);
        let admitted = (cache.clone(), lease.clone());
        glib::spawn_future_local(async move {
            let result =
                gio::spawn_blocking(move || downloaded_tracks(&cache, &lease, catalog)).await;
            let Some(this) = weak.upgrade() else { return };
            let saved = &this.collection_overview.saved;
            saved.downloads_running.set(false);
            if saved.preview_account.get() == account && admitted.0.presence_current(&admitted.1) {
                let result = result.unwrap_or(Err(CacheError::Unavailable));
                let detail = this.visible_downloads_detail();
                if matches!(result, Err(CacheError::Busy)) {
                    saved.downloads.set_status(DOWNLOADS_BUSY);
                    if let Some((view, _)) = detail {
                        downloads_detail_status(&view, DOWNLOADS_BUSY);
                    }
                    // Retry after a new view/refresh event instead of spinning
                    // while the cache's writer still owns its slot.
                    if !saved.downloads_dirty.replace(true) {
                        return;
                    }
                } else {
                    let tracks = result.ok();
                    this.render_downloads_preview(tracks.as_deref());
                    if let Some((view, page)) = detail {
                        this.render_downloads(&view, page, tracks);
                    }
                }
            } else {
                saved.downloads_dirty.set(true);
            }
            this.load_downloads_if_visible();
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

    fn render_downloads_preview(self: &Rc<Self>, tracks: Option<&[LocalTrack]>) {
        let preview = &self.collection_overview.saved.downloads;
        let Some(tracks) = tracks else {
            preview.reset("Не удалось прочитать кеш.");
            return;
        };
        if tracks.is_empty() {
            preview.reset("В кеше пока нет треков.");
            return;
        }
        preview.reset("");
        let tracks = &tracks[..tracks.len().min(DOWNLOADS_PAGE)];
        let offline = self.offline_session();
        let context = saved_playback_context(DOWNLOADS, tracks, offline, true);
        let mut position = 0;
        for item in tracks.iter().take(PREVIEW_ROWS) {
            let selected = if item.can_play(offline) {
                let selected = context
                    .as_ref()
                    .and_then(|context| context.with_current_index(position));
                position += 1;
                selected
            } else {
                None
            };
            let status = if !item.track.available {
                "Трек недоступен"
            } else if item.offline {
                "Доступен офлайн"
            } else {
                "Для воспроизведения нужен интернет"
            };
            self.append_collection_preview_row(
                &preview.rows,
                item.track.clone(),
                selected,
                Some(status),
            );
        }
    }

    fn append_collection_preview_row(
        self: &Rc<Self>,
        rows: &gtk::ListBox,
        mut track: Track,
        context: Option<PlaybackContext>,
        status: Option<&str>,
    ) {
        track.available &= context.is_some();
        let account = self.collection_overview.saved.preview_account.get();
        let weak = Rc::downgrade(self);
        let row = self.track_row_source(
            rows,
            track,
            Rc::new(move || {
                let this = weak.upgrade()?;
                (this.collection_overview.saved.preview_account.get() == account)
                    .then(|| context.clone())
                    .flatten()
            }),
        );
        if let Some(status) = status {
            row.set_tooltip_text(Some(status));
        }
        collection_overview::install_track_marquee(&row);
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
        let context = saved_playback_context(title, tracks, offline, downloads);
        let mut position = 0;
        for item in tracks {
            if item.can_play(offline)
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

fn downloads_detail_status(view: &gtk::Box, message: &str) {
    if let Some(status) = view
        .last_child()
        .and_downcast::<gtk::Label>()
        .filter(|status| status.widget_name() == DOWNLOADS_STATUS)
    {
        status.set_text(message);
    } else {
        let status = text(message, "dim-label");
        status.set_widget_name(DOWNLOADS_STATUS);
        view.append(&status);
    }
}

fn saved_playback_context(
    title: &str,
    tracks: &[LocalTrack],
    offline: bool,
    downloads: bool,
) -> Option<PlaybackContext> {
    let playable = tracks
        .iter()
        .filter(|item| item.can_play(offline))
        .map(|item| item.track.clone())
        .collect();
    let source = downloads.then(|| String::from(DOWNLOADS_SOURCE));
    PlaybackContext::new(ContextKind::Queue, source, playable, 0, false)
        .ok()
        .map(|context| context.with_display_name(Some(Arc::from(title))))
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
                        .is_ok_and(|track| cache.offline_availability(lease, track) == Ok(true))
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
) -> Result<Vec<LocalTrack>, CacheError> {
    let deadline = Instant::now() + Duration::from_millis(250);
    let library = download_read(cache, lease, deadline, || {
        cache.stored_track_metadata(lease)
    })?;
    let mut tracks: BTreeMap<String, Track> = library
        .tracks
        .into_iter()
        .map(|track| (track.id.clone(), track))
        .collect();
    if library.has_legacy
        && let Some((catalog, catalog_lease)) = catalog
    {
        // Older files have no description. Look for corresponding track
        // names in a bounded set of saved collection pages. Complete modern
        // records have already been verified by stored_track_metadata.
        let mut legacy = BTreeMap::new();
        collect_legacy_candidates(&catalog, &catalog_lease, &mut legacy);
        legacy.retain(|id, _| !tracks.contains_key(id));
        let mut legacy = legacy.into_values();
        loop {
            let chunk = legacy.by_ref().take(PRESENCE_BATCH).collect::<Vec<_>>();
            if chunk.is_empty() {
                break;
            }
            let keys = chunk
                .iter()
                .map(|track| ResourceKey::track(&track.id))
                .collect::<Result<Vec<_>, _>>()?;
            let presence = download_read(cache, lease, deadline, || cache.presence(lease, &keys))?;
            tracks.extend(
                chunk
                    .into_iter()
                    .zip(presence)
                    .filter_map(|(track, presence)| {
                        (presence == Presence::Stored).then(|| (track.id.clone(), track))
                    }),
            );
        }
    }
    let mut tracks = tracks
        .into_values()
        .map(|track| {
            let key = ResourceKey::track(&track.id)?;
            let offline = cache.offline_availability(lease, key)?;
            Ok(LocalTrack {
                track,
                stored: true,
                offline,
            })
        })
        .collect::<Result<Vec<_>, CacheError>>()?;
    tracks.sort_by_cached_key(|track| (track.track.title.to_lowercase(), track.track.id.clone()));
    cache
        .presence_current(lease)
        .then_some(tracks)
        .ok_or(CacheError::Cancelled)
}

fn download_read<T>(
    cache: &AudioCache,
    lease: &Lease,
    deadline: Instant,
    mut read: impl FnMut() -> Result<T, CacheError>,
) -> Result<T, CacheError> {
    loop {
        if !cache.presence_current(lease) {
            return Err(CacheError::Cancelled);
        }
        match read() {
            Err(CacheError::Busy) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            result => return result,
        }
    }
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
