// SPDX-License-Identifier: GPL-3.0-or-later
//! Original counted HTTP fixtures; no real library or service credentials.
use super::{fixtures::*, *};
use std::sync::atomic::Ordering;

#[test]
fn verified_unlike_allows_only_the_expected_difference_in_liked_index() {
    let server = fixture_native(90);
    let token = token();
    server.service.account(&token).unwrap();
    let snapshot = || {
        server
            .service
            .collection_snapshot(&token, &CollectionSource::Liked)
            .unwrap()
    };
    let original = snapshot();
    let removed = "100000";
    let confirmed = server
        .service
        .set_track_liked(&token, removed, false)
        .unwrap();
    assert!(!confirmed.liked);

    let latest = snapshot();
    assert!(!original.same_membership(&latest));
    assert!(original.matches_liked_projection(&latest, &[removed.to_owned()].into()));
    assert!(!original.matches_liked_projection(&latest, &["100001".to_owned()].into()));

    server
        .service
        .set_track_liked(&token, "100001", false)
        .unwrap();
    assert!(!original.matches_liked_projection(&snapshot(), &[removed.to_owned()].into()));
}

#[test]
fn displayed_liked_prefix_keeps_bare_track_only_for_the_same_album() {
    let server = make_fixture(1, false, true, true);
    let token = token();
    server.service.account(&token).unwrap();
    let mut page = server.service.liked_tracks(&token, 0).unwrap();
    assert_eq!(page.items[0].id, "100000");
    let snapshot = server
        .service
        .collection_snapshot(&token, &CollectionSource::Liked)
        .unwrap();
    assert!(snapshot.matches_prefix(&page.items));
    page.items[0].album_id = Some("8".into());
    assert!(!snapshot.matches_prefix(&page.items));
    page.items[0].album_id = None;
    assert!(!snapshot.matches_prefix(&page.items));
}

#[test]
fn optional_rfc3339_dates_are_validated_and_normalized_without_guessing_order() {
    assert_eq!(added_timestamp("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(added_timestamp("1970-01-01T03:00:00+03:00"), Some(0));
    assert_eq!(
        added_timestamp("2024-02-29T23:59:59.123456789Z"),
        Some(1_709_251_199_123)
    );
    for invalid in [
        "2023-02-29T00:00:00Z",
        "2024-01-01T-1:00:00Z",
        "2024-+1-01T00:00:00Z",
        "2024-01-01T24:00:00Z",
        "2024-01-01T00:00:00",
        "2024-01-01T00:00:00Z/private",
    ] {
        assert_eq!(added_timestamp(invalid), None);
    }
}

#[test]
fn full_collection_over_2000_uses_one_manifest_batched_canonical_metadata_and_exact_positions() {
    let server = fixture(2_403, false);
    let token = token();
    server.service.account(&token).unwrap();
    let snapshot = server
        .service
        .collection_snapshot(&token, &CollectionSource::Liked)
        .unwrap();
    assert_eq!(snapshot.len(), 2_403);
    let mut cursor = 0;
    let mut tracks = Vec::new();
    while cursor < snapshot.len() {
        let batch = server
            .service
            .collection_index_batch(&token, &snapshot, cursor)
            .unwrap();
        assert!(batch.next_position > cursor && batch.next_position <= cursor + 50);
        tracks.extend(batch.tracks);
        cursor = batch.next_position;
    }
    assert_eq!(server.membership.load(Ordering::Acquire), 1);
    assert_eq!(server.batches.load(Ordering::Acquire), 49);
    assert_eq!(tracks.len(), 2_402);
    assert!(!tracks.iter().any(|(position, _)| *position == 77));
    assert_eq!(tracks.last().unwrap().0, 2_402);
    let duplicate = tracks
        .iter()
        .filter(|(_, track)| track.id == "100042")
        .map(|(position, _)| *position)
        .collect::<Vec<_>>();
    assert_eq!(duplicate, [42, 2_401]);
    let refreshed = server
        .service
        .collection_snapshot(&token, &CollectionSource::Liked)
        .unwrap();
    assert!(snapshot.same_membership(&refreshed));
    server.changed.store(true, Ordering::Release);
    assert!(
        !snapshot.same_membership(
            &server
                .service
                .collection_snapshot(&token, &CollectionSource::Liked)
                .unwrap()
        )
    );
    assert!(!format!("{snapshot:?}").contains("100042"));
}

#[test]
fn playlist_snapshot_ignores_display_garbage_but_checks_ids_binding_and_size() {
    let server = fixture(2_101, false);
    let token = token();
    server.service.account(&token).unwrap();
    let source = CollectionSource::Playlist(PlaylistId {
        owner: "1234".into(),
        kind: "7".into(),
    });
    let snapshot = server.service.collection_snapshot(&token, &source).unwrap();
    let batch = server
        .service
        .collection_index_batch(&token, &snapshot, 2_100)
        .unwrap();
    assert_eq!(batch.tracks[0].0, 2_100);
    assert_eq!(batch.next_position, 2_101);
    let before = server.batches.load(Ordering::Acquire);
    server.service.clear_session();
    assert_eq!(
        server
            .service
            .collection_index_batch(&token, &snapshot, 0)
            .unwrap_err(),
        MusicError::Unauthenticated
    );
    assert_eq!(server.batches.load(Ordering::Acquire), before);
    let malformed = fixture(1, true);
    malformed.service.account(&token).unwrap();
    assert_eq!(
        malformed
            .service
            .collection_snapshot(&token, &CollectionSource::Liked)
            .unwrap_err(),
        MusicError::InvalidResponse
    );
    let oversized = fixture(MAX_INDEX_POSITIONS + 1, false);
    oversized.service.account(&token).unwrap();
    let maximum = oversized
        .service
        .collection_snapshot(&token, &CollectionSource::Liked)
        .unwrap();
    assert_eq!(maximum.len(), MAX_INDEX_POSITIONS);
    assert!(maximum.is_truncated());
    assert!(
        maximum.same_membership(
            &oversized
                .service
                .collection_snapshot(&token, &CollectionSource::Liked)
                .unwrap()
        )
    );
    assert_eq!(
        oversized
            .service
            .collection_snapshot(&token, &source)
            .unwrap_err(),
        MusicError::ResponseTooLarge
    );
}
