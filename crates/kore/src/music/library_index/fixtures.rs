// SPDX-License-Identifier: GPL-3.0-or-later
//! Original counted HTTP fixtures; no real library or service credentials.
use super::*;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    thread::{self, JoinHandle},
};

pub struct Fixture {
    stop: Arc<AtomicBool>,
    pub changed: Arc<AtomicBool>,
    pub membership: Arc<AtomicUsize>,
    pub batches: Arc<AtomicUsize>,
    pub hold_after: Arc<AtomicUsize>,
    pub held: Arc<AtomicBool>,
    pub released: Arc<AtomicBool>,
    pub service: MusicService,
    pub origin: String,
    pub offers: Arc<AtomicUsize>,
    pub unlikes: Arc<AtomicUsize>,
    pub lose_unlike_response: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.worker.take().unwrap().join().unwrap();
    }
}
fn selector(position: usize) -> String {
    if position == 2_401 {
        "100042".into()
    } else {
        (100_000 + position).to_string()
    }
}
fn request(stream: &mut TcpStream) -> (String, Vec<u8>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut header = Vec::new();
    let mut byte = [0];
    while !header.ends_with(b"\r\n\r\n") {
        assert_eq!(stream.read(&mut byte).unwrap(), 1);
        header.push(byte[0]);
        assert!(header.len() <= 16 * 1024);
    }
    let header = String::from_utf8(header).unwrap();
    assert!(
        header
            .to_ascii_lowercase()
            .contains("authorization: oauth synthetic-library-index-token")
    );
    assert!(!header.to_ascii_lowercase().contains("cookie:"));
    let length = header
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|value| value.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    assert!(length <= 16 * 1024);
    let mut body = vec![0; length];
    stream.read_exact(&mut body).unwrap();
    (header, body)
}
pub fn fixture(count: usize, malformed: bool) -> Fixture {
    make_fixture(count, malformed, false, false)
}
pub fn fixture_native(count: usize) -> Fixture {
    make_fixture(count, false, true, false)
}
pub fn fixture_with_first_album(count: usize) -> Fixture {
    make_fixture(count, false, true, true)
}
pub fn make_fixture(count: usize, malformed: bool, native: bool, first_album: bool) -> Fixture {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let origin = format!("http://{}/", listener.local_addr().unwrap());
    let service = if native {
        MusicService::for_native_input_test(&origin)
    } else {
        MusicService::for_test(&origin)
    };
    let stop = Arc::new(AtomicBool::new(false));
    let changed = Arc::new(AtomicBool::new(false));
    let membership = Arc::new(AtomicUsize::new(0));
    let batches = Arc::new(AtomicUsize::new(0));
    let hold_after = Arc::new(AtomicUsize::new(usize::MAX));
    let held = Arc::new(AtomicBool::new(false));
    let released = Arc::new(AtomicBool::new(false));
    let offers = Arc::new(AtomicUsize::new(0));
    let unlikes = Arc::new(AtomicUsize::new(0));
    let lose_unlike_response = Arc::new(AtomicBool::new(false));
    let worker = {
        let stop = stop.clone();
        let changed = changed.clone();
        let membership = membership.clone();
        let batches = batches.clone();
        let hold_after = hold_after.clone();
        let held = held.clone();
        let released = released.clone();
        let offers = offers.clone();
        let unlikes = unlikes.clone();
        let lose_unlike_response = lose_unlike_response.clone();
        thread::spawn(move || {
            let mut removed = std::collections::BTreeSet::new();
            while !stop.load(Ordering::Acquire) {
                let mut stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(error) => panic!("synthetic index listener: {error}"),
                };
                let (header, body) = request(&mut stream);
                let path = header
                    .lines()
                    .next()
                    .unwrap()
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .split('?')
                    .next()
                    .unwrap();
                let reply = match path {
                    "/rotor/wave/settings" if native && header.starts_with("GET ") => json!({"result":{}}),
                    "/account/status" => json!({"result":{"account":{"uid":1234,"displayName":"Synthetic index account"}}}),
                    "/users/1234/dislikes/tracks" => json!({"result":{"library":{"uid":1234,"revision":1,"tracks":[]}}}),
                    "/users/1234/likes/tracks/remove" if header.starts_with("POST ") => {
                        let form = Url::parse(&format!("http://127.0.0.1/?{}", String::from_utf8(body).unwrap())).unwrap();
                        let (key, id) = form.query_pairs().next().unwrap();
                        assert_eq!(key, "track-ids");
                        assert!(removed.insert(id.into_owned()), "do not replay a write");
                        unlikes.fetch_add(1, Ordering::AcqRel);
                        if lose_unlike_response.swap(false, Ordering::AcqRel) {
                            let _ = write!(stream, "HTTP/1.1 503 Fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                            continue;
                        }
                        json!({"result":{"revision": 1 + removed.len()}})
                    }
                    "/users/1234/likes/tracks" | "/users/1234/playlists/7" => {
                        membership.fetch_add(1, Ordering::AcqRel);
                        let references = (0..count).filter(|&position| {
                            !path.ends_with("/likes/tracks") || !removed.contains(&selector(position))
                        }).map(|position| {
                            if malformed && position == 0 { json!({"id":"https://invalid.example/private"}) }
                            else {
                                let mut reference = json!({"id":selector(position),"title":{"unsupported":"display"},"artists":true,
                                    "timestamp":format!("2024-01-{:02}T00:00:00Z", position % 28 + 1)});
                                if first_album && position == 0 {
                                    reference["albumId"] = json!(7);
                                }
                                if !native { reference["track"] = json!({"title":false}); }
                                reference
                            }
                        }).collect::<Vec<_>>();
                        let revision = 1 + usize::from(changed.load(Ordering::Acquire)) + removed.len();
                        let manifest = json!({"uid":1234,"owner":{"uid":1234},"kind":7,"revision":revision,"trackCount":references.len(),"tracks":references});
                        if path.ends_with("/likes/tracks") { json!({"result":{"library":manifest}}) }
                        else { json!({"result":manifest}) }
                    }
                    "/tracks" => {
                        batches.fetch_add(1, Ordering::AcqRel);
                        let form = Url::parse(&format!("http://127.0.0.1/?{}", String::from_utf8(body).unwrap())).unwrap();
                        let ids = form.query_pairs().filter(|(name, _)| name == "track-ids").map(|(_, value)| value.into_owned()).collect::<Vec<_>>();
                        assert!(!ids.is_empty() && ids.len() <= PAGE_SIZE);
                        assert_eq!(ids.iter().collect::<std::collections::BTreeSet<_>>().len(), ids.len());
                        if ids.iter().any(|id| id.parse::<usize>().is_ok_and(|id| id >= hold_after.load(Ordering::Acquire))) {
                            held.store(true, Ordering::Release);
                            let deadline = std::time::Instant::now() + Duration::from_secs(12);
                            while !released.load(Ordering::Acquire) && !stop.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
                                thread::sleep(Duration::from_millis(2));
                            }
                            assert!(released.load(Ordering::Acquire) || stop.load(Ordering::Acquire), "synthetic index response was not released");
                        }
                        json!({"result":ids.iter().rev().map(|id| {
                            let id = id.split(':').next().unwrap();
                            if id == "100077" { Value::Null } else {
                                json!({"id":id,"title":format!("Original {id}"),"available":true,"artists":[{"id":11,"name":"Original artist"}],"albums":[{"id":7,"title":"Original collection"}]})
                            }
                        }).collect::<Vec<_>>()})
                    }
                    path if path.starts_with("/tracks/") && path.ends_with("/download-info") => {
                        offers.fetch_add(1, Ordering::AcqRel);
                        json!({"result":[]})
                    }
                    path if header.starts_with("GET ")
                        && path.strip_prefix("/tracks/")
                            .and_then(|tail| tail.strip_suffix("/similar"))
                            .is_some_and(|id| !id.is_empty() && id.len() <= 20
                                && id.bytes().all(|byte| byte.is_ascii_digit())) => {
                        let id = path.strip_prefix("/tracks/").unwrap().strip_suffix("/similar").unwrap();
                        json!({"result":{"track":{"id":id},"similarTracks":[]}})
                    }
                    _ => panic!("unexpected synthetic index route"),
                }.to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        })
    };
    Fixture {
        stop,
        changed,
        membership,
        batches,
        hold_after,
        held,
        released,
        service,
        origin,
        offers,
        unlikes,
        lose_unlike_response,
        worker: Some(worker),
    }
}
pub fn token() -> AccessToken {
    AccessToken::for_test("synthetic-library-index-token", Duration::from_secs(3600))
}
