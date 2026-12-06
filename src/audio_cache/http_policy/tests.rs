// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};

fn response(status: u16, extra: &[(&str, &str)]) -> Result<ResponsePolicy, Reason> {
    let mut headers = vec![
        ("Content-Type".to_owned(), "audio/mpeg".to_owned()),
        ("Content-Length".to_owned(), "4".to_owned()),
    ];
    headers.extend(extra.iter().map(|(a, b)| (a.to_string(), b.to_string())));
    ResponsePolicy::parse(status, headers)
}

fn original() -> Metadata {
    response(200, &[("ETag", "\"original-1\"")])
        .unwrap()
        .record([1; 32], [2; 32], [3; 32], 4)
        .unwrap()
}

fn remote_object(
    host: &str,
    path: &str,
    object: &str,
    bitrate: u32,
) -> crate::playback::RemotePlaybackSource {
    use std::time::{Duration, Instant};
    crate::playback::RemotePlaybackSource::from_resolver(
        "https://s123.storage.yandex.net/get-mp3/synthetic/0001/resource",
        Instant::now() + Duration::from_secs(60),
    )
    .unwrap()
    .with_http_cache_resource(crate::stream::HttpResourceIdentity::for_test_object(
        host,
        path,
        bitrate,
        "0001",
        &format!("https://storage.mds.yandex.net/download-info/group/{object}"),
    ))
}

fn same(result: Result<Validation, Reason>) -> Metadata {
    match result.unwrap() {
        Validation::Same(metadata) => *metadata,
        other => panic!("expected proven same representation, got {other:?}"),
    }
}

#[test]
fn exact_request_scope_survives_restart_but_logical_object_does_not_scope_replicas() {
    let first = remote_object("s123.storage.yandex.net", "/physical-a", "object", 192);
    let moved = remote_object(
        "server-2026.storage.yandex.net",
        "/regional/physical-b",
        "object",
        192,
    );
    let policy = response(200, &[("ETag", "\"object-version\"")]).unwrap();
    let metadata = policy.record_source(&first, [3; 32], 4).unwrap();
    let restored = Metadata::decode(&metadata.encode().unwrap()).unwrap();
    let validated = same(policy.revalidate_source(&restored, &first));
    assert_eq!(validated, restored);
    assert!(!restored.validator_scope(&moved));
    for etag in ["\"object-version\"", "\"independent-replica-tag\""] {
        assert_eq!(
            response(200, &[("ETag", etag)])
                .unwrap()
                .revalidate_source(&restored, &moved),
            Ok(Validation::Unproven(Reason::ValidatorsIncomparable))
        );
    }
    assert_eq!(
        response(200, &[("ETag", "\"new-version\"")])
            .unwrap()
            .revalidate_source(&restored, &first),
        Ok(Validation::Different(Reason::ScopedValidatorChanged))
    );
    assert!(!format!("{restored:?}").contains("physical"));
}

#[test]
fn logical_object_mismatch_cannot_fall_back_to_exact_uri_or_equal_tag() {
    let first = remote_object("s123.storage.yandex.net", "/same-physical", "object-a", 192);
    let other = remote_object("s123.storage.yandex.net", "/same-physical", "object-b", 192);
    let policy = response(200, &[("ETag", "\"coincidence\"")]).unwrap();
    let metadata = policy.record_source(&first, [3; 32], 4).unwrap();
    assert_eq!(first.http_cache_uri_hash(), other.http_cache_uri_hash());
    assert!(!metadata.validator_scope(&other));
    assert_eq!(
        policy.revalidate_source(&metadata, &other),
        Ok(Validation::Unproven(Reason::ValidatorsIncomparable))
    );
    let full = format!("sha-256=:{}:", STANDARD.encode([3; 32]));
    let refreshed = same(
        response(
            200,
            &[("Repr-Digest", &full), ("ETag", "\"current-scope\"")],
        )
        .unwrap()
        .revalidate_source(&metadata, &other),
    );
    assert_eq!(refreshed.binding, other.http_cache_binding());
    assert_eq!(refreshed.etag.as_deref(), Some("\"current-scope\""));
}

