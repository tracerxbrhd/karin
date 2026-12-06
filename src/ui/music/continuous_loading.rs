// SPDX-License-Identifier: GPL-3.0-or-later
//! A bounded, occurrence-preserving loaded view, separate from the live queue.

use super::catalog_layout::{ROW_ARRIVAL_LIMIT, RowArrival};
use super::*;
use crate::i18n::{tr, tr_format};
use crate::music::interactions::InteractionError;
use crate::music::library_index::{
    CollectionSnapshot, CollectionSource, IndexedBatch, bare_track_id, track_matches_selector,
};
use crate::music::playlist_management::{PlaylistTrackRemoval, PlaylistViewReceipt};
use std::time::Duration;
mod index;

pub(super) const VIEW_LIMIT: usize = 2_000;
const CONTEXT_LIMIT: usize = crate::queue::MAX_QUEUE;
const PAGE_LIMIT: u32 = 100;
const RESULT_WINDOW: usize = 200;
const LIKED_RESULT_WINDOW: usize = 64;
const COLLECTION_SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(super) struct PageOrigins(
    std::collections::BTreeMap<u32, (crate::catalog_cache::Provenance, bool)>,
);
impl PageOrigins {
    pub(super) fn record(
        &mut self,
        page: u32,
        origin: crate::catalog_cache::Provenance,
        error: bool,
    ) {
        if page < PAGE_LIMIT {
            self.0.insert(page, (origin, error));
        }
    }
    pub(super) fn aggregate(&self) -> Option<(crate::catalog_cache::Provenance, bool)> {
        aggregate_origins(self.0.values().copied())
    }
}
pub(super) fn aggregate_origins(
    origins: impl IntoIterator<Item = (crate::catalog_cache::Provenance, bool)>,
) -> Option<(crate::catalog_cache::Provenance, bool)> {
    use crate::catalog_cache::Provenance;
    origins
        .into_iter()
        .reduce(|(left, error), (right, next_error)| {
            let origin = if left == Provenance::StaleCache || right == Provenance::StaleCache {
                Provenance::StaleCache
            } else if left == Provenance::Network || right == Provenance::Network {
                Provenance::Network
            } else {
                Provenance::FreshCache
            };
            (origin, error || next_error)
        })
}

pub(super) struct LoadedTracks {
    pub items: Vec<Track>,
    pub next_page: u32,
    pub has_more: bool,
    pub loading: bool,
    pub error: Option<MusicError>,
    #[cfg(test)]
    pub epoch: u64,
    pub incomplete: bool,
    kind: ContextKind,
    source_key: String,
    origin: crate::queue::PlaybackOrigin,
    display_name: Option<Arc<str>>,
    pub filter: collection_filter::CollectionFilter,
    positions: Vec<usize>,
    removals: Vec<Option<PlaylistTrackRemoval>>,
    indexed: bool,
    confirmed_unlikes: std::collections::BTreeSet<String>,
    applied: std::collections::BTreeSet<u32>,
    contexts: RefCell<std::collections::BTreeMap<usize, PlaybackContext>>,
}

impl LoadedTracks {
    pub(super) fn new(kind: ContextKind, source: Option<String>, epoch: u64) -> Self {
        let digest = ring::digest::digest(
            &ring::digest::SHA256,
            source.as_deref().unwrap_or("").as_bytes(),
        );
        let opaque = digest
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        Self {
            items: Vec::new(),
            next_page: 0,
            has_more: true,
            loading: false,
            error: None,
            #[cfg(test)]
            epoch,
            incomplete: false,
            kind,
            source_key: format!("continuous:{epoch}:{opaque}"),
            origin: crate::queue::PlaybackOrigin::from_source(kind, source.as_deref()),
            display_name: None,
            filter: collection_filter::CollectionFilter::default(),
            positions: Vec::new(),
            removals: Vec::new(),
            indexed: false,
            confirmed_unlikes: Default::default(),
            applied: Default::default(),
            contexts: RefCell::new(Default::default()),
        }
    }

    /// Page identity, never track ID, prevents repeated delivery. Two equal
    /// IDs at different provider positions remain two playback occurrences.
    #[cfg(test)]
    pub(super) fn append(&mut self, page: u32, result: Page<Track>) -> std::ops::Range<usize> {
        self.append_with_receipt(page, result, None)
    }

    fn append_with_receipt(
        &mut self,
        page: u32,
        result: Page<Track>,
        receipt: Option<&PlaylistViewReceipt>,
    ) -> std::ops::Range<usize> {
        let start = self.items.len();
        if page != self.next_page || !self.applied.insert(page) {
            return start..start;
        }
        self.contexts.borrow_mut().clear();
        self.loading = false;
        self.error = None;
        let room = VIEW_LIMIT.saturating_sub(start);
        let truncated = result.items.len() > room;
        self.items.extend(result.items.into_iter().take(room));
        self.positions.extend(start..self.items.len());
        for index in 0..self.items.len() - start {
            self.removals
                .push(receipt.and_then(|proof| proof.page_removal(page, index)));
        }
        self.filter.append(&self.items[start..]);
        self.sync_liked_projection();
        self.next_page = page.saturating_add(1);
        self.has_more = result.has_more || truncated;
        start..self.items.len()
    }

    pub(super) fn can_request(&self) -> bool {
        !self.indexed && !self.loading && self.error.is_none() && self.has_more && !self.at_limit()
    }

    pub(super) fn at_limit(&self) -> bool {
        self.items.len() >= VIEW_LIMIT || self.next_page >= PAGE_LIMIT
    }

    pub(super) fn set_filter(&mut self, query: &str) -> bool {
        if !self.filter.set_query(query) {
            return false;
        }
        self.contexts.borrow_mut().clear();
        true
    }
    fn append_indexed(
        &mut self,
        batch: &IndexedBatch,
        snapshot: Option<&CollectionSnapshot>,
        position_offset: usize,
    ) {
        let new_tracks = batch
            .tracks
            .iter()
            .map(|(_, track)| track.clone())
            .collect::<Vec<_>>();
        let dates = batch
            .tracks
            .iter()
            .map(|(position, _)| snapshot.and_then(|snapshot| snapshot.added_at(*position)))
            .collect::<Vec<_>>();
        self.filter.append_dated(&new_tracks, &dates);
        self.positions.extend(
            batch
                .tracks
                .iter()
                .map(|(position, _)| position + position_offset),
        );
        self.removals
            .extend(batch.tracks.iter().map(|(position, _)| {
                snapshot.and_then(|snapshot| snapshot.playlist_removal(*position))
            }));
        self.items.extend(new_tracks);
        self.sync_liked_projection();
        self.incomplete |= batch.omitted > 0;
        self.contexts.borrow_mut().clear();
    }
    fn remaining_items(&self) -> usize {
        self.items.len() - self.filter.exclusion_count()
    }

    fn remaining_tracks(&self) -> impl Iterator<Item = &Track> {
        self.items
            .iter()
            .filter(|track| !self.confirmed_unlikes.contains(bare_track_id(&track.id)))
    }

    fn set_liked_membership(&mut self, id: &str, liked: bool) -> bool {
        let id = bare_track_id(id);
        if liked {
            self.confirmed_unlikes.remove(id);
        } else {
            self.confirmed_unlikes.insert(id.to_owned());
        }
        self.sync_liked_projection()
    }

    fn sync_liked_projection(&mut self) -> bool {
        if self.confirmed_unlikes.is_empty() && self.filter.exclusion_count() == 0 {
            return false;
        }
        let excluded = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, track)| {
                let id = bare_track_id(&track.id);
                self.confirmed_unlikes.contains(id).then_some(index)
            })
            .collect();
        if self.filter.replace_exclusions(excluded) {
            self.contexts.borrow_mut().clear();
            return true;
        }
        false
    }

    fn rebind_prefix_removals(&mut self, snapshot: &CollectionSnapshot) -> bool {
        let removals = self
            .positions
            .iter()
            .map(|&position| snapshot.playlist_removal(position))
            .collect::<Vec<_>>();
        let remount =
            self.removals.iter().any(Option::is_some) || removals.iter().any(Option::is_some);
        self.removals = removals;
        remount
    }
    fn set_sort(&mut self, sort: collection_filter::CollectionSort) -> bool {
        if !self.filter.set_sort(sort) {
            return false;
        }
        self.contexts.borrow_mut().clear();
        true
    }
    pub(super) fn first_playable(&self) -> Option<usize> {
        self.filter
            .visible()
            .iter()
            .copied()
            .find(|index| self.items[*index].available)
    }
    pub(super) fn matches_current(&self, index: usize, current: &PlaybackContext) -> bool {
        if self.filter.rank(index).is_none() || current.source_kind() != self.kind {
            return false;
        }
        if current.source_id() == Some(self.source_key.as_str()) {
            return current.source_position(current.current_index())
                == self.positions.get(index).copied()
                && self.items[index].id == current.items()[current.current_index()].id;
        }
        self.kind == ContextKind::LikedTracks
            && liked_occurrence_matches(&self.items, Some(&self.positions), index, current)
    }

    fn liked_preview_index(&self, preview: &[Track], index: usize) -> Option<usize> {
        if self.filter.active() || self.filter.sort() != collection_filter::CollectionSort::Provider
        {
            return None;
        }
        // A confirmed removal leaves its original source slot intact. Compare
        // the surviving provider prefix and map back to that stable storage.
        let positions = self.filter.visible().get(..preview.len())?;
        if positions
            .iter()
            .map(|&position| &self.items[position])
            .eq(preview)
        {
            positions.get(index).copied()
        } else {
            None
        }
    }

    pub(super) fn context(&self, index: usize) -> Option<PlaybackContext> {
        let rank = self.filter.rank(index)?;
        let visible = self.filter.visible();
        let (start, end) = if self.kind.uses_collection_projection() {
            (0, visible.len())
        } else {
            let start = rank / CONTEXT_LIMIT * CONTEXT_LIMIT;
            (start, (start + CONTEXT_LIMIT).min(visible.len()))
        };
        let partial = visible.len() < self.remaining_items()
            || start > 0
            || end < visible.len()
            || self.has_more
            || self.incomplete;
        if let Some(context) = self.contexts.borrow().get(&start)
            && context.is_partial() == partial
        {
            return context.with_current_index(rank - start);
        }
        let indices = &visible[start..end];
        let tracks = indices
            .iter()
            .map(|position| self.items[*position].clone())
            .collect();
        let positions = indices.iter().map(|index| self.positions[*index]).collect();
        let context = PlaybackContext::with_source_positions(
            self.kind,
            Some(self.source_key.clone()),
            tracks,
            0,
            partial,
            positions,
        )
        .ok()?
        .with_origin(self.origin.clone())
        .with_display_name(self.display_name.clone());
        let mut contexts = self.contexts.borrow_mut();
        if !contexts.contains_key(&start)
            && contexts.len() >= 4
            && let Some(oldest) = contexts.keys().next().copied()
        {
            contexts.remove(&oldest);
        }
        contexts.insert(start, context.clone());
        context.with_current_index(rank - start)
    }
}

