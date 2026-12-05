// SPDX-License-Identifier: GPL-3.0-or-later
//! Production admission and publication boundaries; no service account/media.

use super::*;
use crate::audio_cache::{
    http_policy::ResourceBinding,
    http_policy::ResponsePolicy,
    presence::Presence,
    test_support::{SyntheticAudio, account, structural_mp3},
};
use std::time::SystemTime;

fn fixture() -> (Arc<Sandbox>, AudioCache, Lease, ResourceKey) {
    let sandbox = Sandbox::create(&std::env::temp_dir()).unwrap();
    let authority = Arc::new(OnlineStreamAuthority::with_storage_permission(Arc::new(
        PrivateHttpCachePolicy,
    )));
    let cache = AudioCache::open_namespace(sandbox.clone(), authority, 1, 100_000).unwrap();
    let lease = cache.bind(Some(account(1))).unwrap().unwrap();
    let track = ResourceKey::track("101").unwrap();
    let check = cache.begin_online_check(&lease, track).unwrap();
    cache.observe_verified_online(&lease, check).unwrap();
    (sandbox, cache, lease, track)
}

fn policy(length: usize) -> ResponsePolicy {
    ResponsePolicy::parse(
        200,
        [
            ("Content-Type".into(), "audio/mpeg".into()),
            ("Content-Length".into(), length.to_string()),
            ("ETag".into(), "\"original-response\"".into()),
            (
                "Cache-Control".into(),
                "private, no-cache, must-revalidate".into(),
            ),
        ],
    )
    .unwrap()
}

fn publish_http_record(
    cache: &AudioCache,
    lease: &Lease,
    track: ResourceKey,
    directive: &str,
    binding: Option<ResourceBinding>,
    receipt_age: u64,
) {
    let audio = structural_mp3();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let response = ResponsePolicy::parse(
        200,
        [
            ("Content-Type".into(), "audio/mpeg".into()),
            ("Content-Length".into(), audio.len().to_string()),
            ("ETag".into(), "\"test-origin-full-response\"".into()),
            ("Cache-Control".into(), directive.into()),
        ],
    )
    .unwrap()
    .observed_at(Duration::ZERO, now - receipt_age);
    cache
        .put_reader_http(
            cache.begin(lease, track).unwrap(),
            audio.as_slice(),
            |sha, bytes| {
                let mut metadata = response.record([1; 32], [2; 32], sha, bytes).unwrap();
                metadata.binding = binding;
                Ok(metadata)
            },
        )
        .unwrap();
}

fn application_binding() -> ResourceBinding {
    ResourceBinding {
        schema: 2,
        logical: Some([3; 32]),
        host: [4; 32],
        path: [5; 32],
        variant: [6; 32],
    }
}

#[test]
fn private_http_policy_reopens_real_complete_records_without_online_authority() {
    let (sandbox, cache, lease, track) = fixture();
    publish_http_record(
        &cache,
        &lease,
        track,
        "private",
        Some(application_binding()),
        7 * 86400,
    );
    drop(cache);

    let reopened = AudioCache::open_namespace(
        sandbox,
        Arc::new(OnlineStreamAuthority::with_storage_permission(Arc::new(
            PrivateHttpCachePolicy,
        ))),
        1,
        100_000,
    )
    .unwrap();
    let other = reopened.bind(Some(account(2))).unwrap().unwrap();
    assert!(reopened.get_offline(&other, track).unwrap().is_none());
    let lease = reopened.bind(Some(account(1))).unwrap().unwrap();
    assert!(matches!(
        reopened.get(&lease, track),
        Err(CacheError::NoGrant)
    ));
    let hit = reopened.get_offline(&lease, track).unwrap().unwrap();
    assert_eq!(hit.admit().unwrap().as_ref(), structural_mp3());
    reopened.bind(None).unwrap();
    assert!(matches!(hit.admit_file(), Err(CacheError::Cancelled)));
}

#[test]
fn offline_read_retries_while_another_worker_holds_the_cache_gate() {
    use std::{sync::mpsc, thread};

    let (_sandbox, cache, lease, track) = fixture();
    publish_http_record(
        &cache,
        &lease,
        track,
        "private",
        Some(application_binding()),
        100,
    );
    let guard = cache.io().unwrap();
    let (scheduled, started) = mpsc::channel();
    let (completed, result) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(|| {
            scheduled.send(()).unwrap();
            completed.send(cache.get_offline(&lease, track)).unwrap();
        });
        started.recv_timeout(Duration::from_secs(2)).unwrap();
        let while_busy = result.recv_timeout(Duration::from_millis(25));
        drop(guard);
        assert!(matches!(while_busy, Err(mpsc::RecvTimeoutError::Timeout)));
        let hit = result
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(hit.admit().unwrap().as_ref(), structural_mp3());
    });
}

