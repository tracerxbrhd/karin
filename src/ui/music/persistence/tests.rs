// SPDX-License-Identifier: GPL-3.0-or-later
//! Isolated synthetic credentials/API/media. No host wallet or provider account.
use super::super::radio::RadioPhase;
use super::super::tests::{capture_native, contains_text, pump_until};
use super::*;
use crate::{
    cache::{CacheKey, EntryKind},
    credentials::{Cancellation, CredentialBackend, SavedAccount},
    playback::PlaybackState,
    playback_session::{PlaybackSessionStore, PlaybackSnapshot as SavedPlaybackSnapshot},
    settings::CacheLimit,
    stream::StreamResolver,
};
use gst::prelude::*;
use gstreamer as gst;
use serde_json::json;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

const TOKEN: &str = "synthetic-storage-ui-token";

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "karin-session-ui-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Backend {
    gtk_thread: thread::ThreadId,
    value: Mutex<Option<String>>,
    identity: Mutex<Option<(String, SavedAccount)>>,
    loads: AtomicUsize,
    fail_delete: AtomicBool,
    unavailable: AtomicBool,
    expired_load: AtomicBool,
    saves: AtomicUsize,
    hold_save: AtomicBool,
    save_entered: AtomicBool,
    release: (Mutex<bool>, Condvar),
}
impl Backend {
    fn new(value: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            gtk_thread: thread::current().id(),
            value: Mutex::new(value.map(str::to_owned)),
            identity: Mutex::new(None),
            loads: AtomicUsize::new(0),
            fail_delete: AtomicBool::new(false),
            unavailable: AtomicBool::new(false),
            expired_load: AtomicBool::new(false),
            saves: AtomicUsize::new(0),
            hold_save: AtomicBool::new(false),
            save_entered: AtomicBool::new(false),
            release: (Mutex::new(false), Condvar::new()),
        })
    }
    fn worker(&self) {
        assert_ne!(
            thread::current().id(),
            self.gtk_thread,
            "credential IO reached GTK"
        );
    }
    fn block_save(&self) {
        self.save_entered.store(false, Ordering::Release);
        *self.release.0.lock().unwrap() = false;
        self.hold_save.store(true, Ordering::Release);
    }
    fn release_save(&self) {
        *self.release.0.lock().unwrap() = true;
        self.release.1.notify_all();
    }
}
impl CredentialBackend for Arc<Backend> {
    fn probe(&self, cancel: &Cancellation) -> Result<BackendKind, StorageError> {
        self.worker();
        cancel.check()?;
        if self.unavailable.load(Ordering::Acquire) {
            return Err(StorageError::Unavailable);
        }
        Ok(BackendKind::SecretService)
    }
    fn load(&self, cancel: &Cancellation) -> Result<Option<AccessToken>, StorageError> {
        self.worker();
        cancel.check()?;
        self.loads.fetch_add(1, Ordering::AcqRel);
        Ok(self.value.lock().unwrap().as_ref().map(|value| {
            let expiry = self.expired_load.load(Ordering::Acquire).then(Instant::now);
            let mut token = AccessToken::new(Zeroizing::new(value.clone()), expiry);
            if let Some((_, account)) = self
                .identity
                .lock()
                .unwrap()
                .as_ref()
                .filter(|(stored, _)| stored == value)
            {
                token.set_saved_account(account.clone());
            }
            token
        }))
    }
    fn save_validated(&self, token: &AccessToken, _: &Cancellation) -> Result<(), StorageError> {
        self.worker();
        self.saves.fetch_add(1, Ordering::AcqRel);
        if self.hold_save.swap(false, Ordering::AcqRel) {
            self.save_entered.store(true, Ordering::Release);
            let guard = self.release.0.lock().unwrap();
            let (guard, _) = self
                .release
                .1
                .wait_timeout_while(guard, Duration::from_secs(8), |released| !*released)
                .unwrap();
            assert!(*guard, "synthetic save gate was not released");
        }
        // Deliberately commit despite caller cancellation, as an already-sent
        // DBus mutation may do. The domain must compensate a superseded save.
        *self.value.lock().unwrap() = Some(token.expose().to_owned());
        *self.identity.lock().unwrap() = token
            .saved_account()
            .map(|account| (token.expose().to_owned(), account.clone()));
        Ok(())
    }
    fn delete(&self, cancel: &Cancellation) -> Result<(), StorageError> {
        self.worker();
        cancel.check()?;
        if self.fail_delete.load(Ordering::Acquire) {
            Err(StorageError::Unconfirmed)
        } else {
            *self.value.lock().unwrap() = None;
            *self.identity.lock().unwrap() = None;
            Ok(())
        }
    }
}

struct Api {
    origin: String,
    audio_root: PathBuf,
    fail_account: Arc<AtomicBool>,
    allow_queue_restore: Arc<AtomicBool>,
    liked_requests: Arc<AtomicUsize>,
    liked_reply: Arc<Mutex<Option<LikedReply>>>,
    media_requests: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

struct LikedReply {
    status: u16,
    entered: std::sync::mpsc::SyncSender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

impl Api {
    fn new(directory: &Path) -> Self {
        let media = Arc::new(original_mp3(directory));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let fail_account = Arc::new(AtomicBool::new(false));
        let allow_queue_restore = Arc::new(AtomicBool::new(false));
        let liked_requests = Arc::new(AtomicUsize::new(0));
        let liked_reply = Arc::new(Mutex::new(None));
        let media_requests = Arc::new(AtomicUsize::new(0));
        let thread = {
            let stop = stop.clone();
            let fail_account = fail_account.clone();
            let allow_queue_restore = allow_queue_restore.clone();
            let liked_requests = liked_requests.clone();
            let liked_reply = liked_reply.clone();
            let media_requests = media_requests.clone();
            let origin = origin.clone();
            thread::spawn(move || {
                let mut children = Vec::new();
                while !stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            assert!(children.len() < 96);
                            let origin = origin.clone();
                            let media = media.clone();
                            let fail_account = fail_account.clone();
                            let allow_queue_restore = allow_queue_restore.clone();
                            let liked_requests = liked_requests.clone();
                            let liked_reply = liked_reply.clone();
                            let media_requests = media_requests.clone();
                            children.push(thread::spawn(move || {
                                serve(
                                    stream,
                                    &origin,
                                    &media,
                                    &fail_account,
                                    &allow_queue_restore,
                                    (&liked_requests, &liked_reply),
                                    &media_requests,
                                );
                            }));
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2))
                        }
                        Err(_) => panic!("synthetic API listener failed"),
                    }
                }
                for child in children {
                    child.join().unwrap();
                }
            })
        };
        Self {
            origin,
            audio_root: directory.join("audio"),
            fail_account,
            allow_queue_restore,
            liked_requests,
            liked_reply,
            media_requests,
            stop,
            thread: Some(thread),
        }
    }
}
impl Drop for Api {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.thread.take().unwrap().join().unwrap();
    }
}