pub(super) fn liked_preview_matches_current(
    preview: &[Track],
    index: usize,
    current: &PlaybackContext,
) -> bool {
    current.source_kind() == ContextKind::LikedTracks
        && liked_occurrence_matches(preview, None, index, current)
}

fn liked_occurrence_matches(
    tracks: &[Track],
    positions: Option<&[usize]>,
    index: usize,
    current: &PlaybackContext,
) -> bool {
    let Some(current_position) = current.source_position(current.current_index()) else {
        return false;
    };
    let playing = &current.items()[current.current_index()];
    if !tracks
        .get(index)
        .is_some_and(|track| same_liked_track(track, playing))
    {
        return false;
    }

    // Different feeds may expand the same track as a bare or album-qualified
    // ID and may come from different revisions. An unambiguous match survives
    // dropped records and changes in provider order.
    let unique_here = tracks
        .iter()
        .filter(|track| same_liked_track(track, playing))
        .nth(1)
        .is_none();
    let unique_in_queue = current
        .items()
        .iter()
        .enumerate()
        .filter(|(index, track)| {
            current.source_position(*index).is_some() && same_liked_track(track, playing)
        })
        .nth(1)
        .is_none();
    if unique_here && unique_in_queue {
        return true;
    }

    // With duplicate IDs, keep exact source-position matching and require the
    // overlapping projection to agree before assigning the occurrence.
    let row_position = positions.map_or(index, |positions| positions[index]);
    row_position == current_position
        && current.items().iter().enumerate().all(|(index, track)| {
            current
                .source_position(index)
                .and_then(|position| {
                    positions.map_or(Some(position), |positions| {
                        positions.binary_search(&position).ok()
                    })
                })
                .and_then(|index| tracks.get(index))
                .is_none_or(|other| same_liked_track(track, other))
        })
}

fn same_liked_track(first: &Track, second: &Track) -> bool {
    track_matches_selector(first, &second.id) || track_matches_selector(second, &first.id)
}

#[derive(Clone)]
pub(super) enum FeedSource {
    Liked,
    Disliked,
    Search(String),
    Playlist(Playlist),
    SearchPlaylist(crate::music::SearchPlaylist),
    Artist(Artist),
    Album(Arc<Album>),
}

impl FeedSource {
    fn display_name(&self) -> Option<Arc<str>> {
        let label = match self {
            Self::Playlist(playlist) => &playlist.title,
            Self::SearchPlaylist(playlist) => &playlist.title,
            Self::Artist(artist) => &artist.name,
            Self::Album(album) => &album.title,
            Self::Disliked => return Some(Arc::from(tr!("Мои дизлайки", "My Dislikes"))),
            Self::Liked | Self::Search(_) => return None,
        };
        let label = label.trim();
        (!label.is_empty()).then(|| Arc::from(label))
    }
}

pub(super) struct TrackFeed {
    pub data: Rc<RefCell<LoadedTracks>>,
    pub source: FeedSource,
    pub rows: gtk::ListBox,
    pub status: gtk::Box,
    pub generation: u64,
    pub origins: RefCell<PageOrigins>,
    prefill_remaining: Cell<u8>,
    restart_required: Cell<bool>,
    play_button: RefCell<glib::WeakRef<gtk::Button>>,
    pub filter_ui: Option<collection_filter::FilterBar>,
    pub hero: RefCell<Option<collection_hero::LikedCollectionHero>>,
    reaction_count: glib::WeakRef<gtk::ToggleButton>,
    auto_index: Cell<bool>,
    adjustment_guard: Cell<bool>,
    window_turning: Cell<bool>,
    windowed: Cell<bool>,
    window_start: Cell<usize>,
    rendered_positions: RefCell<Vec<usize>>,
    arrival: RowArrival,
    unconfirmed_likes: RefCell<std::collections::BTreeSet<String>>,
    liked_edit_pending: Cell<bool>,
    index: RefCell<CollectionIndex>,
    index_debounce: RefCell<Option<glib::SourceId>>,
    saved_scroll: Cell<f64>,
    scroll_current: Cell<bool>,
    scroll_restore: Cell<Option<u64>>,
}

#[derive(Default)]
struct CollectionIndex {
    snapshot: Option<CollectionSnapshot>,
    cursor: usize,
    position_offset: usize,
    running: bool,
    busy: bool,
    complete: bool,
    paused: bool,
    one_page: bool,
    changed: bool,
    serial: u64,
    error: Option<MusicError>,
}

impl TrackFeed {
    fn save_scroll(&self, position: f64) {
        if self.scroll_current.replace(false) {
            self.saved_scroll.set(position);
        }
    }

    fn result_window(&self) -> usize {
        if self.auto_index.get() {
            LIKED_RESULT_WINDOW
        } else {
            RESULT_WINDOW
        }
    }

    #[cfg(test)]
    pub(super) fn suppress_prefill_for_test(&self) {
        self.prefill_remaining.set(0);
    }

    fn cancel_index_debounce(&self) {
        if let Some(source) = self.index_debounce.borrow_mut().take() {
            source.remove();
        }
    }
}

impl Drop for TrackFeed {
    fn drop(&mut self) {
        self.cancel_index_debounce();
    }
}

pub(super) type Feed = Rc<TrackFeed>;

impl MusicPane {
    pub(in crate::ui) fn attach_content_scroll(&self, scroll: &gtk::ScrolledWindow) {
        self.controller.content_scroll.replace(scroll.downgrade());
        let weak = Rc::downgrade(&self.controller);
        let previous = Cell::new(scroll.vadjustment().value());
        let scroll_input =
            gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll_input.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak_intent = Rc::downgrade(&self.controller);
        let weak_scroll = scroll.downgrade();
        scroll_input.connect_scroll(move |_, _, dy| {
            if dy != 0.0
                && let (Some(this), Some(scroll)) = (weak_intent.upgrade(), weak_scroll.upgrade())
            {
                let adjustment = scroll.vadjustment();
                if this.turn_collection_window(&adjustment, dy > 0.0, false) {
                    return glib::Propagation::Stop;
                }
                if dy > 0.0
                    && adjustment.value() + adjustment.page_size() + 320.0 >= adjustment.upper()
                {
                    this.extend_downloads();
                    this.load_visible_feed(true);
                }
            }
            glib::Propagation::Proceed
        });
        scroll.add_controller(scroll_input);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak_keys = Rc::downgrade(&self.controller);
        let weak_scroll = scroll.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            let forward = matches!(key, gtk::gdk::Key::Page_Down | gtk::gdk::Key::End);
            if (forward || matches!(key, gtk::gdk::Key::Page_Up | gtk::gdk::Key::Home))
                && let (Some(this), Some(scroll)) = (weak_keys.upgrade(), weak_scroll.upgrade())
            {
                let to_boundary = matches!(key, gtk::gdk::Key::Home | gtk::gdk::Key::End);
                if to_boundary
                    && scroll
                        .root()
                        .and_then(|root| root.focus())
                        .is_some_and(|widget| widget.is::<gtk::Editable>())
                {
                    return glib::Propagation::Proceed;
                }
                let adjustment = scroll.vadjustment();
                if this.turn_collection_window(&adjustment, forward, to_boundary) {
                    return glib::Propagation::Stop;
                }
                if forward
                    && adjustment.value() + adjustment.page_size() + 320.0 >= adjustment.upper()
                {
                    this.extend_downloads();
                    this.load_visible_feed(true);
                }
            }
            glib::Propagation::Proceed
        });
        scroll.add_controller(keys);
        scroll
            .vadjustment()
            .connect_value_changed(move |adjustment| {
                let value = adjustment.value();
                let old = previous.replace(value);
                // A dragged scrollbar reaches the same boundaries as wheel/key
                // input. Only forward scrolling can fetch another remote page.
                let delta = value - old;
                let upper = adjustment.upper();
                let page_size = adjustment.page_size();
                let reaches_end = delta > 0.5 && value + page_size + 320.0 >= upper;
                let reaches_start = delta < -0.5 && value <= adjustment.lower() + 1.0;
                if (reaches_end || reaches_start)
                    && let Some(this) = weak.upgrade()
                    && let Some(page) = this.widgets.stack.visible_child()
                    && this.feed_scroll_settled(&page)
                    && let Ok(model) = this.model.try_borrow()
                {
                    let generation = model.view_generation;
                    let adjustment = adjustment.clone();
                    let weak = weak.clone();
                    glib::idle_add_local_once(move || {
                        let Some(this) = weak.upgrade() else { return };
                        let same_route = this.model.borrow().view_generation == generation
                            && this.widgets.stack.visible_child().as_ref() == Some(&page)
                            && this.feed_scroll_settled(&page)
                            && (adjustment.value() - value).abs() <= 0.5
                            && (adjustment.upper() - upper).abs() <= 0.5
                            && (adjustment.page_size() - page_size).abs() <= 0.5;
                        if same_route
                            && !this.turn_collection_window(&adjustment, delta > 0.0, false)
                            && delta > 0.0
                        {
                            this.extend_downloads();
                            this.load_visible_feed(false);
                        }
                    });
                }
            });
    }
}

