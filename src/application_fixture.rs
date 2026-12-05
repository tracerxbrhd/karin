// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit, self-contained executable acceptance composition. No live credentials.
//!
//! This process owns its numeric loopback listener and original test recording.
//! The ordinary UI, request parser, resolver and player handle every response.
use gstreamer::{self as gst, prelude::*};
use reqwest::Url;
use serde_json::{Value, json};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const TOKEN: &str = "karin-original-local-acceptance";
const ACCOUNT_ID: &str = "1234";
const ACCOUNT_NAME: &str = "Original local fixture";
const VALIDATED_FILE: &str = ".validated-original-fixture-account";
const VALIDATED_CONTENT: &str = "Original fixture account validated by Karin\n";
const VALIDATED_LEGACY_CONTENT: &str = "Original fixture account with a 1.0.0 placeholder\n";
const LEGACY_ACCOUNT_NAME: &str = "Аккаунт Яндекс Музыки";

/// Can only be created with the listener owned by this explicit composition.
#[derive(Clone)]
pub(crate) struct Origin(Url);
impl Origin {
    pub(crate) fn url(&self) -> &Url {
        &self.0
    }
    pub(crate) fn accepts(&self, url: &Url) -> bool {
        url.scheme() == "http"
            && url.origin() == self.0.origin()
            && url.host_str() == Some("127.0.0.1")
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
    }
}

pub struct ApplicationFixture {
    pub(crate) origin: Origin,
    credential_checkpoint: Option<PathBuf>,
    stop: Arc<AtomicBool>,
    server: Option<thread::JoinHandle<()>>,
}
impl ApplicationFixture {
    pub fn new(offline_cache: bool) -> Result<Self, &'static str> {
        // This diagnostic never reads a desktop profile or protected login.
        for key in [
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
        ] {
            let path = std::env::var_os(key).ok_or("Fixture requires an isolated XDG profile")?;
            let path = std::path::Path::new(&path);
            if !path.is_absolute()
                || !path.is_dir()
                || path
                    .metadata()
                    .map_err(|_| "Fixture profile unavailable")?
                    .permissions()
                    .mode()
                    & 0o077
                    != 0
            {
                return Err("Fixture requires existing private XDG directories");
            }
        }
        let config = std::env::var_os("XDG_CONFIG_HOME").unwrap();
        let config = Path::new(&config);
        let marker = config.join(".karin-original-fixture");
        if marker.exists() {
            if std::fs::read_to_string(&marker).ok().as_deref()
                != Some("original-local-fixture-v1\n")
            {
                return Err("Fixture profile marker is invalid");
            }
        } else {
            for key in [
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
                "XDG_CACHE_HOME",
                "XDG_STATE_HOME",
            ] {
                if std::fs::read_dir(std::env::var_os(key).unwrap())
                    .map_err(|_| "Fixture profile unavailable")?
                    .next()
                    .is_some()
                {
                    return Err("Fixture refuses an unrelated existing profile");
                }
            }
            std::fs::write(&marker, "original-local-fixture-v1\n")
                .map_err(|_| "Fixture profile marker failed")?;
            std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o600))
                .map_err(|_| "Fixture profile marker failed")?;
        }
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|_| "Fixture listener failed")?;
        listener
            .set_nonblocking(true)
            .map_err(|_| "Fixture listener failed")?;
        let origin = Origin(
            Url::parse(&format!(
                "http://{}/",
                listener
                    .local_addr()
                    .map_err(|_| "Fixture listener failed")?
            ))
            .unwrap(),
        );
        let media = Arc::new(original_mp3()?);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker_origin = origin.clone();
        let server = thread::spawn(move || {
            let mut workers = Vec::new();
            while !worker_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if workers.len() >= 240 {
                            break;
                        }
                        let media = media.clone();
                        let origin = worker_origin.clone();
                        workers.push(thread::spawn(move || {
                            let _ = serve(stream, &origin, &media, offline_cache);
                        }));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(_) => break,
                }
            }
            for worker in workers {
                let _ = worker.join();
            }
        });
        Ok(Self {
            origin,
            credential_checkpoint: offline_cache.then(|| config.join(VALIDATED_FILE)),
            stop,
            server: Some(server),
        })
    }
    pub(crate) fn token(&self) -> crate::session::AccessToken {
        fixture_token()
    }

    pub(crate) fn restores_fixture_account(&self) -> bool {
        self.credential_checkpoint.is_some()
    }

    pub(crate) fn credential_store(&self) -> crate::credentials::CredentialStore {
        use crate::credentials::CredentialStore;
        self.credential_checkpoint.as_ref().map_or_else(
            || CredentialStore::with_backend(NoCredentials),
            |path| CredentialStore::with_backend(FixtureAccount(path.clone())),
        )
    }
}

