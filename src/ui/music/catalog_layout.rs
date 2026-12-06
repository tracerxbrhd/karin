// SPDX-License-Identifier: GPL-3.0-or-later
//! Native catalog presentation around the existing request and service contracts.

use super::*;
use crate::i18n::{tr, tr_format};
use crate::music::wave::WaveSource;

mod row_arrival;
pub(super) use row_arrival::{ROW_ARRIVAL_LIMIT, RowArrival};

pub(super) type CatalogMarker = Rc<dyn Fn(&PlaybackContext) -> bool>;

pub(super) struct CatalogRow {
    row: glib::WeakRef<gtk::ListBoxRow>,
    context: Rc<dyn Fn() -> Option<PlaybackContext>>,
    marker: Option<CatalogMarker>,
}

#[derive(Default)]
pub(super) struct CatalogRows {
    bindings: Vec<CatalogRow>,
    observed: Option<CatalogSelection>,
}

struct CatalogSelection {
    generation: u64,
    context: Option<PlaybackContext>,
}

impl CatalogSelection {
    fn matches(&self, other: &Self) -> bool {
        self.generation == other.generation
            && match (&self.context, &other.context) {
                (Some(first), Some(second)) => first.same_presentation_snapshot(second),
                (None, None) => true,
                _ => false,
            }
    }
}

impl CatalogRow {
    fn sync(&self, current: Option<&PlaybackContext>) -> bool {
        let Some(row) = self.row.upgrade() else {
            return false;
        };
        let selected = current.is_some_and(|current| {
            if let Some(marker) = &self.marker {
                return marker(current);
            }
            self.context.as_ref()().is_some_and(|context| {
                if context
                    .source_id()
                    .is_some_and(|id| id.starts_with("continuous:"))
                {
                    continuous_loading::same_loaded_occurrence(&context, current)
                } else {
                    same_context_occurrence(&context, current)
                }
            })
        });
        if row.has_css_class("music-current") != selected {
            if selected {
                row.add_css_class("music-current");
            } else {
                row.remove_css_class("music-current");
            }
            row.update_property(&[gtk::accessible::Property::Description(if selected {
                tr!("Текущий трек", "Current Track")
            } else {
                ""
            })]);
        }
        true
    }
}

#[cfg(test)]
mod tests;

fn same_context_occurrence(row: &PlaybackContext, current: &PlaybackContext) -> bool {
    if row.source_kind() != current.source_kind() || row.source_id() != current.source_id() {
        return false;
    }
    let Some(position) = row.source_position(row.current_index()) else {
        return false;
    };
    if current.source_position(current.current_index()) != Some(position)
        || row.items()[row.current_index()].id != current.items()[current.current_index()].id
    {
        return false;
    }
    // Queue edits may interleave manual additions or move/remove source
    // occurrences. Compare original source positions, not mutable physical
    // indices or an assumed loaded prefix. Retained source identities must
    // still match this exact admitted source window, including duplicates.
    let source: std::collections::BTreeMap<_, _> = row
        .items()
        .iter()
        .enumerate()
        .filter_map(|(index, track)| row.source_position(index).map(|pos| (pos, &track.id)))
        .collect();
    current.items().iter().enumerate().all(|(index, track)| {
        current
            .source_position(index)
            .is_none_or(|pos| source.get(&pos).is_some_and(|id| *id == &track.id))
    })
}

/// A compact, keyboard-activatable song row. Metadata stays available through
/// native tooltips/accessibility while ellipsis keeps long titles from changing
/// the transport/action columns or the number of visible songs.
pub(super) fn catalog_item(title: &str, subtitle: &str) -> (gtk::ListBoxRow, gtk::Box) {
    let row = gtk::ListBoxRow::new();
    row.set_widget_name("music-track-row");
    row.add_css_class("music-track-row");
    let body = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    body.add_css_class("music-track-row-body");
    body.set_margin_start(8);
    body.set_margin_end(8);
    let labels = gtk::Box::new(gtk::Orientation::Vertical, 2);
    labels.set_hexpand(true);
    labels.set_valign(gtk::Align::Center);
    let title = compact_label(title, "music-track-title");
    title.add_css_class("heading");
    let title_line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    title_line.set_widget_name("music-track-title-line");
    title_line.append(&title);
    labels.append(&title_line);
    if !subtitle.is_empty() {
        let artist = compact_label(subtitle, "music-track-artist");
        artist.add_css_class("dim-label");
        labels.append(&artist);
    }
    body.append(&labels);
    row.set_child(Some(&body));
    (row, body)
}

fn compact_label(value: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(value));
    label.set_xalign(0.0);
    label.set_wrap(false);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_width_chars(1);
    label.set_tooltip_text(Some(value));
    label.add_css_class("music-ellipsized-metadata");
    label.update_property(&[gtk::accessible::Property::Label(value)]);
    label.add_css_class(class);
    label
}

pub(super) fn song_list(list: &gtk::ListBox) {
    list.remove_css_class("boxed-list");
    list.add_css_class("music-track-list");
}

pub(super) enum CatalogTileStyle {
    Cover,
    Artist,
    Discovery,
}

pub(super) fn catalog_tile(
    loader: Option<&ArtworkLoader>,
    cover: Option<&CoverArt>,
    title: &str,
    subtitle: &str,
    style: CatalogTileStyle,
) -> gtk::Button {
    const COVER_SIDE: i32 = 160;
    let discovery = matches!(style, CatalogTileStyle::Discovery);
    let button = gtk::Button::new();
    button.set_width_request(COVER_SIDE + if discovery { 8 } else { 16 });
    button.set_hexpand(false);
    button.set_halign(gtk::Align::Start);
    button.set_valign(gtk::Align::Start);
    button.add_css_class("flat");
    button.add_css_class("music-catalog-tile");
    button.set_tooltip_text(Some(title));
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let art = cover_widget(loader, cover, COVER_SIDE);
    art.set_halign(gtk::Align::Center);
    if matches!(style, CatalogTileStyle::Artist) {
        art.add_css_class("music-artist-art");
    }
    content.append(&art);
    let heading = compact_label(title, "music-catalog-title");
    heading.set_wrap(true);
    heading.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    heading.set_lines(2);
    heading.set_max_width_chars(if discovery { 13 } else { 22 });
    heading.add_css_class("heading");
    content.append(&heading);
    if !subtitle.is_empty() {
        let subtitle = compact_label(subtitle, "music-catalog-subtitle");
        if discovery {
            subtitle.set_max_width_chars(13);
        }
        subtitle.add_css_class("dim-label");
        content.append(&subtitle);
    }
    if discovery {
        let clamp = adw::Clamp::builder()
            .maximum_size(COVER_SIDE)
            .tightening_threshold(COVER_SIDE)
            .child(&content)
            .build();
        button.set_child(Some(&clamp));
    } else {
        button.set_child(Some(&content));
    }
    button
}