impl Controller {
    fn feed_scroll_settled(&self, page: &gtk::Widget) -> bool {
        self.track_feeds.try_borrow().is_ok_and(|feeds| {
            feeds.iter().all(|feed| {
                !feed.rows.is_mapped()
                    || !feed.rows.is_ancestor(page)
                    || (feed.scroll_current.get()
                        && !feed.adjustment_guard.get()
                        && !feed.window_turning.get())
            })
        })
    }

    pub(super) fn restore_section_adjustment(&self, adjustment: &gtk::Adjustment, value: f64) {
        let feed = self.widgets.stack.visible_child().and_then(|page| {
            self.track_feeds
                .borrow()
                .iter()
                .find(|feed| feed.rows.is_mapped() && feed.rows.is_ancestor(&page))
                .cloned()
        });
        // The shared scrollbar emits value-changed synchronously even for
        // snapshots restored by navigation. Keep that event out of pagination.
        let current = feed.as_ref().map(|feed| feed.scroll_current.replace(false));
        adjustment.set_value(value);
        if let Some((feed, current)) = feed.zip(current) {
            if !current {
                feed.saved_scroll.set(value);
            }
            feed.scroll_current.set(current);
        }
    }

    pub(super) fn schedule_visible_feed_scroll_restore(self: &Rc<Self>) {
        let Some(page) = self.widgets.stack.visible_child() else {
            return;
        };
        let Some(feed) = self
            .track_feeds
            .borrow()
            .iter()
            .find(|feed| feed.rows.is_mapped() && feed.rows.is_ancestor(&page))
            .cloned()
        else {
            return;
        };
        if feed.scroll_current.get() || !self.feed_is_current(&feed) {
            return;
        }
        let Some(scroll) = self.content_scroll.borrow().upgrade() else {
            return;
        };
        let generation = self.model.borrow().view_generation;
        if feed.scroll_restore.replace(Some(generation)) == Some(generation) {
            return;
        }
        let weak = Rc::downgrade(self);
        let weak_feed = Rc::downgrade(&feed);
        scroll.add_tick_callback(move |scroll, _| {
            let (Some(this), Some(feed)) = (weak.upgrade(), weak_feed.upgrade()) else {
                return glib::ControlFlow::Break;
            };
            if feed.scroll_restore.get() != Some(generation) {
                return glib::ControlFlow::Break;
            }
            if this.model.borrow().view_generation != generation
                || this.widgets.stack.visible_child().as_ref() != Some(&page)
                || !this.feed_is_current(&feed)
                || !feed.rows.is_mapped()
            {
                feed.scroll_restore.set(None);
                return glib::ControlFlow::Break;
            }
            let adjustment = scroll.vadjustment();
            if this.widgets.stack.is_transition_running()
                || adjustment.page_size() <= 0.0
                || adjustment.upper() + 1.0 < f64::from(feed.rows.height())
            {
                return glib::ControlFlow::Continue;
            }
            let bottom = (adjustment.upper() - adjustment.page_size()).max(adjustment.lower());
            adjustment.set_value(feed.saved_scroll.get().min(bottom));
            feed.scroll_current.set(true);
            feed.scroll_restore.set(None);
            glib::ControlFlow::Break
        });
    }

    pub(super) fn save_section_feed_scroll(&self) {
        if let Some(page) = self.widgets.stack.visible_child() {
            // GTK can remeasure the shared viewport before the outgoing
            // crossfade page unmaps. Capture only the departing live page.
            let position = self.music_scroll();
            for feed in self.track_feeds.borrow().iter() {
                if feed.rows.is_mapped() && feed.rows.is_ancestor(&page) {
                    feed.save_scroll(position);
                }
            }
        }
    }

    pub(super) fn new_track_feed(
        self: &Rc<Self>,
        source: FeedSource,
        kind: ContextKind,
        source_id: Option<String>,
        rows: &gtk::ListBox,
        status: &gtk::Box,
    ) -> Feed {
        self.feed_epoch.set(self.feed_epoch.get().wrapping_add(1));
        let mut data = LoadedTracks::new(kind, source_id, self.feed_epoch.get());
        data.display_name = source.display_name();
        let feed = Rc::new(TrackFeed {
            data: Rc::new(RefCell::new(data)),
            source: source.clone(),
            rows: rows.clone(),
            status: status.clone(),
            generation: self.model.borrow().generation,
            origins: RefCell::new(PageOrigins::default()),
            prefill_remaining: Cell::new(2),
            restart_required: Cell::new(false),
            play_button: RefCell::new(glib::WeakRef::new()),
            filter_ui: (!matches!(source, FeedSource::Search(_)))
                .then(collection_filter::FilterBar::new),
            hero: RefCell::new(None),
            reaction_count: glib::WeakRef::new(),
            auto_index: Cell::new(false),
            adjustment_guard: Cell::new(false),
            window_turning: Cell::new(false),
            windowed: Cell::new(false),
            window_start: Cell::new(0),
            rendered_positions: RefCell::new(Vec::new()),
            arrival: RowArrival::default(),
            unconfirmed_likes: RefCell::new(Default::default()),
            liked_edit_pending: Cell::new(false),
            index: RefCell::new(CollectionIndex::default()),
            index_debounce: RefCell::new(None),
            saved_scroll: Cell::new(0.0),
            scroll_current: Cell::new(rows.is_mapped()),
            scroll_restore: Cell::new(None),
        });
        if matches!(feed.source, FeedSource::Album(_))
            && let Some((origin, error)) = self.detail_cache.get()
        {
            feed.origins.borrow_mut().record(0, origin, error);
        }
        for old in self
            .track_feeds
            .borrow()
            .iter()
            .filter(|old| old.rows == *rows)
        {
            old.arrival.cancel();
            self.retire_collection_index(old);
            Self::remove_filter_bar(old);
        }
        self.track_feeds
            .borrow_mut()
            .retain(|old| old.rows.root().is_some() && old.rows != *rows);
        self.track_feeds.borrow_mut().push(feed.clone());
        let weak = Rc::downgrade(self);
        let weak_feed = Rc::downgrade(&feed);
        rows.connect_unmap(move |_| {
            if let (Some(this), Some(feed)) = (weak.upgrade(), weak_feed.upgrade()) {
                feed.arrival.cancel();
                this.retire_collection_index(&feed);
                feed.window_turning.set(false);
                feed.adjustment_guard.set(false);
                feed.scroll_restore.set(None);
                feed.save_scroll(this.music_scroll());
            }
        });
        let weak = Rc::downgrade(self);
        let weak_feed = Rc::downgrade(&feed);
        rows.connect_map(move |_| {
            let status_owner = weak.clone();
            let status_feed = weak_feed.clone();
            glib::idle_add_local_once(move || {
                if let (Some(this), Some(feed)) = (status_owner.upgrade(), status_feed.upgrade())
                    && feed.rows.is_mapped()
                    && this.feed_is_current(&feed)
                {
                    this.schedule_visible_feed_scroll_restore();
                    this.start_liked_index(&feed);
                    let browsing_index = {
                        let data = feed.data.borrow();
                        data.indexed && !data.filter.active()
                    };
                    if browsing_index {
                        this.render_feed_status(&feed);
                    } else {
                        this.update_filter_bar(&feed);
                    }
                }
            });
        });
        clear_list(rows);
        self.attach_filter_bar(&feed);
        self.render_feed_status(&feed);
        self.refresh_catalog_notice();
        feed
    }

    pub(super) fn enable_liked_auto_index(&self, feed: &Feed) {
        feed.auto_index.set(true);
        feed.windowed.set(true);
    }

    fn set_liked_markers(feed: &Feed, visible: bool) {
        if !matches!(feed.source, FeedSource::Liked) {
            return;
        }
        let mut row = feed.rows.first_child();
        while let Some(widget) = row {
            row = widget.next_sibling();
            let Some(body) = widget
                .downcast_ref::<gtk::ListBoxRow>()
                .and_then(gtk::ListBoxRow::child)
            else {
                continue;
            };
            let mut child = body.first_child();
            while let Some(widget) = child {
                child = widget.next_sibling();
                if widget.widget_name() == "music-loaded-liked-marker" {
                    widget.set_visible(visible);
                }
            }
        }
    }

    fn remove_filter_bar(feed: &Feed) {
        if let Some(bar) = &feed.filter_ui
            && let Some(parent) = bar.widget.parent().and_downcast::<gtk::Box>()
        {
            parent.remove(&bar.widget);
        }
    }
    pub(super) fn reset_collection_filters(&self) {
        // Retain the projection and admitted metadata across ordinary routes.
        // Mapping a retained liked view resumes its background index.
        for feed in self.track_feeds.borrow().iter() {
            if !feed.rows.is_mapped() {
                self.retire_collection_index(feed);
            }
        }
    }