#[test]
fn signed_uri_change_requires_full_digest_even_with_same_physical_locator() {
    let first = remote_object("s123.storage.yandex.net", "/same-physical", "object", 192);
    let renewed = crate::playback::RemotePlaybackSource::from_resolver(
        "https://s123.storage.yandex.net/get-mp3/current/0002/resource",
        std::time::Instant::now() + std::time::Duration::from_secs(60),
    )
    .unwrap()
    .with_http_cache_resource(crate::stream::HttpResourceIdentity::for_test_object(
        "s123.storage.yandex.net",
        "/same-physical",
        192,
        "0002",
        "https://storage.mds.yandex.net/download-info/group/object",
    ));
    let policy = response(200, &[("ETag", "\"same-tag\"")]).unwrap();
    let metadata = policy.record_source(&first, [3; 32], 4).unwrap();
    assert_ne!(metadata.uri_hash, renewed.http_cache_uri_hash());
    assert_eq!(metadata.resource_hash, renewed.http_cache_resource_hash());
    assert!(!metadata.validator_scope(&renewed));
    assert_eq!(
        policy.revalidate_source(&metadata, &renewed),
        Ok(Validation::Unproven(Reason::ValidatorsIncomparable))
    );
    let full = format!("sha-256=:{}:", STANDARD.encode([3; 32]));
    assert_eq!(
        same(
            response(200, &[("Repr-Digest", &full)])
                .unwrap()
                .revalidate_source(&metadata, &renewed)
        )
        .sha256,
        [3; 32]
    );
}

#[test]
fn independent_replica_last_modified_is_not_a_confirmed_version_change() {
    let first = remote_object("s123.storage.yandex.net", "/physical-a", "object", 192);
    let moved = remote_object(
        "server-2026.storage.yandex.net",
        "/physical-b",
        "object",
        192,
    );
    let old = response(
        200,
        &[
            ("Last-Modified", "Tue, 01 Dec 2020 09:00:00 GMT"),
            ("Date", "Tue, 01 Dec 2020 09:02:00 GMT"),
        ],
    )
    .unwrap();
    let metadata = old.record_source(&first, [3; 32], 4).unwrap();
    let fresh = response(
        200,
        &[
            ("Last-Modified", "Wed, 02 Dec 2020 09:00:00 GMT"),
            ("Date", "Wed, 02 Dec 2020 09:02:00 GMT"),
        ],
    )
    .unwrap();
    assert_eq!(
        fresh.revalidate_source(&metadata, &moved),
        Ok(Validation::Unproven(Reason::ValidatorsIncomparable))
    );
    assert_eq!(
        fresh.revalidate_source(&metadata, &first),
        Ok(Validation::Different(Reason::ScopedValidatorChanged))
    );
}

#[test]
fn full_size_digest_and_encoding_changes_have_distinct_positive_evidence() {
    let first = remote_object("s123.storage.yandex.net", "/physical-a", "object", 192);
    let moved = remote_object(
        "server-2026.storage.yandex.net",
        "/physical-b",
        "object",
        192,
    );
    let policy = response(200, &[("ETag", "\"old-tag\"")]).unwrap();
    let metadata = policy.record_source(&first, [3; 32], 4).unwrap();
    let changed_size = ResponsePolicy::parse(
        200,
        [
            ("content-type".into(), "audio/mpeg".into()),
            ("content-length".into(), "5".into()),
        ],
    )
    .unwrap();
    assert_eq!(
        changed_size.revalidate_source(&metadata, &moved),
        Ok(Validation::Different(Reason::LengthChanged))
    );
    let other_digest = format!("sha-256=:{}:", STANDARD.encode([4; 32]));
    assert_eq!(
        response(200, &[("Repr-Digest", &other_digest)])
            .unwrap()
            .revalidate_source(&metadata, &moved),
        Ok(Validation::Different(Reason::ContentChanged))
    );
    let other_encoding = remote_object("s123.storage.yandex.net", "/physical-a", "object", 320);
    assert_eq!(
        policy.revalidate_source(&metadata, &other_encoding),
        Ok(Validation::Different(Reason::EncodingChanged))
    );
}

#[test]
fn old_binding_migrates_only_after_proof_and_never_transplants_replica_validators() {
    let first = remote_object("s123.storage.yandex.net", "/physical-a", "object", 192);
    let moved = remote_object(
        "server-2026.storage.yandex.net",
        "/physical-b",
        "object",
        192,
    );
    let policy = response(200, &[("ETag", "\"old-scope\"")]).unwrap();
    let metadata = policy
        .record(
            first.http_cache_uri_hash(),
            first.http_cache_resource_hash(),
            [3; 32],
            4,
        )
        .unwrap();
    let restored = Metadata::decode(&metadata.encode().unwrap()).unwrap();
    assert_eq!(restored.binding, None);
    assert_eq!(
        same(policy.revalidate_source(&restored, &first)).binding,
        first.http_cache_binding()
    );
    assert_eq!(
        policy.revalidate_source(&restored, &moved),
        Ok(Validation::Unproven(Reason::ValidatorsIncomparable))
    );
    let full = format!("sha-256=:{}:", STANDARD.encode([3; 32]));
    let digest_only = same(
        response(200, &[("Repr-Digest", &full)])
            .unwrap()
            .revalidate_source(&restored, &moved),
    );
    assert_eq!(digest_only.binding, moved.http_cache_binding());
    assert_eq!(digest_only.etag, None);
    assert_eq!(digest_only.last_modified, None);
    assert_eq!(digest_only.uri_hash, moved.http_cache_uri_hash());
    assert_eq!(digest_only.resource_hash, moved.http_cache_resource_hash());
    assert_eq!(
        Metadata::decode(&digest_only.encode().unwrap()).unwrap(),
        digest_only
    );
}