#[test]
fn offline_presence_does_not_authorize_legacy_stale_or_revalidation_only_records() {
    for (directive, binding, receipt_age, expected) in [
        ("private", None, 100, CacheError::NeedsOnline),
        (
            "private, no-cache",
            Some(application_binding()),
            100,
            CacheError::NeedsOnline,
        ),
        (
            "private, must-revalidate, max-age=1",
            Some(application_binding()),
            10,
            CacheError::Expired,
        ),
        (
            "private",
            Some(application_binding()),
            31 * 86400,
            CacheError::Expired,
        ),
    ] {
        let (_sandbox, cache, lease, track) = fixture();
        publish_http_record(&cache, &lease, track, directive, binding, receipt_age);
        assert_eq!(
            cache.presence(&lease, &[track]).unwrap(),
            [Presence::Stored]
        );
        assert_eq!(cache.get_offline(&lease, track).unwrap_err(), expected);
    }
}

#[test]
fn refused_private_http_records_are_fenced_before_worker_and_across_reopen() {
    let (sandbox, cache, lease, track) = fixture();
    publish_http_record(
        &cache,
        &lease,
        track,
        "private, max-age=120",
        Some(application_binding()),
        1,
    );
    let already_prepared = cache.get_offline(&lease, track).unwrap().unwrap();
    let another = ResourceKey::track("102").unwrap();
    let check = cache.begin_online_check(&lease, another).unwrap();
    cache.observe_verified_online(&lease, check).unwrap();
    publish_http_record(
        &cache,
        &lease,
        another,
        "private",
        Some(application_binding()),
        1,
    );
    let unrelated = cache.get_offline(&lease, another).unwrap().unwrap();
    let ticket = cache.fence_playback_refusal(&lease, track).unwrap();
    assert_eq!(
        already_prepared.admit_file().unwrap_err(),
        CacheError::Revoked
    );
    assert!(unrelated.admit_file().is_ok());
    let rebound = cache.bind(Some(account(1))).unwrap().unwrap();
    assert_eq!(
        cache.get_offline(&rebound, track).unwrap_err(),
        CacheError::Revoked
    );
    cache.retire_playback_refusal(ticket).unwrap();
    assert_eq!(
        cache.presence(&rebound, &[track]).unwrap(),
        [Presence::Stored]
    );
    assert_eq!(
        cache.get_offline(&rebound, track).unwrap_err(),
        CacheError::Revoked
    );
    drop(cache);

    let reopened = AudioCache::open_namespace(
        sandbox,
        Arc::new(OnlineStreamAuthority::with_storage_permission(Arc::new(
            PrivateHttpCachePolicy,
        ))),
        1,
        100_000,
    )
    .unwrap();
    let lease = reopened.bind(Some(account(1))).unwrap().unwrap();
    assert_eq!(
        reopened.get_offline(&lease, track).unwrap_err(),
        CacheError::Revoked
    );
}