    pub(super) fn clear_track_feeds(&self) {
        let feeds = std::mem::take(&mut *self.track_feeds.borrow_mut());
        for feed in feeds {
            self.retire_collection_index(&feed);
            Self::set_liked_markers(&feed, false);
            Self::remove_filter_bar(&feed);
        }
    }
    fn attach_filter_bar(self: &Rc<Self>, feed: &Feed) {
        let Some(bar) = &feed.filter_ui else {
            return;
        };
        if let Some(parent) = feed.rows.parent().and_downcast::<gtk::Box>() {
            parent.insert_child_after(&bar.widget, feed.rows.prev_sibling().as_ref());
        }
        let weak = Rc::downgrade(self);
        let weak_feed = Rc::downgrade(feed);
        bar.search.connect_changed(move |entry| {
            let bounded = entry.text().chars().take(256).collect::<String>();
            if entry.text().as_str() != bounded {
                entry.set_text(&bounded);
                entry.set_position(-1);
                return;
            }
            if let (Some(this), Some(feed)) = (weak.upgrade(), weak_feed.upgrade())
                && this.feed_is_current(&feed)
            {
                if !feed.data.borrow_mut().set_filter(&bounded) {
                    return;
                }
                if feed.auto_index.get() {
                    this.start_liked_index(&feed);
                } else if feed.data.borrow().filter.active() {
                    this.schedule_collection_index(&feed);
                } else {
                    this.retire_collection_index(&feed);
                }
                feed.adjustment_guard.set(true);
                let revision = feed.data.borrow().filter.revision();
                let weak_feed = Rc::downgrade(&feed);
                let frames = Cell::new(0);
                entry.add_tick_callback(move |_, _| {
                    let Some(feed) = weak_feed.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    if feed.data.borrow().filter.revision() != revision {
                        return glib::ControlFlow::Break;
                    }
                    frames.set(frames.get() + 1);
                    if frames.get() >= 2 {
                        feed.adjustment_guard.set(false);
                        glib::ControlFlow::Break
                    } else {
                        glib::ControlFlow::Continue
                    }
                });
                feed.window_start.set(0);
                if feed.windowed.get() {
                    this.render_collection_window(&feed);
                } else {
                    let data = feed.data.borrow();
                    let mut child = feed.rows.first_child();
                    for index in 0..data.items.len() {
                        let Some(row) = child else {
                            break;
                        };
                        child = row.next_sibling();
                        row.set_visible(data.filter.rank(index).is_some());
                    }
                }
                this.render_feed_status(&feed);
                this.sync_catalog_rows();
            }
        });
        let weak = Rc::downgrade(self);
        let weak_feed = Rc::downgrade(feed);
        bar.search.connect_activate(move |_| {
            if let (Some(this), Some(feed)) = (weak.upgrade(), weak_feed.upgrade()) {
                this.activate_collection_search(&feed);
            }
        });
        let weak = Rc::downgrade(self);
        let weak_feed = Rc::downgrade(feed);
        bar.connect_sort(move |sort| {
            if let (Some(this), Some(feed)) = (weak.upgrade(), weak_feed.upgrade())
                && this.feed_is_current(&feed)
                && (!sort.needs_dates() || index::has_dates(&feed))
                && feed.data.borrow_mut().set_sort(sort)
            {
                feed.windowed.set(true);
                feed.adjustment_guard.set(false);
                feed.window_start.set(0);
                this.render_collection_window(&feed);
                this.render_feed_status(&feed);
                this.sync_catalog_rows();
            }
        });
        let weak = Rc::downgrade(self);
        let weak_feed = Rc::downgrade(feed);
        bar.index_action.connect_clicked(move |_| {
            if let (Some(this), Some(feed)) = (weak.upgrade(), weak_feed.upgrade()) {
                if feed.index.borrow().running {
                    this.pause_collection_index(&feed);
                } else {
                    this.activate_collection_search(&feed);
                }
            }
        });
    }
    fn update_filter_bar(&self, feed: &Feed) {
        let Some(bar) = &feed.filter_ui else {
            return;
        };
        let data = feed.data.borrow();
        let current = self.feed_is_current(feed);
        bar.update_sort(
            data.filter.sort(),
            index::has_dates(feed),
            current && !data.items.is_empty(),
        );
        bar.index_action.set_sensitive(current);
        if data.indexed {
            self.update_collection_index_bar(feed, bar, &data);
            return;
        }
        let active = data.filter.active();
        let partial =
            data.has_more || data.incomplete || data.error.is_some() || feed.restart_required.get();
        let count = data.filter.visible().len();
        let message = if !active {
            String::new()
        } else if feed.restart_required.get() {
            tr_format!(
                "Коллекция изменилась · В загруженной части: {count}",
                "The collection changed · In the loaded portion: {count}"
            )
        } else if partial {
            tr_format!(
                "В загруженной части ({}): найдено {count}",
                "In the loaded portion ({}): {count} found",
                track_count_text(data.items.len() as u64)
            )
        } else if count == 0 {
            tr!("Совпадений нет", "No matches").into()
        } else {
            tr_format!("Найдено: {count}", "Matches: {count}")
        };
        let action = if active && feed.restart_required.get() && index::source(feed).is_some() {
            Some(tr!("Обновить", "Refresh"))
        } else if active
            && !data.loading
            && feed.index_debounce.borrow().is_none()
            && (index::source(feed).is_some() && partial
                || index::source(feed).is_none() && data.can_request())
        {
            Some(tr!("Продолжить", "Continue"))
        } else {
            None
        };
        bar.set_status(&message, active && data.loading, action);
    }
    pub(super) fn install_liked_hero(self: &Rc<Self>, feed: &Feed) {
        clear_box(&self.widgets.library_hero);
        if let Some(parent) = self
            .widgets
            .library_refresh
            .parent()
            .and_downcast::<gtk::Box>()
        {
            parent.remove(&self.widgets.library_refresh);
        }
        self.widgets
            .library_hero
            .set_orientation(gtk::Orientation::Vertical);
        self.widgets.library_hero.set_spacing(0);
        self.widgets
            .library_hero
            .remove_css_class("music-library-summary");
        let play = self.feed_play_button(feed);
        let wave = gtk::Button::with_label(tr!("Моя волна", "My Wave"));
        wave.set_widget_name("music-liked-wave");
        wave.set_tooltip_text(Some(tr!(
            "Моя волна по коллекции «Мне нравится»",
            "My Wave from Liked Tracks"
        )));
        let weak = Rc::downgrade(self);
        let source_feed = Rc::downgrade(feed);
        wave.connect_clicked(move |_| {
            if let (Some(this), Some(feed)) = (weak.upgrade(), source_feed.upgrade())
                && this.feed_is_current(&feed)
            {
                this.start_wave_from(crate::music::wave::WaveSource::LikedCollection);
            }
        });
        let (download, download_status) = self.collection_cache_controls(CollectionSource::Liked);
        let hero = collection_hero::LikedCollectionHero::new(
            &play,
            &wave,
            &download,
            &self.widgets.library_refresh,
            &download_status,
        );
        {
            let data = feed.data.borrow();
            hero.update(data.remaining_items(), data.remaining_tracks(), false);
        }
        self.widgets.library_hero.append(hero.widget());
        feed.hero.replace(Some(hero));
    }
    pub(super) fn feed_is_current(&self, feed: &Feed) -> bool {
        let model = self.model.borrow();
        model.account_valid
            && !model.closed
            && model.generation == feed.generation
            && self
                .track_feeds
                .borrow()
                .iter()
                .any(|current| Rc::ptr_eq(current, feed))
    }

    pub(super) fn liked_overview_context(
        &self,
        preview: &[Track],
        index: usize,
    ) -> Option<PlaybackContext> {
        let (feed, index) = self.resolve_liked_overview_row(preview, index)?;
        let data = feed.data.borrow();
        data.context(index)
    }

    pub(super) fn liked_overview_matches_current(
        &self,
        preview: &[Track],
        index: usize,
        current: &PlaybackContext,
    ) -> bool {
        if let Some((feed, position)) = self.resolve_liked_overview_row(preview, index) {
            let data = feed.data.borrow();
            if current.source_id() == Some(data.source_key.as_str()) {
                return data.matches_current(position, current);
            }
        }
        liked_preview_matches_current(preview, index, current)
    }

    fn resolve_liked_overview_row(&self, preview: &[Track], index: usize) -> Option<(Feed, usize)> {
        let generation = self.model.borrow().generation;
        let feeds = self.track_feeds.borrow();
        let feed = feeds.iter().find(|feed| {
            feed.generation == generation
                && !feed.restart_required.get()
                && matches!(feed.source, FeedSource::Liked)
        })?;
        let index = feed.data.borrow().liked_preview_index(preview, index)?;
        Some((feed.clone(), index))
    }

    pub(super) fn visible_feed_cache_state(
        &self,
    ) -> Option<Option<(crate::catalog_cache::Provenance, bool)>> {
        self.track_feeds
            .borrow()
            .iter()
            .find(|feed| feed.rows.is_mapped() && feed.status.is_mapped())
            .map(|feed| feed.origins.borrow().aggregate())
    }

