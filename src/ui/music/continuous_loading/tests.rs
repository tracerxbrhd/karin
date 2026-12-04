// SPDX-License-Identifier: GPL-3.0-or-later
//! Loaded-view windows and exact occurrences; no GTK display.
use super::*;

fn track() -> Track {
    Track {
        id: "42".into(),
        title: "Synthetic repeated occurrence".into(),
        artists: Vec::new(),
        artist_links: Vec::new(),
        album_id: None,
        album_title: None,
        duration_ms: None,
        available: true,
        cover: None,
        explicit: false,
    }
}
fn page(count: usize, has_more: bool) -> Page<Track> {
    Page {
        items: vec![track(); count],
        has_more,
    }
}

#[test]
fn an_exact_display_prefix_gains_edit_actions_only_after_a_fresh_playlist_manifest() {
    use crate::music::library_index::tests::{fixture, token};

    let fixture = fixture(2, false);
    let token = token();
    fixture.service.account(&token).unwrap();
    let source = CollectionSource::Playlist(crate::music::PlaylistId {
        owner: "1234".into(),
        kind: "7".into(),
    });
    let snapshot = fixture
        .service
        .collection_snapshot(&token, &source)
        .unwrap();
    let batch = fixture
        .service
        .collection_index_batch(&token, &snapshot, 0)
        .unwrap();
    let mut view = LoadedTracks::new(ContextKind::Playlist, Some("1234:7".into()), 1);
    view.append(
        0,
        Page {
            items: batch.tracks.into_iter().map(|(_, track)| track).collect(),
            has_more: false,
        },
    );
    assert_eq!(view.items.len(), 2);
    assert!(snapshot.matches_prefix(&view.items));
    assert!(view.removals.iter().all(Option::is_none));
    let queue = view.context(1).unwrap();
    assert!(view.rebind_prefix_removals(&snapshot));
    assert!(view.removals.iter().all(Option::is_some));
    assert_eq!(view.context(1).unwrap(), queue);
}

#[test]
fn continuous_source_windows_keep_exact_499_500_1999_positions_and_bound_queue() {
    let mut view = LoadedTracks::new(ContextKind::Search, None, 7);
    for page_index in 0..40 {
        view.append(page_index, page(50, true));
    }
    assert_eq!(view.items.len(), VIEW_LIMIT);
    assert!(view.at_limit());
    assert!(!view.can_request());
    for (index, local) in [(0, 0), (499, 499), (500, 0), (999, 499), (1999, 499)] {
        let context = view.context(index).unwrap();
        assert_eq!(context.items().len(), 500);
        assert_eq!(context.current_index(), local);
        assert_eq!(context.source_position(local), Some(index));
        assert!(
            context.is_partial(),
            "a source window is not the complete remote collection"
        );
        let mut queue = MusicQueue::new();
        queue.replace_context(context);
        assert_eq!(queue.items().len(), 500);
        assert!(
            queue.append(track()).is_err(),
            "search results retain the manual insertion cap"
        );
    }
    assert_eq!(
        view.context(499).unwrap().source_id(),
        view.context(1999).unwrap().source_id(),
        "window changes preserve the stable source identity; original positions distinguish occurrences"
    );
    assert!(view.context(2000).is_none());
}

#[test]
fn appending_continuous_pages_preserves_live_queue_and_duplicate_origin_marker() {
    let mut view = LoadedTracks::new(ContextKind::Playlist, Some("synthetic-owner:7".into()), 3);
    view.append(0, page(50, true));
    let mut queue = MusicQueue::new();
    queue.replace_context(view.context(49).unwrap());
    let original = queue.context().unwrap().clone();
    view.append(1, page(50, true));
    assert_eq!(
        queue.context(),
        Some(&original),
        "scroll loading cannot replace or extend active playback"
    );
    assert_eq!(queue.items().len(), 50);
    assert!(same_loaded_occurrence(
        &view.context(49).unwrap(),
        queue.context().unwrap()
    ));
    assert!(!same_loaded_occurrence(
        &view.context(48).unwrap(),
        queue.context().unwrap()
    ));
    queue.remove(0);
    assert_eq!(queue.current_index(), Some(48));
    assert_eq!(queue.context().unwrap().source_position(48), Some(49));
    assert!(same_loaded_occurrence(
        &view.context(49).unwrap(),
        queue.context().unwrap()
    ));
    assert!(
        !same_loaded_occurrence(&view.context(48).unwrap(), queue.context().unwrap()),
        "a reindexed equal-ID queue entry is still the original 50th source occurrence"
    );
    queue.append(track()).unwrap();
    let manual = queue.items().len() - 1;
    queue.select(manual);
    assert_eq!(queue.context().unwrap().source_position(manual), None);
    assert!(
        (0..view.items.len()).all(|index| !same_loaded_occurrence(
            &view.context(index).unwrap(),
            queue.context().unwrap()
        )),
        "manual equal-ID additions have no original loaded-row occurrence"
    );
}