pub(super) fn tile_grid() -> gtk::FlowBox {
    let grid = gtk::FlowBox::new();
    grid.set_selection_mode(gtk::SelectionMode::None);
    grid.set_focusable(false);
    grid.set_min_children_per_line(1);
    grid.set_max_children_per_line(12);
    grid.set_column_spacing(16);
    grid.set_row_spacing(20);
    grid.set_homogeneous(true);
    grid.set_halign(gtk::Align::Start);
    grid.set_valign(gtk::Align::Start);
    grid.add_css_class("music-catalog-grid");
    grid
}

pub(super) fn append_tile(grid: &gtk::FlowBox, tile: &impl IsA<gtk::Widget>) {
    grid.insert(tile, -1);
    if let Some(wrapper) = tile.parent() {
        wrapper.set_focusable(false);
    }
}

impl Controller {
    pub(super) fn retire_catalog_rows(&self) {
        let mut rows = self.catalog_rows.borrow_mut();
        rows.bindings.clear();
        rows.observed = None;
    }

    /// Styling observes the existing queue occurrence, never controls playback.
    /// Weak rows are pruned on each refresh and cannot retain removed pages or
    /// private catalog widgets after logout.
    pub(super) fn sync_catalog_rows(&self) {
        self.sync_catalog_rows_with_selection(self.catalog_selection());
    }

    fn catalog_selection(&self) -> CatalogSelection {
        let model = self.model.borrow();
        CatalogSelection {
            generation: model.generation,
            context: (model.account_valid && !model.closed)
                .then(|| model.queue.context().cloned())
                .flatten(),
        }
    }

    fn sync_catalog_rows_with_selection(&self, selection: CatalogSelection) {
        let mut rows = self.catalog_rows.borrow_mut();
        rows.bindings
            .retain(|binding| binding.sync(selection.context.as_ref()));
        rows.observed = Some(selection);
    }

    /// Position polling does not change a catalog occurrence. Explicit feed,
    /// filter and account updates still call the unconditional sync above.
    /// Context identity also changes for queue edits, even if the current
    /// occurrence and length happen to remain unchanged.
    pub(super) fn sync_catalog_rows_if_current_changed(&self) {
        let selection = self.catalog_selection();
        if self
            .catalog_rows
            .borrow()
            .observed
            .as_ref()
            .is_some_and(|observed| observed.matches(&selection))
        {
            return;
        }
        self.sync_catalog_rows_with_selection(selection);
    }

    pub(super) fn detail_primary(self: &Rc<Self>, play: Option<gtk::Button>) {
        let Some(play) = play else { return };
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.add_css_class("music-collection-actions");
        actions.append(&play);
        self.place_detail_actions(&actions);
    }

    /// Artwork, facts and the actual collection action form one compact hero.
    /// Reuse the same buttons rather than reserving an extra full-width row
    /// below the cover. Wrapped metadata can still grow naturally on compact.
    pub(super) fn place_detail_actions(&self, actions: &gtk::Box) {
        if let Some(hero) = self
            .widgets
            .detail
            .first_child()
            .and_then(|back| back.next_sibling())
            .and_downcast::<gtk::Box>()
        {
            let mut child = hero.first_child();
            while let Some(widget) = child {
                if widget.widget_name() == "music-detail-heading"
                    && let Some(heading) = widget.downcast_ref::<gtk::Box>()
                {
                    heading.append(actions);
                    return;
                }
                child = widget.next_sibling();
            }
        }
        self.widgets.detail.append(actions);
    }

    pub(super) fn show_library(self: &Rc<Self>) {
        if !self.model.borrow().account_valid {
            return;
        }
        if self.widgets.library_mode.selected() != 0 {
            self.show_playlist_sections();
            return;
        }
        self.widgets.library_rows.set_visible(true);
        if self.track_feeds.borrow().iter().any(|feed| {
            feed.rows == self.widgets.library_rows
                && feed.generation == self.model.borrow().generation
        }) {
            return;
        }
        let cached = self.model.borrow().liked.clone();
        if let Some(result) = cached {
            self.render_liked_page(result, 0, true);
        } else if !self.requests.borrow().occupied(Operation::InitialLibrary) {
            self.load_library(0);
        }
    }