    fn append_feed_row(self: &Rc<Self>, feed: &Feed, index: usize) -> gtk::ListBoxRow {
        let (track, source_key, removal) = {
            let data = feed.data.borrow();
            (
                data.items[index].clone(),
                data.source_key.clone(),
                data.removals[index].clone(),
            )
        };
        let marker_source_key = source_key.clone();
        let data = feed.data.clone();
        let weak = Rc::downgrade(self);
        let generation = feed.generation;
        let resolve: Rc<dyn Fn() -> Option<PlaybackContext>> = Rc::new(move || {
            let this = weak.upgrade()?;
            if this.model.borrow().generation != generation
                || !this
                    .track_feeds
                    .borrow()
                    .iter()
                    .any(|feed| Rc::ptr_eq(&feed.data, &data))
            {
                return None;
            }
            let data = data.borrow();
            (data.source_key == source_key)
                .then(|| data.context(index))
                .flatten()
        });
        let marker_data = feed.data.clone();
        let marker_weak = Rc::downgrade(self);
        let marker: Rc<dyn Fn(&PlaybackContext) -> bool> = Rc::new(move |current| {
            marker_weak.upgrade().is_some_and(|this| {
                this.model.borrow().generation == generation
                    && this
                        .track_feeds
                        .borrow()
                        .iter()
                        .any(|feed| Rc::ptr_eq(&feed.data, &marker_data))
            }) && {
                let data = marker_data.borrow();
                data.source_key == marker_source_key && data.matches_current(index, current)
            }
        });
        let liked_id = matches!(feed.source, FeedSource::Liked).then(|| track.id.clone());
        let row = self.track_row_bound(
            &feed.rows,
            track,
            resolve,
            Some(marker),
            removal.map(|removal| (Rc::downgrade(feed), removal)),
        );
        if let Some(id) = liked_id
            && let Some(body) = row.child().and_downcast::<gtk::Box>()
        {
            let heart = self.loaded_like_button(feed, id);
            let previous = body.last_child().and_then(|child| child.prev_sibling());
            body.insert_child_after(&heart, previous.as_ref());
        }
        row.set_visible(feed.data.borrow().filter.rank(index).is_some());
        row
    }

    fn show_feed_arrivals(&self, feed: &Feed, rows: Vec<gtk::ListBoxRow>) {
        if !rows.is_empty()
            && let Some(scroll) = self.content_scroll.borrow().upgrade()
        {
            feed.arrival.show(&feed.rows, &scroll, rows);
        }
    }

    pub(super) fn append_track_feed(self: &Rc<Self>, feed: &Feed, page: u32, result: Page<Track>) {
        self.append_track_feed_with_receipt(feed, page, result, None);
    }

    fn append_track_feed_with_receipt(
        self: &Rc<Self>,
        feed: &Feed,
        page: u32,
        result: Page<Track>,
        receipt: Option<&PlaylistViewReceipt>,
    ) {
        if !self.feed_is_current(feed) {
            return;
        }
        if page == 0 && feed.data.borrow().next_page == 0 {
            self.record_home_collection(&feed.source);
        }
        if page == 0
            && feed.data.borrow().next_page == 0
            && matches!(feed.source, FeedSource::Liked)
        {
            let mut model = self.model.borrow_mut();
            model.liked = Some(Ok(result.clone()));
            model.library_displaying = Some((0, 0));
            model.library_page = 0;
        }
        let range = feed
            .data
            .borrow_mut()
            .append_with_receipt(page, result, receipt);
        if feed.windowed.get() {
            self.render_collection_rows(feed, range);
        } else {
            let mut arrived = Vec::new();
            for index in range {
                let row = self.append_feed_row(feed, index);
                if arrived.len() < ROW_ARRIVAL_LIMIT && row.is_visible() {
                    arrived.push(row);
                }
            }
            self.show_feed_arrivals(feed, arrived);
        }
        self.render_feed_status(feed);
        self.sync_catalog_rows();
        if feed.auto_index.get() {
            // Expose the first (possibly cached) page before the worker
            // continues with the full membership and bounded metadata batches.
            self.start_liked_index(feed);
            return;
        }
        // A sparse normalized page may not create a scrollbar. Fill at most
        // three provider pages per new source, then only real wheel/key intent
        // admits further reads; no empty-page loop or manual pagination button.
        let weak = Rc::downgrade(self);
        let weak_feed = Rc::downgrade(feed);
        let query_revision = feed.data.borrow().filter.revision();
        glib::timeout_add_local_once(Duration::from_millis(100), move || {
            if let (Some(this), Some(feed)) = (weak.upgrade(), weak_feed.upgrade())
                && this.feed_is_current(&feed)
                && feed.rows.is_mapped()
                && !feed.data.borrow().filter.active()
                && feed.data.borrow().filter.revision() == query_revision
                && feed.prefill_remaining.get() > 0
                && feed.data.borrow().can_request()
                && this
                    .content_scroll
                    .borrow()
                    .upgrade()
                    .is_some_and(|scroll| {
                        let adjustment = scroll.vadjustment();
                        adjustment.upper() <= adjustment.page_size() + 1.0
                    })
            {
                feed.prefill_remaining.set(feed.prefill_remaining.get() - 1);
                this.request_track_feed(&feed, false);
            }
        });
    }

    pub(super) fn set_disliked_track_count(self: &Rc<Self>, feed: &Feed, tab: &gtk::ToggleButton) {
        feed.reaction_count.set(Some(tab));
        self.render_feed_status(feed);
    }

    pub(super) fn feed_play_button(self: &Rc<Self>, feed: &Feed) -> gtk::Button {
        let button = gtk::Button::with_label(tr!("Слушать", "Listen"));
        button.add_css_class("suggested-action");
        button.set_widget_name("music-collection-play");
        feed.play_button.replace(button.downgrade());
        self.update_feed_play_button(feed, &feed.data.borrow());
        let weak = Rc::downgrade(self);
        let feed = Rc::downgrade(feed);
        button.connect_clicked(move |_| {
            if let (Some(this), Some(feed)) = (weak.upgrade(), feed.upgrade())
                && this.feed_is_current(&feed)
            {
                let data = feed.data.borrow();
                if this.waiting_for_liked_shuffle(&feed, &data) {
                    return;
                }
                if let Some(index) = data.first_playable()
                    && let Some(context) = data.context(index)
                {
                    drop(data);
                    this.play_music_context(context);
                }
            }
        });
        button
    }

    fn waiting_for_liked_shuffle(&self, feed: &Feed, data: &LoadedTracks) -> bool {
        feed.auto_index.get()
            && (data.has_more || feed.restart_required.get())
            && self.model.borrow().queue.shuffle()
    }

    pub(super) fn limit_unfinished_liked_shuffle(
        &self,
        context: PlaybackContext,
    ) -> Option<PlaybackContext> {
        let unfinished = context.source_kind() == ContextKind::LikedTracks
            && context.is_partial()
            && self.track_feeds.borrow().iter().any(|feed| {
                let data = feed.data.borrow();
                context.source_id() == Some(data.source_key.as_str())
                    && self.waiting_for_liked_shuffle(feed, &data)
            });
        if !unfinished {
            return Some(context);
        }
        // The explicit row may play while loading. Keep its actual identity
        // for the marker, but never start a shuffle of the growing prefix.
        let index = context.current_index();
        PlaybackContext::with_source_positions(
            context.source_kind(),
            context.source_id().map(str::to_owned),
            vec![context.items()[index].clone()],
            0,
            true,
            vec![context.source_position(index)?],
        )
        .ok()
        .map(|single| single.with_origin(context.origin().clone()))
    }

    fn update_feed_play_button(&self, feed: &Feed, data: &LoadedTracks) {
        if let Some(play) = feed.play_button.borrow().upgrade() {
            let waiting = self.waiting_for_liked_shuffle(feed, data);
            play.set_sensitive(
                self.feed_is_current(feed) && data.first_playable().is_some() && !waiting,
            );
            play.set_tooltip_text(waiting.then_some(tr!(
                "Для перемешивания нужна вся коллекция",
                "Shuffle requires the full collection"
            )));
        }
    }

    pub(super) fn refresh_liked_header_play(&self) {
        for feed in self
            .track_feeds
            .borrow()
            .iter()
            .filter(|feed| feed.auto_index.get())
        {
            self.update_feed_play_button(feed, &feed.data.borrow());
            self.update_filter_bar(feed);
        }
    }