#[test]
fn repeated_or_wrong_page_never_duplicates_or_clears_active_loading_error() {
    let mut view = LoadedTracks::new(ContextKind::Search, None, 1);
    assert_eq!(view.append(0, page(2, true)), 0..2);
    view.loading = true;
    view.error = Some(MusicError::Network);
    assert_eq!(view.append(0, page(2, true)), 2..2);
    assert_eq!(view.append(2, page(2, true)), 2..2);
    assert_eq!(
        view.items.len(),
        2,
        "two equal IDs are two positions, page replay is not"
    );
    assert!(view.loading);
    assert_eq!(view.error, Some(MusicError::Network));
    assert_eq!(view.next_page, 1);
    assert_eq!(view.append(1, page(2, false)), 2..4);
    assert!(!view.loading);
    assert!(view.error.is_none());
    assert!(!view.has_more);
    assert!(!view.can_request());
    assert_eq!(view.items.len(), 4);
    assert!(!view.context(3).unwrap().is_partial());
}

#[test]
fn loaded_feed_epoch_retires_stale_markers_and_all_caps_remain_honest() {
    let mut old = LoadedTracks::new(ContextKind::Search, None, 1);
    old.append(0, page(2, false));
    let old_context = old.context(1).unwrap();
    let mut new = LoadedTracks::new(ContextKind::Search, None, 2);
    new.append(0, page(2, false));
    assert!(!same_loaded_occurrence(
        &new.context(1).unwrap(),
        &old_context
    ));
    new.incomplete = true;
    assert!(
        new.context(1).unwrap().is_partial(),
        "filtered unavailable data is not a complete context"
    );
    let mut bounded = LoadedTracks::new(ContextKind::LikedTracks, None, 3);
    assert_eq!(
        bounded.append(0, page(VIEW_LIMIT + 1, false)),
        0..VIEW_LIMIT
    );
    assert!(bounded.has_more);
    assert!(bounded.context(VIEW_LIMIT - 1).unwrap().is_partial());
    assert!(!bounded.can_request());
    let mut empty = LoadedTracks::new(ContextKind::Search, None, 4);
    for page_index in 0..PAGE_LIMIT {
        assert!(empty.can_request());
        empty.append(page_index, page(0, true));
    }
    assert!(empty.at_limit());
    assert!(
        !empty.can_request(),
        "even inconsistent empty/more pages have a finite request budget"
    );
    assert!(
        empty.has_more,
        "a local request cap must not claim remote end-of-list"
    );
    assert!(empty.context(0).is_none());
}

#[test]
fn repeated_marker_queries_share_at_most_four_immutable_track_windows() {
    let mut view = LoadedTracks::new(ContextKind::Search, None, 20);
    for page_index in 0..40 {
        view.append(page_index, page(50, true));
    }
    let windows = [0, 500, 1000, 1500].map(|index| view.context(index).unwrap());
    for _ in 0..3 {
        for index in 0..VIEW_LIMIT {
            let selected = view.context(index).unwrap();
            assert_eq!(
                selected.items().as_ptr(),
                windows[index / 500].items().as_ptr(),
                "an 80ms marker pass must share the window instead of cloning 500 Tracks per row"
            );
            assert_eq!(selected.current_index(), index % 500);
        }
    }
    assert_eq!(view.contexts.borrow().len(), 4);
    let preserved = windows[0].clone();
    // A duplicate page must not churn the cached windows or live queue data.
    view.append(0, page(50, true));
    assert_eq!(
        view.context(0).unwrap().items().as_ptr(),
        preserved.items().as_ptr()
    );
    assert_eq!(preserved.items().len(), 500);
    let mut growing = LoadedTracks::new(ContextKind::LikedTracks, None, 21);
    growing.append(0, page(50, true));
    let active = growing.context(49).unwrap();
    growing.append(1, page(50, true));
    let expanded = growing.context(49).unwrap();
    assert_ne!(active.items().as_ptr(), expanded.items().as_ptr());
    assert_eq!(
        active.items().len(),
        50,
        "accepted append cannot mutate a playing window snapshot"
    );
    assert_eq!(expanded.items().len(), 100);
}