#[test]
fn durable_network_suspension_survives_retirement_io_failure_in_a_new_process() {
    const CHILD: &str = "KARIN_TEST_SUSPENDED_AUDIO_NAMESPACE";
    if let Some(path) = std::env::var_os(CHILD) {
        let cache = AudioCache::open_namespace(
            Sandbox::reopen(path.into()).unwrap(),
            Arc::new(OnlineStreamAuthority::with_storage_permission(Arc::new(
                PrivateHttpCachePolicy,
            ))),
            1,
            100_000,
        )
        .unwrap();
        let lease = cache.bind(Some(account(1))).unwrap().unwrap();
        let rejected = ResourceKey::track("101").unwrap();
        let unaffected = ResourceKey::track("102").unwrap();
        assert_eq!(
            cache.get_offline(&lease, rejected).unwrap_err(),
            CacheError::Revoked
        );
        assert!(!cache.offline_availability(&lease, rejected).unwrap());
        assert_eq!(
            cache
                .get_offline(&lease, unaffected)
                .unwrap()
                .unwrap()
                .admit()
                .unwrap()
                .as_ref(),
            structural_mp3()
        );
        let lease = cache.bind(Some(account(2))).unwrap().unwrap();
        assert!(cache.offline_availability(&lease, rejected).unwrap());
        return;
    }

    let (sandbox, cache, original, rejected) = fixture();
    let unaffected = ResourceKey::track("102").unwrap();
    let second = cache.bind(Some(account(2))).unwrap().unwrap();
    let check = cache.begin_online_check(&second, rejected).unwrap();
    cache.observe_verified_online(&second, check).unwrap();
    publish_http_record(
        &cache,
        &second,
        rejected,
        "private",
        Some(application_binding()),
        1,
    );
    let lease = cache.bind(Some(account(1))).unwrap().unwrap();
    assert!(matches!(
        cache.begin_network(&original, rejected),
        Err(CacheError::Cancelled)
    ));
    for resource in [rejected, unaffected] {
        let check = cache.begin_online_check(&lease, resource).unwrap();
        cache.observe_verified_online(&lease, check).unwrap();
        publish_http_record(
            &cache,
            &lease,
            resource,
            "private",
            Some(application_binding()),
            1,
        );
    }
    let old_hit = cache.get_offline(&lease, rejected).unwrap().unwrap();
    let unaffected_hit = cache.get_offline(&lease, unaffected).unwrap().unwrap();
    let first = cache.begin_network(&lease, rejected).unwrap().unwrap();
    let overlapping = cache.begin_network(&lease, rejected).unwrap().unwrap();
    assert_eq!(old_hit.admit_file().unwrap_err(), CacheError::Revoked);
    assert!(unaffected_hit.admit_file().is_ok());
    drop(first);
    assert_eq!(
        cache.get_offline(&lease, rejected).unwrap_err(),
        CacheError::Revoked
    );
    drop(overlapping);
    assert!(cache.offline_availability(&lease, rejected).unwrap());

    let request = cache.begin_network(&lease, rejected).unwrap().unwrap();
    let io = cache.io().unwrap();
    request.deny();
    let retirement = cache.fence_playback_refusal(&lease, rejected).unwrap();
    assert_eq!(
        cache.retire_playback_refusal(retirement),
        Err(CacheError::Busy)
    );
    drop(request); // Its final disk slot stays held even after the bounded retry.
    drop(io);
    let path = cache.path(cache.identity(&lease, rejected).unwrap().key());
    assert!(path.join("http").is_file() && path.join("media.bin").is_file());
    assert!(crate::audio_cache::offline::persisted_refusal(&path).unwrap());
    assert_eq!(
        cache.get_offline(&lease, rejected).unwrap_err(),
        CacheError::Revoked
    );
    drop(cache);

    let module = module_path!().split_once("::").unwrap().1;
    let selector = format!(
        "{module}::durable_network_suspension_survives_retirement_io_failure_in_a_new_process"
    );
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &selector, "--test-threads=1"])
        .env(CHILD, &sandbox.path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "child status {:?}: {}",
        result.status,
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
}

#[test]
fn live_publication_can_be_admitted_until_the_remote_guard_observes_denial() {
    let (_sandbox, cache, lease, track) = fixture();
    let request = cache.begin_network(&lease, track).unwrap().unwrap();
    publish_http_record(
        &cache,
        &lease,
        track,
        "private",
        Some(application_binding()),
        1,
    );
    let admitted = cache.get_offline(&lease, track).unwrap().unwrap();
    assert!(admitted.admit_file().is_ok());
    request.deny();
    assert_eq!(admitted.admit_file().unwrap_err(), CacheError::Revoked);
    assert_eq!(
        cache.get_offline(&lease, track).unwrap_err(),
        CacheError::Revoked
    );
    drop(request);
    assert_eq!(
        cache.get_offline(&lease, track).unwrap_err(),
        CacheError::Revoked
    );
}

#[test]
fn withdrawn_sidecar_supports_foreground_lookup_and_restores_within_budget() {
    for enough_space in [true, false] {
        let (_sandbox, cache, lease, track) = fixture();
        publish_http_record(
            &cache,
            &lease,
            track,
            "private",
            Some(application_binding()),
            1,
        );
        let key = cache.identity(&lease, track).unwrap().key();
        let path = cache.path(key);
        let original = fs::read(path.join("http")).unwrap();
        let request = cache.begin_network(&lease, track).unwrap().unwrap();
        cache.exercise_sidecar_fallback(&request);
        assert!(read_http_record(&path).unwrap().is_none());
        assert!(cache.read_suspended_http(key, &path).unwrap().is_some());
        let check = cache.begin_online_check(&lease, track).unwrap();
        let candidate = cache
            .lookup(lease.clone(), check)
            .unwrap()
            .wait(|| true)
            .unwrap();
        assert!(candidate.has_file());
        assert_eq!(
            cache.get_offline(&lease, track).unwrap_err(),
            CacheError::Revoked
        );
        if !enough_space {
            let used = cache.stats().unwrap().bytes;
            cache.0.budget.store(used, Ordering::Release);
        }
        drop(request);
        if enough_space {
            assert_eq!(fs::read(path.join("http")).unwrap(), original);
            assert!(cache.offline_availability(&lease, track).unwrap());
        } else {
            assert!(path.join("media.bin").is_file());
            assert!(!cache.offline_availability(&lease, track).unwrap());
        }
    }
}