fn fixture_token() -> crate::session::AccessToken {
    crate::session::AccessToken::new(zeroize::Zeroizing::new(TOKEN.into()), None)
}
impl Drop for ApplicationFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.server.take() {
            let _ = worker.join();
        }
    }
}

fn original_mp3() -> Result<Vec<u8>, &'static str> {
    gst::init().map_err(|_| "Fixture GStreamer unavailable")?;
    let pipeline = gst::parse::launch("audiotestsrc num-buffers=3000 samplesperbuffer=441 volume=0.03 ! audioconvert ! audio/x-raw,rate=44100,channels=1 ! lamemp3enc target=bitrate bitrate=128 cbr=true ! appsink name=recording sync=false")
        .map_err(|_| "Fixture MP3 encoder unavailable")?.downcast::<gst::Pipeline>().map_err(|_| "Fixture recording failed")?;
    let sink = pipeline
        .by_name("recording")
        .ok_or("Fixture recording failed")?;
    pipeline
        .set_state(gst::State::Playing)
        .map_err(|_| "Fixture recording failed")?;
    let mut media = Vec::new();
    while let Some(sample) = sink.emit_by_name::<Option<gst::Sample>>("pull-sample", &[]) {
        let Some(buffer) = sample.buffer() else {
            break;
        };
        let Ok(map) = buffer.map_readable() else {
            break;
        };
        media.extend_from_slice(map.as_slice());
        if media.len() > 1024 * 1024 {
            break;
        }
    }
    let _ = pipeline.set_state(gst::State::Null);
    if !(10_000..1024 * 1024).contains(&media.len()) {
        return Err("Fixture recording failed");
    }
    Ok(media)
}
fn track(id: &str) -> Value {
    let title = match id {
        "46" => "Original river song",
        "48" => "Original Wave song",
        "49" => "Original discovery song",
        _ => "Original lantern song",
    };
    json!({
        "id": id,
        "title": title,
        "artists": [{"id": 11, "name": "Karin original recording"}],
        "albums": [{"id": 7, "title": "Original acceptance collection"}],
        "available": true,
        "durationMs": 30000
    })
}