#[test]
fn filtered_contexts_keep_visible_order_absolute_duplicates_and_live_queue_immutable() {
    let mut view = LoadedTracks::new(ContextKind::Playlist, Some("synthetic-owner:7".into()), 51);
    let values = (0..1_002)
        .map(|index| {
            let mut value = track();
            value.title = if index % 2 == 0 {
                "Ёлка"
            } else {
                "Другой"
            }
            .into();
            value
        })
        .collect();
    view.append(
        0,
        Page {
            items: values,
            has_more: true,
        },
    );
    let unfiltered = view.context(100).unwrap();
    let mut queue = MusicQueue::new();
    queue.replace_context(unfiltered.clone());
    assert!(view.set_filter("ёЛКА"));
    assert!(
        view.context(499).is_none(),
        "a hidden row cannot be activated through an old menu"
    );
    let first = view.context(0).unwrap();
    let boundary = view.context(1_000).unwrap();
    assert_eq!(first.items().len(), 501);
    assert_eq!(first.source_position(499), Some(998));
    assert_eq!(boundary.current_index(), 500);
    assert_eq!(boundary.source_position(500), Some(1_000));
    assert_eq!(first.source_id(), boundary.source_id());
    assert!(first.is_partial() && boundary.is_partial());
    assert_eq!(queue.context(), Some(&unfiltered));
    assert!(view.matches_current(100, &unfiltered));
    assert!(!view.matches_current(0, &unfiltered));
    queue.remove(0);
    assert!(view.matches_current(100, queue.context().unwrap()));
    let selected = boundary.clone();
    view.append(
        1,
        Page {
            items: vec![track()],
            has_more: false,
        },
    );
    assert_eq!(selected.source_position(500), Some(1_000));
    assert_eq!(
        selected.items().len(),
        501,
        "a retained collection projection remains an immutable snapshot"
    );
    assert!(view.set_filter(""));
    assert_eq!(view.context(500).unwrap().source_position(500), Some(500));
    assert_eq!(view.context(500).unwrap().source_id(), selected.source_id());
    let new_source = LoadedTracks::new(ContextKind::Playlist, Some("synthetic-owner:8".into()), 52);
    assert!(!new_source.filter.active());
    assert!(!new_source.matches_current(500, &selected));
}

#[test]
fn filtering_is_bounded_cached_and_cannot_create_provider_requests() {
    let mut view = LoadedTracks::new(ContextKind::LikedTracks, None, 61);
    view.append(0, page(VIEW_LIMIT, true));
    let next_page = view.next_page;
    for query in ["Synthetic", "repeated", "NO MATCH", "", "synthetic"] {
        view.set_filter(query);
        assert_eq!(view.next_page, next_page);
        assert_eq!(view.items.len(), VIEW_LIMIT);
        assert!(view.at_limit());
        assert!(!view.can_request());
    }
    let snapshot = view.context(0).unwrap();
    for index in 0..VIEW_LIMIT {
        let context = view.context(index).unwrap();
        assert_eq!(context.items().as_ptr(), snapshot.items().as_ptr());
        assert!(view.matches_current(index, &context));
    }
    assert_eq!(snapshot.items().len(), VIEW_LIMIT);
    assert_eq!(view.contexts.borrow().len(), 1);
    view.set_filter("different");
    assert!(view.contexts.borrow().is_empty());
    assert!(view.first_playable().is_none());
    assert!(view.context(0).is_none());
    view.set_filter("");
    view.items[0].available = false;
    assert_eq!(view.first_playable(), Some(1));
    let count = view.filter.visible().len();
    view.loading = true;
    view.error = Some(MusicError::Network);
    view.append(0, page(50, true));
    assert_eq!(view.filter.visible().len(), count);
    assert!(view.loading && view.error.is_some());
}