    fn render_feed_status(self: &Rc<Self>, feed: &Feed) {
        self.update_filter_bar(feed);
        Self::set_liked_markers(feed, !feed.restart_required.get());
        if let Some(hero) = feed.hero.borrow().as_ref() {
            let data = feed.data.borrow();
            hero.update(
                data.remaining_items(),
                data.remaining_tracks(),
                !data.has_more
                    && !data.incomplete
                    && data.error.is_none()
                    && !feed.restart_required.get(),
            );
        }
        clear_box(&feed.status);
        if !feed.unconfirmed_likes.borrow().is_empty() {
            let status = text(
                tr!(
                    "Изменение не подтверждено. Нажмите сердечко ещё раз, чтобы проверить отметку.",
                    "The change could not be verified. Select the heart again to check the reaction."
                ),
                "error",
            );
            status.set_wrap(true);
            feed.status.append(&status);
        }
        feed.status.set_widget_name("music-feed-status");
        let data = feed.data.borrow();
        if let Some(tab) = feed.reaction_count.upgrade() {
            let count = data.items.len();
            let label = if data.has_more || data.incomplete || data.error.is_some() {
                if count == 0 {
                    tr!("Треки", "Tracks").to_owned()
                } else {
                    tr_format!("Треки · {count}+", "Tracks · {count}+")
                }
            } else {
                tr_format!("Треки · {count}", "Tracks · {count}")
            };
            tab.set_label(&label);
        }
        self.update_feed_play_button(feed, &data);
        if data.indexed {
            if !data.filter.active() {
                self.render_index_browsing_footer(feed);
            }
            return;
        }
        if data.loading {
            let spinner = gtk::Spinner::new();
            spinner.set_spinning(true);
            spinner.set_halign(gtk::Align::Center);
            feed.status.append(&spinner);
        } else if data.error.is_some() {
            feed.status.append(&text(
                if feed.restart_required.get() {
                    tr!(
                        "Библиотека изменилась. Обновите список.",
                        "The library changed. Refresh the list."
                    )
                } else {
                    tr!(
                        "Не удалось загрузить следующие треки.",
                        "Could not load more tracks."
                    )
                },
                "dim-label",
            ));
            let retry = gtk::Button::with_label(if feed.restart_required.get() {
                tr!("Обновить", "Refresh")
            } else {
                tr!("Повторить", "Retry")
            });
            retry.set_widget_name("music-feed-retry");
            retry.set_halign(gtk::Align::Center);
            let weak = Rc::downgrade(self);
            let weak_feed = Rc::downgrade(feed);
            retry.connect_clicked(move |_| {
                if let (Some(this), Some(feed)) = (weak.upgrade(), weak_feed.upgrade()) {
                    if feed.restart_required.get() {
                        this.load_library_refresh(0);
                    } else {
                        feed.data.borrow_mut().error = None;
                        this.request_track_feed(&feed, false);
                    }
                }
            });
            feed.status.append(&retry);
        } else if data.has_more && data.at_limit() {
            feed.status.append(&text(
                tr!(
                    "Показана ограниченная часть коллекции. Остальные треки пока не загружены.",
                    "Only part of the collection is shown. More tracks have yet to load."
                ),
                "dim-label",
            ));
        } else if !data.has_more && !data.filter.active() {
            feed.status.append(&text(
                if data.items.is_empty() {
                    tr!("Треков пока нет.", "There are no tracks yet.")
                } else if data.incomplete {
                    tr!(
                        "Доступные результаты загружены. Часть треков недоступна.",
                        "All available results loaded. Some tracks are unavailable."
                    )
                } else {
                    tr!(
                        "Все доступные треки загружены",
                        "All available tracks loaded"
                    )
                },
                "dim-label",
            ));
        } else if data.items.is_empty() {
            feed.status.append(&text(
                tr!("В этой части коллекции нет доступных треков. Прокрутите вниз, чтобы продолжить.", "No playable tracks in this part of the collection. Scroll down to continue."),
                "dim-label",
            ));
        }
    }

    pub(super) fn refresh_feed_status(self: &Rc<Self>, feed: &Feed) {
        self.render_feed_status(feed);
        self.start_liked_index(feed);
    }

    pub(super) fn show_playlist_sections(self: &Rc<Self>) {
        self.playlist_grid.widget.set_visible(true);
        self.liked_playlist_grid.widget.set_visible(true);
        let cached = {
            let model = self.model.borrow();
            (model.playlists.clone(), model.liked_playlists.clone())
        };
        let read_pending = {
            let requests = self.requests.borrow();
            requests.occupied(Operation::InitialLibrary)
                || requests.occupied(Operation::PlaylistSections)
        };
        if let (Some(owned), Some(liked)) = cached {
            self.apply_playlist_sections(owned, liked);
        } else if read_pending {
            self.render_playlist_section(false);
            self.render_playlist_section(true);
        } else {
            self.load_playlist_sections(false);
        }
    }

    fn apply_playlist_sections(
        self: &Rc<Self>,
        owned: Result<Page<Playlist>, MusicError>,
        liked: Result<Page<Playlist>, MusicError>,
    ) {
        self.model.borrow_mut().playlists = Some(owned);
        self.model.borrow_mut().liked_playlists = Some(liked);
        self.render_playlist_section(false);
        self.render_playlist_section(true);
    }