#[test]
fn unbound_or_unsolicited_304_cannot_bootstrap_identity_even_with_a_digest() {
    let first = remote_object("s123.storage.yandex.net", "/physical-a", "object", 192);
    let moved = remote_object(
        "server-2026.storage.yandex.net",
        "/physical-b",
        "object",
        192,
    );
    let full = format!("sha-256=:{}:", STANDARD.encode([3; 32]));
    let response = ResponsePolicy::parse(
        304,
        [
            ("repr-digest".into(), full),
            ("etag".into(), "\"old-scope\"".into()),
            ("content-length".into(), "4".into()),
        ],
    )
    .unwrap();
    let stored = original();
    assert_eq!(
        response.revalidate_source(&stored, &moved),
        Ok(Validation::Unproven(Reason::UnsupportedValidator))
    );
    let no_condition = Metadata {
        uri_hash: first.http_cache_uri_hash(),
        resource_hash: first.http_cache_resource_hash(),
        binding: first.http_cache_binding(),
        etag: None,
        last_modified: None,
        modified_unix: None,
        ..stored
    };
    assert_eq!(
        response.revalidate_source(&no_condition, &first),
        Ok(Validation::Unproven(Reason::UnsupportedValidator))
    );
}

#[test]
fn contradictory_not_modified_responses_are_not_version_change_evidence() {
    let remote = remote_object("s123.storage.yandex.net", "/physical-a", "object", 192);
    let metadata = response(200, &[("ETag", "\"stored\"")])
        .unwrap()
        .record_source(&remote, [3; 32], 4)
        .unwrap();
    let digest = format!("sha-256=:{}:", STANDARD.encode([4; 32]));
    for extra in [
        vec![("etag", "\"wrong\""), ("content-length", "4")],
        vec![("etag", "\"stored\""), ("content-length", "5")],
        vec![
            ("etag", "\"stored\""),
            ("content-length", "4"),
            ("repr-digest", digest.as_str()),
        ],
    ] {
        let policy =
            ResponsePolicy::parse(304, extra.into_iter().map(|(a, b)| (a.into(), b.into())))
                .unwrap();
        assert_eq!(
            policy.revalidate_source(&metadata, &remote),
            Ok(Validation::Unproven(Reason::UnsupportedValidator))
        );
    }
    let weak = ResponsePolicy::parse(304, [("etag".into(), "W/\"stored\"".into())]).unwrap();
    assert_eq!(
        weak.revalidate_source(&metadata, &remote),
        Ok(Validation::Unproven(Reason::ValidatorsMissing))
    );
}

#[test]
fn qualified_last_modified_304_requires_the_actual_matching_conditional_kind() {
    let remote = remote_object("s123.storage.yandex.net", "/physical-a", "object", 192);
    let modified = "Tue, 01 Dec 2020 09:00:00 GMT";
    let date = "Tue, 01 Dec 2020 09:02:00 GMT";
    let policy = response(200, &[("Last-Modified", modified), ("Date", date)]).unwrap();
    let metadata = policy.record_source(&remote, [3; 32], 4).unwrap();
    let not_modified = ResponsePolicy::parse(
        304,
        [
            ("last-modified".into(), modified.into()),
            ("date".into(), date.into()),
        ],
    )
    .unwrap();
    assert_eq!(
        same(not_modified.revalidate_source(&metadata, &remote))
            .last_modified
            .as_deref(),
        Some(modified)
    );
    let strong_etag_stored = Metadata {
        etag: Some("\"conditional-etag\"".into()),
        ..metadata
    };
    // That request carries If-None-Match, so an LM-only304 cannot substitute
    // another validator kind for its missing strong ETag echo.
    assert_eq!(
        not_modified.revalidate_source(&strong_etag_stored, &remote),
        Ok(Validation::Unproven(Reason::ValidatorsMissing))
    );
}
