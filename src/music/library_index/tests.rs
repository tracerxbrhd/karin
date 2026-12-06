// SPDX-License-Identifier: GPL-3.0-or-later
pub(crate) use kore::music::library_index::fixtures::{
    fixture, fixture_native, fixture_with_first_album, token,
};
use kore::music::library_index::{CollectionSource, fixtures::make_fixture};

#[test]
fn indexed_liked_track_can_publish_its_canonical_album_link() {
    use crate::discord_presence::{Activity, Progress};

    let server = make_fixture(1, false, true, true);
    let token = token();
    server.service.account(&token).unwrap();
    let snapshot = server
        .service
        .collection_snapshot(&token, &CollectionSource::Liked)
        .unwrap();
    let batch = server
        .service
        .collection_index_batch(&token, &snapshot, 0)
        .unwrap();
    let (_, track) = &batch.tracks[0];
    assert_eq!(track.id, "100000:7");
    assert_eq!(track.album_id.as_deref(), Some("7"));

    let activity = Activity::new(
        track,
        Progress::Paused {
            since: std::time::Instant::now(),
        },
        std::time::UNIX_EPOCH,
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(activity).unwrap()["details_url"],
        "https://music.yandex.ru/album/7/track/100000"
    );
}