fn reply(stream: &mut TcpStream, status: u16, content: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status} Fixture\r\nContent-Type: {content}\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}
fn serve(
    mut stream: TcpStream,
    origin: &Origin,
    media: &[u8],
    offline_cache: bool,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut head = Vec::new();
    let mut b = [0];
    while !head.ends_with(b"\r\n\r\n") && head.len() < 16384 {
        if stream.read(&mut b)? == 0 {
            return Ok(());
        }
        head.push(b[0]);
    }
    let head = String::from_utf8_lossy(&head);
    let mut first = head.lines().next().unwrap_or_default().split_whitespace();
    let method = first.next().unwrap_or_default();
    let path = first.next().unwrap_or_default();
    let Some(url) = origin
        .url()
        .join(path)
        .ok()
        .filter(|url| origin.accepts(url))
    else {
        return Ok(());
    };
    let header = |name: &str| {
        head.lines().skip(1).find_map(|line| {
            line.split_once(':')
                .filter(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.trim())
        })
    };
    let len = header("Content-Length")
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(0);
    if len > 16384 {
        return Ok(());
    }
    let mut body = vec![0; len];
    stream.read_exact(&mut body)?;
    let external = url.path() == "/external-lyrics";
    let unauthenticated = external
        || url.path().starts_with("/download-info/")
        || url.path().starts_with("/get-mp3/");
    if (!unauthenticated
        && header("Authorization") != Some(concat!("OAuth ", "karin-original-local-acceptance")))
        || (unauthenticated
            && ["Authorization", "Cookie"]
                .iter()
                .any(|n| header(n).is_some()))
    {
        return reply(&mut stream, 403, "application/json", b"{}");
    }
    let parts = url.path().split('/').collect::<Vec<_>>();
    let result = match url.path() {
        "/account/status" => {
            json!({
                "result": {"account": {
                    "uid": ACCOUNT_ID.parse::<u32>().unwrap(),
                    "displayName": ACCOUNT_NAME
                }}
            })
        }
        "/users/1234/likes/tracks" => {
            json!({
                "result": {"library": {
                    "uid": 1234, "revision": 1,
                    "tracks": [{"id": 46}, {"id": 47}]
                }}
            })
        }
        "/users/1234/dislikes/tracks" => {
            json!({
                "result": {"library": {"uid": 1234, "revision": 1, "tracks": []}}
            })
        }
        "/users/1234/playlists/list" => {
            json!({"result": [{
                "uid": 1234, "kind": 77,
                "title": "Original fixture playlist", "trackCount": 2
            }]})
        }
        "/users/1234/likes/playlists" => json!({"result":[]}),
        "/rotor/wave/settings" => {
            if method != "GET" || url.query() != Some("seeds=user%3Aonyourwave") {
                return reply(&mut stream, 400, "application/json", b"{}");
            }
            eprintln!("Karin executable fixture: request=home-wave-settings");
            json!({"result": {"settingRestrictions": {
                "diversity": {"type":"enum","possibleValues":[
                    {"name":"Любое","value":"default","serializedSeed":"settingDiversity:default","unspecified":true},
                    {"name":"Незнакомое","value":"discover","serializedSeed":"settingDiversity:discover"},
                    {"name":"Любимое","value":"favorite","serializedSeed":"settingDiversity:favorite"},
                    {"name":"Популярное","value":"popular","serializedSeed":"settingDiversity:popular"}
                ]},
                "moodEnergy": {"type":"enum","possibleValues":[
                    {"name":"Бодрое","value":"active","serializedSeed":"settingMoodEnergy:active"},
                    {"name":"Весёлое","value":"fun","serializedSeed":"settingMoodEnergy:fun"},
                    {"name":"Спокойное","value":"calm","serializedSeed":"settingMoodEnergy:calm"},
                    {"name":"Грустное","value":"sad","serializedSeed":"settingMoodEnergy:sad"}
                ]},
                "language": {"type":"enum","possibleValues":[
                    {"name":"Русский","value":"russian","serializedSeed":"settingLanguage:russian"},
                    {"name":"Иностранный","value":"not-russian","serializedSeed":"settingLanguage:not-russian"},
                    {"name":"Без слов","value":"without-words","serializedSeed":"settingLanguage:without-words"}
                ]}
            }}})
        }
        "/rotor/stations/dashboard" => json!({"result":{"stations":[
            {"station":{"id":{"type":"query-2-vibe","tag":"123"},"name":"Новые открытия"}}
        ]}}),
        "/rotor/stations/list" => json!({"result":[
            {"station":{"id":{"type":"genre","tag":"jazz"},"name":"Джаз"}},
            {"station":{"id":{"type":"activity","tag":"workout"},"name":"Тренировка"}}
        ]}),
        "/rotor/session/new" => {
            let Ok(request) = serde_json::from_slice::<Value>(&body) else {
                return reply(&mut stream, 400, "application/json", b"{}");
            };
            if method != "POST"
                || request["includeTracksInResponse"] != true
                || request["includeWaveModel"] != true
            {
                return reply(&mut stream, 400, "application/json", b"{}");
            }
            if request["seeds"] == json!(["user:onyourwave", "settingDiversity:discover"]) {
                eprintln!(
                    "Karin executable fixture: request=home-wave-session seeds=user:onyourwave,settingDiversity:discover"
                );
                json!({"result": {
                    "radioSessionId": "original-home-wave",
                    "batchId": "original-home-wave-initial",
                    "acceptedSeeds": [
                        {"type":"user","tag":"onyourwave"},
                        {"type":"settingDiversity","tag":"discover"}
                    ],
                    "sequence": [{"type":"track","track":{"id":48}}]
                }})
            } else if request["seeds"] == json!(["query-2-vibe:123"]) {
                eprintln!("Karin executable fixture: request=discovery-wave-session");
                json!({"result": {
                    "radioSessionId": "original-discovery-wave",
                    "batchId": "original-discovery-wave-initial",
                    "acceptedSeeds": [{"type":"query-2-vibe","tag":"123"}],
                    "sequence": [{"type":"track","track":{"id":49}}]
                }})
            } else {
                return reply(&mut stream, 400, "application/json", b"{}");
            }
        }
        "/rotor/session/original-home-wave/tracks"
        | "/rotor/session/original-discovery-wave/tracks"
            if method == "POST" =>
        {
            json!({"result": {
                "batchId": "original-home-wave-next",
                "sequence": [{"type":"track","track":{"id":47}}]
            }})
        }
        "/rotor/session/original-home-wave/feedback"
        | "/rotor/session/original-discovery-wave/feedback"
            if method == "POST" =>
        {
            let Some(request) = serde_json::from_slice::<Value>(&body).ok() else {
                return reply(&mut stream, 400, "application/json", b"{}");
            };
            let event = &request["event"];
            match event["type"].as_str() {
                Some("trackStarted") if event["trackId"] == "48" => {
                    eprintln!("Karin executable fixture: event=home-wave-track-started");
                }
                Some("radioStarted" | "trackStarted" | "trackFinished" | "skip") => {}
                _ => return reply(&mut stream, 400, "application/json", b"{}"),
            }
            json!({"result":"accepted"})
        }
        "/landing3" => {
            assert!(
                url.query_pairs()
                    .any(|(key, value)| key == "eitherUserId" && value == "1234")
            );
            eprintln!("Karin executable fixture: request=discovery-landing");
            json!({"result":{"blocks":[
                {"type":"personal-playlists","entities":[
                    {"type":"personal-playlist","data":{"ready":true,"data":{
                        "uid":1234,"kind":79,"title":"Original daily mix","trackCount":2
                    }}}
                ]},
                {"type":"new-releases","entities":[
                    {"type":"album","data":{"id":8,"title":"First Home recommendation","available":true,
                        "artists":[{"id":11,"name":"Karin original recording"}]}},
                    {"type":"album","data":{"id":9,"title":"Second Home recommendation","available":true}}
                ]},
                {"type":"new-playlists","entities":[
                    {"type":"playlist","data":{"uid":1234,"kind":78,"title":"Home recommendation playlist","trackCount":2}}
                ]}
            ]}})
        }
        "/landing-blocks/new-releases" => {
            eprintln!("Karin executable fixture: request=discovery-personal-releases");
            json!({"newReleases":[{
                "album":{"id":9,"title":"Second Home recommendation","available":true},
                "artists":[{"id":11,"name":"Karin original recording"}]
            }]})
        }
        "/landing/block/mixes" => {
            assert_eq!(url.query(), Some("fullList=true"));
            eprintln!("Karin executable fixture: request=discovery-mixes");
            json!({"items":[
                {"type":"mix","data":{"title":"Original seasonal mixes", "covers":["avatars.yandex.net/get-music-misc/100/fixture-season/%%"],"action":{"weblink":"/tag/spring"}}},
                {"type":"mix","data":{"title":"Original genre mixes", "covers":["avatars.yandex.net/get-music-misc/100/fixture-genres/%%"],"action":{"weblink":"/landing/music_genres"}}}
            ]})
        }
        "/tags/spring/playlist-ids" => {
            eprintln!("Karin executable fixture: request=discovery-mix-tag");
            json!({"result":{"ids":[{"uid":1234,"kind":78}]}})
        }
        "/playlists/list" => {
            assert!(
                url.query_pairs()
                    .any(|(key, value)| key == "playlist-ids" && value == "1234:78")
            );
            json!({"result":[{"uid":1234,"kind":78,"title":"Home recommendation playlist","trackCount":2}]})
        }
        "/landing3/chart" => {
            eprintln!("Karin executable fixture: request=discovery-chart");
            json!({"result":{"chart":{
                "uid":1234,"kind":80,"title":"Original chart","trackCount":2,"tracks":[
                    {"track":track("47"),"chart":{"position":2,"progress":"down"}},
                    {"track":track("46"),"chart":{"position":1,"progress":"up"}}
                ]
            }}})
        }
        "/albums/8/with-tracks" | "/albums/9/with-tracks" => {
            let (id, title) = if url.path().starts_with("/albums/8/") {
                (8, "First Home recommendation")
            } else {
                (9, "Second Home recommendation")
            };
            json!({"result": {
                "id": id, "title": title, "volumes": [[track("46"), track("47")]]
            }})
        }
        "/users/1234/playlists/78" => {
            json!({"result": {
                "uid": 1234, "kind": 78, "title": "Home recommendation playlist", "trackCount": 2,
                "tracks": [{"id": 46}, {"id": 47}]
            }})
        }
        "/users/1234/playlists/79" | "/users/1234/playlists/80" => {
            let (kind, title) = if parts[4] == "79" {
                (79, "Original daily mix")
            } else {
                (80, "Original chart")
            };
            let tracks = if url
                .query_pairs()
                .any(|(key, value)| key == "pageSize" && value == "12")
            {
                eprintln!("Karin executable fixture: request=discovery-personal-tracks");
                json!([{"id": 46, "track": track("46")}, {"id": 47, "track": track("47")}])
            } else {
                json!([{"id": 46}, {"id": 47}])
            };
            json!({"result": {
                "uid": 1234, "kind": kind, "title": title, "trackCount": 2,
                "tracks": tracks
            }})
        }
        "/users/1234/playlists/77" => {
            json!({"result": {
                "uid": 1234, "kind": 77,
                "title": "Original fixture playlist", "trackCount": 2,
                "tracks": [{"id": 46}, {"id": 47}]
            }})
        }
        "/albums/7/with-tracks" => {
            json!({"result": {
                "id": 7, "title": "Original acceptance collection",
                "artists": [{"id": 11, "name": "Karin original recording"}],
                "volumes": [[track("46"), track("47")]]
            }})
        }
        "/tracks" => {
            let form = Url::parse(&format!(
                "http://fixture/?{}",
                String::from_utf8_lossy(&body)
            ))
            .unwrap();
            json!({"result":form.query_pairs().filter(|(k,_)|k=="track-ids").map(|(_,id)|track(&id)).collect::<Vec<_>>()})
        }
        "/search" => {
            json!({"result": {
                "tracks": {
                    "total": 2, "perPage": 20, "page": 0,
                    "results": [{"id": 46}, {"id": 47}]
                },
                "albums": {
                    "total": 1, "perPage": 20, "page": 0,
                    "results": [{
                        "id": 7, "title": "Original acceptance collection",
                        "artists": [{"id": 11, "name": "Karin original recording"}]
                    }]
                },
                "artists": {"total": 0, "perPage": 20, "page": 0, "results": []},
                "playlists": {"total": 0, "perPage": 20, "page": 0, "results": []}
            }})
        }
        "/external-lyrics" => {
            eprintln!("Karin executable fixture: request=lrclib credential-free=true");
            let query = url
                .query_pairs()
                .collect::<std::collections::BTreeMap<_, _>>();
            let lrc = concat!(
                "[00:00.000]Журавли\n",
                "[00:01.400]Фонари\n",
                "[00:03.300]Берёзы отражаются в воде\n",
                "[00:05.800]Свет над рекой\n",
                "[00:09.000]Над водой тишина\n",
                "[00:12.000]Дальний берег спит\n",
                "[00:16.000]Снова утро\n",
                "[00:20.000]Тает синий лёд\n",
                "[00:25.000]Ветви шепчут"
            );
            json!({
                "trackName": query.get("track_name"),
                "artistName": "Karin original recording",
                "duration": 30, "instrumental": false,
                "plainLyrics": "Original river text", "syncedLyrics": lrc
            })
        }
        _ if parts.len() == 4 && parts[1] == "tracks" && parts[3] == "supplement" => {
            eprintln!("Karin executable fixture: request=yandex-text synchronized=false");
            json!({"result": {"lyrics": {
                "hasRights": true,
                "fullLyrics": "Original river text\nOriginal untimed second line"
            }}})
        }
        _ if parts.len() == 4 && parts[1] == "tracks" && parts[3] == "similar" => {
            json!({"result":{"track":{"id":parts[2]},"similarTracks":[]}})
        }
        _ if parts.len() == 4 && parts[1] == "tracks" && parts[3] == "download-info" => {
            let object = if offline_cache {
                format!("download-info/music-original/{}", parts[2])
            } else {
                format!("download-info/{}", parts[2])
            };
            let descriptor = origin.url().join(&object).unwrap();
            json!({"result": [{
                "codec": "mp3", "bitrateInKbps": 128,
                "preview": false, "direct": false,
                "downloadInfoUrl": descriptor.as_str()
            }]})
        }
        _ if url.path().starts_with("/download-info/") => {
            let xml=b"<download-info><host>s268myt.storage.yandex.net</host><path>/original-recording.mp3</path><ts>1700000000</ts><s>original-fixture</s></download-info>";
            return reply(&mut stream, 200, "application/xml", xml);
        }
        _ if url.path().starts_with("/get-mp3/") => {
            eprintln!("Karin executable fixture: request=original-audio credential-free=true");
            let policy = if offline_cache {
                // Older than the one-hour heuristic even upon receipt, while
                // still within the bounded disconnected-use window.
                format!(
                    "Cache-Control: private\r\nAge: 3601\r\nDate: {}\r\nETag: \"karin-original-cc0-v1\"\r\nLast-Modified: Tue, 14 Nov 2023 22:13:20 GMT\r\n",
                    http_date()?
                )
            } else {
                "Cache-Control: no-store\r\n".to_owned()
            };
            if let Some(range) = header("Range")
                .and_then(|s| s.strip_prefix("bytes="))
                .and_then(|s| s.split_once('-'))
            {
                let start = range.0.parse::<usize>().unwrap_or(0).min(media.len());
                let end = range
                    .1
                    .parse::<usize>()
                    .unwrap_or(media.len() - 1)
                    .min(media.len() - 1);
                if start > end {
                    return reply(&mut stream, 416, "audio/mpeg", &[]);
                }
                write!(
                    stream,
                    "HTTP/1.1 206 Fixture\r\nContent-Type: audio/mpeg\r\n{policy}Accept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    media.len(),
                    end - start + 1
                )?;
                if method != "HEAD" {
                    stream.write_all(&media[start..=end])?;
                }
                return Ok(());
            }
            write!(
                stream,
                "HTTP/1.1 200 Fixture\r\nContent-Type: audio/mpeg\r\n{policy}Accept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                media.len()
            )?;
            if method != "HEAD" {
                stream.write_all(media)?;
            }
            return Ok(());
        }
        _ => json!({"result":[]}),
    };
    reply(
        &mut stream,
        200,
        "application/json",
        result.to_string().as_bytes(),
    )
}