#[test]
fn normal_shutdown_releases_only_a_clean_temporary_suspension() {
    for (normal_shutdown, denied) in [(true, false), (true, true), (false, false)] {
        let (_sandbox, cache, lease, track) = fixture();
        publish_http_record(
            &cache,
            &lease,
            track,
            "private",
            Some(application_binding()),
            1,
        );
        let path = cache.path(cache.identity(&lease, track).unwrap().key());
        let request = cache.begin_network(&lease, track).unwrap().unwrap();
        if denied {
            request.deny();
        }
        if normal_shutdown {
            cache.fence_for_shutdown().unwrap();
        } else {
            cache.fence().unwrap();
        }
        assert!(cache.lease().is_none());
        drop(request);
        assert_eq!(
            super::super::offline::persisted_refusal(&path).unwrap(),
            denied || !normal_shutdown
        );
    }
}

#[test]
fn uncertain_record_location_leaves_the_resource_fenced() {
    let (_sandbox, cache, lease, track) = fixture();
    publish_http_record(
        &cache,
        &lease,
        track,
        "private",
        Some(application_binding()),
        1,
    );
    let identity = cache.identity(&lease, track).unwrap();
    let path = cache.path(identity.key());
    let saved = path.with_extension("fixture-original");
    fs::rename(&path, &saved).unwrap();
    std::os::unix::fs::symlink(path.file_name().unwrap(), &path).unwrap();

    let ticket = cache.fence_playback_refusal(&lease, track).unwrap();
    assert_eq!(
        cache.retire_playback_refusal(ticket),
        Err(CacheError::Unavailable)
    );
    fs::remove_file(&path).unwrap();
    fs::rename(saved, &path).unwrap();
    assert_eq!(
        cache.get_offline(&lease, track).unwrap_err(),
        CacheError::Revoked
    );
}

#[test]
fn disabled_budget_still_remembers_network_only_provider_refusal_for_its_account() {
    let sandbox = Sandbox::create(&std::env::temp_dir()).unwrap();
    let audio_root = sandbox.path.join("audio");
    let budget = crate::cache_budget::CacheBudget::new(
        sandbox.path.join("metadata"),
        audio_root.clone(),
        true,
        None,
    )
    .unwrap();
    let cache = AudioCache::open_with_budget(
        audio_root,
        Arc::new(OnlineStreamAuthority::with_storage_permission(Arc::new(
            PrivateHttpCachePolicy,
        ))),
        CachePolicy::default(),
        budget.clone(),
    )
    .unwrap();
    let lease = cache.bind(Some(account(1))).unwrap().unwrap();
    let track = ResourceKey::track("101").unwrap();
    let check = cache.begin_online_check(&lease, track).unwrap();
    cache.observe_verified_online(&lease, check).unwrap();
    publish_http_record(
        &cache,
        &lease,
        track,
        "private, max-age=120",
        Some(application_binding()),
        1,
    );

    budget.configure(false, None).unwrap();
    assert!(matches!(
        cache.begin_online_refusal_check(&lease, track),
        Err(CacheError::Cancelled)
    ));
    let lease = cache.bind(Some(account(1))).unwrap().unwrap();
    assert!(matches!(
        cache.begin_online_check(&lease, track),
        Err(CacheError::Cancelled)
    ));
    assert!(matches!(
        cache.get_offline(&lease, track),
        Err(CacheError::Cancelled)
    ));
    let (identity, sequence) = cache.begin_online_refusal_check(&lease, track).unwrap();
    cache
        .retire_http_refusal(&lease, identity, sequence)
        .unwrap();

    budget.configure(true, None).unwrap();
    let lease = cache.bind(Some(account(1))).unwrap().unwrap();
    assert_eq!(
        cache.presence(&lease, &[track]).unwrap(),
        [Presence::Stored]
    );
    assert!(matches!(
        cache.get_offline(&lease, track),
        Err(CacheError::Revoked)
    ));
}