    fn render_playlist_section(self: &Rc<Self>, liked: bool) {
        let grid = if liked {
            &self.liked_playlist_grid
        } else {
            &self.playlist_grid
        };
        let mut child = grid.widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if widget.widget_name() == "music-playlist-more" {
                grid.widget.remove(&widget);
            }
        }
        if self.playlist_refreshing.get()[usize::from(liked)] {
            grid.set_loading();
            return;
        }
        let result = {
            let model = self.model.borrow();
            if liked {
                model.liked_playlists.clone()
            } else {
                model.playlists.clone()
            }
        };
        match result {
            Some(Ok(page)) => {
                grid.set_playlists(&page.items, !liked && self.can_create_playlist.get());
                let mut child = grid.widget.first_child();
                while let Some(widget) = child {
                    child = widget.next_sibling();
                    if widget.widget_name() == "music-playlist-more" {
                        grid.widget.remove(&widget);
                    }
                }
                if page.has_more {
                    if page.items.len() >= VIEW_LIMIT
                        || self.playlist_pages.get()[usize::from(liked)] >= PAGE_LIMIT - 1
                    {
                        let label = text(
                            tr!(
                                "Показана ограниченная часть плейлистов.",
                                "Only part of the playlist collection is shown."
                            ),
                            "dim-label",
                        );
                        label.set_widget_name("music-playlist-more");
                        grid.widget.append(&label);
                    } else {
                        let more = gtk::Button::with_label(tr!("Ещё плейлисты", "More Playlists"));
                        more.set_widget_name("music-playlist-more");
                        more.set_halign(gtk::Align::Start);
                        let weak = Rc::downgrade(self);
                        let epoch = self.playlist_epochs.get()[usize::from(liked)];
                        more.connect_clicked(move |button| {
                            if let Some(this) = weak.upgrade()
                                && this.playlist_epochs.get()[usize::from(liked)] == epoch
                                && !this.playlist_refreshing.get()[usize::from(liked)]
                            {
                                button.set_sensitive(false);
                                this.load_more_playlists(liked);
                            }
                        });
                        grid.widget.append(&more);
                    }
                }
            }
            Some(Err(_)) => grid.set_error(),
            None => grid.set_loading(),
        }
    }

    fn load_more_playlists(self: &Rc<Self>, liked: bool) {
        let index = usize::from(liked);
        if self.playlist_refreshing.get()[index] {
            return;
        }
        let page = self.playlist_pages.get()[index].saturating_add(1);
        let epoch = self.playlist_epochs.get()[index];
        let previous = {
            let model = self.model.borrow();
            if liked {
                model.liked_playlists.clone()
            } else {
                model.playlists.clone()
            }
        };
        let Some(Ok(mut previous)) = previous else {
            return;
        };
        if !previous.has_more || previous.items.len() >= VIEW_LIMIT || page >= PAGE_LIMIT {
            return;
        }
        self.run_catalog(
            if liked {
                Operation::LikedPlaylistsMore
            } else {
                Operation::OwnedPlaylistsMore
            },
            Some((if liked { 2 } else { 1 }, page)),
            false,
            move |service, token, catalog, force| match (liked, catalog) {
                (true, Some(cache)) => cache.liked_playlists(&service, &token, page, force),
                (false, Some(cache)) => cache.playlists(&service, &token, page, force),
                (true, None) => service
                    .liked_playlists(&token, page)
                    .map(catalog_view::network),
                (false, None) => service.playlists(&token, page).map(catalog_view::network),
            },
            move |this, result| {
                let same_prefix = {
                    let model = this.model.borrow();
                    let current = if liked {
                        model.liked_playlists.as_ref()
                    } else {
                        model.playlists.as_ref()
                    };
                    current
                        .and_then(|page| page.as_ref().ok())
                        .is_some_and(|page| {
                            page.items.len() == previous.items.len()
                                && page
                                    .items
                                    .iter()
                                    .map(|item| &item.id)
                                    .eq(previous.items.iter().map(|item| &item.id))
                        })
                };
                if this.playlist_epochs.get()[index] != epoch
                    || this.playlist_pages.get()[index].saturating_add(1) != page
                    || !same_prefix
                {
                    return;
                }
                match result {
                    Ok(result) => {
                        previous.has_more = result.has_more;
                        previous.items.extend(
                            result
                                .items
                                .into_iter()
                                .take(VIEW_LIMIT.saturating_sub(previous.items.len())),
                        );
                        let mut pages = this.playlist_pages.get();
                        pages[index] = page;
                        this.playlist_pages.set(pages);
                        if liked {
                            this.model.borrow_mut().liked_playlists = Some(Ok(previous));
                        } else {
                            this.model.borrow_mut().playlists = Some(Ok(previous));
                        }
                        this.render_playlist_section(liked);
                    }
                    Err(error) => {
                        if matches!(
                            error,
                            MusicError::AccessDenied | MusicError::Unauthenticated
                        ) {
                            this.show_error(error);
                            return;
                        }
                        this.render_playlist_section(liked);
                        let grid = if liked {
                            &this.liked_playlist_grid
                        } else {
                            &this.playlist_grid
                        };
                        let message = text(
                            tr!(
                                "Не удалось загрузить следующие плейлисты. Попробуйте ещё раз.",
                                "Could not load more playlists. Try again."
                            ),
                            "dim-label",
                        );
                        message.set_widget_name("music-playlist-more");
                        grid.widget.append(&message);
                    }
                }
            },
        );
    }

    pub(super) fn load_playlist_sections(self: &Rc<Self>, force: bool) {
        self.load_playlist_sections_mask(force, None);
    }

    pub(super) fn load_playlist_sections_mask(
        self: &Rc<Self>,
        force: bool,
        mask: Option<(bool, bool)>,
    ) {
        if !self.model.borrow().account_valid || self.model.borrow().closed {
            return;
        }
        let (need_owned, need_liked) = {
            let model = self.model.borrow();
            mask.unwrap_or((
                force
                    || self.playlist_refreshing.get()[0]
                    || !model.playlists.as_ref().is_some_and(Result::is_ok),
                force
                    || self.playlist_refreshing.get()[1]
                    || !model.liked_playlists.as_ref().is_some_and(Result::is_ok),
            ))
        };
        self.model
            .borrow_mut()
            .library_origins
            .retain(|(section, _, _, _)| {
                !((*section == 1 && need_owned) || (*section == 2 && need_liked))
            });
        let mut refreshing = self.playlist_refreshing.get();
        for (needed, index) in [(need_owned, 0), (need_liked, 1)] {
            if needed {
                refreshing[index] = true;
            }
        }
        self.playlist_refreshing.set(refreshing);
        let mut epochs = self.playlist_epochs.get();
        for (needed, index, lane) in [
            (need_owned, 0, Operation::OwnedPlaylistsMore),
            (need_liked, 1, Operation::LikedPlaylistsMore),
        ] {
            if needed {
                epochs[index] = epochs[index].wrapping_add(1);
                self.requests.borrow_mut().invalidate(lane);
            }
        }
        self.playlist_epochs.set(epochs);
        let mut pages = self.playlist_pages.get();
        if need_owned {
            pages[0] = 0;
            self.render_playlist_section(false);
        } else {
            self.render_playlist_section(false);
        }
        if need_liked {
            pages[1] = 0;
            self.render_playlist_section(true);
        } else {
            self.render_playlist_section(true);
        }
        self.playlist_pages.set(pages);
        if !need_owned && !need_liked {
            return;
        }
        self.render_collection_overview();
        let catalog = self.cached_catalog();
        self.run(
            Operation::PlaylistSections,
            move |service, token| {
                let owned = need_owned.then(|| match &catalog {
                    Some(cache) => cache.playlists(&service, &token, 0, force),
                    None => service.playlists(&token, 0).map(catalog_view::network),
                });
                let liked = need_liked.then(|| match &catalog {
                    Some(cache) => cache.liked_playlists(&service, &token, 0, force),
                    None => service
                        .liked_playlists(&token, 0)
                        .map(catalog_view::network),
                });
                Ok((owned, liked))
            },
            move |this, result| match result {
                Ok((owned, liked)) => {
                    let retired = owned
                        .as_ref()
                        .and_then(|result| result.as_ref().ok())
                        .into_iter()
                        .chain(liked.as_ref().and_then(|result| result.as_ref().ok()))
                        .any(|reply| {
                            reply
                                .lease
                                .as_ref()
                                .is_some_and(|lease| !lease.is_current())
                        });
                    if retired && !force {
                        this.load_playlist_sections_mask(true, Some((need_owned, need_liked)));
                        return;
                    }
                    for (section, result) in [(1, owned.as_ref()), (2, liked.as_ref())] {
                        if let Some(Ok(reply)) = result {
                            this.remember_library_origin(
                                section,
                                0,
                                reply.provenance,
                                reply.cache_error.is_some(),
                            );
                        }
                    }
                    let accept = |reply: Result<
                        crate::catalog_cache::Cached<Page<Playlist>>,
                        MusicError,
                    >| {
                        reply.and_then(|reply| {
                            if reply
                                .lease
                                .as_ref()
                                .is_some_and(|lease| !lease.is_current())
                            {
                                Err(MusicError::Network)
                            } else {
                                Ok(reply.value)
                            }
                        })
                    };
                    let owned = owned.map(accept).unwrap_or_else(|| {
                        this.model
                            .borrow()
                            .playlists
                            .clone()
                            .unwrap_or(Err(MusicError::Network))
                    });
                    let liked = liked.map(accept).unwrap_or_else(|| {
                        this.model
                            .borrow()
                            .liked_playlists
                            .clone()
                            .unwrap_or(Err(MusicError::Network))
                    });
                    if owned
                        .as_ref()
                        .err()
                        .into_iter()
                        .chain(liked.as_ref().err())
                        .any(|error| {
                            matches!(
                                error,
                                MusicError::AccessDenied | MusicError::Unauthenticated
                            )
                        })
                    {
                        this.show_error(MusicError::AccessDenied);
                        return;
                    }
                    let mut refreshing = this.playlist_refreshing.get();
                    for (needed, index) in [(need_owned, 0), (need_liked, 1)] {
                        if needed {
                            refreshing[index] = false;
                        }
                    }
                    this.playlist_refreshing.set(refreshing);
                    this.apply_playlist_sections(owned, liked);
                    this.refresh_catalog_notice();
                }
                Err(error) => {
                    let mut refreshing = this.playlist_refreshing.get();
                    for (needed, index) in [(need_owned, 0), (need_liked, 1)] {
                        if needed {
                            refreshing[index] = false;
                        }
                    }
                    this.playlist_refreshing.set(refreshing);
                    let owned = if need_owned {
                        Err(error)
                    } else {
                        this.model.borrow().playlists.clone().unwrap_or(Err(error))
                    };
                    let liked = if need_liked {
                        Err(error)
                    } else {
                        this.model
                            .borrow()
                            .liked_playlists
                            .clone()
                            .unwrap_or(Err(error))
                    };
                    this.apply_playlist_sections(owned, liked);
                }
            },
        );
    }

    pub(super) fn update_loaded_like_button(button: &gtk::Button, error: Option<InteractionError>) {
        let label = if error.is_some() {
            tr!("Проверить отметку «Нравится»", "Check Like")
        } else {
            tr!("Убрать отметку «Нравится»", "Remove Like")
        };
        let icon = gtk::Image::from_icon_name(if error.is_some() {
            interactions::like_icon_name(None)
        } else {
            interactions::like_icon_name(Some(true))
        });
        icon.set_pixel_size(16);
        button.set_child(Some(&icon));
        button.update_property(&[gtk::accessible::Property::Label(label)]);
        button.set_tooltip_text(Some(error.map_or(label, interactions::interaction_message)));
    }

    fn loaded_like_button(self: &Rc<Self>, feed: &Feed, id: String) -> gtk::Button {
        let button = gtk::Button::builder()
            .has_frame(false)
            .name("music-loaded-liked-marker")
            .build();
        let canonical = bare_track_id(&id);
        let unconfirmed = feed.unconfirmed_likes.borrow().contains(canonical);
        Self::update_loaded_like_button(
            &button,
            unconfirmed.then_some(InteractionError::ConfirmationUnavailable),
        );
        let weak = Rc::downgrade(self);
        let weak_feed = Rc::downgrade(feed);
        button.connect_clicked(move |button| {
            let (Some(this), Some(feed)) = (weak.upgrade(), weak_feed.upgrade()) else {
                return;
            };
            if !button.is_mapped()
                || !button.is_ancestor(&feed.rows)
                || !this.feed_is_current(&feed)
                || feed.restart_required.get()
                || !this.model.borrow().account_valid
                || this.model.borrow().closed
            {
                return;
            }
            if this.mutation_busy.replace(true) {
                button.set_tooltip_text(Some(tr!(
                    "Другая правка библиотеки ещё выполняется.",
                    "Another library edit is in progress."
                )));
                return;
            }
            let recheck = feed.unconfirmed_likes.borrow().contains(bare_track_id(&id));
            button.set_tooltip_text(Some(tr!("Проверяем отметку…", "Checking reaction…")));
            this.submit_liked_membership(id.clone(), (!recheck).then_some(false), |_, _| {});
        });
        button
    }

    pub(super) fn begin_liked_membership_edit(self: &Rc<Self>) {
        for operation in [Operation::Library, Operation::InitialLibrary] {
            self.requests.borrow_mut().invalidate(operation);
        }
        for feed in self.track_feeds.borrow().iter() {
            if matches!(feed.source, FeedSource::Liked) {
                feed.liked_edit_pending.set(true);
                self.retire_collection_index(feed);
                feed.data.borrow_mut().loading = false;
            }
        }
    }

    pub(super) fn finish_liked_membership_edit(
        self: &Rc<Self>,
        id: &str,
        result: Result<bool, InteractionError>,
        added: bool,
    ) {
        let id = bare_track_id(id);
        {
            let mut model = self.model.borrow_mut();
            if result.is_err() || added && result == Ok(true) {
                model.liked = None;
            } else if let Ok(false) = result
                && let Some(Ok(preview)) = &mut model.liked
            {
                preview.items.retain(|track| bare_track_id(&track.id) != id);
            }
        }
        let feeds = self.track_feeds.borrow().clone();
        for feed in feeds {
            if !matches!(feed.source, FeedSource::Liked) {
                continue;
            }
            feed.liked_edit_pending.set(false);
            let mut unconfirmed = feed.unconfirmed_likes.borrow_mut();
            if result.is_ok() {
                unconfirmed.remove(id);
            } else {
                unconfirmed.insert(id.to_owned());
            }
            drop(unconfirmed);
            self.reconcile_liked_rows(&feed, id, result);
            self.render_feed_status(&feed);
            if !(added && result == Ok(true)) {
                if feed.data.borrow().next_page == 0 && !feed.data.borrow().indexed {
                    self.request_track_feed(&feed, false);
                } else if feed.auto_index.get() {
                    self.start_liked_index(&feed);
                } else if feed.data.borrow().filter.active() {
                    self.schedule_collection_index(&feed);
                }
            }
        }
        if added && result == Ok(true) {
            // The account may put a newly liked track at a new position.
            // Unlike, in contrast, fits the existing bounded projection.
            self.invalidate_liked_feeds();
            if matches!(
                self.widgets.stack.visible_child_name().as_deref(),
                Some("collection" | "library")
            ) {
                self.load_liked_tracks(true);
            }
        }
        self.render_collection_overview();
        self.sync_catalog_rows();
    }

    pub(super) fn invalidate_liked_feeds(self: &Rc<Self>) {
        let feeds = self
            .track_feeds
            .borrow()
            .iter()
            .filter(|feed| matches!(feed.source, FeedSource::Liked))
            .cloned()
            .collect::<Vec<_>>();
        for feed in feeds {
            self.retire_collection_index(&feed);
            feed.restart_required.set(true);
            {
                let mut index = feed.index.borrow_mut();
                index.complete = false;
                index.changed = true;
            }
            let mut data = feed.data.borrow_mut();
            data.loading = false;
            data.error = Some(MusicError::Network);
            let dated = data.filter.sort().needs_dates();
            if dated {
                data.set_sort(collection_filter::CollectionSort::Provider);
            }
            drop(data);
            if dated {
                feed.window_start.set(0);
                self.render_collection_window(&feed);
            }
            self.render_feed_status(&feed);
        }
    }

    pub(super) fn interrupt_feed_reads(self: &Rc<Self>, operation: Operation) {
        let feeds = self.track_feeds.borrow().clone();
        for feed in feeds {
            let same_lane = match feed.source {
                FeedSource::Liked => operation == Operation::Library,
                FeedSource::Search(_) => operation == Operation::Search,
                FeedSource::Album(_) => false,
                _ => operation == Operation::Detail,
            };
            if same_lane && feed.data.borrow().loading {
                feed.data.borrow_mut().loading = false;
                feed.data.borrow_mut().error = Some(MusicError::Network);
                self.render_feed_status(&feed);
            }
        }
    }

    fn load_visible_feed(self: &Rc<Self>, explicit: bool) {
        let feeds = self.track_feeds.borrow().clone();
        for feed in feeds {
            if feed.rows.is_mapped()
                && feed.status.is_mapped()
                && !feed.auto_index.get()
                && feed.data.borrow().can_request()
                && (explicit
                    || (!feed.adjustment_guard.get() && !feed.data.borrow().filter.active()))
            {
                self.request_track_feed(&feed, false);
                break;
            }
        }
    }

    pub(super) fn request_track_feed(self: &Rc<Self>, feed: &Feed, force: bool) {
        if !self.feed_is_current(feed)
            || feed.liked_edit_pending.get()
            || !feed.data.borrow().can_request()
        {
            return;
        }
        let page = feed.data.borrow().next_page;
        feed.data.borrow_mut().loading = true;
        self.render_feed_status(feed);
        if let FeedSource::Album(album) = &feed.source {
            let start = page as usize * 50;
            let end = (start + 50).min(album.tracks.len());
            self.append_track_feed(
                feed,
                page,
                Page {
                    items: album.tracks[start.min(end)..end].to_vec(),
                    has_more: end < album.tracks.len(),
                },
            );
            return;
        }
        let source = feed.source.clone();
        let operation = match source {
            FeedSource::Liked => Operation::Library,
            FeedSource::Search(_) => Operation::Search,
            _ => Operation::Detail,
        };
        let completed = feed.clone();
        let omitted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let omitted_result = omitted.clone();
        let origin = Arc::new(std::sync::Mutex::new(None));
        let admitted_origin = origin.clone();
        let search_cancel = if matches!(&source, FeedSource::Search(_)) {
            self.search_cancellation()
        } else {
            None
        };
        self.run_catalog(
            operation,
            matches!(source, FeedSource::Liked).then_some((0, page)),
            force,
            move |service, token, catalog, force| {
                let display =
                    |result: Result<crate::catalog_cache::Cached<Page<Track>>, MusicError>| {
                        result.and_then(|reply| reply.map(|page| Ok((page, None))))
                    };
                let playlist = |id: &crate::music::PlaylistId| match &catalog {
                    Some(catalog) => {
                        catalog.playlist_tracks_for_view(&service, &token, id, page, force)
                    }
                    None => service
                        .playlist_tracks_for_view(&token, id, page, true)
                        .map(catalog_view::network),
                };
                let reply = match &source {
                    FeedSource::Liked => display(match &catalog {
                        Some(catalog) => catalog.liked_tracks(&service, &token, page, force),
                        None => service
                            .liked_tracks(&token, page)
                            .map(catalog_view::network),
                    }),
                    FeedSource::Disliked => service
                        .disliked_tracks(&token, page)
                        .map(|page| catalog_view::network((page, None))),
                    FeedSource::Playlist(source) => playlist(&source.id),
                    FeedSource::SearchPlaylist(source) => playlist(&source.id),
                    FeedSource::Artist(artist) => display(match &catalog {
                        Some(catalog) => {
                            catalog.artist_tracks(&service, &token, &artist.id, page, force)
                        }
                        None => service
                            .artist_tracks(&token, &artist.id, page)
                            .map(catalog_view::network),
                    }),
                    FeedSource::Search(query) => service
                        .search_cancellable(
                            &token,
                            query,
                            SearchKind::Tracks,
                            page,
                            search_cancel.as_deref(),
                        )
                        .map(|reply| {
                            omitted.store(
                                reply.omitted_tracks > 0,
                                std::sync::atomic::Ordering::Relaxed,
                            );
                            catalog_view::network((
                                Page {
                                    items: reply.tracks,
                                    has_more: reply.has_more,
                                },
                                None,
                            ))
                        }),
                    FeedSource::Album(_) => {
                        unreachable!("local album slices do not enter a network worker")
                    }
                };
                if let Ok(reply) = &reply {
                    *origin.lock().unwrap_or_else(|error| error.into_inner()) =
                        Some((reply.provenance, reply.cache_error.is_some()));
                }
                reply
            },
            move |this, result| {
                if !this.feed_is_current(&completed) {
                    return;
                }
                match result {
                    Ok((page_result, receipt)) => {
                        if completed.data.borrow().next_page != page
                            || completed.restart_required.get()
                        {
                            return;
                        }
                        if let Some((origin, error)) = *admitted_origin
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                        {
                            completed.origins.borrow_mut().record(page, origin, error);
                        }
                        completed.data.borrow_mut().incomplete |=
                            omitted_result.load(std::sync::atomic::Ordering::Relaxed);
                        this.append_track_feed_with_receipt(
                            &completed,
                            page,
                            page_result,
                            receipt.as_ref(),
                        );
                    }
                    Err(error) => {
                        completed.data.borrow_mut().loading = false;
                        completed.data.borrow_mut().error = Some(error);
                        if matches!(
                            error,
                            MusicError::AccessDenied | MusicError::Unauthenticated
                        ) {
                            this.show_error(error);
                            return;
                        }
                        if page == 0 && matches!(completed.source, FeedSource::Liked) {
                            let mut model = this.model.borrow_mut();
                            if !model.liked.as_ref().is_some_and(Result::is_ok) {
                                model.liked = Some(Err(error));
                            }
                        }
                        this.render_feed_status(&completed);
                        this.start_liked_index(&completed);
                    }
                }
            },
        );
    }
}