fn http_date() -> std::io::Result<String> {
    let date = gtk::glib::DateTime::now_utc().map_err(std::io::Error::other)?;
    let weekday =
        ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][(date.day_of_week() - 1) as usize];
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][(date.month() - 1) as usize];
    Ok(format!(
        "{weekday}, {:02} {month} {:04} {:02}:{:02}:{:02} GMT",
        date.day_of_month(),
        date.year(),
        date.hour(),
        date.minute(),
        date.second()
    ))
}

/// This composition has no access to the desktop credential backend.
pub(crate) struct NoCredentials;
impl crate::credentials::CredentialBackend for NoCredentials {
    fn probe(
        &self,
        _: &crate::credentials::Cancellation,
    ) -> Result<crate::credentials::BackendKind, crate::credentials::StorageError> {
        Err(crate::credentials::StorageError::Unavailable)
    }
    fn load(
        &self,
        _: &crate::credentials::Cancellation,
    ) -> Result<Option<crate::session::AccessToken>, crate::credentials::StorageError> {
        Err(crate::credentials::StorageError::Unavailable)
    }
    fn save_validated(
        &self,
        _: &crate::session::AccessToken,
        _: &crate::credentials::Cancellation,
    ) -> Result<(), crate::credentials::StorageError> {
        Err(crate::credentials::StorageError::Unavailable)
    }
    fn delete(
        &self,
        _: &crate::credentials::Cancellation,
    ) -> Result<(), crate::credentials::StorageError> {
        Ok(())
    }
}