fn serve(
    mut stream: TcpStream,
    origin: &str,
    media: &[u8],
    fail_account: &AtomicBool,
    allow_queue_restore: &AtomicBool,
    liked: (&AtomicUsize, &Mutex<Option<LikedReply>>),
    media_requests: &AtomicUsize,
) {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut request = Vec::new();
    let mut byte = [0];
    while !request.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).unwrap_or(0) == 0 {
            return;
        }
        request.push(byte[0]);
        assert!(request.len() < 16 * 1024);
    }
    let request = String::from_utf8(request).unwrap();
    let first = request
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>();
    let url = reqwest::Url::parse(&format!("http://127.0.0.1{}", first[1])).unwrap();
    let category = if first[0] == "POST" && url.path() == "/tracks" {
        "canonical-track-lookup"
    } else if first[0] == "POST" && url.path().starts_with("/rotor/") {
        "wave-mutation"
    } else {
        "unsupported-method"
    };
    assert!(
        matches!(first[0], "GET" | "HEAD")
            || (category == "canonical-track-lookup"
                && allow_queue_restore.load(Ordering::Acquire)),
        "startup/restore/preferences rejected unexpected request: category={category}"
    );
    let header = |name: &str| {
        request.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then_some(value.trim())
        })
    };
    let transport =
        url.path().starts_with("/download-info/") || url.path().starts_with("/get-mp3/");
    if transport || url.path().ends_with("/download-info") {
        media_requests.fetch_add(1, Ordering::AcqRel);
    }
    if transport {
        for field in ["authorization", "cookie", "referer", "origin"] {
            assert!(header(field).is_none());
        }
    } else {
        assert_eq!(
            header("authorization"),
            Some("OAuth synthetic-storage-ui-token")
        );
    }
    // Close the connection without a response to model a transient transport
    // loss after request delivery. A service denial would test another path.
    if url.path() == "/account/status" && fail_account.load(Ordering::Acquire) {
        return;
    }
    let mut status = 200;
    if url.path() == "/users/1234/likes/tracks" {
        let (liked_requests, liked_reply) = liked;
        liked_requests.fetch_add(1, Ordering::AcqRel);
        let held = liked_reply.lock().unwrap().take();
        if let Some(held) = held {
            held.entered.send(()).unwrap();
            held.release.recv_timeout(Duration::from_secs(3)).unwrap();
            status = held.status;
        }
    }
    let response = match url.path() {
        "/account/status" => json!({"result":{"account":{"uid":1234,"displayName":"Synthetic remembered account"}}}),
        "/users/1234/likes/tracks" | "/users/1234/dislikes/tracks" => json!({"result":{"library":{"uid":1234,"revision":1,"tracks":[]}}}),
        "/users/1234/playlists/list" | "/users/1234/likes/playlists" => json!({"result":[]}),
        "/rotor/stations/dashboard" => json!({"result":{"stations":[]}}),
        "/rotor/stations/list" => json!({"result":[]}),
        "/landing-blocks/new-releases" => json!({"newReleases":[]}),
        "/tracks" if allow_queue_restore.load(Ordering::Acquire) => {
            let length = header("content-length").unwrap().parse::<usize>().unwrap();
            assert!(length <= 4096);
            let mut form = vec![0; length];
            stream.read_exact(&mut form).unwrap();
            let mut query = url.clone();
            query.set_query(Some(std::str::from_utf8(&form).unwrap()));
            let tracks = query.query_pairs()
                .filter(|(key, id)| key == "track-ids" && matches!(id.as_ref(), "42" | "43"))
                .map(|(_, id)| json!({
                    "id": id, "title": "Local fixture song", "available": true,
                    "durationMs": 210_000, "artists": [], "albums": []
                }))
                .collect::<Vec<_>>();
            json!({"result": tracks})
        },
        "/tracks/42/download-info" => json!({"result":[{"codec":"mp3","bitrateInKbps":192,"preview":false,"direct":false,"downloadInfoUrl":format!("{origin}download-info/fixture/42")}]}),
        "/download-info/fixture/42" => {
            let body = "<download-info><host>s268myt.storage.yandex.net</host><path>/fixture-42.mp3</path><ts>1700000000</ts><s>synthetic-server-input</s></download-info>";
            let _ = write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
            return;
        }
        path if path.starts_with("/get-mp3/") && path.ends_with("/fixture-42.mp3") => {
            let range = header("range").map(|value| {
                let (start,end) = value.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
                let start = start.parse::<usize>().unwrap();
                let end = if end.is_empty() {media.len()-1} else {end.parse::<usize>().unwrap().min(media.len()-1)};
                assert!(start<=end && end<media.len());
                (start,end)
            });
            let (start,end) = range.unwrap_or((0,media.len()-1));
            let status = if range.is_some() {"206 Partial Content"} else {"200 OK"};
            let _ = write!(stream,"HTTP/1.1 {status}\r\nContent-Type: audio/mpeg\r\nCache-Control: private, max-age=120\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n",end-start+1);
            if range.is_some() {let _ = write!(stream,"Content-Range: bytes {start}-{end}/{}\r\n",media.len());}
            let _ = stream.write_all(b"\r\n");
            if first[0]!="HEAD" {let _ = stream.write_all(&media[start..=end]);}
            return;
        }
        path if first[0] == "GET" && crate::ui::music::tests::empty_secondary_catalog_response(path).is_some() => {
            crate::ui::music::tests::empty_secondary_catalog_response(path).unwrap()
        }
        _ => panic!("unexpected synthetic persistence API route"),
    }.to_string();
    let _ = write!(
        stream,
        "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
        response.len()
    );
}

fn original_mp3(directory: &Path) -> Vec<u8> {
    // An original thirty-second low-volume synthetic tone. This proves that
    // existing GStreamer playback survives settings/cache work, not audibility
    // of a real service track or acceptance of any host wallet implementation.
    gst::init().unwrap();
    let file = directory.join("original-synthetic.mp3");
    let pipeline = gst::Pipeline::new();
    let source = gst::ElementFactory::make("audiotestsrc")
        .property("num-buffers", 3000_i32)
        .property("samplesperbuffer", 441_i32)
        .property("volume", 0.01_f64)
        .build()
        .unwrap();
    let convert = gst::ElementFactory::make("audioconvert").build().unwrap();
    let caps = gst::ElementFactory::make("capsfilter")
        .property(
            "caps",
            gst::Caps::builder("audio/x-raw")
                .field("rate", 44100_i32)
                .field("channels", 1_i32)
                .build(),
        )
        .build()
        .unwrap();
    let encoder = gst::ElementFactory::make("lamemp3enc")
        .property("bitrate", 128_i32)
        .property("cbr", true)
        .build()
        .unwrap();
    let sink = gst::ElementFactory::make("filesink")
        .property("location", file.to_str().unwrap())
        .build()
        .unwrap();
    pipeline
        .add_many([&source, &convert, &caps, &encoder, &sink])
        .unwrap();
    gst::Element::link_many([&source, &convert, &caps, &encoder, &sink]).unwrap();
    pipeline.set_state(gst::State::Playing).unwrap();
    let done = pipeline
        .bus()
        .unwrap()
        .timed_pop_filtered(
            gst::ClockTime::from_seconds(5),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        )
        .is_some_and(|message| matches!(message.view(), gst::MessageView::Eos(_)));
    pipeline.set_state(gst::State::Null).unwrap();
    assert!(done, "synthetic MP3 encoding did not complete");
    let bytes = std::fs::read(&file).unwrap();
    std::fs::remove_file(file).unwrap();
    assert!(bytes.len() > 1000 && bytes.len() < 1024 * 1024);
    bytes
}

fn window(
    api: &Api,
    settings: &SettingsStore,
    backend: &Arc<Backend>,
    cache: &Cache,
) -> (adw::Application, crate::ui::MainWindow) {
    window_with_connectivity(api, settings, backend, cache, None)
}