#[test]
fn liked_preview_resolves_exact_remaining_occurrences_after_an_earlier_unlike() {
    let duplicate = track();
    let mut removed = track();
    removed.id = "43:7".into();
    let mut more = track();
    more.id = "44".into();
    let preview = [duplicate.clone(), duplicate.clone()];
    let mut view = LoadedTracks::new(ContextKind::LikedTracks, None, 12);
    view.append(
        0,
        Page {
            items: vec![removed, duplicate.clone(), duplicate, more],
            has_more: false,
        },
    );
    assert!(view.set_liked_membership("43", false));
    let first = view.liked_preview_index(&preview, 0).unwrap();
    let second = view.liked_preview_index(&preview, 1).unwrap();
    let current = view.context(first).unwrap();
    assert_eq!((first, second), (1, 2));
    assert_eq!(current.items().len(), 3);
    assert_eq!(current.source_position(current.current_index()), Some(1));
    assert!(view.matches_current(first, &current));
    assert!(!view.matches_current(second, &current));
    assert!(view.liked_preview_index(&preview, 2).is_none());

    let mut changed_preview = preview.clone();
    changed_preview[0].id = "44".into();
    assert!(view.liked_preview_index(&changed_preview, 0).is_none());
    assert!(view.set_sort(collection_filter::CollectionSort::ReverseProvider));
    assert!(view.liked_preview_index(&preview, 0).is_none());
}

#[test]
fn liked_preview_and_full_rows_match_only_the_same_provider_occurrence() {
    let duplicate = track();
    let mut middle = track();
    middle.id = "43".into();
    middle.title = "Different song".into();
    let tracks = vec![duplicate.clone(), middle, duplicate.clone()];
    let preview =
        PlaybackContext::new(ContextKind::LikedTracks, None, tracks.clone(), 2, true).unwrap();
    let mut full = LoadedTracks::new(ContextKind::LikedTracks, None, 9);
    full.append(
        0,
        Page {
            items: tracks.clone(),
            has_more: true,
        },
    );
    assert!(full.matches_current(2, &preview));
    assert!(!full.matches_current(0, &preview));

    full.set_sort(collection_filter::CollectionSort::ReverseProvider);
    let sorted = full.context(2).unwrap();
    assert_eq!(sorted.current_index(), 0);
    assert!(liked_preview_matches_current(&tracks, 2, &sorted));
    assert!(!liked_preview_matches_current(&tracks, 0, &sorted));
    assert!(full.matches_current(2, &preview));
    full.set_filter("different");
    assert!(!full.matches_current(2, &preview));

    let mut indexed = LoadedTracks::new(ContextKind::LikedTracks, None, 10);
    indexed.append_indexed(
        &IndexedBatch {
            tracks: vec![(0, duplicate.clone()), (2, duplicate.clone())],
            next_position: 3,
            omitted: 1,
        },
        None,
        0,
    );
    assert!(indexed.matches_current(1, &preview));
    assert!(!indexed.matches_current(0, &preview));

    let mut changed = LoadedTracks::new(ContextKind::LikedTracks, None, 11);
    let mut replacement = tracks.clone();
    replacement[1].id = "44".into();
    changed.append(
        0,
        Page {
            items: replacement.clone(),
            has_more: false,
        },
    );
    assert!(!changed.matches_current(2, &preview));
    assert!(!liked_preview_matches_current(&replacement, 2, &sorted));

    let mut queue = MusicQueue::new();
    queue.replace_context(preview);
    queue.insert_next(duplicate).unwrap();
    queue.select(3).unwrap();
    let manual = queue.context().unwrap();
    assert!(!indexed.matches_current(1, manual));
    assert!(!liked_preview_matches_current(&tracks, 2, manual));
}