    #[cfg(test)]
    pub(super) fn render_playlists(
        self: &Rc<Self>,
        result: Result<Page<Playlist>, MusicError>,
        page: u32,
    ) {
        let liked = self.widgets.library_mode.selected() == 2;
        let grid = if liked {
            &self.liked_playlist_grid
        } else {
            &self.playlist_grid
        };
        grid.widget.set_visible(true);
        match result {
            Ok(result) => {
                grid.set_playlists(
                    &result.items,
                    !liked && self.can_create_playlist.get() && self.model.borrow().account_valid,
                );
                if !liked {
                    self.model.borrow_mut().playlists = Some(Ok(result));
                }
                self.model.borrow_mut().library_displaying =
                    Some((if liked { 2 } else { 1 }, page));
            }
            Err(error) => {
                grid.set_error();
                if matches!(
                    error,
                    MusicError::AccessDenied | MusicError::Unauthenticated
                ) {
                    self.show_error(error);
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn render_liked(
        self: &Rc<Self>,
        result: Result<Page<Track>, MusicError>,
        page: u32,
    ) {
        self.render_liked_page(result, page, false);
    }

    fn render_liked_page(
        self: &Rc<Self>,
        result: Result<Page<Track>, MusicError>,
        page: u32,
        automatic: bool,
    ) {
        self.widgets.library_rows.set_visible(true);
        match result {
            Ok(result) => {
                let feed = self.new_track_feed(
                    continuous_loading::FeedSource::Liked,
                    ContextKind::LikedTracks,
                    None,
                    &self.widgets.library_rows,
                    &self.widgets.library_feedback,
                );
                if automatic {
                    self.enable_liked_auto_index(&feed);
                }
                self.install_liked_hero(&feed);
                if let Some((_, _, origin, error)) = self
                    .model
                    .borrow()
                    .library_origins
                    .iter()
                    .find(|(section, origin_page, _, _)| *section == 0 && *origin_page == page)
                {
                    feed.origins.borrow_mut().record(page, *origin, *error);
                }
                self.append_track_feed(&feed, page, result);
                self.model.borrow_mut().library_displaying = Some((0, page));
                self.refresh_catalog_notice();
            }
            Err(error) => {
                let feed = self.new_track_feed(
                    continuous_loading::FeedSource::Liked,
                    ContextKind::LikedTracks,
                    None,
                    &self.widgets.library_rows,
                    &self.widgets.library_feedback,
                );
                if automatic {
                    self.enable_liked_auto_index(&feed);
                }
                self.install_liked_hero(&feed);
                feed.data.borrow_mut().error = Some(error);
                self.refresh_feed_status(&feed);
                if matches!(
                    error,
                    MusicError::AccessDenied | MusicError::Unauthenticated
                ) {
                    self.show_error(error);
                }
            }
        }
    }

    pub(super) fn load_initial_library(self: &Rc<Self>) {
        self.load_initial_library_policy(false);
    }

    pub(super) fn load_initial_library_policy(self: &Rc<Self>, force: bool) {
        self.render_collection_overview();
        // A forced Home read replaces its snapshots, but cannot overwrite a
        // newer collection read or server mutation started while it was away.
        let revisions = {
            let requests = self.requests.borrow();
            (
                requests.revision(Operation::Library),
                requests.revision(Operation::PlaylistSections),
                requests.revision(Operation::Mutation),
                requests.revision(Operation::PlaylistMutation),
                requests.revision(Operation::OwnedPlaylistsMore),
            )
        };
        let catalog = self.cached_catalog();
        self.run(
            Operation::InitialLibrary,
            move |service, token| {
                let liked = if let Some(catalog) = &catalog {
                    catalog.liked_tracks(&service, &token, 0, force)
                } else {
                    service.liked_tracks(&token, 0).map(catalog_view::network)
                };
                let playlists = if let Some(catalog) = &catalog {
                    catalog.playlists(&service, &token, 0, force)
                } else {
                    service.playlists(&token, 0).map(catalog_view::network)
                };
                let errors = [liked.as_ref().err(), playlists.as_ref().err()];
                // A provider 401 from either request still applies when the
                // other request crossed the local expiry deadline.
                for error in [MusicError::AccessDenied, MusicError::SessionExpired] {
                    if errors.contains(&Some(&error)) {
                        return Err(error);
                    }
                }
                Ok((liked, playlists))
            },
            move |this, result| match result {
                Ok((liked, playlists)) => {
                    let retired = liked
                        .as_ref()
                        .ok()
                        .and_then(|reply| reply.lease.as_ref())
                        .is_some_and(|lease| !lease.is_current())
                        || playlists
                            .as_ref()
                            .ok()
                            .and_then(|reply| reply.lease.as_ref())
                            .is_some_and(|lease| !lease.is_current());
                    if retired && !force {
                        this.load_initial_library_policy(true);
                        return;
                    }
                    let liked_origin = liked
                        .as_ref()
                        .map_or(crate::catalog_cache::Provenance::Network, |reply| {
                            reply.provenance
                        });
                    let playlists_origin = playlists
                        .as_ref()
                        .map_or(crate::catalog_cache::Provenance::Network, |reply| {
                            reply.provenance
                        });
                    let liked_cache_error = liked
                        .as_ref()
                        .is_ok_and(|reply| reply.cache_error.is_some());
                    let playlists_cache_error = playlists
                        .as_ref()
                        .is_ok_and(|reply| reply.cache_error.is_some());
                    let liked = liked.and_then(|reply| {
                        if reply
                            .lease
                            .as_ref()
                            .is_some_and(|lease| !lease.is_current())
                        {
                            Err(MusicError::Network)
                        } else {
                            Ok(reply.value)
                        }
                    });
                    let playlists = playlists.and_then(|reply| {
                        if reply
                            .lease
                            .as_ref()
                            .is_some_and(|lease| !lease.is_current())
                        {
                            Err(MusicError::Network)
                        } else {
                            Ok(reply.value)
                        }
                    });
                    let error = liked
                        .as_ref()
                        .err()
                        .or_else(|| playlists.as_ref().err())
                        .copied();
                    let (fresh_liked, fresh_playlists) = {
                        let requests = this.requests.borrow();
                        (
                            requests.revision(Operation::Library) == revisions.0
                                && requests.revision(Operation::Mutation) == revisions.2,
                            requests.revision(Operation::PlaylistSections) == revisions.1
                                && requests.revision(Operation::PlaylistMutation) == revisions.3
                                && requests.revision(Operation::OwnedPlaylistsMore) == revisions.4,
                        )
                    };
                    let mut model = this.model.borrow_mut();
                    let save_liked = model.liked.is_none() || (force && fresh_liked);
                    let save_playlists = model.playlists.is_none() || (force && fresh_playlists);
                    if save_liked {
                        model.liked = Some(liked);
                    }
                    if save_playlists {
                        model.playlists = Some(playlists);
                    }
                    let render = !model.library_touched;
                    drop(model);
                    if save_liked {
                        this.remember_library_origin(0, 0, liked_origin, liked_cache_error);
                    }
                    if save_playlists {
                        this.remember_library_origin(1, 0, playlists_origin, playlists_cache_error);
                    }
                    if render {
                        this.show_library();
                    }
                    this.render_collection_overview();
                    if force && let Some(error) = error {
                        this.show_error(error);
                    }
                }
                Err(error) => {
                    let mut model = this.model.borrow_mut();
                    model.liked.get_or_insert(Err(error));
                    model.playlists.get_or_insert(Err(error));
                    drop(model);
                    this.show_error(error);
                }
            },
        );
    }

    pub(super) fn load_library(self: &Rc<Self>, page: u32) {
        self.load_library_policy(page, false);
    }

    pub(super) fn load_library_refresh(self: &Rc<Self>, page: u32) {
        self.load_library_policy(page, true);
    }

    pub(super) fn load_library_policy(self: &Rc<Self>, _page: u32, force: bool) {
        if !self.model.borrow().account_valid || self.model.borrow().closed {
            return;
        }
        self.model.borrow_mut().library_touched = true;
        if self.widgets.library_mode.selected() != 0 {
            self.load_playlist_sections(force);
            return;
        }
        self.load_liked_tracks(force);
    }

    pub(super) fn load_liked_tracks(self: &Rc<Self>, force: bool) {
        if !self.model.borrow().account_valid || self.model.borrow().closed {
            return;
        }
        self.model.borrow_mut().library_touched = true;
        self.widgets.library_rows.set_visible(true);
        let feed = self.new_track_feed(
            continuous_loading::FeedSource::Liked,
            ContextKind::LikedTracks,
            None,
            &self.widgets.library_rows,
            &self.widgets.library_feedback,
        );
        self.enable_liked_auto_index(&feed);
        self.install_liked_hero(&feed);
        self.request_track_feed(&feed, force);
    }

    pub(super) fn clear_search_feedback(&self) {
        clear_box(&self.widgets.search_feedback);
        self.widgets.search_feedback.set_visible(false);
    }

    pub(super) fn search_error(self: &Rc<Self>, error: MusicError, page: u32) {
        self.clear_search_feedback();
        clear_list(&self.widgets.search_rows);
        if matches!(
            error,
            MusicError::AccessDenied | MusicError::Unauthenticated
        ) {
            self.show_error(error);
            return;
        }
        let message = friendly_search_error(error);
        let group = gtk::Box::new(gtk::Orientation::Vertical, 8);
        group.set_widget_name("music-search-error");
        group.add_css_class("music-inline-error");
        group.append(&text(
            tr!("Не удалось выполнить поиск", "Search failed"),
            "heading",
        ));
        group.append(&text(message, "dim-label"));
        let retry = gtk::Button::with_label(tr!("Повторить", "Retry"));
        retry.set_widget_name("music-search-retry");
        retry.set_halign(gtk::Align::Start);
        retry.add_css_class("suggested-action");
        let weak = Rc::downgrade(self);
        retry.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.search(page);
            }
        });
        group.append(&retry);
        self.widgets.search_feedback.append(&group);
        // Diagnostics are explicitly disclosed, collapsed and independently
        // selectable. The everyday error contains no protocol vocabulary.
        let details =
            gtk::Expander::new(Some(tr!("Сведения для диагностики", "Diagnostic Details")));
        details.set_widget_name("music-search-diagnostics");
        details.set_expanded(false);
        let support = text(
            &tr_format!(
                "Категория: {}\nЭтап: {}\nФорма: {}\nHTTP: {}",
                "Category: {}\nStage: {}\nShape: {}\nHTTP: {}",
                error.category(),
                error.diagnostic_stage().unwrap_or("none"),
                error.diagnostic_shape().unwrap_or("none"),
                error
                    .http_status()
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "none".into()),
            ),
            "monospace",
        );
        support.set_selectable(true);
        let diagnostics = crate::ui::disclosure::with_native_expander(&details, &support);
        self.widgets.search_feedback.append(&diagnostics);
        self.widgets.search_feedback.set_visible(true);
    }