fn window_with_connectivity(
    api: &Api,
    settings: &SettingsStore,
    backend: &Arc<Backend>,
    cache: &Cache,
    disconnected: Option<bool>,
) -> (adw::Application, crate::ui::MainWindow) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let app = adw::Application::builder()
        .application_id(format!(
            "io.github.tracerxbrhd.Karin.PersistenceFixture.Window{}",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let mut state = State::for_testing(
        settings.clone(),
        CredentialStore::with_backend(backend.clone()),
        Some(cache.clone()),
    );
    state.audio_root = Some(api.audio_root.clone());
    state.network_disconnected_for_test = disconnected;
    state.playback.set_store_for_test(
        PlaybackSessionStore::at_directory(api.audio_root.parent().unwrap().join("playback"))
            .unwrap(),
    );
    let ui = crate::ui::build_with_music_pane(
        &app,
        crate::application::ConnectionService::new(crate::api::YandexApi::new().unwrap()),
        |app, window| {
            MusicPane::with_provider_state(
                app,
                window,
                Some(MusicService::for_test(&api.origin)),
                Arc::new(OfflineProvider),
                launch_system_browser,
                state,
            )
        },
    );
    ui.window.set_title(Some("Karin synthetic HTTP fixture"));
    ui.window.set_default_size(900, 650);
    ui.window.present();
    (app, ui)
}
fn settled(this: &Controller) -> bool {
    let p = this.persistence.borrow();
    p.ready
        && p.phase == Phase::Idle
        && !p.critical
        && !p.settings_busy
        && !p.cache_busy
        && !p.cache_policy_pending
        && !this.model.borrow().busy
}

fn assert_idle_wave_after_startup(this: &Controller, authenticated: bool) {
    let status = this.radio_status();
    assert_eq!(status.phase, RadioPhase::Ready);
    assert_eq!(status.authenticated, authenticated);
    assert_eq!(this.widgets.home_wave.primary.is_sensitive(), authenticated);
    assert!(this.radio_idle_for_test());
    assert!(this.wave_session_for_test().is_none());
    assert!(this.model.borrow().queue.items().is_empty());
    assert!(this.music_snapshot().is_none());
}
fn token() -> AccessToken {
    AccessToken::for_test(TOKEN, Duration::from_secs(300))
}
fn track() -> Track {
    Track {
        id: "42".into(),
        title: "Synthetic retained playback".into(),
        artists: vec!["Synthetic artist".into()],
        artist_links: Vec::new(),
        album_id: None,
        album_title: None,
        duration_ms: Some(30000),
        cover: None,
        explicit: false,
        available: true,
    }
}

fn saved_playback(store: &PlaybackSessionStore, scope: &AccountScope) -> SavedPlaybackSnapshot {
    let (reader, account) = (store.clone(), scope.clone());
    let (send, receive) = std::sync::mpsc::channel();
    thread::spawn(move || send.send(reader.load(&account)).unwrap());
    let mut saved = None;
    pump_until(|| {
        saved = receive.try_recv().ok();
        saved.is_some()
    });
    saved.unwrap().unwrap().snapshot.unwrap()
}

fn mapped_widget_named(widget: &gtk::Widget, name: &str) -> bool {
    widget.is_mapped()
        && (widget.widget_name() == name
            || std::iter::successors(widget.first_child(), gtk::Widget::next_sibling)
                .any(|child| mapped_widget_named(&child, name)))
}

fn assert_private_discord_menu(
    ui: &crate::ui::MainWindow,
    settings: &SettingsStore,
    fixture: &Path,
) {
    use crate::discord_presence::Status;

    let this = &ui.music.controller;
    let original = this.music_snapshot().unwrap();
    let serial = this.music_serial();
    let menu = ui
        .header_items
        .iter()
        .filter_map(gtk::Widget::downcast_ref::<gtk::MenuButton>)
        .find(|menu| menu.icon_name().as_deref() == Some("karin-menu-2-symbolic"))
        .unwrap();
    let window_id = std::process::Command::new("xdotool")
        .args([
            "search",
            "--onlyvisible",
            "--name",
            "^Karin synthetic HTTP fixture$",
        ])
        .output()
        .unwrap();
    assert!(window_id.status.success());
    let window_id = std::str::from_utf8(&window_id.stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap();
    let input = |args: &[&str]| {
        assert!(
            std::process::Command::new("xdotool")
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    };
    input(&["windowfocus", "--sync", window_id]);
    let action = ui
        .window
        .application()
        .unwrap()
        .lookup_action("private-listening")
        .unwrap();
    let private = || {
        action
            .state()
            .and_then(|state| state.get::<bool>())
            .unwrap()
    };
    let toggle = |capture| {
        let before = private();
        menu.popup();
        let popover = menu.popover().unwrap();
        let mut target = None;
        pump_until(|| {
            target =
                super::super::test_input::menu_action_widget(&popover, "app.private-listening");
            target.is_some()
        });
        let target = target.unwrap();
        let role = target.property_value("role");
        assert_eq!(
            glib::EnumValue::from_value(&role).unwrap().1.nick(),
            "check"
        );
        assert_eq!(target.property::<bool>("active"), before);
        if capture && let Some(directory) = std::env::var_os("KARIN_TEST_CAPTURE_DIR") {
            assert!(before);
            let directory = PathBuf::from(directory);
            std::fs::create_dir_all(&directory).unwrap();
            super::super::test_input::wait_for_layout(&ui.window, &target);
            assert!(
                std::process::Command::new("import")
                    .args(["-silent", "-window", "root"])
                    .arg(directory.join("private-discord-menu-checked.png"))
                    .status()
                    .unwrap()
                    .success()
            );
        }
        assert!(target.grab_focus());
        input(&["key", "--clearmodifiers", "space"]);
        pump_until(|| private() != before);
        menu.popdown();
        pump_until(|| !popover.is_mapped());
    };

    // The worker receives a socket path in this fixture's private directory.
    this.use_test_discord_socket(fixture.join("not-a-discord-peer.sock"));
    this.persistence.borrow_mut().discord_allowed = true;
    this.sync_discord_presence_preference();
    pump_until(|| this.discord_status() == Status::Unavailable);
    assert!(!private());
    let settings_operation = this.persistence.borrow().settings_operation;
    toggle(false);
    assert_eq!(this.discord_status(), Status::PrivateListening);
    assert!(!this.discord_enabled_for_test());
    this.render_persistence();
    assert_eq!(this.discord_status(), Status::PrivateListening);
    assert!(!this.discord_enabled_for_test());
    assert_eq!(
        this.persistence.borrow().settings_operation,
        settings_operation
    );
    assert!(settings.load().unwrap().preferences.discord_presence);
    toggle(true);
    pump_until(|| this.discord_status() == Status::Unavailable);
    assert!(this.discord_enabled_for_test());

    toggle(false);
    let mut changed = this.persistence.borrow().values.clone();
    changed.discord_presence = false;
    this.preferences_changed(changed);
    pump_until(|| settled(this));
    assert!(!settings.load().unwrap().preferences.discord_presence);
    assert_eq!(this.discord_status(), Status::PrivateListening);
    assert!(!this.discord_enabled_for_test());
    toggle(false);
    assert_eq!(this.discord_status(), Status::Disabled);
    assert_eq!(this.music_serial(), serial);
    let playing = this.music_snapshot().unwrap();
    assert_eq!(playing.state, PlaybackState::Playing);
    assert_eq!(playing.generation, original.generation);
    assert_eq!(this.model.borrow().queue.current().unwrap().id, "42");
}

/// A different fixture may leave an ordinary, same-account continuation in
/// shared XDG application data. This fixture must neither read nor mutate it.
/// Require an explicitly isolated data home before writing the synthetic seed,
/// and restore any previous test record when the regression scope ends.
struct AmbientPlaybackSeed {
    store: PlaybackSessionStore,
    scope: AccountScope,
    previous: Option<SavedPlaybackSnapshot>,
    expected: SavedPlaybackSnapshot,
}
impl AmbientPlaybackSeed {
    fn new() -> Self {
        let data_home = PathBuf::from(
            std::env::var_os("XDG_DATA_HOME")
                .expect("native persistence regression requires explicit isolated XDG_DATA_HOME"),
        );
        assert!(data_home.is_absolute());
        assert!(
            gtk::glib::user_data_dir() == data_home,
            "the isolated data home must be set before GLib initializes"
        );
        let scope = AccountScope::from_account_id("1234").unwrap();
        let store = PlaybackSessionStore::for_application().unwrap();
        let mut queue = crate::queue::MusicQueue::default();
        queue.append(track()).unwrap();
        let expected = SavedPlaybackSnapshot::capture(&queue, Duration::from_secs(7))
            .unwrap()
            .unwrap();
        let (worker, account, snapshot) = (store.clone(), scope.clone(), expected.clone());
        let previous = thread::spawn(move || {
            let previous = worker.load(&account).unwrap().snapshot;
            let ticket = worker.reserve_save(&account).unwrap();
            assert!(worker.save_if_current(&ticket, Some(&snapshot)).unwrap());
            assert!(worker.load(&account).unwrap().snapshot == Some(snapshot));
            previous
        })
        .join()
        .unwrap();
        Self {
            store,
            scope,
            previous,
            expected,
        }
    }
    fn assert_unchanged(&self) {
        let (store, scope, expected) = (
            self.store.clone(),
            self.scope.clone(),
            self.expected.clone(),
        );
        thread::spawn(move || {
            assert!(
                store.load(&scope).unwrap().snapshot == Some(expected),
                "the private fixture must not overwrite ambient playback intent"
            );
        })
        .join()
        .unwrap();
    }
}
impl Drop for AmbientPlaybackSeed {
    fn drop(&mut self) {
        let (store, scope, previous) =
            (self.store.clone(), self.scope.clone(), self.previous.take());
        // A failed regression must not contaminate the next native selector.
        // Do not replace an original panic with a cleanup panic.
        let _ = thread::spawn(move || {
            if let Ok(ticket) = store.reserve_save(&scope) {
                let _ = store.save_if_current(&ticket, previous.as_ref());
            }
        })
        .join();
    }
}

#[test]
#[ignore = "requires isolated GTK/X11/GStreamer and original MP3 plugins; synthetic accounts only"]
fn native_persistent_session_restore_settings_forget_and_close() {
    gtk::init().unwrap();
    adw::init().unwrap();
    let ambient = AmbientPlaybackSeed::new();
    let directory = Directory::new();
    let api = Api::new(&directory.0);
    let settings = SettingsStore::at_directory(directory.0.join("settings")).unwrap();
    let prefs = Preferences {
        appearance: Appearance::Dark,
        ..Preferences::default()
    };
    settings.save(&prefs).unwrap();
    let backend = Backend::new(Some(TOKEN));
    let budget = CacheBudget::new(
        directory.0.join("cache"),
        api.audio_root.clone(),
        true,
        Preferences::default().cache_limit.bytes(),
    )
    .unwrap();
    let cache =
        Cache::new_with_budget(directory.0.join("cache"), CachePolicy::default(), budget).unwrap();
    let (_app, ui) = window(&api, &settings, &backend, &cache);
    let this = &ui.music.controller;
    assert!(!this.widgets.login.is_visible());
    assert_eq!(this.widgets.welcome.page.title(), "Восстанавливаем вход");
    assert!(!this.widgets.workspace.is_visible());
    let flashed_login = Rc::new(Cell::new(false));
    let observed = flashed_login.clone();
    this.widgets.login.connect_visible_notify(move |login| {
        if login.is_visible() {
            observed.set(true);
        }
    });
    pump_until(|| this.model.borrow().account_valid && settled(this));
    assert!(this.persistence.borrow().values.discord_presence);
    assert_eq!(
        this.discord_status(),
        crate::discord_presence::Status::Disabled
    );
    assert!(
        !flashed_login.get(),
        "restoration briefly displayed the login CTA"
    );
    assert!(!this.widgets.welcome.page.is_visible());
    pump_until(|| !this.persistence.borrow().playback.loading());
    assert!(
        !this.playback_restore_retry_for_test(),
        "private empty playback state must not normalize ambient continuation"
    );
    pump_until(|| this.widgets.home_player.widget.is_mapped());
    assert_idle_wave_after_startup(this, true);
    // The ordinary production store opens on the persistence worker and binds
    // only after Music account validation. This authority has no storage grant.
    let (audio, lease) = this
        .audio_cache_binding()
        .expect("validated audio namespace");
    assert!(lease.matches_scope(&AccountScope::from_account_id("1234").unwrap()));
    assert!(matches!(
        audio.begin(
            &lease,
            crate::audio_cache::ResourceKey::track("42").unwrap()
        ),
        Err(AudioError::NoGrant)
    ));
    assert!(matches!(
        audio.get(
            &lease,
            crate::audio_cache::ResourceKey::track("42").unwrap()
        ),
        Err(AudioError::NoGrant)
    ));
    drop((audio, lease));
    assert_eq!(
        std::fs::metadata(&api.audio_root)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    // Protected restore makes the ordinary Home action available, without
    // restoring a radio identity or admitting a Wave POST. The API whitelist
    // above deliberately remains ordinary GET/HEAD routes only.
    gtk::prelude::WidgetExt::activate_action(&ui.window, "win.music-home", None).unwrap();
    assert_idle_wave_after_startup(this, true);
    assert_eq!(backend.loads.load(Ordering::Acquire), 1);
    assert!(this.login_dialog.borrow().is_none());
    assert_eq!(
        this.persistence.borrow().values.appearance,
        Appearance::Dark
    );
    let style = adw::StyleManager::default();
    assert_eq!(style.color_scheme(), adw::ColorScheme::ForceDark);
    assert!(
        style.is_dark(),
        "the restored choice reaches native Adwaita"
    );
    assert_eq!(
        this.persistence.borrow().manager.as_ref().unwrap().state(),
        crate::session_lifecycle::PersistenceState::Remembered
    );
    this.set_fixture_resolver(StreamResolver::for_test(
        &api.origin,
        &api.origin,
        &api.origin,
    ));
    this.model.borrow_mut().queue.append(track()).unwrap();
    this.render_queue();
    this.play_music();
    pump_until(|| {
        this.music_snapshot()
            .is_some_and(|s| s.state == PlaybackState::Playing)
    });
    assert_private_discord_menu(&ui, &settings, &directory.0);
    let original = this.music_snapshot().unwrap();
    let original_serial = this.music_serial();
    // Appearance is applied through AdwStyleManager at runtime. In System mode
    // the desktop decides the actual light/dark result; never force a presumed
    // portal preference or write GtkSettings' legacy prefer-dark property.
    for (appearance, scheme, expected_dark) in [
        (Appearance::Light, adw::ColorScheme::ForceLight, Some(false)),
        (Appearance::System, adw::ColorScheme::Default, None),
        (Appearance::Dark, adw::ColorScheme::ForceDark, Some(true)),
    ] {
        let mut changed = this.persistence.borrow().values.clone();
        changed.appearance = appearance;
        this.preferences_changed(changed);
        pump_until(|| settled(this));
        assert_eq!(style.color_scheme(), scheme);
        if let Some(dark) = expected_dark {
            assert_eq!(style.is_dark(), dark);
        }
        assert_eq!(settings.load().unwrap().preferences.appearance, appearance);
        assert_eq!(this.music_serial(), original_serial);
        let playing = this.music_snapshot().unwrap();
        assert_eq!(playing.state, PlaybackState::Playing);
        assert_eq!(playing.generation, original.generation);
        assert_eq!(this.model.borrow().queue.current().unwrap().id, "42");
    }
    let mut changed = this.persistence.borrow().values.clone();
    changed.remember_login = false;
    this.preferences_changed(changed);
    pump_until(|| settled(this) && backend.value.lock().unwrap().is_none());
    assert!(this.model.borrow().account_valid);
    assert_eq!(this.music_snapshot().unwrap().state, PlaybackState::Playing);
    assert_eq!(
        this.music_snapshot().unwrap().generation,
        original.generation
    );
    assert!(
        this.audio_cache_binding().is_some(),
        "remember-off must rebind the live account after deleting the saved credential"
    );
    // Dragging across all six positions changes admission immediately but
    // neither persists every intermediate value nor launches trim work per tick.
    let old_saved_limit = settings.load().unwrap().preferences.cache_limit;
    let old_cache_operation = this.persistence.borrow().cache_operation;
    for limit in CacheLimit::ALL {
        let mut changed = this.persistence.borrow().values.clone();
        changed.cache_limit = limit;
        this.preferences_changed(changed);
    }
    assert!(this.persistence.borrow().cache_policy_pending);
    assert_eq!(
        this.persistence.borrow().cache_operation,
        old_cache_operation
    );
    assert_eq!(
        settings.load().unwrap().preferences.cache_limit,
        old_saved_limit
    );
    pump_until(|| settled(this));
    assert_eq!(
        settings.load().unwrap().preferences.cache_limit,
        CacheLimit::Unlimited
    );
    let previous_lease = cache.lease().unwrap();
    let mut changed = this.persistence.borrow().values.clone();
    changed.cache_enabled = false;
    this.preferences_changed(changed);
    assert!(
        cache.lease().is_none(),
        "Disable fences metadata admission synchronously"
    );
    assert!(!previous_lease.is_current());
    assert!(
        this.audio_cache_binding().is_none(),
        "Disable fences audio admission synchronously"
    );
    assert_eq!(this.music_snapshot().unwrap().state, PlaybackState::Playing);
    let mut changed = this.persistence.borrow().values.clone();
    changed.cache_enabled = true;
    changed.cache_limit = CacheLimit::MiB500;
    this.preferences_changed(changed);
    pump_until(|| settled(this));
    let saved = settings.load().unwrap().preferences;
    assert_eq!(saved.cache_limit, CacheLimit::MiB500);
    let total = this.persistence.borrow().cache_stats.unwrap();
    let measured = this
        .persistence
        .borrow()
        .cache_budget
        .as_ref()
        .unwrap()
        .usage()
        .unwrap();
    assert_eq!(
        total, measured,
        "Preferences exposes the shared coordinator total"
    );
    assert!(this.audio_cache_binding().is_some());
    assert_eq!(
        this.music_snapshot().unwrap().generation,
        original.generation
    );
    // Model a clear worker whose successful result has not yet reached GTK.
    // Unrelated preference/appearance application in that interval must not
    // create a second core fence under the same UI cleanup generation.
    let (audio, _) = this.audio_cache_binding().unwrap();
    this.persistence.borrow_mut().request_audio_purge();
    let worker = audio.clone();
    std::thread::spawn(move || worker.clear())
        .join()
        .unwrap()
        .unwrap();
    let mut appearance = this.persistence.borrow().values.clone();
    appearance.appearance = Appearance::Light;
    this.preferences_changed(appearance);
    assert!(
        audio.lease().is_some(),
        "appearance application must not replace a completed worker fence"
    );
    this.persistence.borrow_mut().audio_purge_pending = false;
    this.apply_persistence_policy();
    assert!(this.audio_cache_binding().is_some());
    pump_until(|| settled(this));
    drop(audio);
    let key = CacheKey::new(EntryKind::Track, "99", 0).unwrap();
    let lease = cache.lease().unwrap();
    let mut cached_track = track();
    cached_track.id = "99".into();
    let encoded = crate::music::cache_codec::encode(
        EntryKind::Track,
        &crate::music::cache_codec::MetadataRecord::Track(cached_track),
    )
    .unwrap();
    cache.put(&lease, &key, &encoded).unwrap();
    let (audio, old_audio_lease) = this.audio_cache_binding().unwrap();
    let partial = api.audio_root.join(format!(".part-{}", "a".repeat(32)));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&partial)
        .unwrap();
    let incomplete = partial.join("media.bin");
    std::fs::write(&incomplete, b"original incomplete synthetic audio").unwrap();
    std::fs::set_permissions(&incomplete, std::fs::Permissions::from_mode(0o600)).unwrap();
    this.clear_persistent_cache();
    assert!(
        this.audio_cache_binding().is_none(),
        "clear must fence synchronously"
    );
    let mut appearance = this.persistence.borrow().values.clone();
    appearance.appearance = Appearance::Dark;
    this.preferences_changed(appearance);
    assert!(this.persistence.borrow().audio_purge_pending);
    assert!(this.audio_cache_binding().is_none());
    // A second cleanup intent while the first worker is running must survive
    // its old completion, including account replacement using the same path.
    this.clear_persistent_cache();
    pump_until(|| !this.persistence.borrow().cache_busy);
    assert!(!partial.exists());
    assert!(!this.persistence.borrow().audio_purge_pending);
    assert_eq!(audio.stats().unwrap().entries, 0);
    assert!(matches!(
        audio.begin(
            &old_audio_lease,
            crate::audio_cache::ResourceKey::track("42").unwrap()
        ),
        Err(AudioError::Cancelled)
    ));
    assert!(this.audio_cache_binding().is_some());
    drop((audio, old_audio_lease));
    assert_eq!(cache.usage().unwrap().entries, 0);
    assert!(this.model.borrow().account_valid);
    assert_eq!(this.model.borrow().queue.current().unwrap().id, "42");
    let after = this.music_snapshot().unwrap();
    assert_eq!(after.state, PlaybackState::Playing);
    assert_eq!(after.generation, original.generation);
    pump_until(|| {
        this.music_snapshot()
            .and_then(|s| s.position)
            .zip(original.position)
            .is_some_and(|(new, old)| new > old)
    });
    this.present_preferences();
    pump_until(|| {
        this.persistence
            .borrow()
            .view
            .as_ref()
            .is_some_and(|view| view.dialog.is_mapped())
    });
    capture_native("v03-secure-session-preferences-dark");
    this.close();
    ui.window.close();
    assert!(
        api.audio_root.exists(),
        "normal close retains the audio namespace"
    );
    assert!(this.audio_cache_binding().is_none());

    // The next window must reapply its saved Dark choice rather than pass
    // merely because the process-global manager retained the preceding window.
    style.set_color_scheme(adw::ColorScheme::ForceLight);
    assert!(!style.is_dark());
    // Remember-off persisted independently of current-account/audio state.
    let (_app2, ui2) = window(&api, &settings, &backend, &cache);
    let second = &ui2.music.controller;
    pump_until(|| settled(second));
    assert!(
        second.persistence.borrow().audio_cache.is_some(),
        "normal restart reopens the existing namespace"
    );
    assert!(
        second.audio_cache_binding().is_none(),
        "a signed-out restart has no account lease"
    );
    assert_eq!(
        second.persistence.borrow().values.cache_limit,
        CacheLimit::MiB500
    );
    assert_idle_wave_after_startup(second, false);
    assert!(!second.model.borrow().account_valid);
    assert!(!second.persistence.borrow().values.remember_login);
    assert_eq!(
        second.persistence.borrow().values.appearance,
        Appearance::Dark
    );
    assert_eq!(style.color_scheme(), adw::ColorScheme::ForceDark);
    assert!(style.is_dark());
    let mut changed = second.persistence.borrow().values.clone();
    changed.remember_login = true;
    second.preferences_changed(changed);
    pump_until(|| settled(second));
    backend.block_save();
    second.authenticate(token());
    pump_until(|| backend.save_entered.load(Ordering::Acquire));
    assert!(settings.load().unwrap().preferences.forget_pending);
    second.set_track_info_preference(false);
    assert!(
        !second.track_info_preference(),
        "a pane close during save must take effect immediately"
    );
    second.close();
    ui2.window.close();
    // Reopen BEFORE the old held save completes, with independently-created
    // stores for the same paths. No restore/delete may race the retired write.
    let settings = SettingsStore::at_directory(directory.0.join("settings")).unwrap();
    let budget = CacheBudget::new(
        directory.0.join("cache"),
        api.audio_root.clone(),
        true,
        Preferences::default().cache_limit.bytes(),
    )
    .unwrap();
    let cache =
        Cache::new_with_budget(directory.0.join("cache"), CachePolicy::default(), budget).unwrap();
    let loads_before_reopen = backend.loads.load(Ordering::Acquire);
    let (_app3, ui3) = window(&api, &settings, &backend, &cache);
    let third = &ui3.music.controller;
    let observed = Instant::now() + Duration::from_millis(150);
    pump_until(|| Instant::now() >= observed);
    assert_eq!(backend.loads.load(Ordering::Acquire), loads_before_reopen);
    assert!(third.persistence_blocks_login());
    assert!(!third.persistence.borrow().ready);
    assert!(settings.load().unwrap().preferences.forget_pending);
    backend.release_save();
    pump_until(|| third.model.borrow().account_valid && settled(third));
    assert_idle_wave_after_startup(third, true);
    assert!(!settings.load().unwrap().preferences.forget_pending);
    assert!(
        !third.track_info_preference(),
        "the queued nonsecret pane preference must survive critical close and reopen"
    );
    assert!(!settings.load().unwrap().preferences.track_info_open);
    backend.fail_delete.store(true, Ordering::Release);
    third.logout();
    pump_until(|| settled(third) && third.persistence.borrow().retry == Retry::Forget);
    assert!(!third.model.borrow().account_valid);
    assert!(third.audio_cache_binding().is_none());
    assert!(settings.load().unwrap().preferences.forget_pending);
    assert!(backend.value.lock().unwrap().is_some());
    third.close();
    ui3.window.close();
    let loads = backend.loads.load(Ordering::Acquire);
    let (_app4, ui4) = window(&api, &settings, &backend, &cache);
    let fourth = &ui4.music.controller;
    pump_until(|| settled(fourth) && fourth.persistence.borrow().retry == Retry::Forget);
    assert_idle_wave_after_startup(fourth, false);
    assert_eq!(
        backend.loads.load(Ordering::Acquire),
        loads,
        "a pending forget barrier must not restore"
    );
    assert!(!fourth.model.borrow().account_valid);
    assert!(
        !fourth.persistence_blocks_login(),
        "settled wallet failure must allow memory-only sign-in"
    );
    backend.fail_delete.store(false, Ordering::Release);
    fourth.retry_persistence();
    pump_until(|| settled(fourth) && !fourth.persistence.borrow().values.forget_pending);
    assert!(backend.value.lock().unwrap().is_none());

    // A failed CACHE purge is a separate unfinished cleanup intent. A new
    // memory-only login must neither save over it nor clear its durable barrier.
    fourth.authenticate(token());
    pump_until(|| {
        fourth.model.borrow().account_valid
            && settled(fourth)
            && backend.value.lock().unwrap().is_some()
    });
    std::fs::set_permissions(
        directory.0.join("cache"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    fourth.logout();
    pump_until(|| settled(fourth) && fourth.persistence.borrow().retry == Retry::Forget);
    assert!(backend.value.lock().unwrap().is_none());
    assert!(fourth.persistence.borrow().purge_after_forget);
    let saves = backend.saves.load(Ordering::Acquire);
    fourth.authenticate(token());
    pump_until(|| fourth.model.borrow().account_valid && settled(fourth));
    assert_eq!(backend.saves.load(Ordering::Acquire), saves);
    assert_eq!(fourth.persistence.borrow().retry, Retry::Forget);
    assert!(settings.load().unwrap().preferences.forget_pending);
    assert!(cache.lease().is_none());
    std::fs::set_permissions(
        directory.0.join("cache"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    fourth.retry_persistence();
    pump_until(|| settled(fourth) && !fourth.persistence.borrow().values.forget_pending);
    assert!(!fourth.persistence.borrow().purge_after_forget);
    assert!(fourth.model.borrow().account_valid);
    // Audio cleanup has its own real filesystem failure. Restoring directory
    // privacy and retrying must recover without enabling reads in between.
    std::fs::set_permissions(&api.audio_root, std::fs::Permissions::from_mode(0o755)).unwrap();
    fourth.logout();
    pump_until(|| settled(fourth) && fourth.persistence.borrow().retry == Retry::Forget);
    assert!(settings.load().unwrap().preferences.forget_pending);
    assert!(fourth.audio_cache_binding().is_none());
    std::fs::set_permissions(&api.audio_root, std::fs::Permissions::from_mode(0o700)).unwrap();
    fourth.retry_persistence();
    pump_until(|| settled(fourth) && !fourth.persistence.borrow().values.forget_pending);
    assert!(!fourth.persistence.borrow().audio_purge_pending);
    // Logout supersedes a save already dispatched to a backend. Its late
    // commit must be removed before logout can report confirmed completion.
    backend.block_save();
    fourth.authenticate(token());
    pump_until(|| backend.save_entered.load(Ordering::Acquire));
    fourth.logout();
    backend.release_save();
    pump_until(|| settled(fourth) && !fourth.persistence.borrow().values.forget_pending);
    assert!(backend.value.lock().unwrap().is_none());
    assert!(!settings.load().unwrap().preferences.forget_pending);
    assert!(!fourth.model.borrow().account_valid);
    fourth.close();
    ui4.window.close();

    // Unavailable protected storage must not disable independent metadata
    // caching or create a forget barrier merely because default remember is ON.
    backend.unavailable.store(true, Ordering::Release);
    let saves = backend.saves.load(Ordering::Acquire);
    let (_app5, ui5) = window(&api, &settings, &backend, &cache);
    let fifth = &ui5.music.controller;
    pump_until(|| settled(fifth));
    assert_idle_wave_after_startup(fifth, false);
    assert!(!fifth.persistence.borrow().supported);
    fifth.authenticate(token());
    pump_until(|| fifth.model.borrow().account_valid && settled(fifth));
    assert_idle_wave_after_startup(fifth, true);
    assert_eq!(backend.saves.load(Ordering::Acquire), saves);
    assert!(!fifth.persistence.borrow().values.forget_pending);
    assert!(!settings.load().unwrap().preferences.forget_pending);
    assert!(cache.lease().is_some());
    assert!(cache.policy().unwrap().enabled);
    assert!(
        fifth.audio_cache_binding().is_some(),
        "protected credential availability is independent of the current validated account"
    );
    fifth.close();
    ui5.window.close();

    // A transport failure cannot delete the confirmed credential or open an
    // unauthenticated library. The visible Retry resumes the same session.
    backend.unavailable.store(false, Ordering::Release);
    *backend.value.lock().unwrap() = Some(TOKEN.into());
    api.fail_account.store(true, Ordering::Release);
    let (_app6, ui6) = window(&api, &settings, &backend, &cache);
    let sixth = &ui6.music.controller;
    pump_until(|| settled(sixth) && sixth.persistence.borrow().retry == Retry::Restore);
    assert!(!sixth.model.borrow().account_valid);
    assert!(!sixth.widgets.workspace.is_visible());
    assert!(sixth.widgets.welcome.page.is_visible());
    assert!(sixth.widgets.login.is_sensitive());
    assert!(sixth.persistence.borrow().retry_button.is_visible());
    assert!(!settings.load().unwrap().preferences.forget_pending);
    assert_eq!(backend.value.lock().unwrap().as_deref(), Some(TOKEN));
    api.fail_account.store(false, Ordering::Release);
    let retry = sixth.persistence.borrow().retry_button.clone();
    retry.emit_clicked();
    assert!(!sixth.widgets.login.is_visible());
    pump_until(|| sixth.model.borrow().account_valid && settled(sixth));
    assert!(sixth.widgets.workspace.is_visible());
    assert!(!sixth.widgets.welcome.page.is_visible());
    let cached_track = track();
    let cache_key = CacheKey::new(EntryKind::LikedTracks, "liked", 0).unwrap();
    let cached = crate::music::cache_codec::encode(
        EntryKind::LikedTracks,
        &crate::music::cache_codec::MetadataRecord::Tracks(Page {
            items: vec![cached_track.clone()],
            has_more: false,
        }),
    )
    .unwrap();
    cache
        .put(&cache.lease().unwrap(), &cache_key, &cached)
        .unwrap();
    let liked_requests = api.liked_requests.load(Ordering::Acquire);
    ui6.window.close();

    // That online restore also upgraded the legacy protected token. An
    // independently observed disconnection can now admit its own local scope.
    let scope = AccountScope::from_account_id("1234").unwrap();
    assert!(
        backend
            .identity
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|(_, account)| account.scope == scope)
    );
    api.fail_account.store(true, Ordering::Release);
    let (_offline_app, offline_ui) =
        window_with_connectivity(&api, &settings, &backend, &cache, Some(true));
    let offline = &offline_ui.music.controller;
    pump_until(|| offline.offline_session() && settled(offline));
    assert!(offline.model.borrow().account_valid);
    assert!(!offline.radio_status().authenticated);
    offline.start_wave();
    assert!(offline.radio_idle_for_test());
    assert_eq!(
        offline.widgets.stack.visible_child_name().as_deref(),
        Some("collection")
    );
    assert_eq!(
        offline.widgets.account.text(),
        "Synthetic remembered account"
    );
    assert!(offline.persistence.borrow().scope.as_ref() == Some(&scope));
    let (audio, lease) = offline.audio_cache_binding().unwrap();
    assert!(lease.matches_scope(&scope));
    assert!(!audio.offline_playable(
        &lease,
        crate::audio_cache::ResourceKey::track("42").unwrap()
    ));
    drop(audio);
    let current = offline.model.borrow().token.clone().unwrap();
    assert_eq!(
        offline.service.as_ref().unwrap().validate_session(&current),
        Err(MusicError::Unauthenticated)
    );

    gtk::prelude::WidgetExt::activate_action(&offline_ui.window, "win.music-library", None)
        .unwrap();
    pump_until(|| {
        offline.widgets.stack.visible_child_name().as_deref() == Some("detail")
            && contains_text(offline.widgets.detail.upcast_ref(), &cached_track.title)
    });
    assert_eq!(api.liked_requests.load(Ordering::Acquire), liked_requests);
    let output = std::process::Command::new("xdotool")
        .args([
            "search",
            "--onlyvisible",
            "--name",
            "^Karin synthetic HTTP fixture$",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let output = std::str::from_utf8(&output.stdout).unwrap();
    let window = output.lines().next().unwrap();
    assert!(
        std::process::Command::new("xdotool")
            .args(["windowfocus", window, "key", "--clearmodifiers", "alt+Left"])
            .status()
            .unwrap()
            .success()
    );
    pump_until(|| {
        offline.widgets.stack.visible_child_name().as_deref() == Some("collection")
            && mapped_widget_named(
                offline_ui.window.upcast_ref(),
                "music-collection-open-downloads",
            )
    });
    let widgets = &offline.widgets;
    let press = |widget: &gtk::Widget| {
        use super::super::test_input::{Target, pointer};
        let (x, y) = pointer(&offline_ui.window, widget, Target::Center);
        assert!(
            std::process::Command::new("xdotool")
                .args([
                    "mousemove",
                    "--window",
                    window,
                    &x.to_string(),
                    &y.to_string(),
                    "click",
                    "1"
                ])
                .status()
                .unwrap()
                .success()
        );
    };
    let nav_buttons = [
        widgets.nav_wave.upcast_ref::<gtk::Widget>(),
        widgets.nav_discovery.upcast_ref(),
        widgets.nav_playlists.upcast_ref(),
        widgets.nav_search.upcast_ref(),
    ];
    for (button, page) in nav_buttons.into_iter().zip([
        "offline-home",
        "offline-discovery",
        "offline-playlists",
        "offline-search",
    ]) {
        assert!(
            nav_buttons
                .iter()
                .all(|nav| nav.is_mapped() && nav.is_sensitive())
        );
        assert!(widgets.nav_liked.is_mapped());
        press(button);
        pump_until(|| {
            widgets.stack.visible_child_name().as_deref() == Some(page)
                && mapped_widget_named(offline_ui.window.upcast_ref(), "music-offline-skull")
        });
        assert!(contains_text(
            &widgets.stack.visible_child().unwrap(),
            "Офлайн-режим"
        ));
    }
    assert!(!widgets.search_header.is_open());
    assert!(!offline.persistence.borrow().banner.is_visible());
    capture_native("offline-search");
    press(widgets.nav_liked.upcast_ref());
    pump_until(|| widgets.stack.visible_child_name().as_deref() == Some("collection"));

    // The local player can decode an exact, independently authorised audio
    // file while the synthetic Music service still has no authenticated session.
    let bytes = original_mp3(&directory.0);
    let key = crate::audio_cache::ResourceKey::track("42").unwrap();
    let claim = crate::audio_cache::licensed::LicensedResource::cc0(
        &scope,
        key,
        ring::digest::digest(&ring::digest::SHA256, &bytes)
            .as_ref()
            .try_into()
            .unwrap(),
        bytes.len() as u64,
    )
    .unwrap();
    let permission =
        crate::audio_cache::licensed::LicensedResourceAuthority::new(vec![claim]).unwrap();
    let licensed = AudioCache::open(
        directory.0.join("offline-fixture-audio"),
        Arc::new(OnlineStreamAuthority::with_storage_permission(Arc::new(
            permission,
        ))),
        AudioPolicy::default(),
    )
    .unwrap();
    let lease = licensed.bind(Some(scope.clone())).unwrap().unwrap();
    let check = licensed.begin_online_check(&lease, key).unwrap();
    licensed.observe_verified_online(&lease, check).unwrap();
    licensed
        .put_reader(licensed.begin(&lease, key).unwrap(), bytes.as_slice())
        .unwrap();
    offline.persistence.borrow_mut().audio_cache = Some(licensed);
    offline.model.borrow_mut().queue.append(track()).unwrap();
    offline.render_queue();
    offline.play_music();
    pump_until(|| {
        offline
            .music_snapshot()
            .is_some_and(|snapshot| snapshot.state == PlaybackState::Playing)
    });
    let playing_generation = offline.music_snapshot().unwrap().generation;
    assert!(offline.offline_session());

    api.fail_account.store(false, Ordering::Release);
    offline
        .persistence
        .borrow_mut()
        .network_disconnected_for_test = Some(false);
    offline.retry_offline_session();
    assert!(offline.requests.borrow().occupied(Operation::Account));
    // The local service still answers, but GTK sees the second lost connection
    // before applying that response.
    offline
        .persistence
        .borrow_mut()
        .network_disconnected_for_test = Some(true);
    pump_until(|| !offline.requests.borrow().occupied(Operation::Account));
    assert!(offline.offline_session());
    assert_eq!(
        offline.service.as_ref().unwrap().validate_session(&current),
        Err(MusicError::Unauthenticated)
    );

    offline
        .persistence
        .borrow_mut()
        .network_disconnected_for_test = Some(false);
    offline.retry_offline_session();
    pump_until(|| !offline.offline_session() && settled(offline));
    assert_eq!(
        offline.music_snapshot().unwrap().generation,
        playing_generation
    );
    assert!(
        offline
            .service
            .as_ref()
            .unwrap()
            .validate_session(&current)
            .is_ok()
    );
    assert!(offline.persistence.borrow().scope.as_ref() == Some(&scope));
    assert!(offline.enter_offline(false));
    let mut preferences = offline.persistence.borrow().values.clone();
    preferences.remember_login = false;
    offline.preferences_changed(preferences);
    pump_until(|| settled(offline) && !offline.model.borrow().account_valid);
    assert!(!offline.offline_session());
    assert!(offline.persistence.borrow().scope.is_none());
    assert!(offline.audio_cache_binding().is_none());
    assert!(cache.lease().is_none());
    assert!(backend.value.lock().unwrap().is_none());
    assert!(backend.identity.lock().unwrap().is_none());

    let mut preferences = offline.persistence.borrow().values.clone();
    preferences.remember_login = true;
    offline.preferences_changed(preferences);
    pump_until(|| settled(offline));
    offline.authenticate(token());
    pump_until(|| {
        settled(offline)
            && offline.model.borrow().account_valid
            && backend.identity.lock().unwrap().is_some()
    });
    offline_ui.window.close();

    let playback_store = PlaybackSessionStore::at_directory(directory.0.join("playback")).unwrap();
    let mut previous_queue = crate::queue::MusicQueue::default();
    previous_queue.append(track()).unwrap();
    let previous = SavedPlaybackSnapshot::capture(&previous_queue, Duration::from_secs(7))
        .unwrap()
        .unwrap();
    let (writer, account) = (playback_store.clone(), scope.clone());
    thread::spawn(move || {
        let ticket = writer.reserve_save(&account).unwrap();
        assert!(writer.save_if_current(&ticket, Some(&previous)).unwrap());
    })
    .join()
    .unwrap();
    api.fail_account.store(true, Ordering::Release);
    let (_app_empty, empty_ui) =
        window_with_connectivity(&api, &settings, &backend, &cache, Some(true));
    let empty = &empty_ui.music.controller;
    pump_until(|| {
        empty.offline_session() && settled(empty) && empty.playback_storage_idle_for_test()
    });
    assert!(empty.model.borrow().queue.items().is_empty());
    empty.flush_playback_for_test();
    empty_ui.window.close();

    let (_app_reconnect, reconnect_ui) =
        window_with_connectivity(&api, &settings, &backend, &cache, Some(true));
    let reconnect = &reconnect_ui.music.controller;
    pump_until(|| reconnect.offline_session() && settled(reconnect));
    assert!(reconnect.model.borrow().queue.items().is_empty());
    api.allow_queue_restore.store(true, Ordering::Release);
    api.fail_account.store(false, Ordering::Release);
    reconnect
        .persistence
        .borrow_mut()
        .network_disconnected_for_test = Some(false);
    reconnect.retry_offline_session();
    pump_until(|| reconnect.restored_playback_position_for_test() == Some(Duration::from_secs(7)));
    assert_eq!(reconnect.model.borrow().queue.current().unwrap().id, "42");
    assert!(reconnect.music_snapshot().is_none());
    api.allow_queue_restore.store(false, Ordering::Release);

    // Populate the actual private HTTP cache through ordinary Likes playback.
    // Persist the second copy of this track and an additional uncached item.
    reconnect.set_fixture_resolver(StreamResolver::for_test(
        &api.origin,
        &api.origin,
        &api.origin,
    ));
    let mut uncached = track();
    uncached.id = "43".into();
    reconnect.play_music_context(
        crate::queue::PlaybackContext::new(
            crate::queue::ContextKind::LikedTracks,
            None,
            vec![track(), uncached, track()],
            2,
            false,
        )
        .unwrap(),
    );
    {
        let mut model = reconnect.model.borrow_mut();
        model.queue.set_shuffle(true);
        model.queue.set_repeat_mode(crate::queue::RepeatMode::Queue);
    }
    reconnect.set_music_volume(0.37);
    let (audio, lease) = reconnect.audio_cache_binding().unwrap();
    pump_until(|| {
        reconnect
            .music_snapshot()
            .is_some_and(|snapshot| snapshot.state == PlaybackState::Playing)
            && reconnect.cache_work_settled_for_test()
            && settled(reconnect)
    });
    assert!(matches!(audio.get_offline(&lease, key), Ok(Some(_))));
    reconnect.seek_music(Duration::from_secs(7));
    pump_until(|| {
        reconnect
            .music_snapshot()
            .and_then(|snapshot| snapshot.position)
            .is_some_and(|position| position >= Duration::from_secs(7))
    });
    let cleanup = reconnect.music_cleanup_observer_for_test();
    reconnect_ui.window.close();
    // The test runner keeps GTK alive after closing a window. A real reopen
    // starts once the old application's hold for playback cleanup is released.
    pump_until(cleanup);
    drop((audio, lease));
    let saved = saved_playback(&playback_store, &scope)
        .restore(&[track()])
        .unwrap();
    assert!(saved.resume_playing && saved.position >= Duration::from_secs(7));
    api.fail_account.store(true, Ordering::Release);
    let remote_audio_requests = api.media_requests.load(Ordering::Acquire);
    let (_app_cold, cold_ui) =
        window_with_connectivity(&api, &settings, &backend, &cache, Some(true));
    let cold = &cold_ui.music.controller;
    pump_until(|| cold.offline_session() && cold.playback_storage_idle_for_test());
    let (cache_after_restart, lease_after_restart) = cold.audio_cache_binding().unwrap();
    let reopened = cache_after_restart.get_offline(&lease_after_restart, key);
    assert!(
        matches!(reopened, Ok(Some(_))),
        "cold cache admission: {reopened:?}"
    );
    drop((reopened, cache_after_restart, lease_after_restart));
    assert!(
        cold.model.borrow().queue.current().is_some(),
        "cold queue status: {:?}",
        cold.persistence.borrow().playback.message
    );
    pump_until(|| {
        cold.offline_session()
            && cold.music_snapshot().is_some_and(|snapshot| {
                snapshot.state == PlaybackState::Playing
                    && snapshot
                        .position
                        .is_some_and(|position| position >= Duration::from_secs(7))
            })
    });
    let playing = cold.music_snapshot().unwrap();
    assert_eq!(
        playing.source_kind,
        crate::playback::PlaybackSourceKind::CachedFile
    );
    assert_eq!(
        api.media_requests.load(Ordering::Acquire),
        remote_audio_requests
    );
    assert_eq!(cold.music_volume(), 0.37);
    {
        let model = cold.model.borrow();
        let context = model.queue.context().unwrap();
        assert_eq!(
            context
                .items()
                .iter()
                .map(|track| track.id.as_str())
                .collect::<Vec<_>>(),
            ["42", "42"]
        );
        assert_eq!(context.source_position(context.current_index()), Some(2));
        assert_eq!(model.queue.current().unwrap().title, track().title);
        assert!(model.queue.shuffle());
        assert_eq!(model.queue.repeat_mode(), crate::queue::RepeatMode::Queue);
    }

    cold.navigate_music_section("discovery");
    assert_eq!(
        cold.widgets.stack.visible_child_name().as_deref(),
        Some("offline-discovery")
    );
    assert!(cold.persistence.borrow().reconnect_timer.is_some());
    api.fail_account.store(false, Ordering::Release);
    cold.persistence.borrow_mut().network_disconnected_for_test = Some(false);
    // The test changes connectivity without emitting a system signal. The
    // periodic retry alone must restore the selected page and preserve audio.
    pump_until(|| !cold.offline_session() && settled(cold));
    assert_eq!(
        cold.widgets.stack.visible_child_name().as_deref(),
        Some("discovery")
    );
    assert!(cold.persistence.borrow().reconnect_timer.is_none());
    assert_eq!(
        cold.music_snapshot().unwrap().generation,
        playing.generation
    );
    assert_eq!(
        api.media_requests.load(Ordering::Acquire),
        remote_audio_requests
    );
    cold.pause_music();
    pump_until(|| {
        cold.music_snapshot()
            .is_some_and(|snapshot| snapshot.state == PlaybackState::Paused)
    });
    cold_ui.window.close();
    let durable_paused = saved_playback(&playback_store, &scope);
    assert_eq!(durable_paused.ids(), ["42", "43"]);
    let saved_paused = durable_paused.restore(&[track()]).unwrap();
    assert!(!saved_paused.resume_playing && saved_paused.position >= Duration::from_secs(7));

    // An uncached selected track disappears from the temporarily playable
    // view, but idle/quit must preserve the original order and selection.
    let mut uncached = track();
    uncached.id = "43".into();
    let mut mixed = crate::queue::MusicQueue::default();
    mixed.append(uncached).unwrap();
    mixed.append(track()).unwrap();
    mixed.select(0).unwrap();
    let mixed = SavedPlaybackSnapshot::capture(&mixed, Duration::from_secs(5))
        .unwrap()
        .unwrap();
    let write_saved = |snapshot: SavedPlaybackSnapshot| {
        let (writer, scope) = (playback_store.clone(), scope.clone());
        thread::spawn(move || {
            let ticket = writer.reserve_save(&scope).unwrap();
            assert!(writer.save_if_current(&ticket, Some(&snapshot)).unwrap());
        })
        .join()
        .unwrap();
    };
    write_saved(mixed.clone());
    api.fail_account.store(true, Ordering::Release);
    let (_app_mixed, mixed_ui) =
        window_with_connectivity(&api, &settings, &backend, &cache, Some(true));
    let local = &mixed_ui.music.controller;
    pump_until(|| local.offline_session() && local.model.borrow().queue.current().is_some());
    assert_eq!(local.model.borrow().queue.current().unwrap().id, "42");
    assert_eq!(
        local.restored_playback_position_for_test(),
        Some(Duration::ZERO)
    );
    assert!(local.music_snapshot().is_none());
    // Re-selecting the same visible fallback is a transport action.
    local.play_music_queue(0);
    pump_until(|| {
        local.music_snapshot().is_some_and(|snapshot| {
            snapshot.state == PlaybackState::Playing
                && snapshot.source_kind == crate::playback::PlaybackSourceKind::CachedFile
        })
    });
    local.flush_playback_for_test();
    mixed_ui.window.close();
    assert_eq!(saved_playback(&playback_store, &scope), mixed);

    api.fail_account.store(false, Ordering::Release);
    api.allow_queue_restore.store(true, Ordering::Release);
    let (_app_online, online_ui) =
        window_with_connectivity(&api, &settings, &backend, &cache, Some(false));
    let online = &online_ui.music.controller;
    pump_until(|| online.restored_playback_position_for_test() == Some(Duration::from_secs(5)));
    {
        let model = online.model.borrow();
        assert_eq!(model.queue.current().unwrap().id, "43");
        assert_eq!(model.queue.items()[1].id, "42");
    }
    online_ui.window.close();
    let _ = saved_playback(&playback_store, &scope);
    write_saved(durable_paused);
    api.allow_queue_restore.store(false, Ordering::Release);
    api.fail_account.store(true, Ordering::Release);
    backend.expired_load.store(true, Ordering::Release);
    let (_app_paused, paused_ui) =
        window_with_connectivity(&api, &settings, &backend, &cache, Some(true));
    let paused = &paused_ui.music.controller;
    pump_until(|| paused.offline_session() && paused.playback_storage_idle_for_test());
    let (paused_audio, paused_lease) = paused
        .audio_cache_binding()
        .expect("expired login's audio namespace");
    let admitted_paused = paused_audio.get_offline(&paused_lease, key);
    assert!(
        matches!(admitted_paused, Ok(Some(_))),
        "paused cold cache admission: {admitted_paused:?}"
    );
    drop((admitted_paused, paused_audio, paused_lease));
    assert_eq!(
        paused.restored_playback_position_for_test(),
        Some(saved_paused.position),
        "paused cold status: {:?}",
        paused.persistence.borrow().playback.message
    );
    assert!(paused.music_snapshot().is_none());
    assert_eq!(
        api.media_requests.load(Ordering::Acquire),
        remote_audio_requests
    );

    assert!(paused.online_credential_expired());
    assert!(paused.audio_cache_binding().is_some());
    paused.play_music();
    pump_until(|| {
        paused
            .music_snapshot()
            .is_some_and(|snapshot| snapshot.state == PlaybackState::Playing)
    });
    assert_eq!(
        api.media_requests.load(Ordering::Acquire),
        remote_audio_requests
    );
    paused
        .persistence
        .borrow_mut()
        .network_disconnected_for_test = Some(false);
    paused.retry_offline_session();
    assert!(paused.offline_login_available());
    assert!(paused.offline_scope_matches(&scope));
    assert!(backend.value.lock().unwrap().is_some());

    let active = paused.music_snapshot().unwrap().generation;
    paused.retry_offline_session_manually();
    pump_until(|| paused.login_dialog.borrow().is_some() && !paused.model.borrow().auth_busy);
    paused.cancel_login();
    assert!(paused.offline_scope_matches(&scope));
    assert_eq!(paused.music_snapshot().unwrap().generation, active);
    paused.retry_offline_session_manually();
    pump_until(|| paused.login_dialog.borrow().is_some() && !paused.model.borrow().auth_busy);
    api.fail_account.store(false, Ordering::Release);
    paused.authenticate(token());
    pump_until(|| !paused.offline_session() && settled(paused));
    assert!(paused.offline_scope_matches(&scope));
    assert_eq!(paused.music_snapshot().unwrap().generation, active);
    paused.logout();
    pump_until(|| settled(paused) && !paused.model.borrow().account_valid);
    assert!(!paused.offline_session());
    assert!(paused.audio_cache_binding().is_none());
    assert!(cache.lease().is_none());
    assert!(backend.value.lock().unwrap().is_none());
    paused_ui.window.close();
    ambient.assert_unchanged();
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::Default);
}

#[test]
#[ignore = "requires isolated GTK/X11/GStreamer and original MP3 plugins; synthetic accounts only"]
fn native_catalog_expiry_preserves_saved_account_but_confirmed_refusal_purges() {
    gtk::init().unwrap();
    adw::init().unwrap();
    for (status, offline_first, supersede) in [
        (200, false, false),
        (200, true, false),
        (403, true, false),
        (401, false, false),
        (401, true, false),
        (401, false, true),
        (401, true, true),
    ] {
        let directory = Directory::new();
        let api = Api::new(&directory.0);
        let settings = SettingsStore::at_directory(directory.0.join("settings")).unwrap();
        settings.save(&Preferences::default()).unwrap();
        let backend = Backend::new(Some(TOKEN));
        let cache = Cache::new(directory.0.join("cache"), CachePolicy::default()).unwrap();
        let (_app, ui) = window_with_connectivity(&api, &settings, &backend, &cache, Some(false));
        let this = &ui.music.controller;
        pump_until(|| {
            this.model.borrow().account_valid
                && settled(this)
                && !this.requests.borrow().occupied(Operation::InitialLibrary)
        });
        let scope = AccountScope::from_account_id("1234").unwrap();
        let cache_key = CacheKey::new(EntryKind::LikedTracks, "liked", 0).unwrap();
        let saved_page = crate::music::cache_codec::encode(
            EntryKind::LikedTracks,
            &crate::music::cache_codec::MetadataRecord::Tracks(Page {
                items: vec![track()],
                has_more: false,
            }),
        )
        .unwrap();
        cache
            .put(&cache.lease().unwrap(), &cache_key, &saved_page)
            .unwrap();

        let (entered, waiting) = std::sync::mpsc::sync_channel(1);
        let (release, released) = std::sync::mpsc::channel();
        *api.liked_reply.lock().unwrap() = Some(LikedReply {
            status,
            entered,
            release: released,
        });
        let mut expiring = AccessToken::for_test(TOKEN, Duration::from_secs(1));
        expiring.set_saved_account(SavedAccount::new(
            scope.clone(),
            "Synthetic remembered account",
        ));
        this.model.borrow_mut().token = Some(expiring.clone());
        this.load_initial_library_policy(true);
        let mut entered = false;
        pump_until(|| {
            entered |= waiting.try_recv().is_ok();
            entered
        });
        pump_until(|| expiring.lifetime_elapsed());
        if offline_first {
            assert!(this.retain_expired_local_account());
            assert!(this.offline_session());
            assert!(this.offline_scope_matches(&scope));
            assert!(backend.identity.lock().unwrap().is_some());
        }
        if supersede {
            let replacement = token();
            this.authenticate(replacement.clone());
            pump_until(|| this.model.borrow().account_valid && settled(this));
            assert!(!this.offline_session());
            assert!(
                this.model
                    .borrow()
                    .token
                    .as_ref()
                    .unwrap()
                    .same_lifecycle(&replacement)
            );
        }
        release.send(()).unwrap();
        pump_until(|| !this.requests.borrow().occupied(Operation::InitialLibrary));
        if status == 401 && !supersede {
            pump_until(|| !this.model.borrow().account_valid && settled(this));
            assert!(!this.enter_offline(false));
            assert!(!this.offline_session());
            assert!(backend.value.lock().unwrap().is_none());
            assert!(backend.identity.lock().unwrap().is_none());
            assert_eq!(cache.usage().unwrap().entries, 0);
            ui.window.close();
            continue;
        }
        if supersede {
            pump_until(|| this.model.borrow().account_valid && settled(this));
            assert!(!this.offline_session());
            assert!(this.offline_scope_matches(&scope));
            assert!(backend.identity.lock().unwrap().is_some());
            ui.window.close();
            continue;
        }
        pump_until(|| this.offline_session() && settled(this));
        assert!(this.offline_scope_matches(&scope));
        assert!(this.audio_cache_binding().is_some());
        assert!(backend.identity.lock().unwrap().is_some());
        assert!(!settings.load().unwrap().preferences.forget_pending);
        ui.window.close();

        backend.expired_load.store(true, Ordering::Release);
        let (_app, reopened) =
            window_with_connectivity(&api, &settings, &backend, &cache, Some(false));
        let reopened_music = &reopened.music.controller;
        pump_until(|| reopened_music.offline_session() && settled(reopened_music));
        assert!(reopened_music.offline_scope_matches(&scope));
        assert!(reopened_music.audio_cache_binding().is_some());
        let entry = cache
            .get(&cache.lease().unwrap(), &cache_key)
            .unwrap()
            .unwrap();
        assert_eq!(entry.bytes.as_slice(), saved_page.as_slice());
        reopened.window.close();
    }
}

mod app_cache_acceptance;
mod v07_acceptance;