/// Stores a checkpoint for the one generated account, never the token itself.
/// Only an ordinary successful online validation can confirm this fixture's
/// initial synthetic account before the offline restart.
struct FixtureAccount(PathBuf);

impl FixtureAccount {
    fn account(name: &str) -> crate::credentials::SavedAccount {
        crate::credentials::SavedAccount::new(
            crate::cache::AccountScope::from_account_id(ACCOUNT_ID).unwrap(),
            name,
        )
    }
}

impl crate::credentials::CredentialBackend for FixtureAccount {
    fn probe(
        &self,
        cancel: &crate::credentials::Cancellation,
    ) -> Result<crate::credentials::BackendKind, crate::credentials::StorageError> {
        cancel.check()?;
        Ok(crate::credentials::BackendKind::SecretService)
    }

    fn load(
        &self,
        cancel: &crate::credentials::Cancellation,
    ) -> Result<Option<crate::session::AccessToken>, crate::credentials::StorageError> {
        use crate::credentials::StorageError;
        cancel.check()?;
        let mut token = fixture_token();
        match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(&self.0)
        {
            Ok(file) => {
                let metadata = file.metadata().map_err(|_| StorageError::Io)?;
                let valid_lengths =
                    [VALIDATED_CONTENT, VALIDATED_LEGACY_CONTENT].map(|marker| marker.len() as u64);
                if !metadata.is_file()
                    || metadata.permissions().mode() & 0o077 != 0
                    || !valid_lengths.contains(&metadata.len())
                {
                    return Err(StorageError::Corrupt);
                }
                let mut value = String::new();
                file.take(metadata.len() + 1)
                    .read_to_string(&mut value)
                    .map_err(|_| StorageError::Io)?;
                let name = match value.as_str() {
                    VALIDATED_CONTENT => ACCOUNT_NAME,
                    VALIDATED_LEGACY_CONTENT => LEGACY_ACCOUNT_NAME,
                    _ => return Err(StorageError::Corrupt),
                };
                token.set_saved_account(Self::account(name));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(StorageError::Io),
        }
        Ok(Some(token))
    }

    fn save_validated(
        &self,
        token: &crate::session::AccessToken,
        cancel: &crate::credentials::Cancellation,
    ) -> Result<(), crate::credentials::StorageError> {
        use crate::credentials::StorageError;
        cancel.check()?;
        if token.expose() != TOKEN || token.saved_account() != Some(&Self::account(ACCOUNT_NAME)) {
            return Err(StorageError::Permission);
        }
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&self.0)
            .map_err(|_| StorageError::Io)?;
        file.write_all(VALIDATED_CONTENT.as_bytes())
            .map_err(|_| StorageError::Io)?;
        file.sync_all().map_err(|_| StorageError::Io)
    }

    fn delete(
        &self,
        cancel: &crate::credentials::Cancellation,
    ) -> Result<(), crate::credentials::StorageError> {
        use crate::credentials::StorageError;
        cancel.check()?;
        match std::fs::remove_file(&self.0) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(StorageError::Io),
        }
    }
}
