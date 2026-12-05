// SPDX-License-Identifier: GPL-3.0-or-later
//! Original generated audio and explicit fake grants exercise the production
//! selection/fill/player boundary. These fixtures establish no service rights.

use super::*;
use crate::{
    audio_cache::{
        CachePolicy, MissingStorageContract, OnlineStreamAuthority,
        test_support::SyntheticAuthority,
    },
    cache::AccountScope,
    playback::{PlaybackController, PlaybackOutput, PlaybackSnapshot, PlaybackState},
};
use gstreamer::{self as gst, prelude::*};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "karin-cache-bridge-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn media() -> Vec<u8> {
    static MEDIA: OnceLock<Vec<u8>> = OnceLock::new();
    MEDIA.get_or_init(|| {
        gst::init().unwrap();
        let directory = Directory::new();
        let path = directory.0.join("original.mp3");
        let pipeline = gst::parse::launch("audiotestsrc num-buffers=300 samplesperbuffer=441 volume=0.01 ! audioconvert ! audio/x-raw,rate=44100,channels=1 ! lamemp3enc target=bitrate bitrate=128 cbr=true ! xingmux ! filesink name=output").unwrap().downcast::<gst::Pipeline>().unwrap();
        pipeline.by_name("output").unwrap().set_property("location", path.to_str().unwrap());
        pipeline.set_state(gst::State::Playing).unwrap();
        let completed = pipeline.bus().unwrap().timed_pop_filtered(gst::ClockTime::from_seconds(8), &[gst::MessageType::Eos, gst::MessageType::Error]);
        pipeline.set_state(gst::State::Null).unwrap();
        assert!(completed.is_some_and(|message| matches!(message.view(), gst::MessageView::Eos(_))));
        fs::read(path).unwrap()
    }).clone()
}

type LookupBarrier = Arc<Mutex<Option<(AudioCache, u64)>>>;