    pub(super) fn tracks_from(
        self: &Rc<Self>,
        list: &gtk::ListBox,
        tracks: Vec<Track>,
        kind: ContextKind,
        source: Option<String>,
        partial: bool,
        range: std::ops::Range<usize>,
    ) {
        song_list(list);
        clear_list(list);
        if tracks.is_empty() {
            set_empty(list, tr!("Треков пока нет.", "There are no tracks yet."));
            return;
        }
        let Ok(context) = PlaybackContext::new(kind, source, tracks, range.start, partial) else {
            set_empty(
                list,
                tr!(
                    "Этот источник превышает размер очереди. Откройте отдельную страницу.",
                    "This source exceeds the queue limit. Open its own page."
                ),
            );
            return;
        };
        for (index, track) in context
            .items()
            .iter()
            .enumerate()
            .skip(range.start)
            .take(range.end.saturating_sub(range.start))
        {
            if let Some(selected) = context.with_current_index(index) {
                self.track_row_context(list, track.clone(), selected);
            }
        }
    }

    pub(super) fn track_row_context(
        self: &Rc<Self>,
        list: &gtk::ListBox,
        track: Track,
        context: PlaybackContext,
    ) {
        self.track_row_source(list, track, Rc::new(move || Some(context.clone())));
    }

    pub(super) fn track_row_source(
        self: &Rc<Self>,
        list: &gtk::ListBox,
        track: Track,
        context: Rc<dyn Fn() -> Option<PlaybackContext>>,
    ) -> gtk::ListBoxRow {
        self.track_row_bound(list, track, context, None, None)
    }

    pub(super) fn track_row_bound(
        self: &Rc<Self>,
        list: &gtk::ListBox,
        track: Track,
        context: Rc<dyn Fn() -> Option<PlaybackContext>>,
        marker: Option<CatalogMarker>,
        removal: Option<playlist_management::RowRemoval>,
    ) -> gtk::ListBoxRow {
        self.track_row_with_presence(list, track, context, marker, removal, false)
    }