pub(super) fn same_loaded_occurrence(row: &PlaybackContext, current: &PlaybackContext) -> bool {
    row.source_id()
        .is_some_and(|id| id.starts_with("continuous:"))
        && row.source_kind() == current.source_kind()
        && row.source_id() == current.source_id()
        && row.source_position(row.current_index()).is_some()
        && row.source_position(row.current_index())
            == current.source_position(current.current_index())
        && row.items().get(row.current_index()).map(|track| &track.id)
            == current
                .items()
                .get(current.current_index())
                .map(|track| &track.id)
}

#[cfg(test)]
mod more_tests;
#[cfg(test)]
mod retirement_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) fn exercise_parallel_playlist_more() {
    more_tests::exercise_parallel_more();
    retirement_tests::exercise_refresh_like_independence();
}

#[cfg(test)]
mod origin_tests {
    use super::*;
    use crate::catalog_cache::Provenance;
    #[test]
    fn mixed_admitted_page_origins_keep_stale_and_storage_errors_until_new_epoch() {
        let mut origins = PageOrigins::default();
        origins.record(0, Provenance::Network, false);
        origins.record(1, Provenance::StaleCache, true);
        origins.record(2, Provenance::Network, false);
        assert_eq!(origins.aggregate(), Some((Provenance::StaleCache, true)));
        for page in 3..PAGE_LIMIT {
            origins.record(page, Provenance::FreshCache, false);
        }
        origins.record(PAGE_LIMIT, Provenance::Network, false);
        assert_eq!(origins.0.len(), PAGE_LIMIT as usize);
        assert_eq!(origins.aggregate(), Some((Provenance::StaleCache, true)));
        let mut new_epoch = PageOrigins::default();
        assert_eq!(new_epoch.aggregate(), None);
        new_epoch.record(0, Provenance::FreshCache, false);
        assert_eq!(new_epoch.aggregate(), Some((Provenance::FreshCache, false)));
    }
    #[test]
    fn maximum_valid_search_identity_is_opaque_and_fits_context_bound() {
        let identity = "я".repeat(256);
        assert_eq!(identity.len(), 512);
        let track = Track {
            id: "42".into(),
            title: "Synthetic".into(),
            artists: vec![],
            artist_links: vec![],
            album_id: None,
            album_title: None,
            duration_ms: None,
            available: true,
            cover: None,
            explicit: false,
        };
        let mut source = LoadedTracks::new(ContextKind::Search, Some(identity.clone()), 1);
        for page in 0..11 {
            source.append(
                page,
                Page {
                    items: vec![track.clone(); 50],
                    has_more: true,
                },
            );
        }
        for index in [499, 500] {
            let context = source.context(index).unwrap();
            assert!(context.source_id().unwrap().len() <= 512);
            assert!(!context.source_id().unwrap().contains(&identity));
            assert_eq!(context.current_index(), index % 500);
        }
    }
}