struct Http {
    origin: String,
    media_requests: Arc<AtomicUsize>,
    media_get_requests: Arc<AtomicUsize>,
    descriptor_version: Arc<AtomicUsize>,
    delivery_requests: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    lookup_barrier: LookupBarrier,
    server: Option<thread::JoinHandle<()>>,
}
impl Http {
    fn new(body: Vec<u8>, status: u16, extra_headers: &str) -> Self {
        Self::with_account(body, status, extra_headers, 1234)
    }
    fn with_account(body: Vec<u8>, status: u16, extra_headers: &str, account: u64) -> Self {
        Self::with_delivery_profile(body, status, extra_headers, account, false)
    }
    fn with_delivery_profile(
        body: Vec<u8>,
        status: u16,
        extra_headers: &str,
        account: u64,
        clock_profile: bool,
    ) -> Self {
        let extra_headers = extra_headers.to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        let media_requests = Arc::new(AtomicUsize::new(0));
        let media_get_requests = Arc::new(AtomicUsize::new(0));
        let descriptor_version = Arc::new(AtomicUsize::new(0));
        let delivery_requests = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let lookup_barrier: LookupBarrier = Arc::new(Mutex::new(None));
        let server = {
            let origin = origin.clone();
            let media_requests = media_requests.clone();
            let media_get_requests = media_get_requests.clone();
            let descriptor_version = descriptor_version.clone();
            let delivery_requests = delivery_requests.clone();
            let stop = stop.clone();
            let lookup_barrier = lookup_barrier.clone();
            thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    let (mut stream, _) = match listener.accept() {
                        Ok(value) => value,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                            continue;
                        }
                        Err(_) => panic!("synthetic HTTP accept failed"),
                    };
                    stream
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        let mut byte = [0];
                        stream.read_exact(&mut byte).unwrap();
                        request.push(byte[0]);
                        assert!(request.len() < 8192);
                    }
                    let request = String::from_utf8(request).unwrap();
                    let path = request.split_whitespace().nth(1).unwrap();
                    let lower = request.to_ascii_lowercase();
                    let (code, mime, headers, response) = if path == "/account/status" {
                        (200, "application/json", "", format!(r#"{{"result":{{"account":{{"uid":{account},"displayName":"Synthetic account"}}}}}}"#).into_bytes())
                    } else if path == "/tracks/123/download-info" {
                        delivery_requests.fetch_add(1, Ordering::AcqRel);
                        let barrier = lookup_barrier.lock().unwrap().take();
                        if let Some((cache, previous)) = barrier {
                            // The pinned-FD/Clear test needs an actually ready
                            // local selection. Order this one HTTP response
                            // after its worker has published the message; normal
                            // playback remains nonblocking and other fixtures
                            // retain their fast-network/contention behavior.
                            let deadline = Instant::now() + Duration::from_secs(8);
                            while cache.0.lookup_publications.load(Ordering::Acquire) == previous {
                                assert!(
                                    Instant::now() < deadline,
                                    "cache selection was not published before the bounded fixture response"
                                );
                                thread::yield_now();
                            }
                        } else {
                            // A small loopback delay models an ordinary request;
                            // it is not a guarantee that a cache worker is ready.
                            thread::sleep(Duration::from_millis(15));
                        }
                        let offer = if clock_profile {
                            format!(
                                r#"{{"result":[{{"codec":"mp3","preview":false,"bitrateInKbps":192,"downloadInfoUrl":"{origin}download-info/cache/original"}}]}}"#
                            )
                        } else {
                            format!(
                                r#"{{"result":[{{"codec":"mp3","preview":false,"downloadInfoUrl":"{origin}download-info/original"}}]}}"#
                            )
                        };
                        (200, "application/json", "", offer.into_bytes())
                    } else if path == "/download-info/original"
                        || path == "/download-info/cache/original"
                    {
                        assert!(!lower.contains("authorization:") && !lower.contains("cookie:"));
                        let descriptor = if clock_profile {
                            let version = descriptor_version.load(Ordering::Acquire);
                            format!("<download-info><host>s268myt.storage.yandex.net</host><path>/original/replica-{version}/track.mp3</path><ts>000592c073d58600</ts><s>synthetic-value</s></download-info>").into_bytes()
                        } else {
                            b"<download-info><host>s268myt.storage.yandex.net</host><path>/original/track.mp3</path><ts>000592c073d58600</ts><s>synthetic-value</s></download-info>".to_vec()
                        };
                        (200, "application/xml", "", descriptor)
                    } else if path.starts_with("/get-mp3/") {
                        media_requests.fetch_add(1, Ordering::AcqRel);
                        if request.starts_with("GET ") {
                            media_get_requests.fetch_add(1, Ordering::AcqRel);
                        }
                        assert!(!lower.contains("authorization:") && !lower.contains("cookie:"));
                        (status, "audio/mpeg", extra_headers.as_str(), body.clone())
                    } else {
                        (404, "text/plain", "", Vec::new())
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {code} Fixture\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n",
                        response.len()
                    );
                    let _ = stream.write_all(&response);
                }
            })
        };
        Self {
            origin,
            media_requests,
            media_get_requests,
            descriptor_version,
            delivery_requests,
            stop,
            lookup_barrier,
            server: Some(server),
        }
    }
    fn resolver(&self) -> StreamResolver {
        StreamResolver::for_test(&self.origin, &self.origin, &self.origin)
    }
    fn select(&self, cache: &AudioCache, lease: &Lease) -> Selection {
        let service = MusicService::for_test(&self.origin);
        let token = token();
        service.account(&token).unwrap();
        resolve(
            self.resolver(),
            &service,
            &token,
            "123",
            &DeliveryCancellation::new(),
            Some((cache.clone(), lease.clone())),
        )
        .unwrap()
    }
    fn select_ready(&self, cache: &AudioCache, lease: &Lease) -> Selection {
        self.order_next_response_after_lookup(cache);
        self.select(cache, lease)
    }

    fn order_next_response_after_lookup(&self, cache: &AudioCache) {
        // Retire the previous job before arming a signal for the *next* lookup.
        // A hit worker stays running until admission/LRU, so running=false is
        // only this precondition and must never be used as the ready signal.
        let deadline = Instant::now() + Duration::from_secs(8);
        while cache.0.lookup_running.load(Ordering::Acquire) {
            assert!(
                Instant::now() < deadline,
                "previous cache lookup did not retire"
            );
            thread::yield_now();
        }
        let previous = cache.0.lookup_publications.load(Ordering::Acquire);
        *self.lookup_barrier.lock().unwrap() = Some((cache.clone(), previous));
    }

    fn requested(&self) -> usize {
        self.media_requests.load(Ordering::Acquire)
    }
}
impl Drop for Http {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.server.take().unwrap().join().unwrap();
    }
}
fn token() -> AccessToken {
    AccessToken::for_test("synthetic-cache-token", Duration::from_secs(300))
}
fn scope() -> AccountScope {
    AccountScope::from_account_id("1234").unwrap()
}
fn key() -> ResourceKey {
    ResourceKey::track("123").unwrap()
}
fn store(directory: &Directory) -> (AudioCache, Lease, Arc<SyntheticAuthority>) {
    let authority = Arc::new(SyntheticAuthority::default());
    authority.allow(&scope(), &key());
    let cache = AudioCache::open(
        directory.0.join("audio"),
        authority.clone(),
        CachePolicy::default(),
    )
    .unwrap();
    let lease = cache.bind(Some(scope())).unwrap().unwrap();
    (cache, lease, authority)
}
fn wait(
    player: &PlaybackController,
    predicate: impl Fn(&PlaybackSnapshot) -> bool,
) -> PlaybackSnapshot {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let snapshot = player.snapshot();
        if predicate(&snapshot) {
            return snapshot;
        }
        assert_ne!(
            snapshot.state,
            PlaybackState::Error,
            "fixed native failure: {:?}",
            snapshot.last_error
        );
        assert!(
            Instant::now() < deadline,
            "native state timed out: {:?}",
            snapshot.state
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_or_error(
    player: &PlaybackController,
    predicate: impl Fn(&PlaybackSnapshot) -> bool,
) -> PlaybackSnapshot {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let snapshot = player.snapshot();
        if predicate(&snapshot) || snapshot.state == PlaybackState::Error {
            return snapshot;
        }
        assert!(Instant::now() < deadline, "native preparation timed out");
        thread::sleep(Duration::from_millis(10));
    }
}

fn shutdown(player: &PlaybackController) {
    player.shutdown();
    let deadline = Instant::now() + Duration::from_secs(8);
    while player.snapshot().worker_running {
        assert!(
            Instant::now() < deadline,
            "native worker shutdown timed out"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// Exercise the existing player and the independent whole-response downloader.
/// The original MP3 is fetched by each client once on a miss; publication does
/// not wait for the three-second native playback to reach EOS.
fn cache_from_playback(selection: Selection) -> Result<(), CacheError> {
    let Selection { source, fill } = selection;
    let fill = fill.expect("independently admitted whole-resource download");
    let player = PlaybackController::new(PlaybackOutput::Fakesink).unwrap();
    player.prepare(source).unwrap();
    let prepared = wait_or_error(&player, |s| s.state == PlaybackState::Ready);
    if prepared.state == PlaybackState::Ready {
        player.play().unwrap();
        wait_or_error(&player, |s| {
            s.state == PlaybackState::Playing && !s.playing_time.is_zero()
        });
    }
    // A refused response can fail native preparation, but it cannot make a
    // background cache request publish unsupported or incomplete bytes.
    let result = fill.run();
    shutdown(&player);
    result
}

#[test]
fn production_resolution_fill_hit_restart_and_current_session_admission() {
    let directory = Directory::new();
    let http = Http::new(media(), 200, "");
    let (cache, lease, authority) = store(&directory);
    let service = MusicService::for_test(&http.origin);
    let token = token();
    service.account(&token).unwrap();
    let first = resolve(
        http.resolver(),
        &service,
        &token,
        "123",
        &DeliveryCancellation::new(),
        Some((cache.clone(), lease.clone())),
    )
    .unwrap();
    assert!(!first.source.is_cached());
    assert_eq!(http.requested(), 0);
    cache_from_playback(first).unwrap();
    assert_eq!(http.requested(), 2);
    assert_eq!(cache.stats().unwrap().entries, 1);
    http.order_next_response_after_lookup(&cache);
    let second = resolve(
        http.resolver(),
        &service,
        &token,
        "123",
        &DeliveryCancellation::new(),
        Some((cache.clone(), lease)),
    )
    .unwrap();
    assert!(second.source.is_cached() && second.fill.is_none());
    assert_eq!(
        http.delivery_requests.load(Ordering::Acquire),
        2,
        "fresh streaming admission on each hit"
    );
    assert_eq!(http.requested(), 2);
    drop(second);
    // The successful hit schedules deferred LRU work which still legitimately
    // owns the namespace. Await that owner before asserting a process reopen;
    // do not retry or weaken the namespace lock itself.
    let cleanup = Instant::now() + Duration::from_secs(2);
    while cache.0.lookup_running.load(Ordering::Acquire) {
        assert!(Instant::now() < cleanup, "cache lookup cleanup timed out");
        thread::yield_now();
    }
    drop(cache);
    let reopened = AudioCache::open(
        directory.0.join("audio"),
        authority.clone(),
        CachePolicy::default(),
    )
    .unwrap();
    let lease = reopened.bind(Some(scope())).unwrap().unwrap();
    assert!(http.select_ready(&reopened, &lease).source.is_cached());
    let key = ResourceKey::track("123").unwrap();
    assert!(matches!(
        reopened.get_offline(&lease, key),
        Err(CacheError::NeedsOnline)
    ));
    assert!(
        !reopened.offline_playable(&lease, key),
        "HTTP presence is not offline permission"
    );
    let other = reopened
        .bind(Some(AccountScope::from_account_id("9999").unwrap()))
        .unwrap()
        .unwrap();
    let selection = resolve(
        http.resolver(),
        &service,
        &token,
        "123",
        &DeliveryCancellation::new(),
        Some((reopened.clone(), other)),
    )
    .unwrap();
    assert!(!selection.source.is_cached() && selection.fill.is_none());
    assert!(
        resolve(
            http.resolver(),
            &service,
            &AccessToken::for_test("expired", Duration::ZERO),
            "123",
            &DeliveryCancellation::new(),
            None
        )
        .is_err()
    );
    assert_eq!(http.requested(), 2);
}

#[test]
fn a_fresh_cached_offer_keeps_its_selected_bitrate_in_the_player() {
    use crate::playback::{PlaybackBitrate, PlaybackFormat, PlaybackSourceKind};

    let directory = Directory::new();
    let http = Http::with_delivery_profile(
        media(),
        200,
        "Cache-Control: private, max-age=3600\r\n",
        1234,
        true,
    );
    let cache = AudioCache::open(
        directory.0.join("audio"),
        Arc::new(OnlineStreamAuthority::with_storage_permission(Arc::new(
            crate::audio_cache::PrivateHttpCachePolicy,
        ))),
        CachePolicy::default(),
    )
    .unwrap();
    let lease = cache.bind(Some(scope())).unwrap().unwrap();
    cache_from_playback(http.select(&cache, &lease)).unwrap();
    let cached = http.select_ready(&cache, &lease);
    assert!(cached.source.is_cached());
    let player = PlaybackController::new(PlaybackOutput::Fakesink).unwrap();
    player.prepare(cached.source).unwrap();
    let ready = wait(&player, |snapshot| snapshot.state == PlaybackState::Ready);
    assert_eq!(ready.source_kind, PlaybackSourceKind::CachedFile);
    assert_eq!(
        ready.format,
        Some(PlaybackFormat::Mp3(Some(PlaybackBitrate::Selected(192))))
    );
    shutdown(&player);
    assert_eq!(http.requested(), 2);
}

#[test]
fn refused_fresh_record_needs_positive_cdn_validation_before_local_access_returns() {
    let directory = Directory::new();
    let http = Http::with_delivery_profile(
        media(),
        200,
        "Cache-Control: private, max-age=3600\r\nETag: \"same-original-audio\"\r\n",
        1234,
        true,
    );
    let cache = AudioCache::open(
        directory.0.join("audio"),
        Arc::new(OnlineStreamAuthority::with_storage_permission(Arc::new(
            crate::audio_cache::PrivateHttpCachePolicy,
        ))),
        CachePolicy::default(),
    )
    .unwrap();
    let lease = cache.bind(Some(scope())).unwrap().unwrap();
    cache_from_playback(http.select(&cache, &lease)).unwrap();
    let initial = http.requested();
    assert!(cache.offline_playable(&lease, key()));
    assert_eq!(
        http.requested(),
        initial,
        "local admission never uses the transport"
    );

    let refusal = cache.begin_online_check(&lease, key()).unwrap();
    cache
        .retire_http_refusal(&lease, refusal.identity, refusal.sequence)
        .unwrap();
    assert_eq!(
        cache.get_offline(&lease, key()).unwrap_err(),
        CacheError::Revoked
    );
    let recovered = http.select_ready(&cache, &lease);
    assert!(recovered.source.is_cached());
    drop(recovered);
    let deadline = Instant::now() + Duration::from_secs(8);
    while !cache.lookup_settled_for_test() {
        assert!(
            Instant::now() < deadline,
            "validated policy publication must finish"
        );
        thread::yield_now();
    }
    assert!(cache.offline_playable(&lease, key()));
    assert_eq!(
        http.requested(),
        initial + 1,
        "the prior refusal forces a fresh CDN check"
    );
    assert_eq!(http.media_get_requests.load(Ordering::Acquire), 2);
}

#[test]
fn disabled_automatic_fill_preserves_network_playback_and_existing_hits() {
    let directory = Directory::new();
    let http = Http::new(media(), 200, "");
    let (cache, lease, _) = store(&directory);
    let service = MusicService::for_test(&http.origin);
    let token = token();
    service.account(&token).unwrap();
    let select = |allow_fill| {
        resolve_with_policy(
            http.resolver(),
            &service,
            &token,
            "123",
            &DeliveryCancellation::new(),
            Some((cache.clone(), lease.clone())),
            OnlineCachePolicy::Reuse { fill: allow_fill },
        )
        .unwrap()
    };

    let miss = select(false);
    assert!(!miss.source.is_cached() && miss.fill.is_none());
    assert_eq!(cache.stats().unwrap().entries, 0);
    assert_eq!(http.requested(), 0);
    cache_from_playback(select(true)).unwrap();
    assert_eq!(cache.stats().unwrap().entries, 1);

    http.order_next_response_after_lookup(&cache);
    let hit = select(false);
    assert!(hit.source.is_cached() && hit.fill.is_none());
    assert_eq!(http.requested(), 2);
}

#[test]
fn missing_contract_has_no_media_request_or_storage_write() {
    let directory = Directory::new();
    let http = Http::new(media(), 200, "");
    let cache = AudioCache::open(
        directory.0.join("audio"),
        Arc::new(MissingStorageContract),
        CachePolicy::default(),
    )
    .unwrap();
    let lease = cache.bind(Some(scope())).unwrap().unwrap();
    let selection = http.select(&cache, &lease);
    assert!(!selection.source.is_cached() && selection.fill.is_none());
    assert_eq!(http.requested(), 0);
    assert_eq!(cache.stats().unwrap().entries, 0);
}

#[test]
fn online_resolution_does_not_create_an_independent_storage_permission() {
    let directory = Directory::new();
    let http = Http::new(media(), 200, "");
    let service = MusicService::for_test(&http.origin);
    let token = token();
    service.account(&token).unwrap();

    let cache = AudioCache::open(
        directory.0.join("audio"),
        Arc::new(OnlineStreamAuthority::default()),
        CachePolicy::default(),
    )
    .unwrap();
    let lease = cache.bind(Some(scope())).unwrap().unwrap();
    assert!(matches!(cache.get(&lease, key()), Err(CacheError::NoGrant)));

    let selection = resolve(
        http.resolver(),
        &service,
        &token,
        "123",
        &DeliveryCancellation::new(),
        Some((cache.clone(), lease.clone())),
    )
    .unwrap();
    assert!(!selection.source.is_cached() && selection.fill.is_none());
    assert_eq!(cache.stats().unwrap().entries, 0);
    assert_eq!(http.requested(), 0);
    assert!(matches!(cache.get(&lease, key()), Err(CacheError::NoGrant)));
}

#[test]
fn independently_permitted_media_requires_fresh_online_resolution_after_reopen() {
    let directory = Directory::new();
    let http = Http::new(media(), 200, "");
    let service = MusicService::for_test(&http.origin);
    let token = token();
    service.account(&token).unwrap();
    let permission = Arc::new(SyntheticAuthority::default());
    permission.allow(&scope(), &key());
    let cache = AudioCache::open(
        directory.0.join("audio"),
        Arc::new(OnlineStreamAuthority::with_storage_permission(permission)),
        CachePolicy::default(),
    )
    .unwrap();
    let lease = cache.bind(Some(scope())).unwrap().unwrap();
    assert!(matches!(cache.get(&lease, key()), Err(CacheError::NoGrant)));

    let first = resolve(
        http.resolver(),
        &service,
        &token,
        "123",
        &DeliveryCancellation::new(),
        Some((cache.clone(), lease.clone())),
    )
    .unwrap();
    assert!(!first.source.is_cached());
    cache_from_playback(first).unwrap();
    assert_eq!(cache.stats().unwrap().entries, 1);
    assert_eq!(http.requested(), 2);

    http.order_next_response_after_lookup(&cache);
    let hit = resolve(
        http.resolver(),
        &service,
        &token,
        "123",
        &DeliveryCancellation::new(),
        Some((cache.clone(), lease)),
    )
    .unwrap();
    assert!(hit.source.is_cached() && hit.fill.is_none());
    assert_eq!(
        http.requested(),
        2,
        "a local hit must not fetch additional media"
    );
    drop(hit);
    // Successful selection schedules optional LRU I/O. Reopen only after that
    // live owner has actually completed, without retrying namespace acquisition.
    let cleanup = Instant::now() + Duration::from_secs(2);
    while cache.0.lookup_running.load(Ordering::Acquire) {
        assert!(Instant::now() < cleanup, "cache lookup cleanup timed out");
        thread::yield_now();
    }
    drop(cache);

    // Recreate all admission inputs, not just the filesystem handle. This is a
    // namespace reopen test; the native fixture also recreates the application.
    // The explicit permission applies only to our original generated media.
    let permission = Arc::new(SyntheticAuthority::default());
    permission.allow(&scope(), &key());
    let reopened = AudioCache::open(
        directory.0.join("audio"),
        Arc::new(OnlineStreamAuthority::with_storage_permission(permission)),
        CachePolicy::default(),
    )
    .unwrap();
    let lease = reopened.bind(Some(scope())).unwrap().unwrap();
    assert!(matches!(
        reopened.get(&lease, key()),
        Err(CacheError::NoGrant)
    ));
    let fresh_service = MusicService::for_test(&http.origin);
    assert!(
        resolve(
            http.resolver(),
            &fresh_service,
            &token,
            "123",
            &DeliveryCancellation::new(),
            Some((reopened.clone(), lease.clone())),
        )
        .is_err(),
        "retained bytes do not authenticate a new MusicService session"
    );
    assert_eq!(http.requested(), 2);
    fresh_service.account(&token).unwrap();
    http.order_next_response_after_lookup(&reopened);
    let hit_after_restart = resolve(
        http.resolver(),
        &fresh_service,
        &token,
        "123",
        &DeliveryCancellation::new(),
        Some((reopened.clone(), lease)),
    )
    .unwrap();
    assert!(hit_after_restart.source.is_cached());
    assert_eq!(http.requested(), 2);
    assert_eq!(
        http.delivery_requests.load(Ordering::Acquire),
        3,
        "every attempted local reuse must refresh the streaming source"
    );

    // A cache entry never authorizes another account.
    let other = reopened
        .bind(Some(AccountScope::from_account_id("9999").unwrap()))
        .unwrap()
        .unwrap();
    let mismatch = resolve(
        http.resolver(),
        &fresh_service,
        &token,
        "123",
        &DeliveryCancellation::new(),
        Some((reopened, other)),
    )
    .unwrap();
    assert!(!mismatch.source.is_cached() && mismatch.fill.is_none());
}

#[test]
fn cleared_and_invalidated_sessions_retire_previous_online_admission_before_transport() {
    for invalidate_token in [false, true] {
        let directory = Directory::new();
        let http = Http::new(media(), 200, "");
        let service = MusicService::for_test(&http.origin);
        let token = token();
        service.account(&token).unwrap();
        let permission = Arc::new(SyntheticAuthority::default());
        permission.allow(&scope(), &key());
        let cache = AudioCache::open(
            directory.0.join("audio"),
            Arc::new(OnlineStreamAuthority::with_storage_permission(permission)),
            CachePolicy::default(),
        )
        .unwrap();
        let lease = cache.bind(Some(scope())).unwrap().unwrap();
        let first = resolve(
            http.resolver(),
            &service,
            &token,
            "123",
            &DeliveryCancellation::new(),
            Some((cache.clone(), lease.clone())),
        )
        .unwrap();
        cache_from_playback(first).unwrap();
        http.order_next_response_after_lookup(&cache);
        let selection = resolve(
            http.resolver(),
            &service,
            &token,
            "123",
            &DeliveryCancellation::new(),
            Some((cache.clone(), lease.clone())),
        )
        .unwrap();
        assert!(selection.source.is_cached() && selection.fill.is_none());
        let pending_hit = cache.get(&lease, key()).unwrap().unwrap();
        if invalidate_token {
            token.invalidate();
        } else {
            service.clear_session();
        }
        assert!(
            resolve(
                http.resolver(),
                &service,
                &token,
                "123",
                &DeliveryCancellation::new(),
                Some((cache.clone(), lease.clone())),
            )
            .is_err()
        );
        assert!(matches!(cache.get(&lease, key()), Err(CacheError::NoGrant)));
        assert!(matches!(pending_hit.admit(), Err(CacheError::Revoked)));
        assert_eq!(http.delivery_requests.load(Ordering::Acquire), 2);
        assert_eq!(http.requested(), 2);
        assert_eq!(cache.stats().unwrap().entries, 1);
    }
}

#[test]
fn validated_foreign_account_cannot_retire_the_current_cache_admission() {
    let directory = Directory::new();
    let http = Http::new(media(), 200, "");
    let service = MusicService::for_test(&http.origin);
    let token = token();
    service.account(&token).unwrap();
    let permission = Arc::new(SyntheticAuthority::default());
    permission.allow(&scope(), &key());
    let cache = AudioCache::open(
        directory.0.join("audio"),
        Arc::new(OnlineStreamAuthority::with_storage_permission(permission)),
        CachePolicy::default(),
    )
    .unwrap();
    let lease = cache.bind(Some(scope())).unwrap().unwrap();
    let first = resolve(
        http.resolver(),
        &service,
        &token,
        "123",
        &DeliveryCancellation::new(),
        Some((cache.clone(), lease.clone())),
    )
    .unwrap();
    cache_from_playback(first).unwrap();
    let hit = cache.get(&lease, key()).unwrap().unwrap();

    let foreign = Http::with_account(media(), 200, "", 9999);
    let foreign_service = MusicService::for_test(&foreign.origin);
    let foreign_token =
        AccessToken::for_test("synthetic-foreign-account-token", Duration::from_secs(300));
    foreign_service.account(&foreign_token).unwrap();
    let selection = resolve(
        foreign.resolver(),
        &foreign_service,
        &foreign_token,
        "123",
        &DeliveryCancellation::new(),
        Some((cache.clone(), lease.clone())),
    )
    .unwrap();
    assert!(!selection.source.is_cached() && selection.fill.is_none());
    assert!(cache.get(&lease, key()).unwrap().is_some());
    hit.admit().unwrap();
    assert_eq!(http.requested(), 2);
    assert_eq!(foreign.requested(), 0);
}

#[test]
fn pending_hit_is_fenced_at_final_admission_by_clear_and_revocation() {
    for revoked in [false, true] {
        let directory = Directory::new();
        let http = Http::new(media(), 200, "");
        let (cache, lease, authority) = store(&directory);
        cache_from_playback(http.select(&cache, &lease)).unwrap();
        let selected = http.select_ready(&cache, &lease);
        assert!(selected.source.is_cached());
        if revoked {
            authority.deny(&scope(), &key());
        } else {
            cache.clear().unwrap();
        }
        assert!(!selected.source.admit_cache_or_online().is_cached());
        assert_eq!(http.requested(), 2);
    }
}

#[test]
fn cancelled_or_revoked_fill_does_not_fetch_or_publish() {
    for cancelled in [false, true] {
        let directory = Directory::new();
        let http = Http::new(media(), 200, "");
        let (cache, lease, authority) = store(&directory);
        let fill = http.select(&cache, &lease).fill.unwrap();
        if cancelled {
            fill.cancellation().cancel();
        } else {
            authority.deny(&scope(), &key());
        }
        assert!(fill.run().is_err());
        assert_eq!(http.requested(), 0);
        assert_eq!(cache.stats().unwrap().entries, 0);
    }
}

#[test]
fn rejected_http_copies_leave_online_source_and_no_record() {
    for (status, headers) in [
        (403, ""),
        (302, "Location: /get-mp3/other\r\n"),
        (206, ""),
        (200, "Cache-Control: private, no-store\r\n"),
        (200, "Content-Range: bytes 0-5/20\r\n"),
        (200, "Content-Encoding: gzip\r\n"),
        (200, "Content-Type: text/html\r\n"),
    ] {
        let directory = Directory::new();
        let http = Http::new(media(), status, headers);
        let (cache, lease, _) = store(&directory);
        let selection = http.select(&cache, &lease);
        assert!(!selection.source.is_cached());
        assert!(cache_from_playback(selection).is_err());
        assert_eq!(
            http.requested(),
            2,
            "one player request and one independent cache request, without redirects or media retries"
        );
        assert_eq!(cache.stats().unwrap().entries, 0);
    }
}

#[test]
fn complete_206_representation_is_downloaded_once_and_reused_as_a_local_file() {
    use crate::audio_cache::licensed::{LicensedResource, LicensedResourceAuthority};
    let directory = Directory::new();
    let original = media();
    let expected_sha: [u8; 32] = ring::digest::digest(&ring::digest::SHA256, &original)
        .as_ref()
        .try_into()
        .unwrap();
    let length = original.len();
    let headers = format!("Content-Range: bytes 0-{}/{length}\r\n", length - 1);
    let http = Http::new(original.clone(), 206, &headers);
    // The test authors created these exact bytes and dedicate this test audio
    // to CC0-1.0. HTTP 206 itself supplies no storage permission.
    let resource = LicensedResource::cc0(&scope(), key(), expected_sha, length as u64).unwrap();
    let permission = Arc::new(LicensedResourceAuthority::new(vec![resource]).unwrap());
    let cache = AudioCache::open(
        directory.0.join("audio"),
        Arc::new(OnlineStreamAuthority::with_storage_permission(permission)),
        CachePolicy::default(),
    )
    .unwrap();
    let lease = cache.bind(Some(scope())).unwrap().unwrap();
    cache_from_playback(http.select(&cache, &lease)).unwrap();
    assert_eq!(
        http.requested(),
        2,
        "one native GET and one independent whole download"
    );
    assert_eq!(cache.stats().unwrap().entries, 1);
    let hit = cache.get(&lease, key()).unwrap().unwrap();
    let mut file = hit.admit_file().unwrap().as_ref().try_clone().unwrap();
    let mut cached = Vec::new();
    file.read_to_end(&mut cached).unwrap();
    assert_eq!(cached, original);
    assert_eq!(
        ring::digest::digest(&ring::digest::SHA256, &cached).as_ref(),
        expected_sha.as_slice()
    );
    let selected = http.select_ready(&cache, &lease);
    assert!(selected.source.is_cached() && selected.fill.is_none());
    let player = PlaybackController::new(PlaybackOutput::Fakesink).unwrap();
    player
        .prepare(selected.source.admit_cache_or_online())
        .unwrap();
    wait(&player, |s| s.state == PlaybackState::Ready);
    player.play().unwrap();
    wait(&player, |s| {
        s.state == PlaybackState::Playing && !s.playing_time.is_zero()
    });
    shutdown(&player);
    assert_eq!(
        http.requested(),
        2,
        "repeat playback must stay on the verified inode"
    );
}

#[test]
fn cached_mp3_uses_existing_player_and_survives_active_clear() {
    let directory = Directory::new();
    let http = Http::new(media(), 200, "");
    let (cache, lease, _) = store(&directory);
    cache_from_playback(http.select(&cache, &lease)).unwrap();
    let selected = http.select_ready(&cache, &lease);
    assert!(selected.source.is_cached());
    assert!(!format!("{:?}", selected.source).contains("original"));
    let player = PlaybackController::new(PlaybackOutput::Fakesink).unwrap();
    player
        .prepare(selected.source.admit_cache_or_online())
        .unwrap();
    wait(&player, |s| s.state == PlaybackState::Ready);
    player.play().unwrap();
    wait(&player, |s| {
        s.state == PlaybackState::Playing && s.playing_time > Duration::from_millis(40)
    });
    cache.clear().unwrap();
    assert_eq!(cache.stats().unwrap().bytes, 0);
    player.pause().unwrap();
    wait(&player, |s| s.state == PlaybackState::Paused);
    player.set_volume(0.2).unwrap();
    wait(&player, |s| (s.volume - 0.2).abs() < 0.001);
    player.seek(Duration::from_secs(1)).unwrap();
    wait(&player, |s| {
        s.position.is_some_and(|p| p >= Duration::from_millis(900))
    });
    player.resume().unwrap();
    wait(&player, |s| s.state == PlaybackState::Ended);
    assert_eq!(
        http.requested(),
        2,
        "active pinned inode, no additional remote playback"
    );
    player.stop().unwrap();
    wait(&player, |s| s.state == PlaybackState::Stopped);
    player.shutdown();
    wait(&player, |s| !s.worker_running);
}

#[test]
fn pending_native_admission_and_bad_decoder_fall_back_once() {
    for clear_before_worker in [false, true] {
        let directory = Directory::new();
        let http = Http::new(media(), 200, "");
        let (cache, lease, _) = store(&directory);
        let request = cache.begin(&lease, key()).unwrap();
        // A complete but unsupported original body exercises the native guard;
        // no remote manifest URL is permitted to escape through cached bytes.
        cache
            .put_reader(
                request,
                b"#EXTM3U\nhttp://127.0.0.1:1/forbidden\n".as_slice(),
            )
            .unwrap();
        let selected = http
            .select_ready(&cache, &lease)
            .source
            .admit_cache_or_online();
        assert!(selected.is_cached());
        if clear_before_worker {
            cache.clear().unwrap();
        }
        let player = PlaybackController::new(PlaybackOutput::Fakesink).unwrap();
        player.prepare(selected).unwrap();
        wait(&player, |s| s.state == PlaybackState::Ready);
        player.play().unwrap();
        wait(&player, |s| s.state == PlaybackState::Playing);
        assert_eq!(
            http.requested(),
            1,
            "a rejected local decoder falls back once without a background fill"
        );
        player.shutdown();
        wait(&player, |s| !s.worker_running);
    }
}

#[test]
fn expired_online_fallback_fences_cached_construction_and_final_admission() {
    let directory = Directory::new();
    let http = Http::new(media(), 200, "");
    let (cache, lease, _) = store(&directory);
    cache_from_playback(http.select(&cache, &lease)).unwrap();
    let selected_hit = cache.get(&lease, key()).unwrap().unwrap();
    let later_hit = cache.get(&lease, key()).unwrap().unwrap();
    let remote = RemotePlaybackSource::from_test_resolver(
        &format!("{}get-mp3/original", http.origin),
        Instant::now() + Duration::from_millis(100),
    )
    .unwrap();
    let selected = PlaybackSource::cached_file(selected_hit, remote.clone()).unwrap();
    assert!(selected.is_cached());
    let deadline = Instant::now() + Duration::from_secs(2);
    while !remote.is_expired() {
        assert!(
            Instant::now() < deadline,
            "short online admission must expire"
        );
        thread::sleep(Duration::from_millis(2));
    }
    assert!(!selected.admit_cache_or_online().is_cached());
    assert!(matches!(
        PlaybackSource::cached_file(later_hit, remote),
        Err(crate::playback::PlaybackError::SourceExpired)
    ));
    assert_eq!(
        http.requested(),
        2,
        "expired admission cannot fetch additional media"
    );
}

#[test]
fn changed_disk_bytes_and_cancelled_resolution_cannot_be_used_as_a_hit_or_fill() {
    let directory = Directory::new();
    let http = Http::new(media(), 200, "");
    let (cache, lease, _) = store(&directory);
    cache_from_playback(http.select(&cache, &lease)).unwrap();
    fn corrupt(path: &std::path::Path) -> bool {
        for entry in fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if corrupt(&path) {
                    return true;
                }
            } else if path.file_name().is_some_and(|name| name == "media.bin") {
                fs::OpenOptions::new()
                    .write(true)
                    .open(path)
                    .unwrap()
                    .write_all(b"broken")
                    .unwrap();
                return true;
            }
        }
        false
    }
    assert!(corrupt(&directory.0.join("audio")));
    assert!(!http.select(&cache, &lease).source.is_cached());
    cache.clear().unwrap();
    let lease = cache.lease().unwrap();
    let service = MusicService::for_test(&http.origin);
    let token = token();
    service.account(&token).unwrap();
    let cancellation = DeliveryCancellation::new();
    cancellation.cancel();
    let delivery_before = http.delivery_requests.load(Ordering::Acquire);
    assert!(
        resolve(
            http.resolver(),
            &service,
            &token,
            "123",
            &cancellation,
            Some((cache.clone(), lease)),
        )
        .is_err(),
        "cancelled resolution cannot select local media or schedule a copy"
    );
    assert_eq!(
        http.delivery_requests.load(Ordering::Acquire),
        delivery_before
    );
    assert_eq!(http.requested(), 2);
    assert_eq!(cache.stats().unwrap().entries, 0);
}

#[test]
fn speculative_lookup_contention_retains_complete_records_without_another_media_get() {
    for already_stored in [false, true] {
        let directory = Directory::new();
        let http = Http::new(media(), 200, "ETag: \"complete-version\"\r\n");
        let cache = AudioCache::open(
            directory.0.join("audio"),
            Arc::new(OnlineStreamAuthority::with_storage_permission(Arc::new(
                crate::audio_cache::PrivateHttpCachePolicy,
            ))),
            CachePolicy::default(),
        )
        .unwrap();
        let lease = cache.bind(Some(scope())).unwrap().unwrap();
        if already_stored {
            cache_from_playback(http.select(&cache, &lease)).unwrap();
        }
        let before = http.requested();
        let service = MusicService::for_test(&http.origin);
        let token = token();
        service.account(&token).unwrap();
        // A contended speculative worker does not prevent preflight from
        // fencing the record first. The ordinary fill still distinguishes a
        // miss from a modern file, without another complete media response.
        assert!(!cache.0.lookup_running.swap(true, Ordering::AcqRel));
        let selected = resolve(
            http.resolver(),
            &service,
            &token,
            "123",
            &DeliveryCancellation::new(),
            Some((cache.clone(), lease.clone())),
        )
        .unwrap();
        cache.0.lookup_running.store(false, Ordering::Release);
        assert!(!selected.source.is_cached());
        let fill = selected
            .fill
            .expect("speculative worker must distinguish miss from a retained record");
        assert!(fill.mode == FillMode::Speculative);
        fill.run().unwrap();
        assert_eq!(http.requested(), before + usize::from(!already_stored));
        assert_eq!(cache.stats().unwrap().entries, 1);
    }
}

#[test]
fn unavailable_durable_preflight_prevents_requests_and_preserves_a_healthy_record() {
    let directory = Directory::new();
    let http = Http::with_delivery_profile(
        media(),
        200,
        "Cache-Control: private, max-age=3600\r\nETag: \"retained-record\"\r\n",
        1234,
        true,
    );
    let cache = AudioCache::open(
        directory.0.join("audio"),
        Arc::new(OnlineStreamAuthority::with_storage_permission(Arc::new(
            crate::audio_cache::PrivateHttpCachePolicy,
        ))),
        CachePolicy::default(),
    )
    .unwrap();
    let lease = cache.bind(Some(scope())).unwrap().unwrap();
    cache_from_playback(http.select(&cache, &lease)).unwrap();
    let service = MusicService::for_test(&http.origin);
    let token = token();
    service.account(&token).unwrap();
    let delivery = http.delivery_requests.load(Ordering::Acquire);
    let media = http.requested();

    assert!(cache.offline_availability(&lease, key()).unwrap());
    let gate = cache.io().unwrap();
    let result = resolve(
        http.resolver(),
        &service,
        &token,
        "123",
        &DeliveryCancellation::new(),
        Some((cache.clone(), lease.clone())),
    );
    drop(gate);
    assert!(matches!(result, Err(error) if error.category == DeliveryCategory::Configuration));
    assert_eq!(http.delivery_requests.load(Ordering::Acquire), delivery);
    assert_eq!(http.requested(), media);
    assert!(cache.offline_availability(&lease, key()).unwrap());
}

struct RebaseFixture {
    _directory: Directory,
    http: Http,
    cache: AudioCache,
    lease: Lease,
    budget: Arc<crate::cache_budget::CacheBudget>,
}
impl RebaseFixture {
    fn new() -> Self {
        let directory = Directory::new();
        let http = Http::new(media(), 200, "ETag: \"original-response\"\r\n");
        let audio = directory.0.join("audio");
        let budget = crate::cache_budget::CacheBudget::new(
            directory.0.join("metadata"),
            audio.clone(),
            true,
            Some(2 * 1024 * 1024 * 1024),
        )
        .unwrap();
        let cache = AudioCache::open_with_budget(
            audio,
            Arc::new(OnlineStreamAuthority::with_storage_permission(Arc::new(
                crate::audio_cache::PrivateHttpCachePolicy,
            ))),
            CachePolicy::default(),
            budget.clone(),
        )
        .unwrap();
        let lease = cache.bind(Some(scope())).unwrap().unwrap();
        cache_from_playback(http.select(&cache, &lease)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while !cache.lookup_settled_for_test() {
            assert!(Instant::now() < deadline, "initial lookup must retire");
            thread::yield_now();
        }
        Self {
            _directory: directory,
            http,
            cache,
            lease,
            budget,
        }
    }
    fn path(&self) -> PathBuf {
        let identity = self.cache.identity(&self.lease, key()).unwrap();
        self.cache.path(identity.key())
    }
    fn update(&self) -> crate::audio_cache::HttpRebase {
        use crate::audio_cache::http_policy::{ResponsePolicy, Validation};
        use base64::Engine;
        let service = MusicService::for_test(&self.http.origin);
        let token = token();
        service.account(&token).unwrap();
        let check = self.cache.begin_online_check(&self.lease, key()).unwrap();
        let remote = self
            .http
            .resolver()
            .resolve(&service, &token, "123", &DeliveryCancellation::new())
            .unwrap();
        self.cache
            .observe_verified_online(&self.lease, check)
            .unwrap();
        let identity = self.cache.identity(&self.lease, key()).unwrap();
        let path = self.path();
        let previous = crate::audio_cache::read_http_record(&path)
            .unwrap()
            .unwrap();
        let digest = base64::engine::general_purpose::STANDARD.encode(previous.sha256);
        // A complete representation digest proves these exact original bytes;
        // a changed opaque response tag alone supplies no content permission.
        let policy = ResponsePolicy::parse(
            200,
            [
                ("Content-Type".into(), "audio/mpeg".into()),
                ("Content-Length".into(), previous.bytes.to_string()),
                ("ETag".into(), "\"fresh-response-validator\"".into()),
                ("Repr-Digest".into(), format!("sha-256=:{digest}:")),
            ],
        )
        .unwrap();
        let Validation::Same(fresh) = policy.revalidate_source(&previous, &remote).unwrap() else {
            panic!("the original complete payload must prove equivalence");
        };
        let media = Arc::new(crate::audio_cache::open_private(&path.join("media.bin")).unwrap());
        let stamp = media.metadata().unwrap();
        let permit = self.cache.0.authority.authorize(&identity).unwrap();
        crate::audio_cache::HttpRebase {
            permit,
            media,
            stamp,
            previous,
            current: *fresh,
        }
    }
}

#[test]
fn credential_save_completion_keeps_network_only_play_admissible() {
    for save_finishes_before_resolution in [false, true] {
        let fixture = RebaseFixture::new();
        let service = MusicService::for_test(&fixture.http.origin);
        let token = token();
        service.account(&token).unwrap();

        fixture.budget.configure(false, None).unwrap();
        let during_save = fixture.cache.lease().unwrap();
        if save_finishes_before_resolution {
            fixture.budget.configure(true, None).unwrap();
        }
        let selected = resolve_with_policy(
            fixture.http.resolver(),
            &service,
            &token,
            "123",
            &DeliveryCancellation::new(),
            Some((fixture.cache.clone(), during_save.clone())),
            OnlineCachePolicy::NetworkOnly,
        )
        .unwrap();
        assert!(selected.fill.is_none());
        assert!(!selected.source.is_cached());

        if !save_finishes_before_resolution {
            fixture.budget.configure(true, None).unwrap();
        }
        // Existing read and fill leases remain invalid after the save.
        assert!(matches!(
            fixture.cache.begin_online_check(&during_save, key()),
            Err(CacheError::Cancelled)
        ));
        let before = fixture.http.requested();
        let retired_source = selected.source.clone();
        let player = PlaybackController::new(PlaybackOutput::Fakesink).unwrap();
        player.prepare(selected.source).unwrap();
        wait(&player, |snapshot| snapshot.state == PlaybackState::Ready);
        player.play().unwrap();
        wait(&player, |snapshot| {
            snapshot.state == PlaybackState::Playing && !snapshot.playing_time.is_zero()
        });
        shutdown(&player);
        assert_eq!(fixture.http.requested(), before + 1);

        // Re-entering the same account after logout does not restore authority
        // to prepare the old source, even if its URL is still fresh.
        fixture.cache.bind(None).unwrap();
        fixture.cache.bind(Some(scope())).unwrap();
        let player = PlaybackController::new(PlaybackOutput::Fakesink).unwrap();
        player.prepare(retired_source).unwrap();
        let result = wait_or_error(&player, |snapshot| snapshot.state == PlaybackState::Ready);
        assert_eq!(result.state, PlaybackState::Error);
        assert_eq!(
            result.last_error,
            Some(crate::playback::PlaybackError::SourceUnavailable)
        );
        shutdown(&player);
        assert_eq!(fixture.http.requested(), before + 1);
    }
}

#[test]
fn metadata_rebase_updates_only_proved_policy_and_is_idempotent() {
    let fixture = RebaseFixture::new();
    let path = fixture.path();
    let original = fs::read(path.join("media.bin")).unwrap();
    let inode = fs::metadata(path.join("media.bin")).unwrap().ino();
    let update = fixture.update();
    let expected = update.current.clone();
    let before_requests = fixture.http.requested();
    assert_eq!(
        fixture.cache.rebase_http_record(&fixture.lease, update),
        Ok(true)
    );
    assert_eq!(
        crate::audio_cache::read_http_record(&path)
            .unwrap()
            .unwrap(),
        expected
    );
    assert!(
        fs::read(path.join("media.bin")).unwrap() == original,
        "audio bytes remain unchanged"
    );
    assert_eq!(fs::metadata(path.join("media.bin")).unwrap().ino(), inode);
    assert_eq!(fixture.http.requested(), before_requests);
    let unchanged = fs::read(path.join("http")).unwrap();
    let update = fixture.update();
    assert_eq!(
        fixture.cache.rebase_http_record(&fixture.lease, update),
        Ok(false)
    );
    assert!(
        fs::read(path.join("http")).unwrap() == unchanged,
        "unchanged policy needs no rewrite"
    );
}

#[test]
fn metadata_rebase_rejects_changed_record_cas_without_replacing_either_file() {
    for change_media in [false, true] {
        let fixture = RebaseFixture::new();
        let path = fixture.path();
        let update = fixture.update();
        if change_media {
            let mut bytes = fs::read(path.join("media.bin")).unwrap();
            bytes[0] ^= 1;
            fs::write(path.join("media.bin"), bytes).unwrap();
            fs::File::open(path.join("media.bin"))
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH))
                .unwrap();
        } else {
            let mut other = update.previous.clone();
            other.etag = Some("\"another-current-policy\"".into());
            fs::write(path.join("http"), other.encode().unwrap()).unwrap();
        }
        let policy = fs::read(path.join("http")).unwrap();
        let media = fs::read(path.join("media.bin")).unwrap();
        assert_eq!(
            fixture.cache.rebase_http_record(&fixture.lease, update),
            Err(CacheError::Cancelled)
        );
        assert!(
            fs::read(path.join("http")).unwrap() == policy,
            "failed migration preserves policy"
        );
        assert!(
            fs::read(path.join("media.bin")).unwrap() == media,
            "migration never writes audio bytes"
        );
    }
}

#[test]
fn metadata_rebase_account_and_quota_fences_preserve_the_candidate() {
    for action in [0, 1, 2] {
        let mut fixture = RebaseFixture::new();
        let path = fixture.path();
        if action == 2 {
            let bytes = fixture.budget.usage().unwrap().bytes;
            fixture.budget.configure(true, Some(bytes)).unwrap();
            fixture.lease = fixture.cache.lease().unwrap();
        }
        let update = fixture.update();
        let policy = fs::read(path.join("http")).unwrap();
        let media = fs::read(path.join("media.bin")).unwrap();
        match action {
            0 => {
                fixture
                    .cache
                    .bind(Some(AccountScope::from_account_id("9999").unwrap()))
                    .unwrap();
            }
            1 => fixture
                .budget
                .configure(false, Some(2 * 1024 * 1024 * 1024))
                .unwrap(),
            _ => {}
        }
        assert_eq!(
            fixture.cache.rebase_http_record(&fixture.lease, update),
            Err(if action == 2 {
                CacheError::Limit
            } else {
                CacheError::Cancelled
            })
        );
        assert!(
            fs::read(path.join("http")).unwrap() == policy,
            "failed migration preserves policy"
        );
        assert!(
            fs::read(path.join("media.bin")).unwrap() == media,
            "migration never writes audio bytes"
        );
    }
}

#[test]
fn metadata_rebase_rolls_back_the_atomic_sidecar_on_late_fences() {
    for disable in [false, true] {
        let fixture = RebaseFixture::new();
        let path = fixture.path();
        let update = fixture.update();
        let old = fs::read(path.join("http")).unwrap();
        let media = fs::read(path.join("media.bin")).unwrap();
        let gate = fixture.cache.set_rebase_gate_for_test();
        let cache = fixture.cache.clone();
        let lease = fixture.lease.clone();
        let worker = thread::spawn(move || cache.rebase_http_record(&lease, update));
        let deadline = Instant::now() + Duration::from_secs(8);
        while !gate.entered() {
            assert!(
                Instant::now() < deadline,
                "sidecar must reach its actual exchange"
            );
            thread::yield_now();
        }
        assert!(
            fs::read(path.join("http")).unwrap() != old,
            "the test observes the actual atomic exchange"
        );
        if disable {
            fixture
                .budget
                .configure(false, Some(2 * 1024 * 1024 * 1024))
                .unwrap();
        } else {
            fixture
                .cache
                .bind(Some(AccountScope::from_account_id("9999").unwrap()))
                .unwrap();
        }
        gate.release();
        assert_eq!(worker.join().unwrap(), Err(CacheError::Cancelled));
        assert!(
            fs::read(path.join("http")).unwrap() == old,
            "the original policy is preserved"
        );
        assert!(
            fs::read(path.join("media.bin")).unwrap() == media,
            "migration never writes audio bytes"
        );
    }
}

#[test]
fn metadata_rebase_skips_an_active_writer_without_waiting_for_its_completion() {
    let fixture = RebaseFixture::new();
    let path = fixture.path();
    let update = fixture.update();
    let old = fs::read(path.join("http")).unwrap();
    let gate = fixture.cache.0.writer.lock().unwrap();
    let cache = fixture.cache.clone();
    let lease = fixture.lease.clone();
    let (sent, result) = std::sync::mpsc::channel();
    let worker =
        thread::spawn(move || sent.send(cache.rebase_http_record(&lease, update)).unwrap());
    assert_eq!(
        result.recv_timeout(Duration::from_secs(8)).unwrap(),
        Err(CacheError::Busy)
    );
    drop(gate);
    worker.join().unwrap();
    assert!(
        fs::read(path.join("http")).unwrap() == old,
        "the original policy is preserved"
    );
}

#[test]
fn modern_unclocked_records_do_not_repeat_full_downloads_across_rotating_replicas() {
    for overflow in [false, true] {
        let directory = Directory::new();
        let headers = if overflow {
            "ETag: \"original-clock-profile\"\r\nCache-Control: private, max-age=3600\r\nAge: 18446744073709551615\r\n"
        } else {
            "ETag: \"original-clock-profile\"\r\nCache-Control: private, max-age=3600\r\n"
        };
        let http = Http::with_delivery_profile(media(), 200, headers, 1234, true);
        let cache = AudioCache::open(
            directory.0.join("audio"),
            Arc::new(OnlineStreamAuthority::with_storage_permission(Arc::new(
                crate::audio_cache::PrivateHttpCachePolicy,
            ))),
            CachePolicy::default(),
        )
        .unwrap();
        let lease = cache.bind(Some(scope())).unwrap().unwrap();
        cache_from_playback(http.select(&cache, &lease)).unwrap();
        assert_eq!(http.media_get_requests.load(Ordering::Acquire), 2);
        let identity = cache.identity(&lease, key()).unwrap();
        let path = cache.path(identity.key());
        let original = fs::read(path.join("media.bin")).unwrap();
        let mut metadata = crate::audio_cache::read_http_record(&path)
            .unwrap()
            .unwrap();
        assert_eq!(metadata.binding.unwrap().schema, 2);
        assert!(metadata.binding.unwrap().logical.is_some());
        if overflow {
            assert!(
                metadata.observed.is_none(),
                "real overflowing Age arithmetic leaves an unclocked modern record"
            );
        } else {
            // A current-writer record without reliable receipt timing must not
            // be confused with a pre-schema2 migration on every next play.
            metadata.observed = None;
            fs::write(path.join("http"), metadata.encode().unwrap()).unwrap();
        }
        let policy = fs::read(path.join("http")).unwrap();
        let initial_requests = http.requested();
        let initial_offers = http.delivery_requests.load(Ordering::Acquire);
        for replica in 1..=2 {
            // The actual XML response changes physical placement and therefore
            // the signed request URI, while authenticated object/quality stay
            // the same. Opaque replica ETags do not prove byte equivalence.
            http.descriptor_version.store(replica, Ordering::Release);
            let selected = http.select_ready(&cache, &lease);
            assert!(
                !selected.source.is_cached(),
                "unclocked bytes cannot bypass strict validation"
            );
            assert!(
                selected.fill.is_none(),
                "modern uncertainty must not schedule another complete background GET"
            );
            assert_eq!(http.media_get_requests.load(Ordering::Acquire), 2);
            assert_eq!(fs::read(path.join("media.bin")).unwrap(), original);
            assert_eq!(fs::read(path.join("http")).unwrap(), policy);
        }
        assert_eq!(
            http.delivery_requests.load(Ordering::Acquire),
            initial_offers + 2
        );
        assert_eq!(
            http.requested(),
            initial_requests + 2,
            "two strict metadata HEAD requests, no media GET"
        );
        assert_eq!(cache.stats().unwrap().entries, 1);
    }
}