    pub(super) fn track_row_with_presence(
        self: &Rc<Self>,
        list: &gtk::ListBox,
        track: Track,
        context: Rc<dyn Fn() -> Option<PlaybackContext>>,
        marker: Option<CatalogMarker>,
        removal: Option<playlist_management::RowRemoval>,
        stored: bool,
    ) -> gtk::ListBoxRow {
        song_list(list);
        let subtitle = track.artists.join(", ");
        let (row, body) = catalog_item(&track.title, &subtitle);
        // Keep the additional passive status column useful in compact rows.
        // The cover retains its original 12px separation from the metadata.
        body.set_spacing(6);
        let label = if track.available {
            tr_format!("Воспроизвести: {}", "Play: {}", track.title)
        } else {
            row.set_tooltip_text(Some(tr!(
                "Трек недоступен по данным сервиса",
                "The service marked this track unavailable"
            )));
            tr_format!(
                "{} · Трек недоступен",
                "{} · Track unavailable",
                track.title
            )
        };
        row.update_property(&[gtk::accessible::Property::Label(&label)]);
        let cover = cover_widget(self.artwork.as_ref(), track.cover.as_ref(), 48);
        cover.set_margin_end(6);
        body.prepend(&cover);
        if track.explicit {
            let explicit = gtk::Label::new(Some("E"));
            explicit.add_css_class("caption");
            explicit.add_css_class("dim-label");
            explicit.set_tooltip_text(Some(tr!("Ненормативная лексика", "Explicit Lyrics")));
            explicit.update_property(&[gtk::accessible::Property::Label(tr!(
                "Ненормативная лексика",
                "Explicit Lyrics"
            ))]);
            body.append(&explicit);
        }
        if !track.available {
            row.add_css_class("music-unavailable");
        }
        // Presence remains hidden for Missing, but its column is always
        // reserved so completion/Clear cannot shift the independent actions.
        let cache_column = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        cache_column.set_widget_name("music-track-cache-column");
        cache_column.set_width_request(16);
        cache_column.set_height_request(16);
        cache_column.set_valign(gtk::Align::Center);
        let cache = cache_presence::indicator("music-track-cache");
        cache_column.append(&cache);
        body.append(&cache_column);
        self.register_cache_indicator(&track.id, &cache);
        if stored {
            cache_presence::present(&cache, crate::audio_cache::Presence::Stored);
        }
        let duration = track
            .duration_ms
            .map_or_else(|| "—".into(), format_duration);
        let label = text(&duration, "caption");
        label.add_css_class("dim-label");
        label.add_css_class("music-track-duration");
        label.set_hexpand(false);
        label.set_wrap(false);
        label.set_width_chars(5);
        label.set_max_width_chars(5);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_xalign(1.0);
        label.set_tooltip_text(Some(if track.duration_ms.is_some() {
            &duration
        } else {
            tr!("Длительность неизвестна", "Unknown duration")
        }));
        body.append(&label);
        if !self.offline_session() {
            let menu = self.track_menu_source(&track, context.clone(), false, removal);
            body.append(&menu);
            bind_context_menu(&row, &menu);
        }
        let binding = CatalogRow {
            row: row.downgrade(),
            context: context.clone(),
            marker,
        };
        self.row_action(&row, RowAction::LoadedTrack(context));
        row.set_activatable(track.available);
        list.append(&row);
        // A new row needs its own current marker immediately. Re-evaluating
        // every old row for each insertion made a page append quadratic.
        binding.sync(self.catalog_selection().context.as_ref());
        self.catalog_rows.borrow_mut().bindings.push(binding);
        row
    }

    pub(super) fn row_action(self: &Rc<Self>, row: &gtk::ListBoxRow, action: RowAction) {
        row.set_activatable(true);
        let group = gio::SimpleActionGroup::new();
        let activate = gio::SimpleAction::new("activate", None);
        let weak = Rc::downgrade(self);
        let generation = self.model.borrow().generation;
        let queue_snapshot = if matches!(action, RowAction::Queue(_)) {
            self.model.borrow().queue.context().cloned()
        } else {
            None
        };
        activate.connect_activate(move |_, _| {
            let Some(this) = weak.upgrade() else { return };
            if this.model.borrow().closed
                || !this.model.borrow().account_valid
                || this.model.borrow().generation != generation
            {
                return;
            }
            match &action {
                RowAction::LoadedTrack(context) => {
                    if let Some(context) = context() {
                        this.play_music_context(context);
                    }
                }
                RowAction::SearchPlaylist(playlist) => {
                    this.open_search_playlist(playlist.clone(), 0)
                }
                RowAction::Album(id) => this.open_album(id.clone()),
                RowAction::Artist(artist) => this.open_artist(artist.clone(), 0),
                RowAction::Queue(index) => {
                    let current = this.model.borrow().queue.context() == queue_snapshot.as_ref();
                    if current {
                        this.play_music_queue(*index);
                    }
                }
            }
        });
        group.add_action(&activate);
        // Do not set the row's GtkActionable action-name: the list's actual
        // user-activation signal is the single dispatch path, for mouse and
        // keyboard alike. Nested buttons retain their independent actions.
        row.insert_action_group("catalog-row", Some(&group));
    }

    pub(super) fn detail_loading(self: &Rc<Self>, title: &str, _subtitle: &str) {
        // Opening a collection on the original page is a new navigation intent.
        // A pending search debounce must not subsequently navigate away from it.
        if !self.refreshing_detail.get() {
            self.entering_collection_detail();
            self.requests.borrow_mut().invalidate(Operation::Detail);
        }
        self.detail_cache.set(None);
        self.widgets.cache_notice.set_revealed(false);
        self.widgets.cache_hint.set_visible(false);
        self.requests.borrow_mut().invalidate(Operation::LikeRead);
        if let Some(origin) = self.widgets.stack.visible_child_name()
            && origin != "detail"
        {
            self.model.borrow_mut().detail_origin = origin.to_string();
            self.navigation_history
                .detail_origin_scroll
                .set(self.music_scroll());
            if origin == "discovery" {
                let focus = self
                    .window
                    .upgrade()
                    .and_then(|window| gtk::prelude::GtkWindowExt::focus(&window))
                    .filter(|widget| widget.is_ancestor(&self.widgets.discovery.widget));
                self.navigation_history
                    .discovery_detail_focus
                    .set(focus.as_ref());
            }
        }
        if !self.refreshing_detail.get() {
            self.cancel_delivery();
            self.requests.borrow_mut().invalidate(Operation::Delivery);
        }
        self.detail_header(title, "");
        self.widgets
            .status
            .set_title(tr!("Загрузка выбранных данных…", "Loading selected data…"));
        self.widgets.status.set_subtitle("");
        let loading = adw::StatusPage::builder()
            .title(tr!("Загрузка…", "Loading…"))
            .build();
        let spinner = gtk::Spinner::new();
        spinner.set_spinning(true);
        spinner.set_halign(gtk::Align::Center);
        loading.set_child(Some(&spinner));
        self.widgets.detail.append(&loading);
    }