#[test]
fn private_http_candidate_cannot_bypass_response_or_revalidation() {
    let (_sandbox, cache, lease, track) = fixture();
    let audio = SyntheticAudio::tone(40).unwrap();
    let request = cache.begin(&lease, track).unwrap();
    assert_eq!(request.permit.basis, AdmissionBasis::PrivateHttpCandidate);
    assert_eq!(
        cache.put_reader(request, audio.0.as_slice()),
        Err(CacheError::HttpPolicyRequired)
    );
    // Even a completed online attempt is only a candidate. Neither the
    // ordinary writer nor get() may supply the missing HTTP policy checks.
    let request = cache.begin(&lease, track).unwrap();
    assert_eq!(
        cache.put_reader_before_commit(request, audio.0.as_slice(), || Ok(())),
        Err(CacheError::HttpPolicyRequired)
    );
    assert!(matches!(
        cache.get(&lease, track),
        Err(CacheError::NeedsOnline)
    ));
    assert_eq!(cache.stats().unwrap(), Stats::default());
    let key = cache.identity(&lease, track).unwrap().key();
    assert!(!cache.path(key).exists());
}

#[test]
fn http_publication_binds_atomic_metadata_and_counts_it_in_quota() {
    let (_sandbox, cache, lease, track) = fixture();
    let audio = structural_mp3();
    let expected_sha = hash(&audio);
    let response = policy(audio.len());
    let identity = cache.identity(&lease, track).unwrap();
    let path = cache.path(identity.key());

    for corrupt_checksum in [true, false] {
        cache
            .put_reader_http(
                cache.begin(&lease, track).unwrap(),
                audio.as_slice(),
                |sha256, bytes| {
                    assert_eq!(sha256, expected_sha);
                    assert_eq!(bytes, audio.len() as u64);
                    // No completed record is visible before the response
                    // policy and exact observed payload are admitted together.
                    assert!(!path.exists());
                    response
                        .record([1; 32], [2; 32], sha256, bytes)
                        .map_err(|_| CacheError::InvalidInput)
                },
            )
            .unwrap();

        let mut names = fs::read_dir(&path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["header", "http", "media.bin"]);
        let metadata = read_http_record(&path).unwrap().unwrap();
        assert_eq!(metadata.sha256, expected_sha);
        assert_eq!(metadata.bytes, audio.len() as u64);
        assert!(metadata.directives.no_cache && metadata.directives.must_revalidate);
        let actual = fs::read_dir(&path)
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap().len())
            .sum::<u64>();
        assert_eq!(
            cache.stats().unwrap(),
            Stats {
                bytes: actual,
                entries: 1,
            }
        );
        assert_eq!(
            actual,
            HEADER as u64 + audio.len() as u64 + metadata.encode().unwrap().len() as u64
        );
        assert!(matches!(
            cache.get(&lease, track),
            Err(CacheError::NeedsOnline)
        ));
        assert!(
            read_record(&path, identity.key(), Some(identity.scope()), None)
                .unwrap()
                .is_some()
        );

        let mut corrupted = metadata.clone();
        corrupted.sha256[0] ^= 1;
        let mut encoded = if corrupt_checksum {
            metadata.encode().unwrap()
        } else {
            // A valid metadata-envelope checksum must not hide a policy
            // sidecar that is bound to different audio bytes.
            corrupted.encode().unwrap()
        };
        if corrupt_checksum {
            encoded[8] ^= 1;
        }
        fs::write(path.join("http"), encoded).unwrap();
        assert!(
            read_record(&path, identity.key(), Some(identity.scope()), None)
                .unwrap()
                .is_none()
        );
        assert!(!path.exists());
        assert_eq!(cache.stats().unwrap(), Stats::default());
    }
}

#[test]
fn private_http_publication_rejects_non_mp3_even_when_headers_and_length_match() {
    for bytes in [
        b"<!doctype html><html>upstream error labeled audio/mpeg</html>".to_vec(),
        b"ID3\x04\0\0\0\0\0\0".to_vec(),
        structural_mp3()[..833].to_vec(),
    ] {
        let (_sandbox, cache, lease, track) = fixture();
        let response = policy(bytes.len());
        assert_eq!(
            cache.put_reader_http(
                cache.begin(&lease, track).unwrap(),
                bytes.as_slice(),
                |sha256, length| {
                    response
                        .record([1; 32], [2; 32], sha256, length)
                        .map_err(|_| CacheError::HttpPolicyRequired)
                }
            ),
            Err(CacheError::InvalidInput)
        );
        assert_eq!(cache.stats().unwrap(), Stats::default());
        let identity = cache.identity(&lease, track).unwrap();
        assert!(!cache.path(identity.key()).exists());
        assert!(
            fs::read_dir(&cache.0.sandbox.path)
                .unwrap()
                .all(|entry| entry.unwrap().file_name() == ".lock")
        );
    }
}