#[test]
fn liked_markers_match_the_paginated_and_indexed_ids_of_the_same_occurrence() {
    use crate::music::library_index::tests::{fixture_with_first_album, token};

    let fixture = fixture_with_first_album(3);
    let token = token();
    fixture.service.account(&token).unwrap();
    let page = fixture.service.liked_tracks(&token, 0).unwrap();
    assert_eq!(page.items[0].id, "100000");
    let preview =
        PlaybackContext::new(ContextKind::LikedTracks, None, page.items.clone(), 0, false).unwrap();
    let mut original_feed = LoadedTracks::new(ContextKind::LikedTracks, None, 83);
    original_feed.append(0, page.clone());
    let from_existing_feed = original_feed.context(0).unwrap();

    let snapshot = fixture
        .service
        .collection_snapshot(&token, &CollectionSource::Liked)
        .unwrap();
    let batch = fixture
        .service
        .collection_index_batch(&token, &snapshot, 0)
        .unwrap();
    assert_eq!(batch.tracks[0].1.id, "100000:7");
    let mut full = LoadedTracks::new(ContextKind::LikedTracks, None, 84);
    full.append_indexed(&batch, Some(&snapshot), 0);
    assert!(full.matches_current(0, &preview));
    assert!(full.matches_current(0, &from_existing_feed));
    assert!(liked_preview_matches_current(
        &page.items,
        0,
        &full.context(0).unwrap()
    ));

    let mut shifted = LoadedTracks::new(ContextKind::LikedTracks, None, 85);
    let mut newer = batch.tracks[1].1.clone();
    newer.id = "100003".into();
    shifted.append(
        0,
        Page {
            items: vec![newer, batch.tracks[0].1.clone()],
            has_more: false,
        },
    );
    assert!(!shifted.matches_current(0, &from_existing_feed));
    assert!(shifted.matches_current(1, &from_existing_feed));

    let mut other_album = preview.items()[0].clone();
    other_album.album_id = Some("8".into());
    assert!(!liked_preview_matches_current(
        &[other_album],
        0,
        &full.context(0).unwrap()
    ));
}

#[test]
fn indexed_sorted_projection_beyond_old_limit_preserves_source_holes_queue_and_duplicates() {
    let mut view = LoadedTracks::new(ContextKind::LikedTracks, None, 91);
    view.indexed = true;
    let records = (0..2_403)
        .filter(|position| *position != 77)
        .map(|position| {
            let mut track = track();
            track.title = format!("Original {position:05}");
            (position, track)
        })
        .collect::<Vec<_>>();
    for records in records.chunks(50) {
        view.append_indexed(
            &IndexedBatch {
                tracks: records.to_vec(),
                next_position: records.last().unwrap().0 + 1,
                omitted: 0,
            },
            None,
            0,
        );
    }
    assert_eq!(view.items.len(), 2_402);
    assert_eq!(view.positions.last(), Some(&2_402));
    view.has_more = false;
    let mut queue = MusicQueue::new();
    queue.replace_context(view.context(42).unwrap());
    let current = queue.context().unwrap().clone();
    view.filter
        .set_sort(collection_filter::CollectionSort::ReverseProvider);
    view.contexts.borrow_mut().clear();
    let index = view.filter.visible()[0];
    let selected = view.context(index).unwrap();
    assert_eq!(selected.source_position(0), Some(2_402));
    assert_eq!(selected.source_position(1), Some(2_401));
    assert_eq!(selected.items().len(), 2_402);
    assert_eq!(
        queue.context(),
        Some(&current),
        "projection changes do not replace the live queue"
    );
    assert!(view.matches_current(42, &current));
    view.set_filter("02402");
    let selected = view.context(index).unwrap();
    assert_eq!(selected.items().len(), 1);
    assert_eq!(selected.source_position(0), Some(2_402));
    assert_eq!(queue.context(), Some(&current));
}

#[test]
fn indexed_context_cache_shares_one_collection_without_retiring_the_active_queue() {
    let mut view = LoadedTracks::new(ContextKind::LikedTracks, None, 92);
    view.indexed = true;
    for start in (0..5_000).step_by(50) {
        view.append_indexed(
            &IndexedBatch {
                tracks: (start..start + 50)
                    .map(|position| (position, track()))
                    .collect(),
                next_position: start + 50,
                omitted: 0,
            },
            None,
            0,
        );
    }
    let mut queue = MusicQueue::new();
    queue.replace_context(view.context(0).unwrap());
    let active = queue.context().unwrap().clone();
    let pointer = active.items().as_ptr();
    for index in (500..5_000).step_by(500) {
        let context = view.context(index).unwrap();
        assert_eq!(
            context.source_position(context.current_index()),
            Some(index)
        );
        assert_eq!(context.items().as_ptr(), pointer);
    }
    assert_eq!(view.contexts.borrow().len(), 1);
    assert_eq!(queue.context(), Some(&active));
    assert_eq!(queue.context().unwrap().items().as_ptr(), pointer);
    assert_eq!(queue.context().unwrap().source_position(0), Some(0));
}