    pub(super) fn detail_header(self: &Rc<Self>, title: &str, subtitle: &str) {
        self.widgets.discovery.clear_detail();
        let restore_back_focus =
            self.widgets.detail.first_child().is_some_and(|child| {
                child.widget_name() == "music-detail-back" && child.has_focus()
            });
        clear_box(&self.widgets.detail);
        let origin = self.model.borrow().detail_origin.clone();
        let label = match origin.as_str() {
            "search" => tr!("Назад к поиску", "Back to Search"),
            "queue" => tr!("Назад к очереди", "Back to Queue"),
            "home" => tr!("На главную", "Go to Home"),
            "collection" => tr!("Назад в мою коллекцию", "Back to My Collection"),
            "playlists" | "offline-playlists" => tr!("Назад к плейлистам", "Back to Playlists"),
            "discovery" => tr!("Назад к разделу «Что послушать»", "Back to Discover"),
            _ => tr!("Назад в библиотеку", "Back to Library"),
        };
        let back = icon_button("karin-chevron-left-symbolic", label);
        back.set_widget_name("music-detail-back");
        back.add_css_class("flat");
        back.set_halign(gtk::Align::Start);
        let weak = Rc::downgrade(self);
        back.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.back_from_detail();
            }
        });
        self.widgets.detail.append(&back);
        let hero = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        hero.set_widget_name("music-detail-hero");
        hero.add_css_class("music-collection-hero");
        let labels = gtk::Box::new(gtk::Orientation::Vertical, 6);
        labels.set_widget_name("music-detail-heading");
        labels.set_hexpand(true);
        labels.set_valign(gtk::Align::Center);
        let title = text(title, "title-1");
        title.add_css_class("music-collection-title");
        labels.append(&title);
        let facts = text(subtitle, "dim-label");
        facts.set_widget_name("music-detail-facts");
        facts.add_css_class("music-collection-facts");
        facts.set_visible(!subtitle.is_empty());
        labels.append(&facts);
        hero.append(&labels);
        self.widgets.detail.append(&hero);
        self.widgets.stack.set_visible_child_name("detail");
        if restore_back_focus {
            back.grab_focus();
        }
    }

    pub(super) fn back_from_detail(self: &Rc<Self>) {
        if self.widgets.stack.visible_child_name().as_deref() != Some("detail") {
            return;
        }
        self.cancel_delivery();
        self.interrupt_feed_reads(Operation::Detail);
        self.requests.borrow_mut().invalidate(Operation::Detail);
        self.model.borrow_mut().view_generation += 1;
        if self.reopen_previous_detail() {
            return;
        }
        let origin = self.model.borrow().detail_origin.clone();
        let scroll = self.navigation_history.detail_origin_scroll.get();
        self.widgets.stack.set_visible_child_name(&origin);
        match origin.as_str() {
            "search" => {
                self.widgets.search.grab_focus();
            }
            "collection" => {
                if !self.restore_saved_collection_focus() {
                    self.collection_overview.open_playlists.grab_focus();
                }
            }
            "playlists" => {
                self.widgets.nav_playlists.grab_focus();
            }
            "offline-playlists" => {
                if !self.restore_saved_collection_focus() {
                    self.widgets.nav_playlists.grab_focus();
                }
            }
            "discovery" => {
                let restored = self
                    .navigation_history
                    .discovery_detail_focus
                    .upgrade()
                    .is_some_and(|widget| {
                        widget.is_ancestor(&self.widgets.discovery.widget) && widget.grab_focus()
                    });
                if !restored {
                    self.widgets.nav_discovery.grab_focus();
                }
            }
            "queue" => {
                if let Some(row) = self.widgets.queue_rows.first_child() {
                    row.grab_focus();
                }
            }
            "home" => {
                self.widgets.nav_wave.grab_focus();
            }
            _ => {
                self.widgets.nav_liked.grab_focus();
            }
        }
        self.restore_music_scroll(scroll);
    }

    pub(super) fn detail_cover(&self, cover: Option<&CoverArt>) {
        let Some(hero) = self
            .widgets
            .detail
            .first_child()
            .and_then(|back| back.next_sibling())
            .and_downcast::<gtk::Box>()
        else {
            return;
        };
        if let Some(previous) = hero.first_child()
            && previous.widget_name() == "music-detail-cover"
        {
            hero.remove(&previous);
        }
        let art = cover_widget(self.artwork.as_ref(), cover, 112);
        art.set_widget_name("music-detail-cover");
        hero.prepend(&art);
    }

    fn track_menu_source(
        self: &Rc<Self>,
        track: &Track,
        context: Rc<dyn Fn() -> Option<PlaybackContext>>,
        allow_standalone: bool,
        removal: Option<playlist_management::RowRemoval>,
    ) -> gtk::MenuButton {
        let generation = self.model.borrow().generation;
        let button = gtk::MenuButton::builder()
            .icon_name("karin-dots-vertical-symbolic")
            .build();
        button.add_css_class("flat");
        button.set_valign(gtk::Align::Center);
        button.set_tooltip_text(Some(tr!("Действия с треком", "Track Actions")));
        button.update_property(&[gtk::accessible::Property::Label(tr!(
            "Действия с треком",
            "Track Actions"
        ))]);
        let popover = gtk::Popover::new();
        let actions = gtk::Box::new(gtk::Orientation::Vertical, 4);
        super::super::margins(&actions, 6);
        let detail = gtk::Button::with_label(tr!("Открыть сведения о треке", "Open Track Info"));
        detail.add_css_class("flat");
        let weak = Rc::downgrade(self);
        let close = popover.downgrade();
        let inspected = track.clone();
        let detail_context = context.clone();
        detail.connect_clicked(move |_| {
            if let Some(popover) = close.upgrade() {
                popover.popdown();
            }
            if let Some(this) = weak.upgrade().filter(|this| {
                let model = this.model.borrow();
                model.generation == generation && model.account_valid && !model.closed
            }) {
                let selected_context = detail_context();
                if allow_standalone || selected_context.is_some() {
                    this.open_loaded_track_info(inspected.clone(), selected_context);
                }
            }
        });
        actions.append(&detail);
        actions.append(&sharing::copy_menu_item(
            sharing::track_link(track),
            &popover,
        ));
        let play = gtk::Button::with_label(tr!("Воспроизвести", "Play"));
        play.add_css_class("flat");
        play.set_sensitive(track.available);
        let weak = Rc::downgrade(self);
        let close = popover.downgrade();
        let selected = track.clone();
        let play_context = context.clone();
        play.connect_clicked(move |_| {
            if let Some(popover) = close.upgrade() {
                popover.popdown();
            }
            if let Some(this) = weak.upgrade().filter(|this| {
                let model = this.model.borrow();
                model.generation == generation && model.account_valid && !model.closed
            }) {
                if let Some(context) = play_context() {
                    this.play_music_context(context);
                } else if allow_standalone {
                    this.play_music_track(selected.clone());
                }
            }
        });
        actions.append(&play);
        actions.append(&self.track_wave_menu_row(track, &popover));
        let next = gtk::Button::with_label(tr!("Воспроизвести следующим", "Play Next"));
        next.add_css_class("flat");
        next.set_sensitive(track.available);
        let weak = Rc::downgrade(self);
        let close = popover.downgrade();
        let queued = track.clone();
        let next_context = context.clone();
        next.connect_clicked(move |_| {
            if let Some(popover) = close.upgrade() {
                popover.popdown();
            }
            if let Some(this) = weak.upgrade().filter(|this| {
                let model = this.model.borrow();
                model.generation == generation && model.account_valid && !model.closed
            }) && (allow_standalone || next_context().is_some())
            {
                this.enqueue_next(queued.clone());
            }
        });
        actions.append(&next);
        let add = gtk::Button::with_label(tr!("Добавить в очередь", "Add to Queue"));
        add.add_css_class("flat");
        let weak = Rc::downgrade(self);
        let close = popover.downgrade();
        let queued = track.clone();
        let add_context = context.clone();
        add.connect_clicked(move |_| {
            if let Some(popover) = close.upgrade() {
                popover.popdown();
            }
            if let Some(this) = weak.upgrade().filter(|this| {
                let model = this.model.borrow();
                model.generation == generation && model.account_valid && !model.closed
            }) && (allow_standalone || add_context().is_some())
            {
                this.enqueue(queued.clone());
            }
        });
        actions.append(&add);
        for button in [&next, &add] {
            self.widgets
                .queue
                .bind_property("visible", button, "visible")
                .sync_create()
                .build();
        }
        let playlist = gtk::Button::with_label(tr!("Добавить в плейлист", "Add to Playlist"));
        playlist.set_widget_name("music-track-add-playlist");
        playlist.add_css_class("flat");
        let weak = Rc::downgrade(self);
        let close = popover.downgrade();
        let selected = track.clone();
        let playlist_context = context.clone();
        playlist.connect_clicked(move |_| {
            if let Some(popover) = close.upgrade() {
                popover.popdown();
            }
            if let Some(this) = weak.upgrade().filter(|this| {
                let model = this.model.borrow();
                model.generation == generation && model.account_valid && !model.closed
            }) && (allow_standalone || playlist_context().is_some())
            {
                this.present_add_to_playlist(selected.clone());
            }
        });
        actions.append(&playlist);
        if let Some(removal) = removal {
            actions.append(&self.playlist_removal_button(&popover, removal));
        }
        if let Some(id) = &track.album_id {
            let album = gtk::Button::with_label(tr!("Открыть альбом", "Open Album"));
            album.add_css_class("flat");
            let weak = Rc::downgrade(self);
            let close = popover.downgrade();
            let id = id.clone();
            let album_context = context.clone();
            album.connect_clicked(move |_| {
                if let Some(popover) = close.upgrade() {
                    popover.popdown();
                }
                if let Some(this) = weak.upgrade().filter(|this| {
                    let model = this.model.borrow();
                    model.generation == generation && model.account_valid && !model.closed
                }) && (allow_standalone || album_context().is_some())
                {
                    this.open_album(id.clone());
                }
            });
            actions.append(&album);
        }
        popover.set_child(Some(&actions));
        button.set_popover(Some(&popover));
        button
    }

    pub(super) fn detail_error(
        self: &Rc<Self>,
        error: MusicError,
        retry: impl Fn(&Rc<Self>) + 'static,
    ) {
        if matches!(
            error,
            MusicError::AccessDenied | MusicError::Unauthenticated
        ) {
            self.show_error(error);
            return;
        }
        // Keep the native Back and collection hero, replacing only the body.
        // Header internals are named instead of coupled to label positions.
        let mut content = self.widgets.detail.first_child();
        for _ in 0..2 {
            content = content.and_then(|child| child.next_sibling());
        }
        while let Some(child) = content {
            content = child.next_sibling();
            self.widgets.detail.remove(&child);
        }
        let (title, message) = music_error_message(error);
        let failure = adw::StatusPage::builder()
            .title(title)
            .description(message)
            .icon_name("karin-alert-triangle-symbolic")
            .build();
        let button = gtk::Button::with_label(tr!("Повторить", "Retry"));
        button.set_halign(gtk::Align::Center);
        button.add_css_class("suggested-action");
        let generation = self.model.borrow().generation;
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade().filter(|this| {
                let model = this.model.borrow();
                model.generation == generation && model.account_valid && !model.closed
            }) {
                retry(&this);
            }
        });
        failure.set_child(Some(&button));
        self.widgets.detail.append(&failure);
    }

    pub(super) fn open_album(self: &Rc<Self>, id: String) {
        if self.offline_session() {
            return;
        }
        self.home_visit_album(&id);
        self.remember_detail();
        self.open_album_policy(id, false, 0);
    }

    pub(super) fn open_album_policy(self: &Rc<Self>, id: String, force: bool, page: usize) {
        self.detail_loading(
            tr!("Альбом", "Album"),
            tr!("Загрузка альбома…", "Loading album…"),
        );
        let refresh_id = id.clone();
        self.detail_refresh
            .replace(Some(Rc::new(move |this, force| {
                this.open_album_policy(refresh_id.clone(), force, page)
            })));
        let retry_id = id.clone();
        self.run_catalog(
            Operation::Detail,
            None,
            force,
            move |service, token, catalog, force| match catalog {
                Some(catalog) => catalog.album(&service, &token, &id, force),
                None => service.album(&token, &id).map(catalog_view::network),
            },
            move |this, result| match result {
                Ok(album) => {
                    this.render_album(Rc::new(album), page);
                    this.widgets
                        .status
                        .set_title(tr!("Альбом получен.", "Album loaded."));
                }
                Err(error) => this.detail_error(error, move |this| {
                    this.open_album_policy(retry_id.clone(), true, page)
                }),
            },
        );
    }

    pub(super) fn render_album(self: &Rc<Self>, album: Rc<Album>, _page: usize) {
        let id = album.id.clone();
        self.detail_refresh
            .replace(Some(Rc::new(move |this, force| {
                this.open_album_policy(id.clone(), force, 0)
            })));
        self.detail_header(&album.title, &album.artists.join(", "));
        self.detail_cover(album.cover.as_ref());
        let rows = list();
        let status = gtk::Box::new(gtk::Orientation::Vertical, 6);
        self.widgets.detail.append(&rows);
        self.widgets.detail.append(&status);
        let feed = self.new_track_feed(
            continuous_loading::FeedSource::Album(Arc::new((*album).clone())),
            ContextKind::Album,
            Some(album.id.clone()),
            &rows,
            &status,
        );
        self.detail_actions_with_link(
            self.feed_play_button(&feed),
            tr!("Действия с альбомом", "Album Actions"),
            crate::music::public_links::album(&album.id),
        );
        self.append_detail_wave(
            WaveSource::from_album(&album),
            tr!("Моя волна по альбому", "My Wave from Album"),
            &album.title,
        );
        self.request_track_feed(&feed, false);
    }

    pub(super) fn open_playlist(self: &Rc<Self>, playlist: Playlist, page: u32) {
        self.home_visit_playlist(&playlist.id);
        self.remember_detail();
        self.open_playlist_policy(playlist, page, false);
    }

    pub(super) fn open_playlist_policy(
        self: &Rc<Self>,
        playlist: Playlist,
        _page: u32,
        force: bool,
    ) {
        self.detail_loading(
            &playlist.title,
            tr!("Загрузка плейлиста…", "Loading playlist…"),
        );
        let refresh = playlist.clone();
        self.detail_refresh
            .replace(Some(Rc::new(move |this, force| {
                this.open_playlist_policy(refresh.clone(), 0, force)
            })));
        self.detail_header(
            &playlist.title,
            &tr_format!(
                "Плейлист · {}",
                "Playlist · {}",
                track_count_text(playlist.track_count)
            ),
        );
        self.detail_cover(playlist.cover.as_ref());
        let rows = list();
        let status = gtk::Box::new(gtk::Orientation::Vertical, 6);
        self.widgets.detail.append(&rows);
        self.widgets.detail.append(&status);
        let id = Some(format!("{}:{}", playlist.id.owner, playlist.id.kind));
        let playlist_for_management = playlist.clone();
        let feed = self.new_track_feed(
            continuous_loading::FeedSource::Playlist(playlist),
            ContextKind::Playlist,
            id,
            &rows,
            &status,
        );
        self.playlist_header_actions(self.feed_play_button(&feed), &playlist_for_management.id);
        self.append_playlist_management_action(&playlist_for_management);
        self.append_detail_wave(
            WaveSource::from_playlist(&playlist_for_management.id),
            tr!("Моя волна по плейлисту", "My Wave from Playlist"),
            &playlist_for_management.title,
        );
        self.request_track_feed(&feed, force);
    }

    pub(super) fn open_artist(self: &Rc<Self>, artist: Artist, page: u32) {
        if self.offline_session() {
            return;
        }
        self.remember_detail();
        self.open_artist_policy(artist, page, false);
    }

    pub(super) fn open_artist_policy(self: &Rc<Self>, artist: Artist, _page: u32, force: bool) {
        self.detail_loading(
            &artist.name,
            tr!("Загрузка исполнителя…", "Loading artist…"),
        );
        let refresh = artist.clone();
        self.detail_refresh
            .replace(Some(Rc::new(move |this, force| {
                this.open_artist_policy(refresh.clone(), 0, force)
            })));
        self.detail_header(&artist.name, tr!("Исполнитель", "Artist"));
        self.detail_cover(artist.cover.as_ref());
        let link = crate::music::public_links::artist(&artist.id);
        self.append_detail_wave(
            WaveSource::from_artist(&artist),
            tr!("Моя волна по исполнителю", "My Wave from Artist"),
            &artist.name,
        );
        let rows = list();
        let status = gtk::Box::new(gtk::Orientation::Vertical, 6);
        self.widgets.detail.append(&rows);
        self.widgets.detail.append(&status);
        let id = Some(artist.id.clone());
        let feed = self.new_track_feed(
            continuous_loading::FeedSource::Artist(artist),
            ContextKind::Artist,
            id,
            &rows,
            &status,
        );
        self.detail_actions_with_link(
            self.feed_play_button(&feed),
            tr!("Действия с исполнителем", "Artist Actions"),
            link,
        );
        self.request_track_feed(&feed, force);
    }
}

pub(super) fn bind_context_menu(anchor: &impl IsA<gtk::Widget>, menu: &gtk::MenuButton) {
    let secondary = gtk::GestureClick::builder().button(3).build();
    let popup = menu.downgrade();
    secondary.connect_released(move |gesture, _, _, _| {
        if let Some(menu) = popup.upgrade() {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            menu.popup();
        }
    });
    anchor.add_controller(secondary);
    let keys = gtk::EventControllerKey::new();
    let popup = menu.downgrade();
    let focused = anchor.as_ref().downgrade();
    keys.connect_key_pressed(move |_, key, _, modifiers| {
        if (key == gtk::gdk::Key::Menu
            || key == gtk::gdk::Key::F10 && modifiers.contains(gtk::gdk::ModifierType::SHIFT_MASK))
            && focused.upgrade().is_some_and(|widget| widget.has_focus())
            && let Some(menu) = popup.upgrade()
        {
            menu.popup();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    anchor.add_controller(keys);
}
