// SPDX-License-Identifier: GPL-3.0-or-later
//! Matched native 2e3ae41/current refinement evidence. All account/catalog/artwork data below is
//! original synthetic loopback data; no fixture is compiled into production.

use super::*;
use crate::music::{PlaylistId, SearchPlaylist};
use gtk::{gdk, glib::translate::ToGlibPtr, gsk};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const TOKEN: &str = "synthetic-native-design-token";
const TITLES: [&str; 8] = [
    "Горизонт",
    "Тихие улицы",
    "После заката",
    "Океан сигналов",
    "Пульс",
    "Северный свет",
    "Медленный рассвет",
    "Долгая дорога домой",
];
const ARTISTS: [&str; 4] = ["Aster Field", "Mira Vale", "Новая глава", "Elian"];

pub(super) struct WindowManager(Option<Child>);
impl WindowManager {
    pub(super) fn start() -> Self {
        let present = Command::new("wmctrl")
            .arg("-m")
            .output()
            .is_ok_and(|result| result.status.success());
        let owned = (!present).then(|| {
            Command::new("openbox")
                .arg("--sm-disable")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("native design evidence requires Openbox")
        });
        let manager = Self(owned);
        pump(|| {
            Command::new("wmctrl")
                .arg("-m")
                .output()
                .is_ok_and(|result| result.status.success())
        });
        manager
    }
}
impl Drop for WindowManager {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[track_caller]
fn pump(mut condition: impl FnMut() -> bool) {
    let context = glib::MainContext::default();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < deadline, "native design fixture timed out");
        if context.pending() {
            context.iteration(false);
        } else {
            thread::sleep(Duration::from_millis(5));
        }
    }
}
fn settle() {
    let deadline = Instant::now() + Duration::from_millis(220);
    pump(|| Instant::now() >= deadline);
}
fn descendants(widget: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut found = vec![widget.clone()];
    let mut child = widget.first_child();
    while let Some(current) = child {
        found.extend(descendants(&current));
        child = current.next_sibling();
    }
    found
}
fn textures(widget: &impl IsA<gtk::Widget>) -> usize {
    descendants(widget.as_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Picture>().ok())
        .filter(|picture| {
            picture.is_visible()
                && picture.is_mapped()
                && picture
                    .paintable()
                    .is_some_and(|paintable| paintable.is::<gdk::Texture>())
        })
        .count()
}
fn assert_decoded_artwork(widget: &impl IsA<gtk::Widget>) {
    let texture = descendants(widget.as_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Picture>().ok())
        .find_map(|picture| {
            picture
                .paintable()
                .and_then(|paintable| paintable.downcast::<gdk::Texture>().ok())
        })
        .expect("synthetic artwork must reach a native decoded texture");
    assert!(texture.width() >= 128 && texture.height() >= 128);
    let stride = texture.width() as usize * 4;
    let mut pixels = vec![0; stride * texture.height() as usize];
    texture.download(&mut pixels, stride);
    let first = &pixels[..3];
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| &pixel[..3] != first),
        "HTTP-decoded original raster bands must be visible, not a symbolic fallback"
    );
}
fn cover(index: usize) -> String {
    format!(
        "avatars.yandex.net/get-music-content/karin-design/cover-{}/%%",
        index % 5
    )
}
fn track(index: usize) -> Value {
    json!({"id":index+1,"title":TITLES[index],"available":true,
        "durationMs":217000+index*7000,"coverUri":cover(index),
        "artists":[{"id":11+index%4,"name":ARTISTS[index%4]}],
        "albums":[{"id":7,"title":"Тихие улицы","coverUri":cover(1)}]})
}
fn playlist(index: usize) -> Value {
    json!({"owner":{"uid":1234},"kind":index+3,
        "title":(["Вечерний маршрут","Звуки города","Новые горизонты"][index]),
        "trackCount":8,"cover":{"itemsUri":[cover(index+2)]}})
}
fn reply(stream: &mut TcpStream, status: u16, mime: &str, body: &[u8]) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status} OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(body);
}

// Serve the original encoding used by the playback regressions. The fixture
// traverses StreamResolver and the normal GStreamer worker before pausing;
// queue selection alone never makes the footer active.
pub(super) fn serve_original_media(stream: &mut TcpStream, headers: &str, media: &[u8]) {
    let range = headers.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("range").then_some(value.trim())
    });
    let range = range.map(|value| {
        let (start, end) = value
            .strip_prefix("bytes=")
            .unwrap()
            .split_once('-')
            .unwrap();
        let start = start.parse::<usize>().unwrap();
        let end = if end.is_empty() {
            media.len() - 1
        } else {
            end.parse::<usize>().unwrap().min(media.len() - 1)
        };
        assert!(start <= end && end < media.len());
        (start, end)
    });
    let (start, end) = range.unwrap_or((0, media.len() - 1));
    let status = if range.is_some() {
        "206 Partial Content"
    } else {
        "200 OK"
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: audio/mpeg\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n",
        end - start + 1
    );
    if range.is_some() {
        let _ = write!(
            stream,
            "Content-Range: bytes {start}-{end}/{}\r\n",
            media.len()
        );
    }
    let _ = stream.write_all(b"\r\n");
    if !headers.starts_with("HEAD ") {
        let _ = stream.write_all(&media[start..=end]);
    }
}

struct Fixture {
    origin: String,
    stop: Arc<AtomicBool>,
    images: Arc<AtomicUsize>,
    media_requests: Arc<AtomicUsize>,
    search_error: Arc<AtomicBool>,
    search_hold: Arc<AtomicBool>,
    disliked_tracks: Arc<AtomicBool>,
    server: Option<JoinHandle<()>>,
}
impl Fixture {
    fn new(media_seconds: i32) -> Self {
        Self::with_similar_tracks(media_seconds, false)
    }

    fn with_similar_tracks(media_seconds: i32, similar_tracks: bool) -> Self {
        let mut art = BTreeMap::new();
        for size in [200, 400, 1000] {
            for (index, color) in [
                0x8b59_aaff,
                0x2697_a5ff,
                0xd583_66ff,
                0x556a_9eff,
                0x608a_62ff,
            ]
            .into_iter()
            .enumerate()
            {
                let pixbuf = gtk::gdk_pixbuf::Pixbuf::new(
                    gtk::gdk_pixbuf::Colorspace::Rgb,
                    false,
                    8,
                    size,
                    size,
                )
                .unwrap();
                pixbuf.fill(color);
                // Original raster bands give visibly decoded covers without
                // borrowing any music artwork or the approved mockup assets.
                let band = gtk::gdk_pixbuf::Pixbuf::new(
                    gtk::gdk_pixbuf::Colorspace::Rgb,
                    false,
                    8,
                    size,
                    size / 8,
                )
                .unwrap();
                band.fill(color ^ 0x2525_2500);
                for y in [size / 4, size * 3 / 4] {
                    band.copy_area(0, 0, size, size / 8, &pixbuf, 0, y);
                }
                let format = if index % 2 == 0 { "png" } else { "jpeg" };
                art.insert(
                    (index, size),
                    (format, pixbuf.save_to_bufferv(format, &[]).unwrap()),
                );
            }
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let images = Arc::new(AtomicUsize::new(0));
        let search_error = Arc::new(AtomicBool::new(false));
        let search_hold = Arc::new(AtomicBool::new(false));
        let disliked_tracks = Arc::new(AtomicBool::new(false));
        let media_requests = Arc::new(AtomicUsize::new(0));
        let media = player::tests::generated_mp3_for_seconds(media_seconds);
        let server = {
            let stop = stop.clone();
            let images = images.clone();
            let search_error = search_error.clone();
            let search_hold = search_hold.clone();
            let disliked_tracks = disliked_tracks.clone();
            let media_requests = media_requests.clone();
            let origin = origin.clone();
            thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    let (mut stream, _) = match listener.accept() {
                        Ok(value) => value,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                            continue;
                        }
                        Err(_) => panic!("synthetic design listener failed"),
                    };
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut bytes = Vec::new();
                    let mut byte = [0];
                    while !bytes.ends_with(b"\r\n\r\n") {
                        if stream.read(&mut byte).unwrap_or(0) == 0 {
                            break;
                        }
                        bytes.push(byte[0]);
                        assert!(bytes.len() < 16 * 1024);
                    }
                    if !bytes.ends_with(b"\r\n\r\n") {
                        continue;
                    }
                    let headers = String::from_utf8(bytes).unwrap();
                    let lower = headers.to_ascii_lowercase();
                    let length = lower
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .map(|value| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    assert!(length < 16 * 1024);
                    let mut body = vec![0; length];
                    stream.read_exact(&mut body).unwrap();
                    let target = headers
                        .lines()
                        .next()
                        .unwrap()
                        .split_whitespace()
                        .nth(1)
                        .unwrap();
                    let url = reqwest::Url::parse(&format!("http://127.0.0.1{target}")).unwrap();
                    if url.path().starts_with("/get-mp3/")
                        || url.path().starts_with("/download-info/")
                    {
                        assert!(
                            !lower.contains("authorization:")
                                && !lower.contains("cookie:")
                                && !lower.contains("referer:")
                                && !lower.contains("origin:")
                        );
                        if url.path().starts_with("/download-info/") {
                            reply(&mut stream, 200, "application/xml", b"<download-info><host>s268myt.storage.yandex.net</host><path>/karin-original-design.mp3</path><ts>1700000000</ts><s>original-synthetic-input</s></download-info>");
                        } else {
                            media_requests.fetch_add(1, Ordering::AcqRel);
                            serve_original_media(&mut stream, &headers, &media);
                        }
                        continue;
                    }
                    if url.path().starts_with("/get-music-content/") {
                        assert!(
                            !lower.contains("authorization:")
                                && !lower.contains("cookie:")
                                && !lower.contains("referer:")
                        );
                        let parts: Vec<_> = url.path().split('/').collect();
                        let index = parts[3]
                            .strip_prefix("cover-")
                            .unwrap()
                            .parse::<usize>()
                            .unwrap();
                        let size = parts[4].split('x').next().unwrap().parse::<i32>().unwrap();
                        let (format, bytes) = art
                            .get(&(index, size))
                            .expect("bounded native artwork preset");
                        images.fetch_add(1, Ordering::AcqRel);
                        reply(
                            &mut stream,
                            200,
                            if *format == "jpeg" {
                                "image/jpeg"
                            } else {
                                "image/png"
                            },
                            bytes,
                        );
                        continue;
                    }
                    if url.path() == "/external-lyrics" {
                        assert!(!lower.contains("authorization:") && !lower.contains("cookie:"));
                        let lyrics = json!({
                            "trackName": TITLES[0], "artistName": ARTISTS[0], "duration": 217.0,
                            "syncedLyrics": "[00:00.00]Большие окна ловят свет\n[00:01.00]Над крышей слышен тихий шаг\n[00:02.00]Кораблик ждёт у берега\n[00:03.00]И огни отражены в воде\n[00:04.00]Город снова дышит ровно\n[00:05.00]За рекой встаёт рассвет"
                        });
                        reply(
                            &mut stream,
                            200,
                            "application/json",
                            lyrics.to_string().as_bytes(),
                        );
                        continue;
                    }
                    assert!(lower.contains(&format!("authorization: oauth {TOKEN}")));
                    assert!(
                        !lower.contains("cookie:") && !lower.contains("x-yandex-music-client:")
                    );
                    if url.path() == "/search" {
                        while search_hold.load(Ordering::Acquire) && !stop.load(Ordering::Acquire) {
                            thread::sleep(Duration::from_millis(5));
                        }
                    }
                    if url.path() == "/search" && search_error.load(Ordering::Acquire) {
                        reply(&mut stream, 503, "application/json", b"{}");
                        continue;
                    }
                    let tracks: Vec<_> = (0..8).map(track).collect();
                    let references: Vec<_> = tracks
                        .iter()
                        .enumerate()
                        .map(|(index, track)| json!({"id":index+1,"track":track}))
                        .collect();
                    let result = match url.path() {
                        path if path.starts_with("/tracks/")
                            && path.ends_with("/download-info") =>
                        {
                            json!({"result":[{"codec":"mp3","bitrateInKbps":192,"preview":false,"direct":false,
                                "downloadInfoUrl":format!("{origin}download-info/1")} ]})
                        }
                        "/account/status" => {
                            json!({"result":{"account":{"uid":1234,"displayName":"Synthetic design account"}}})
                        }
                        "/users/1234/likes/tracks" => {
                            json!({"result":{"library":{"uid":1234,"revision":1,"tracks":references}}})
                        }
                        "/users/1234/dislikes/tracks" => {
                            assert!(headers.starts_with("GET "));
                            let tracks = if disliked_tracks.load(Ordering::Acquire) {
                                &references[2..]
                            } else {
                                &[]
                            };
                            json!({"result":{"library":{"uid":1234,"revision":1,"tracks":tracks}}})
                        }
                        "/users/1234/dislikes/artists" => {
                            assert!(headers.starts_with("GET "));
                            json!({"result":[{"id":11,"name":"Aster Field","cover":{"uri":cover(1)}}]})
                        }
                        "/users/1234/playlists/list" => {
                            json!({"result":(0..3).map(playlist).collect::<Vec<_>>()})
                        }
                        "/users/1234/likes/playlists" => {
                            json!({"result":[{"playlist":{"owner":{"uid":4321},"kind":8,
                                "title":"Открытый горизонт","trackCount":8,
                                "cover":{"itemsUri":[cover(4)]}}}]})
                        }
                        "/users/4321/playlists/8"
                        | "/users/1234/playlists/3"
                        | "/users/1234/playlists/4"
                        | "/users/1234/playlists/5" => json!({"result":{"tracks":references}}),
                        "/albums/7/with-tracks" => {
                            json!({"result":{"id":7,"title":"Тихие улицы","coverUri":cover(1),"artists":[{"id":11,"name":"Aster Field"}],"volumes":[tracks]}})
                        }
                        "/artists/11/tracks" => {
                            assert!(headers.starts_with("GET "));
                            json!({"result":{"tracks":tracks,"pager":{"page":0,"perPage":50,"total":8}}})
                        }
                        "/tracks/1/similar" if similar_tracks => json!({"result": {
                            "track": {"id": 1}, "similarTracks": [{"id": 2}, {"id": 3}, {"id": 4}]
                        }}),
                        "/tracks" => {
                            let form = reqwest::Url::parse(&format!(
                                "http://127.0.0.1/?{}",
                                String::from_utf8(body).unwrap()
                            ))
                            .unwrap();
                            let ids: Vec<_> = form
                                .query_pairs()
                                .filter(|(key, _)| key == "track-ids")
                                .flat_map(|(_, value)| {
                                    value.split(',').map(str::to_owned).collect::<Vec<_>>()
                                })
                                .collect();
                            assert!(!ids.is_empty());
                            json!({"result":ids.iter().map(|id| track(id.split(':').next().unwrap().parse::<usize>().unwrap()-1)).collect::<Vec<_>>()})
                        }
                        "/search"
                            if url
                                .query_pairs()
                                .any(|(key, value)| key == "text" && value == "Нет совпадений") =>
                        {
                            json!({"result":{"text":"Нет совпадений"}})
                        }
                        "/search" => json!({"result":{"text":"Синтетическая музыка",
                            "tracks":{"total":8,"perPage":20,"page":0,"results":(1..=8).map(|id| json!({"id":id})).collect::<Vec<_>>()},
                            "albums":{"total":1,"perPage":20,"page":0,"results":[{"id":7,"title":"Тихие улицы","coverUri":cover(1),"artists":[{"id":11,"name":"Aster Field"}]}]},
                            "artists":{"total":1,"perPage":20,"page":0,"results":[{"id":11,"name":"Aster Field","cover":{"uri":cover(0)}}]},
                            "playlists":{"total":3,"perPage":20,"page":0,"results":(0..3).map(playlist).collect::<Vec<_>>()}}}),
                        path if headers.starts_with("GET ")
                            && tests::empty_secondary_catalog_response(path).is_some() =>
                        {
                            tests::empty_secondary_catalog_response(path).unwrap()
                        }
                        path if headers.starts_with("GET ")
                            && path
                                .strip_prefix("/tracks/")
                                .and_then(|id| id.strip_suffix("/supplement"))
                                .and_then(|id| id.parse::<usize>().ok())
                                .is_some_and(|id| (1..=8).contains(&id)) =>
                        {
                            json!({"result":{"lyrics":{"hasRights":true,
                                "fullLyrics":(1..=18).map(|line| format!("Original lyric verse {line}\nОригинальная строка для проверки интерфейса")).collect::<Vec<_>>().join("\n\n")}}})
                        }
                        _ => panic!("unexpected synthetic design API route"),
                    };
                    reply(
                        &mut stream,
                        200,
                        "application/json",
                        result.to_string().as_bytes(),
                    );
                }
            })
        };
        Self {
            origin,
            stop,
            images,
            media_requests,
            search_error,
            search_hold,
            disliked_tracks,
            server: Some(server),
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(server) = self.server.take()
            && !thread::panicking()
        {
            server.join().unwrap();
        }
    }
}

// Native actions are the only mode entry points used by the visual matrix.
// Mode intent is explicit application state, never inferred from an animation.
fn pane_open(this: &Controller) -> bool {
    this.panel_mode.get() != workspace::PanelMode::Closed
}
/// The actual host/surface allocations must agree with the central reservation.
/// Use logical GTK bounds so the same contract is checked at both pixel scales.
pub(super) fn assert_information_spacing(ui: &crate::ui::MainWindow) -> Value {
    use workspace::InfoPresentation;
    let this = &ui.music.controller;
    let host = this.info_host.borrow();
    let host = host.as_ref().unwrap();
    let panel = host.revealer().unwrap();
    assert!(panel.is_child_revealed());
    let overlay = panel.parent().unwrap().downcast::<gtk::Overlay>().unwrap();
    let bounds = panel.compute_bounds(&overlay).unwrap();
    let (leading, trailing, width, reserved, separation) = match host.presentation() {
        InfoPresentation::Compact => (6, 6, overlay.width() - 12, 0, 0),
        InfoPresentation::Medium => (0, 12, 300, 328, 16),
        InfoPresentation::Wide => (0, 12, 320, 352, 20),
    };
    let right_gap = overlay.width() as f32 - bounds.x() - bounds.width();
    assert!((right_gap - trailing as f32).abs() <= 0.5);
    assert_eq!(panel.margin_start(), leading);
    assert_eq!(panel.margin_end(), trailing);
    assert!((bounds.width() - width as f32).abs() <= 0.5);
    let content = host.content().unwrap();
    assert_eq!(content.margin_end(), reserved);
    if host.presentation() == InfoPresentation::Compact {
        assert!((bounds.x() - leading as f32).abs() <= 0.5);
    } else {
        let central = content.compute_bounds(&overlay).unwrap();
        assert!(bounds.x() - central.x() - central.width() >= separation as f32 - 0.5);
    }
    let surface = panel.surface().unwrap().compute_bounds(&panel).unwrap();
    assert!(surface.x().abs() <= 0.5);
    assert!((surface.width() - bounds.width()).abs() <= 0.5);
    json!({"presentation":format!("{:?}",host.presentation()),
        "host_bounds":[bounds.x(),bounds.y(),bounds.width(),bounds.height()],
        "viewport_width":overlay.width(),"right_gap_logical":right_gap,
        "leading_gap_logical":leading,"content_reserved_logical":reserved})
}

fn set_panel(ui: &crate::ui::MainWindow, mode: workspace::PanelMode) {
    use workspace::PanelMode;
    let this = &ui.music.controller;
    let previous = this.panel_mode.get();
    if previous != mode {
        if mode == PanelMode::Closed {
            // Closing is explicit. The current Lyrics toggle returns to Info.
            native_click(ui, &this.track_pane.close);
        } else if mode == PanelMode::Lyrics
            || (previous == PanelMode::Lyrics && mode == PanelMode::TrackInfo)
        {
            native_click(ui, &this.widgets.lyrics);
        } else {
            let action = match (previous, mode) {
                (PanelMode::Queue, PanelMode::Closed) => "win.music-queue",
                (_, PanelMode::Queue) => "win.music-queue",
                _ => "win.music-info",
            };
            gtk::prelude::WidgetExt::activate_action(&ui.window, action, None).unwrap();
        }
    }
    pump(|| this.panel_mode.get() == mode);
    pump(|| {
        this.info_host
            .borrow()
            .as_ref()
            .and_then(|host| host.revealer())
            .is_some_and(|panel| {
                if mode == PanelMode::Closed {
                    panel.progress() <= f64::EPSILON
                } else {
                    panel.is_child_revealed()
                }
            })
    });
    settle();
    if std::env::var_os("KARIN_V04_ASSERT_DENSITY").is_some() {
        settle_geometry(ui, "panel-mode");
    }
    if mode != PanelMode::Closed {
        assert_information_spacing(ui);
    }
}
fn set_pane(ui: &crate::ui::MainWindow, open: bool) {
    set_panel(
        ui,
        if open {
            workspace::PanelMode::TrackInfo
        } else {
            workspace::PanelMode::Closed
        },
    );
}
fn primary_destination(ui: &crate::ui::MainWindow, route: &str) {
    let action = match route {
        "home" => "win.music-home",
        "library" => "win.music-library",
        "playlists" => "win.music-playlists",
        _ => panic!("unknown fixture primary destination"),
    };
    gtk::prelude::WidgetExt::activate_action(&ui.window, action, None).unwrap();
    let this = &ui.music.controller;
    pump(|| this.widgets.stack.visible_child_name().as_deref() == Some(route));
    settle();
    assert!(
        descendants(ui.music.widget.upcast_ref())
            .into_iter()
            .all(|widget| !widget.is::<gtk::DropDown>()),
        "music routes must use the compact native sort menu; technical dropdowns remain forbidden"
    );
}
fn resize(ui: &crate::ui::MainWindow, width: i32, height: i32) {
    ui.window.set_default_size(width, height);
    let matches =
        || (ui.window.width() - width).abs() <= 32 && (ui.window.height() - height).abs() <= 32;
    let deadline = Instant::now() + Duration::from_secs(4);
    pump(|| matches() || Instant::now() >= deadline);
    assert!(
        matches(),
        "requested {width}x{height}, GTK allocated {}x{} (minimum {}x{}, header minimum width {})",
        ui.window.width(),
        ui.window.height(),
        ui.window.measure(gtk::Orientation::Horizontal, -1).0,
        ui.window
            .measure(gtk::Orientation::Vertical, ui.window.width())
            .0,
        ui.header.measure(gtk::Orientation::Horizontal, -1).0,
    );
    settle_geometry(ui, &format!("resize-{width}x{height}"));
    settle();
}
fn settle_geometry(ui: &crate::ui::MainWindow, stage: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    let last = RefCell::new(None);
    pump(|| match ui.verify_layout() {
        Ok(()) => true,
        Err(error) => {
            if last.replace(Some(error.clone())).as_ref() != Some(&error) {
                eprintln!("Synthetic design allocation {stage}: {error}");
            }
            Instant::now() >= deadline
        }
    });
    if let Err(error) = ui.verify_layout() {
        super::tests::capture_native(&format!(
            "failure-allocation-{stage}-scale{}",
            ui.window.scale_factor()
        ));
        panic!("native design allocation {stage} failed: {error}");
    }
}
fn row_metrics(ui: &crate::ui::MainWindow) -> (Vec<i32>, usize) {
    let list = &ui.music.controller.widgets.library_rows;
    let clip = list
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_then(|view| view.compute_bounds(&ui.window));
    let player = ui.music.player_bar.compute_bounds(&ui.window);
    let mut heights = Vec::new();
    let mut visible = 0;
    for row in descendants(list.upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::ListBoxRow>().ok())
    {
        heights.push(row.height());
        if row.is_mapped()
            && let Some(bounds) = row.compute_bounds(&ui.window)
            && let Some(clip) = clip
        {
            let bottom = player.map_or(clip.y() + clip.height(), |bar| {
                bar.y().min(clip.y() + clip.height())
            });
            if bounds.y() >= clip.y() - 1.0 && bounds.y() + bounds.height() <= bottom + 1.0 {
                visible += 1;
            }
        }
    }
    (heights, visible)
}
fn assert_footer_geometry(ui: &crate::ui::MainWindow) {
    let this = &ui.music.controller;
    assert!(
        !this.widgets.stop.is_mapped(),
        "Stop is system/internal-only"
    );
    if !this.widgets.player_revealer.reveals_child() {
        assert!(!this.widgets.player_revealer.is_child_revealed());
        assert_hidden_footer_geometry(ui);
        for control in [
            this.widgets.play.upcast_ref::<gtk::Widget>(),
            this.widgets.current_art_button.upcast_ref(),
            this.widgets.queue.upcast_ref(),
        ] {
            assert!(
                !control.is_mapped(),
                "an inactive footer must not retain a painted/focusable control"
            );
        }
        return;
    }
    assert!(this.widgets.player_revealer.is_child_revealed());
    let metadata = this
        .widgets
        .current_art_button
        .compute_bounds(&ui.window)
        .unwrap();
    for content in [
        this.widgets.current_art.upcast_ref::<gtk::Widget>(),
        this.widgets.current.upcast_ref(),
        this.widgets.current_artist.upcast_ref(),
    ] {
        assert!(
            content.is_ancestor(&this.widgets.current_art_button),
            "cover, title and artist belong to the single native info button"
        );
        let bounds = content.compute_bounds(&ui.window).unwrap();
        assert!(
            bounds.x() >= metadata.x() - 1.0
                && bounds.y() >= metadata.y() - 1.0
                && bounds.x() + bounds.width() <= metadata.x() + metadata.width() + 1.0
                && bounds.y() + bounds.height() <= metadata.y() + metadata.height() + 1.0,
            "whole current-track activation must include its visible metadata: {bounds:?}/{metadata:?}"
        );
    }
    for reaction in [
        &this.widgets.footer_reactions.like,
        &this.widgets.footer_reactions.dislike,
    ] {
        assert!(
            !reaction.is_ancestor(&this.widgets.current_art_button),
            "Like/Dislike stay outside the metadata button, preserving independent input/focus"
        );
    }
    let badge = player_bar::repeat_one_badge(&this.widgets.repeat)
        .expect("stable native literal-one badge");
    assert_eq!(badge.text(), "1");
    let one = this.model.borrow().queue.repeat_mode() == crate::queue::RepeatMode::One;
    assert_eq!(
        badge.is_visible(),
        one,
        "literal1 must reflect the shared repeat policy"
    );
    if one && this.widgets.repeat.is_mapped() {
        assert!(badge.is_mapped(), "literal1 must actually be painted");
    }
    let footer = ui.music.player_bar.compute_bounds(&ui.window).unwrap();
    safe_footer_geometry(ui);
    for name in [
        "music-now-playing-open",
        "music-current-info",
        "music-current-like",
        "music-current-dislike",
        "music-play",
        "music-next",
        "music-queue-toggle",
        "music-volume-menu",
        "music-progress",
    ] {
        let control = named_widget(&ui.music.player_bar, name);
        assert!(
            control.is_mapped(),
            "persistent footer control is missing: {name}"
        );
        let rect = control.compute_bounds(&ui.window).unwrap();
        assert!(rect.width() > 10.0 && rect.height() > 10.0);
        if matches!(
            name,
            "music-now-playing-open"
                | "music-current-info"
                | "music-current-like"
                | "music-current-dislike"
        ) {
            assert!(
                rect.width() >= 44.0 && rect.height() >= 44.0,
                "metadata and confirmed reactions remain usable pointer targets"
            );
        }
        assert!(
            rect.x() >= footer.x() - 1.0
                && rect.y() >= footer.y() - 1.0
                && rect.x() + rect.width() <= footer.x() + footer.width() + 1.0
                && rect.y() + rect.height() <= footer.y() + footer.height() + 1.0,
            "footer control escaped its allocated surface: {name} {rect:?} / {footer:?}"
        );
    }
    // All five real transport controls fit the new compact two-row bar. They
    // remain one set of buttons over the existing queue/controller, rather
    // than hiding its playback modes behind an otherwise unnecessary menu.
    for control in [
        this.widgets.shuffle.upcast_ref::<gtk::Widget>(),
        this.widgets.previous.upcast_ref(),
        this.widgets.play.upcast_ref(),
        this.widgets.next.upcast_ref(),
        this.widgets.repeat.upcast_ref(),
    ] {
        assert!(
            control.is_mapped(),
            "all five transport actions remain visible"
        );
        let rect = control.compute_bounds(&ui.window).unwrap();
        assert!(
            rect.width() >= 44.0 && rect.height() >= 44.0,
            "transport actions need usable native pointer targets: {rect:?}"
        );
        assert!(
            rect.x() >= footer.x() - 1.0
                && rect.y() >= footer.y() - 1.0
                && rect.x() + rect.width() <= footer.x() + footer.width() + 1.0
                && rect.y() + rect.height() <= footer.y() + footer.height() + 1.0,
            "compact transport must fit the actual footer: {rect:?}/{footer:?}"
        );
    }
    assert!(
        descendants(ui.music.player_bar.upcast_ref())
            .iter()
            .all(|widget| widget.widget_name() != "music-playback-modes" || !widget.is_mapped()),
        "an obsolete playback-modes menu must not duplicate the visible controls"
    );
    let like = named_widget(&ui.music.player_bar, "music-current-like");
    let dislike = named_widget(&ui.music.player_bar, "music-current-dislike");
    for reaction in [&like, &dislike] {
        let bounds = reaction.compute_bounds(&ui.window).unwrap();
        assert!(
            (bounds.width() - bounds.height()).abs() <= 1.0,
            "{} must retain a square hit target: {bounds:?}",
            reaction.widget_name()
        );
    }
    super::test_input::assert_inline_order(
        &ui.window,
        &[
            dislike,
            this.widgets.shuffle.clone().upcast(),
            this.widgets.previous.clone().upcast(),
            this.widgets.play.clone().upcast(),
            this.widgets.next.clone().upcast(),
            this.widgets.repeat.clone().upcast(),
            like,
        ],
    );
    if ui.music.player_bar.width() >= 720 {
        let transport = named_widget(&ui.music.player_bar, "music-transport")
            .compute_bounds(&ui.window)
            .unwrap();
        let center = this.widgets.player_main.compute_bounds(&ui.window).unwrap();
        assert!(
            (transport.x() + transport.width() / 2.0 - center.x() - center.width() / 2.0).abs()
                <= 2.0,
            "wide transport must stay visually centered, independent of metadata: transport={transport:?} main={center:?} footer={footer:?}"
        );
    }
}

// Bounds include each native control's complete CSS box, not just the
// painted slider trough. Edge gestures must remain outside its hit area.
fn safe_footer_geometry(ui: &crate::ui::MainWindow) -> serde_json::Value {
    let this = &ui.music.controller;
    if !this.widgets.player_revealer.reveals_child() {
        return serde_json::Value::Null;
    }
    let footer = ui.music.player_bar.compute_bounds(&ui.window).unwrap();
    let edge = ui.window.height() as f32;
    assert!(
        (footer.y() + footer.height() - edge).abs() <= 1.0,
        "the player surface must extend to the actual window edge: {footer:?} / {edge}"
    );
    assert!(ui.music.player_bar.has_css_class("music-player-surface"));
    let mut controls = BTreeMap::new();
    for name in [
        "music-now-playing-open",
        "music-current-info",
        "music-current-like",
        "music-current-dislike",
        "music-play",
        "music-previous",
        "music-next",
        "music-shuffle",
        "music-repeat",
        "music-queue-toggle",
        "music-lyrics-toggle",
        "music-volume-menu",
        "music-progress",
    ] {
        let control = named_widget(&ui.music.player_bar, name);
        assert!(
            control.is_mapped(),
            "safe-edge target must be mapped: {name}"
        );
        let bounds = control.compute_bounds(&ui.window).unwrap();
        let gap = edge - bounds.y() - bounds.height();
        assert!(
            gap >= 24.0,
            "{name} complete hit box needs 24 logical pixels below it: {bounds:?} / edge {edge}, gap {gap}"
        );
        controls.insert(
            name,
            json!({
                "bounds":[bounds.x(), bounds.y(), bounds.width(), bounds.height()],
                "bottom_gap_logical":gap,
                "bottom_gap_device":gap * ui.window.scale_factor() as f32,
            }),
        );
    }
    json!({"window_bottom_logical":edge,
        "surface":[footer.x(),footer.y(),footer.width(),footer.height()],
        "minimum_bottom_gap_logical":24,"controls":controls})
}

// A SlideUp Revealer alone may retain its concealed child's horizontal
// minimum. A fully closed player must release that minimum as well as its
// height, without hiding the child during a still-visible closing frame.
fn hidden_footer_geometry(ui: &crate::ui::MainWindow) -> serde_json::Value {
    let reveal = &ui.music.controller.widgets.player_revealer;
    let child = reveal.child().expect("one actual native footer child");
    let horizontal = |widget: &gtk::Widget| {
        let (minimum, natural, _, _) = widget.measure(gtk::Orientation::Horizontal, -1);
        [minimum, natural]
    };
    json!({
        "requested":reveal.reveals_child(),"child_revealed":reveal.is_child_revealed(),
        "height":reveal.height(),"child_visible":child.is_visible(),
        "child_mapped":child.is_mapped(),"child_horizontal":horizontal(&child),
        "revealer_horizontal":horizontal(reveal.upcast_ref()),
        "host_horizontal":horizontal(ui.music.player_bar.upcast_ref())
    })
}

fn assert_hidden_footer_geometry(ui: &crate::ui::MainWindow) {
    let geometry = hidden_footer_geometry(ui);
    assert_eq!(geometry["requested"], false, "{geometry}");
    assert_eq!(geometry["child_revealed"], false, "{geometry}");
    assert_eq!(geometry["height"], 0, "{geometry}");
    assert_eq!(geometry["child_visible"], false, "{geometry}");
    assert_eq!(geometry["child_mapped"], false, "{geometry}");
    assert_eq!(geometry["revealer_horizontal"], json!([0, 0]), "{geometry}");
    assert_eq!(geometry["host_horizontal"], json!([0, 0]), "{geometry}");
}

// The normal matrix contains one short title, one artist and one album.
// Scrolling remains appropriate for the separate long-metadata state, but the
// ordinary musical cluster must not leave a half Play button behind the footer.
fn assert_short_info_actions_visible(ui: &crate::ui::MainWindow) {
    let pane = &ui.music.controller.track_pane;
    let scroll = named_widget(&pane.widget, "music-track-pane-scroll");
    let viewport = scroll.compute_bounds(&ui.window).unwrap();
    for action in [
        pane.play.upcast_ref::<gtk::Widget>(),
        pane.enqueue.upcast_ref::<gtk::Widget>(),
        pane.menu.upcast_ref::<gtk::Widget>(),
    ] {
        assert!(
            action.is_mapped(),
            "normal TrackInfo action must actually map"
        );
        let rect = action.compute_bounds(&ui.window).unwrap();
        assert!(
            rect.x() >= viewport.x() - 1.0
                && rect.y() >= viewport.y() - 1.0
                && rect.x() + rect.width() <= viewport.x() + viewport.width() + 1.0
                && rect.y() + rect.height() <= viewport.y() + viewport.height() + 1.0,
            "normal short TrackInfo actions must fit the actual viewport: {} {rect:?}/{viewport:?}",
            action.widget_name()
        );
    }
}

fn current_collection_search(ui: &crate::ui::MainWindow) -> gtk::SearchEntry {
    let page = ui
        .music
        .controller
        .widgets
        .stack
        .visible_child()
        .expect("real visible collection page");
    descendants(&page)
        .into_iter()
        .find_map(|widget| {
            (widget.widget_name() == "music-collection-search" && widget.is_mapped())
                .then(|| widget.downcast::<gtk::SearchEntry>().unwrap())
        })
        .expect("the actual collection has one native, mapped track-search entry")
}

fn visible_collection_tracks(ui: &crate::ui::MainWindow) -> usize {
    let page = ui.music.controller.widgets.stack.visible_child().unwrap();
    descendants(&page)
        .into_iter()
        .filter(|widget| widget.widget_name() == "music-track-row" && widget.is_mapped())
        .count()
}

// Use the real SearchEntry signal path. Account/service/continuation and exact
// duplicate activation have their own input-driven regression fixture; these
// captures additionally prove the actual filtered composition at each width.
fn set_collection_query(ui: &crate::ui::MainWindow, text: &str, expected: usize) {
    let this = &ui.music.controller;
    let context = this.model.borrow().queue.context().cloned();
    current_collection_search(ui).set_text(text);
    pump(|| visible_collection_tracks(ui) == expected);
    assert_eq!(
        this.model.borrow().queue.context(),
        context.as_ref(),
        "changing the displayed collection filter must not replace the active queue"
    );
    assert_eq!(
        this.music_snapshot().map(|snapshot| snapshot.state),
        Some(crate::playback::PlaybackState::Paused),
        "filter presentation must not resume or restart actual paused media"
    );
}

fn responsive_collection_evidence(ui: &crate::ui::MainWindow, name: &str) {
    for (width, height, shape) in [
        (420, 720, "compact"),
        (850, 750, "reference"),
        (1440, 900, "wide"),
    ] {
        resize(ui, width, height);
        evidence(ui, &format!("{name}-{shape}"));
    }
}

fn collection_toolbar_layout(
    ui: &crate::ui::MainWindow,
    entry: &gtk::Widget,
    sort: &gtk::Widget,
) -> Value {
    assert!(entry.is::<gtk::SearchEntry>());
    let row = entry.parent().expect("mapped search entry has a toolbar");
    assert_eq!(row.widget_name(), "music-search-toolbar");
    let row_rect = row.compute_bounds(&ui.window).unwrap();
    let entry_rect = entry.compute_bounds(&ui.window).unwrap();
    let page_rect = ui
        .music
        .controller
        .widgets
        .stack
        .visible_child()
        .unwrap()
        .compute_bounds(&ui.window)
        .unwrap();
    let right = |rect: &gtk::graphene::Rect| rect.x() + rect.width();
    assert!(
        row_rect.x() >= -1.0
            && right(&row_rect) <= ui.window.width() as f32 + 1.0
            && (row_rect.x() - page_rect.x()).abs() <= 1.0
            && (right(&row_rect) - right(&page_rect)).abs() <= 1.0,
        "the toolbar must fill its actual collection page allocation: {row_rect:?}/{page_rect:?}"
    );
    assert!(
        entry_rect.width() >= 120.0 && entry_rect.height() <= 48.0 && entry_rect.height() > 0.0,
        "the search entry must remain usable and compact: {entry_rect:?}"
    );
    assert!((entry_rect.x() - row_rect.x()).abs() <= 1.0);
    let menu = sort.downcast_ref::<gtk::MenuButton>().unwrap();
    assert_eq!(menu.parent().as_ref(), Some(&row));
    assert_eq!(menu.tooltip_text().as_deref(), Some("Сортировка"));
    assert!(
        menu.popover().is_some(),
        "the sort button opens a native menu"
    );
    let rect = menu.compute_bounds(&ui.window).unwrap();
    let gap = rect.x() - right(&entry_rect);
    let center_y = |bounds: &gtk::graphene::Rect| bounds.y() + bounds.height() / 2.0;
    assert!(
        (28.0..=52.0).contains(&rect.width())
            && (28.0..=52.0).contains(&rect.height())
            && (rect.width() - rect.height()).abs() <= 8.0,
        "sort needs a square-sized native hit target: {rect:?}"
    );
    assert!(
        (2.0..=16.0).contains(&gap)
            && (center_y(&rect) - center_y(&entry_rect)).abs() <= 2.0
            && (right(&rect) - right(&row_rect)).abs() <= 1.0,
        "sort must share the entry's line without crowding or clipping: {entry_rect:?}/{rect:?}"
    );
    json!({
        "toolbar": [row_rect.x(),row_rect.y(),row_rect.width(),row_rect.height()],
        "entry": [entry_rect.x(),entry_rect.y(),entry_rect.width(),entry_rect.height()],
        "sort": [rect.x(),rect.y(),rect.width(),rect.height()],
        "page_width": page_rect.width(),
    })
}

fn global_search_layout(ui: &crate::ui::MainWindow) -> Option<Value> {
    let widgets = &ui.music.controller.widgets;
    if widgets.stack.visible_child_name().as_deref() != Some("search") || !widgets.stack.is_mapped()
    {
        return None;
    }
    let slot = &widgets.primary_navigation;
    assert!(widgets.search.is_mapped() && widgets.search.is_ancestor(slot));
    assert!(slot.is_ancestor(&ui.header) && widgets.nav_search.is_ancestor(&ui.header));
    assert!(
        descendants(&widgets.stack.visible_child().unwrap())
            .iter()
            .all(|widget| !widget.is::<gtk::SearchEntry>()),
        "the results page shares the header entry"
    );
    let entry = widgets.search.compute_bounds(&ui.window).unwrap();
    let toggle = widgets.nav_search.compute_bounds(&ui.window).unwrap();
    let slot_rect = widgets
        .search
        .parent()
        .unwrap()
        .compute_bounds(&ui.window)
        .unwrap();
    let navigation = slot.compute_bounds(&ui.window).unwrap();
    let header_rect = ui.header.compute_bounds(&ui.window).unwrap();
    let gap = toggle.x() - (entry.x() + entry.width());
    let field_space =
        super::test_input::available_title_width(&ui.window, slot) - toggle.width() - gap;
    let minimum = widgets.search.measure(gtk::Orientation::Horizontal, -1).0;
    assert!(
        entry.width() >= f32::max(minimum as f32, 120.0_f32.min(field_space))
            && entry.height() > 0.0
    );
    assert!(
        (entry.x() - slot_rect.x()).abs() <= 1.0
            && (entry.width() - slot_rect.width()).abs() <= 1.0
            && widgets.nav_search.is_ancestor(slot)
            && (1.0..=12.0).contains(&gap)
            && (entry.x() - navigation.x()).abs() <= 1.0
            && (toggle.x() + toggle.width() - navigation.x() - navigation.width()).abs() <= 1.0
            && navigation.x() >= header_rect.x() - 1.0
            && toggle.x() + toggle.width() <= header_rect.x() + header_rect.width() + 1.0
            && [entry, toggle].iter().all(|rect| {
                rect.y() >= header_rect.y() - 1.0
                    && rect.y() + rect.height() <= header_rect.y() + header_rect.height() + 1.0
            }),
        "entry and trailing toggle must share the primary navigation: {entry:?}/{toggle:?}/{header_rect:?}"
    );
    Some(json!({
        "entry": [entry.x(),entry.y(),entry.width(),entry.height()],
        "toggle": [toggle.x(),toggle.y(),toggle.width(),toggle.height()],
        "header": [header_rect.x(),header_rect.y(),header_rect.width(),header_rect.height()],
        "title_slot": [slot_rect.x(),slot_rect.y(),slot_rect.width(),slot_rect.height()],
    }))
}

fn collection_sort_evidence(ui: &crate::ui::MainWindow) {
    let page = ui.music.controller.widgets.stack.visible_child().unwrap();
    let sort = named_widget(&page, "music-collection-sort")
        .downcast::<gtk::MenuButton>()
        .unwrap();
    let this = &ui.music.controller;
    let context = this.model.borrow().queue.context().cloned();
    resize(ui, 420, 720);
    gtk::prelude::WidgetExt::activate_action(
        &sort,
        "collection-sort.order",
        Some(&"reverse".to_variant()),
    )
    .unwrap();
    pump(|| sort.has_css_class("music-collection-sort-active"));
    native_click(ui, &sort);
    let popup = sort.popover().unwrap();
    super::test_input::wait_for_layout(&ui.window, &popup);
    for label in [
        "Порядок коллекции",
        "Обратный порядок",
        "По названию",
        "По исполнителю",
    ] {
        assert!(tests::contains_text(popup.upcast_ref(), label), "{label}");
    }
    evidence(ui, "surface-liked-sort-menu-compact");
    popup.popdown();
    pump(|| !popup.is_mapped());
    gtk::prelude::WidgetExt::activate_action(
        &sort,
        "collection-sort.order",
        Some(&"provider".to_variant()),
    )
    .unwrap();
    pump(|| !sort.has_css_class("music-collection-sort-active"));
    assert_eq!(this.model.borrow().queue.context(), context.as_ref());
}

fn collection_layout(ui: &crate::ui::MainWindow) -> Value {
    let page = ui.music.controller.widgets.stack.visible_child().unwrap();
    let widgets = descendants(&page);
    let hero = widgets
        .iter()
        .find(|widget| widget.widget_name() == "music-liked-hero" && widget.is_mapped());
    let art = widgets
        .iter()
        .find(|widget| widget.widget_name() == "music-liked-cover" && widget.is_mapped());
    if let (Some(hero), Some(art)) = (hero, art) {
        // A freshly replaced empty/feed hero can map before its first GTK
        // allocation. Observe actual stable native layout rather than assert
        // against its transient zero rectangle or skip the artwork guard.
        super::test_input::wait_for_layout(&ui.window, art);
        let surface = hero.compute_bounds(&ui.window).unwrap();
        let cover = art.compute_bounds(&ui.window).unwrap();
        assert!(
            cover.width() >= 80.0 && (cover.width() - cover.height()).abs() <= 1.0,
            "Liked collection artwork must remain a readable native square: {cover:?}"
        );
        assert!(
            cover.x() >= surface.x() - 1.0
                && cover.y() >= surface.y() - 1.0
                && cover.x() + cover.width() <= surface.x() + surface.width() + 1.0
                && cover.y() + cover.height() <= surface.y() + surface.height() + 1.0,
            "Liked artwork must fit its actual responsive hero: {cover:?}/{surface:?}"
        );
        assert!(
            surface.height() <= ui.window.height() as f32 * 0.32,
            "the expressive collection hero must not dominate a short window: {surface:?}"
        );
        let title = widgets
            .iter()
            .find(|widget| widget.widget_name() == "music-liked-title")
            .unwrap()
            .downcast_ref::<gtk::Label>()
            .unwrap();
        assert!(
            !title.layout().is_ellipsized(),
            "the collection heading must stay readable, unlike bounded track metadata"
        );
    }
    let filters: Vec<_> = widgets
        .iter()
        .filter(|widget| widget.widget_name() == "music-collection-search" && widget.is_mapped())
        .collect();
    assert!(
        filters.len() <= 1,
        "one reusable filter per visible collection"
    );
    let filter_layout = filters.first().map(|filter| {
        let sort = named_widget(&page, "music-collection-sort");
        assert!(
            sort.is_mapped(),
            "a visible collection entry must retain the adjacent sort control"
        );
        let status_row = named_widget(&page, "music-collection-filter-status-row");
        if filter
            .downcast_ref::<gtk::SearchEntry>()
            .unwrap()
            .text()
            .is_empty()
        {
            assert!(!status_row.is_mapped(), "idle search has no progress row");
        }
        let mut layout = collection_toolbar_layout(ui, filter, &sort);
        if status_row.is_mapped() {
            let rect = status_row.compute_bounds(&ui.window).unwrap();
            assert!(
                rect.height() <= 56.0,
                "search status and its contextual action stay in one compact area: {rect:?}"
            );
            layout["status"] = json!([rect.x(), rect.y(), rect.width(), rect.height()]);
        }
        layout
    });
    let global_layout = global_search_layout(ui);
    assert!(
        widgets.iter().all(|widget| {
            !matches!(
                widget.widget_name().as_str(),
                "music-collection-index-all" | "music-search-button"
            )
        }),
        "compact search must not retain the old standalone submission controls"
    );
    json!({
        "liked_hero_size":hero.map(|widget| [widget.width(),widget.height()]),
        "liked_cover_size":art.map(|widget| [widget.width(),widget.height()]),
        "filter_size":filters.first().map(|widget| [widget.width(),widget.height()]),
        "filter_active":filters.first().is_some_and(|widget| !widget.downcast_ref::<gtk::SearchEntry>().unwrap().text().is_empty()),
        "filter_layout":filter_layout,
        "global_search_layout":global_layout,
        "visible_track_rows":visible_collection_tracks(ui),
    })
}

fn evidence(ui: &crate::ui::MainWindow, name: &str) {
    assert_footer_geometry(ui);
    collection_layout(ui);
    assert!(
        descendants(ui.music.widget.upcast_ref())
            .into_iter()
            .all(|widget| widget.widget_name() != "music-feed-continue"),
        "continuous track feeds must not reintroduce a manual pagination button"
    );
    let scale = ui.window.scale_factor();
    let name = format!("{name}-scale{scale}");
    let mut themed_collection_layouts = BTreeMap::new();
    super::tests::capture_native_themed(&name, |theme| {
        themed_collection_layouts.insert(theme, collection_layout(ui));
    });
    if std::env::var_os("KARIN_TEST_COMPARE_RENDER_READBACK").is_some()
        && (name.starts_with("surface-home-wide-scale")
            || name.starts_with("matrix-wide-panel-track-scale"))
    {
        compare_render_readback(ui, &name);
    }
    let (heights, visible) = row_metrics(ui);
    eprintln!(
        "Native design renderer: {}",
        ui.window.renderer().unwrap().type_().name()
    );
    eprintln!(
        "Synthetic design evidence: {name} logical={}x{} rows={heights:?} fully-visible={visible}",
        ui.window.width(),
        ui.window.height()
    );
    if let Ok(directory) = std::env::var("KARIN_TEST_CAPTURE_DIR") {
        let path =
            std::path::Path::new(&directory).join(format!("native-layout-scale{scale}.jsonl"));
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        for theme in ["light", "dark"] {
            let collection = &themed_collection_layouts[theme];
            writeln!(file,"{}",json!({"capture":format!("{name}-{theme}.png"),"logical_width":ui.window.width(),"logical_height":ui.window.height(),"scale":scale,"maximized":ui.window.is_maximized(),"pane_open":pane_open(&ui.music.controller),"panel_mode":format!("{:?}",ui.music.controller.panel_mode.get()),"renderer":ui.window.renderer().unwrap().type_().name(),"rows":heights,"fully_visible_rows":visible,"collection":collection,"source":"synthetic-loopback-musicservice-http-decoded-artwork","tracks":8,"footer_art_hit":[ui.music.controller.widgets.current_art_button.width(),ui.music.controller.widgets.current_art_button.height()],"footer_track_hit":[ui.music.controller.widgets.current_art_button.width(),ui.music.controller.widgets.current_art_button.height()],"footer_cover_size":[ui.music.controller.widgets.current_art.width(),ui.music.controller.widgets.current_art.height()],"footer_like_mapped":ui.music.controller.widgets.footer_reactions.like.first_child().is_some_and(|controls| controls.is_mapped()),"footer_title_width":ui.music.controller.widgets.current.width(),"player_requested_visible":ui.music.controller.widgets.player_revealer.reveals_child(),"player_child_revealed":ui.music.controller.widgets.player_revealer.is_child_revealed(),"player_height":ui.music.player_bar.height(),"footer_safe_geometry":safe_footer_geometry(ui),"player_state":format!("{:?}",ui.music.controller.music_snapshot().map(|snapshot|snapshot.state))})).unwrap();
        }
    }
}

// Optional diagnosis of Cairo/X11 partial-damage readback. This does not queue
// redraws, change widget visibility, or force a production renderer. The same
// current GTK render node is saved beside a second unmodified X11 readback.
fn compare_render_readback(ui: &crate::ui::MainWindow, name: &str) {
    let directory = std::path::PathBuf::from(std::env::var("KARIN_TEST_CAPTURE_DIR").unwrap());
    let paintable = gtk::WidgetPaintable::new(Some(&ui.window));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(
        &snapshot,
        f64::from(ui.window.width()),
        f64::from(ui.window.height()),
    );
    let node = snapshot
        .to_node()
        .expect("settled native window render node");
    let texture = ui.window.renderer().unwrap().render_texture(
        &node,
        Some(&gtk::graphene::Rect::new(
            0.0,
            0.0,
            ui.window.width() as f32,
            ui.window.height() as f32,
        )),
    );
    texture
        .save_to_png(directory.join(format!("diagnostic-gtk-render-{name}-dark.png")))
        .unwrap();
    let output = Command::new("xdotool")
        .args([
            "search",
            "--onlyvisible",
            "--name",
            "^Karin synthetic HTTP fixture$",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let windows = String::from_utf8(output.stdout).unwrap();
    let id = windows.lines().next().unwrap();
    assert!(id.bytes().all(|byte| byte.is_ascii_digit()));
    assert!(
        Command::new("import")
            .args(["-silent", "-screen", "-window", id])
            .arg(directory.join(format!("diagnostic-x11-readback-{name}-dark.png")))
            .status()
            .unwrap()
            .success()
    );
}

fn populated_window(
    active: bool,
) -> (
    Fixture,
    adw::Application,
    crate::ui::MainWindow,
    Page<Track>,
    Album,
) {
    populated_window_with_fixture(Fixture::new(4), active, true)
}

fn populated_window_with_fixture(
    fixture: Fixture,
    active: bool,
    select_initial: bool,
) -> (
    Fixture,
    adw::Application,
    crate::ui::MainWindow,
    Page<Track>,
    Album,
) {
    let service = MusicService::for_test(&fixture.origin);
    let token = AccessToken::for_test(TOKEN, Duration::from_secs(600));
    service.account(&token).unwrap();
    let liked = service.liked_tracks(&token, 0).unwrap();
    let playlists = service.playlists(&token, 0).unwrap();
    let album = service.album(&token, "7").unwrap();
    assert_eq!(liked.items.len(), 8);
    let context = select_initial.then(|| {
        PlaybackContext::new(
            ContextKind::LikedTracks,
            None,
            liked.items.clone(),
            0,
            false,
        )
        .unwrap()
    });
    let app = adw::Application::builder()
        .application_id("io.github.tracerxbrhd.Karin.DesignFixture")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let ui = super::super::build_with_music_pane(
        &app,
        crate::application::ConnectionService::new(crate::api::YandexApi::new().unwrap()),
        |app, window| {
            MusicPane::with_provider(
                app,
                window,
                Some(service),
                Arc::new(OfflineProvider),
                launch_system_browser,
            )
        },
    );
    let this = &ui.music.controller;
    this.artwork
        .as_ref()
        .unwrap()
        .set_test_origin(&fixture.origin)
        .unwrap();
    {
        let mut model = this.model.borrow_mut();
        model.token = Some(token);
        model.account_valid = true;
        model.liked = Some(Ok(liked.clone()));
        model.playlists = Some(Ok(playlists));
        if let Some(context) = &context {
            model.queue.replace_context(context.clone());
        }
    }
    this.widgets.account.set_text("Synthetic design account");
    this.render_controls();
    assert!(!ui.window.is_mapped());
    assert!(
        this.widgets.primary_navigation.get_visible(),
        "account admission before the window maps must enable the navigation surface"
    );
    this.render_queue();
    this.render_collection_overview();
    this.render_liked(Ok(liked.clone()), 0);
    if let Some(context) = context {
        this.select_track_info(liked.items[0].clone(), Some(context), true);
    }
    this.widgets.stack.set_visible_child_name("library");
    this.widgets.nav_liked.set_active(true);
    this.set_fixture_resolver(crate::stream::StreamResolver::for_test(
        &fixture.origin,
        &fixture.origin,
        &fixture.origin,
    ));
    ui.window.set_title(Some("Karin synthetic HTTP fixture"));
    ui.window.set_default_size(1440, 900);
    ui.window.present();
    pump(|| textures(&this.widgets.library_rows) >= 6);
    assert_decoded_artwork(&this.widgets.library_rows);
    diagnose_box_identities(&ui.window);
    if active {
        activate_design_player(&ui, &fixture);
    }
    assert!(fixture.images.load(Ordering::Acquire) > 0);
    let actual = ui.window.renderer().unwrap().type_().name().to_string();
    eprintln!("Native design renderer: {actual}");
    if let Ok(requested) = std::env::var("GSK_RENDERER") {
        match requested.as_str() {
            "cairo" => assert_eq!(actual, "GskCairoRenderer"),
            "ngl" | "opengl" => assert!(
                actual.to_ascii_lowercase().contains("glrenderer"),
                "requested GL renderer must not silently fall back: {actual}"
            ),
            "gl" => {
                assert!(
                    gtk::major_version() == 4 && gtk::minor_version() < 18,
                    "legacy GL is removed in GTK 4.18; use ngl without silent fallback"
                );
                assert_eq!(actual, "GskGLRenderer");
            }
            _ => {}
        }
    }
    (fixture, app, ui, liked, album)
}

// Opt-in, bounded synthetic-fixture diagnosis. GTK's measure warning names a
// native object pointer; match it to a real widget/ancestry without logging
// labels, catalog fields, request values or any application session data.
fn diagnose_box_identities(window: &adw::ApplicationWindow) {
    if std::env::var_os("KARIN_TEST_BOX_IDENTITIES").is_none() {
        return;
    }
    const LIMIT: usize = 512;
    let boxes = descendants(window.upcast_ref())
        .into_iter()
        .filter(|widget| widget.is::<gtk::Box>())
        .collect::<Vec<_>>();
    eprintln!(
        "Karin synthetic GtkBox identities: total={} logged={} limit={LIMIT}",
        boxes.len(),
        boxes.len().min(LIMIT)
    );
    for widget in boxes.iter().take(LIMIT) {
        let mut ancestry = Vec::new();
        let mut parent = widget.parent();
        for _ in 0..6 {
            let Some(ancestor) = parent else {
                break;
            };
            ancestry.push(format!(
                "{}:{}",
                ancestor.type_().name(),
                ancestor.widget_name().chars().take(96).collect::<String>()
            ));
            parent = ancestor.parent();
        }
        eprintln!(
            "Karin synthetic GtkBox identity: ptr={:p} name={} ancestors={ancestry:?}",
            widget.as_ptr(),
            widget.widget_name().chars().take(96).collect::<String>()
        );
    }
}

fn activate_design_player(ui: &crate::ui::MainWindow, fixture: &Fixture) {
    activate_design_player_observed(ui, fixture, false);
}

fn activate_design_player_observed(ui: &crate::ui::MainWindow, fixture: &Fixture, observe: bool) {
    use crate::playback::PlaybackState;
    let this = &ui.music.controller;
    let first = this
        .widgets
        .library_rows
        .row_at_index(0)
        .expect("first real loaded track row");
    if observe {
        observe_footer_transition(ui, "first-start", true, || native_click(ui, &first));
    } else {
        native_click(ui, &first);
    }
    pump(|| {
        this.music_snapshot()
            .is_some_and(|state| state.state == PlaybackState::Playing)
    });
    assert!(
        fixture.media_requests.load(Ordering::Acquire) > 0,
        "visible-state evidence must traverse the normal resolver and remote GStreamer source"
    );
    this.toggle_music();
    pump(|| {
        this.music_snapshot()
            .is_some_and(|state| state.state == PlaybackState::Paused)
    });
    pump(|| {
        this.widgets.player_revealer.is_child_revealed()
            && textures(&this.widgets.current_art) > 0
            && ["music-current-like", "music-current-dislike"]
                .iter()
                .all(|name| {
                    let button = named_widget(&ui.music.player_bar, name);
                    button.is_mapped() && button.is_sensitive()
                })
    });
    assert_decoded_artwork(&this.widgets.current_art);
    settle();
    diagnose_box_identities(&ui.window);
}

#[test]
#[ignore = "requires real GTK/X11 collection input and a synthetic Music account"]
fn native_collection_downloads_and_dislikes_open_from_the_collection() {
    use crate::audio_cache::{
        AudioCache, CachePolicy, OnlineStreamAuthority, ResourceKey,
        test_support::SyntheticAuthority,
    };
    use std::os::unix::fs::DirBuilderExt;
    gtk::init().unwrap();
    adw::init().unwrap();
    let _manager = WindowManager::start();
    let (fixture, _app, ui, liked, _) = populated_window(false);
    fixture.disliked_tracks.store(true, Ordering::Release);
    set_panel(&ui, workspace::PanelMode::Closed);
    let this = &ui.music.controller;
    let directory =
        std::env::temp_dir().join(format!("karin-collection-preview-{}", std::process::id()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let service = this.service.clone().unwrap();
    let token = this.model.borrow().token.clone().unwrap();
    let scope = service.cache_scope(&token).unwrap();
    let authority = Arc::new(SyntheticAuthority::default());
    let downloaded = liked.items[0].clone();
    authority.allow(&scope, &ResourceKey::track(&downloaded.id).unwrap());
    let cache = AudioCache::open(
        directory.join("audio"),
        Arc::new(OnlineStreamAuthority::with_storage_permission(authority)),
        CachePolicy::default(),
    )
    .unwrap();
    this.install_audio_cache_for_test(cache.clone(), scope);
    let lease = cache.lease().unwrap();
    let resolver =
        crate::stream::StreamResolver::for_test(&fixture.origin, &fixture.origin, &fixture.origin);
    let downloaded_title = downloaded.title.clone();
    thread::spawn(move || {
        crate::audio_cache::bridge::resolve(
            resolver,
            &service,
            &token,
            &downloaded.id,
            &crate::stream::DeliveryCancellation::new(),
            Some((cache, lease)),
        )
        .unwrap()
        .fill
        .unwrap()
        .with_track(&downloaded)
        .run()
        .unwrap();
    })
    .join()
    .unwrap();
    gtk::prelude::WidgetExt::activate_action(&ui.window, "win.music-collection", None).unwrap();
    let overview = &this.collection_overview.widget;
    let downloads = named_widget(overview, "music-collection-downloads-preview");
    let dislikes = named_widget(overview, "music-collection-disliked-preview");
    let downloaded_rows = named_widget(&downloads, "music-collection-downloads-preview-tracks")
        .downcast::<gtk::ListBox>()
        .unwrap();
    let disliked_rows = named_widget(&dislikes, "music-collection-disliked-preview-tracks")
        .downcast::<gtk::ListBox>()
        .unwrap();
    pump(|| {
        this.widgets.stack.visible_child_name().as_deref() == Some("collection")
            && !this.model.borrow().busy
            && downloaded_rows.row_at_index(0).is_some()
            && disliked_rows.row_at_index(2).is_some()
    });
    assert!(disliked_rows.row_at_index(3).is_none());
    let saved_row = downloaded_rows.row_at_index(0).unwrap();
    assert!(named_widget(&saved_row, "music-audio-cache-stored").is_visible());
    assert!(super::tests::contains_text(
        downloads.as_ref(),
        &downloaded_title
    ));
    assert!(super::tests::contains_text(dislikes.as_ref(), TITLES[2]));
    let bounds = || {
        (
            downloads.compute_bounds(overview).unwrap(),
            dislikes.compute_bounds(overview).unwrap(),
        )
    };
    let (download_rect, dislike_rect) = bounds();
    assert!(download_rect.x() + download_rect.width() <= dislike_rect.x());
    assert!((download_rect.y() - dislike_rect.y()).abs() < 1.0);
    resize(&ui, 420, 720);
    let (download_rect, dislike_rect) = bounds();
    assert!((download_rect.x() - dislike_rect.x()).abs() < 1.0);
    assert!(download_rect.y() + download_rect.height() <= dislike_rect.y());
    resize(&ui, 900, 650);
    let target_at_bottom = |name| {
        let target = named_widget(overview, name);
        let scroll = this.content_scroll.borrow().upgrade().unwrap();
        let adjustment = scroll.vadjustment();
        adjustment.set_value((adjustment.upper() - adjustment.page_size()).max(0.0));
        settle();
        target
    };
    native_click(&ui, &target_at_bottom("music-collection-open-disliked"));
    pump(|| {
        this.widgets.stack.visible_child_name().as_deref() == Some("detail")
            && !this.model.borrow().busy
            && super::tests::contains_text(this.widgets.detail.upcast_ref(), TITLES[7])
    });
    assert!(super::tests::contains_text(
        this.widgets.detail.upcast_ref(),
        "Мои дизлайки"
    ));
    let track_tab = named_widget(&this.widgets.detail, "music-disliked-tracks-tab")
        .downcast::<gtk::ToggleButton>()
        .unwrap();
    let artist_tab = named_widget(&this.widgets.detail, "music-disliked-artists-tab")
        .downcast::<gtk::ToggleButton>()
        .unwrap();
    assert_eq!(track_tab.label().as_deref(), Some("Треки · 6"));
    native_click(&ui, &artist_tab);
    pump(|| artist_tab.label().as_deref() == Some("Исполнители · 1"));
    assert!(named_widget(&this.widgets.detail, "music-disliked-artist-row").is_mapped());
    evidence(&ui, "dislikes-artists");
    native_click(&ui, &track_tab);
    pump(|| named_widget(&this.widgets.detail, "music-disliked-tracks").is_mapped());
    evidence(&ui, "dislikes-tracks");
    native_click(
        &ui,
        &named_widget(&this.widgets.detail, "music-detail-back"),
    );
    pump(|| this.widgets.stack.visible_child_name().as_deref() == Some("collection"));
    native_click(&ui, &target_at_bottom("music-collection-open-downloads"));
    pump(|| {
        this.widgets.stack.visible_child_name().as_deref() == Some("detail")
            && super::tests::contains_text(this.widgets.detail.upcast_ref(), &downloaded_title)
    });
    assert!(super::tests::contains_text(
        this.widgets.detail.upcast_ref(),
        "Скачанное"
    ));
    let offline_filter = named_widget(&this.widgets.detail, "music-downloads-offline");
    native_click(&ui, &offline_filter);
    pump(|| {
        super::tests::contains_text(
            this.widgets.detail.upcast_ref(),
            "Нет треков по этому фильтру.",
        )
    });
    native_click(
        &ui,
        &named_widget(&this.widgets.detail, "music-downloads-online"),
    );
    let search = named_widget(&this.widgets.detail, "music-downloads-search")
        .downcast::<gtk::SearchEntry>()
        .unwrap();
    let rows = named_widget(&this.widgets.detail, "music-downloads-tracks")
        .downcast::<gtk::ListBox>()
        .unwrap();
    pump(|| rows.row_at_index(0).is_some());
    native_click(&ui, &search);
    assert!(
        Command::new("xdotool")
            .args(["type", "no such download"])
            .status()
            .unwrap()
            .success()
    );
    pump(|| rows.row_at_index(0).is_none());
    assert!(
        Command::new("xdotool")
            .args(["key", "ctrl+a", "BackSpace"])
            .status()
            .unwrap()
            .success()
    );
    pump(|| rows.row_at_index(0).is_some());
    evidence(&ui, "downloads-list");
    this.model.borrow_mut().offline = true;
    this.offline_mode_changed();
    pump(|| {
        downloads.is_mapped() && !dislikes.is_mapped() && downloaded_rows.row_at_index(0).is_some()
    });
    let requires_online = downloaded_rows.row_at_index(0).unwrap();
    assert!(!requires_online.is_activatable());
    assert_eq!(
        requires_online.tooltip_text().as_deref(),
        Some("Для воспроизведения нужен интернет")
    );
    assert!(downloads.width() > overview.width() / 2);
    ui.music.close();
    ui.window.close();
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
#[ignore = "requires real GTK/X11 collection input and an isolated synthetic audio cache"]
fn native_collection_downloads_appends_below_the_viewport() {
    use crate::audio_cache::{
        AudioCache, CachePolicy, OnlineStreamAuthority, ResourceKey,
        test_support::SyntheticAuthority,
    };
    use std::os::unix::fs::DirBuilderExt;

    gtk::init().unwrap();
    adw::init().unwrap();
    let _manager = WindowManager::start();
    let (fixture, _app, ui, liked, _) = populated_window(false);
    set_panel(&ui, workspace::PanelMode::Closed);
    let this = &ui.music.controller;
    let directory =
        std::env::temp_dir().join(format!("karin-downloads-scroll-{}", std::process::id()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let service = this.service.clone().unwrap();
    let token = this.model.borrow().token.clone().unwrap();
    let scope = service.cache_scope(&token).unwrap();
    let authority = Arc::new(SyntheticAuthority::default());
    let tracks = (1..=53)
        .map(|index| {
            let mut track = liked.items[0].clone();
            track.id = (1000 + index).to_string();
            track.title = format!("Сохранённый трек {index:02}");
            authority.allow(&scope, &ResourceKey::track(&track.id).unwrap());
            track
        })
        .collect::<Vec<_>>();
    let cache = AudioCache::open(
        directory.join("audio"),
        Arc::new(OnlineStreamAuthority::with_storage_permission(authority)),
        CachePolicy::default(),
    )
    .unwrap();
    this.install_audio_cache_for_test(cache.clone(), scope);
    let lease = cache.lease().unwrap();
    let resolver =
        crate::stream::StreamResolver::for_test(&fixture.origin, &fixture.origin, &fixture.origin);
    thread::spawn(move || {
        for track in tracks {
            crate::audio_cache::bridge::resolve(
                resolver.clone(),
                &service,
                &token,
                &track.id,
                &crate::stream::DeliveryCancellation::new(),
                Some((cache.clone(), lease.clone())),
            )
            .unwrap()
            .fill
            .unwrap()
            .with_track(&track)
            .run()
            .unwrap();
        }
    })
    .join()
    .unwrap();
    gtk::prelude::WidgetExt::activate_action(&ui.window, "win.music-collection", None).unwrap();
    let preview = named_widget(
        &this.collection_overview.widget,
        "music-collection-downloads-preview-tracks",
    )
    .downcast::<gtk::ListBox>()
    .unwrap();
    pump(|| preview.row_at_index(2).is_some());
    assert!(preview.row_at_index(3).is_none());
    let scroll = this.content_scroll.borrow().upgrade().unwrap();
    let adjustment = scroll.vadjustment();
    adjustment.set_value((adjustment.upper() - adjustment.page_size()).max(0.0));
    settle();
    native_click(
        &ui,
        &named_widget(
            &this.collection_overview.widget,
            "music-collection-open-downloads",
        ),
    );
    let rows = named_widget(&this.widgets.detail, "music-downloads-tracks")
        .downcast::<gtk::ListBox>()
        .unwrap();
    pump(|| rows.row_at_index(49).is_some() && adjustment.upper() > 2000.0);
    let retained = rows.row_at_index(46).unwrap();
    assert!(rows.row_at_index(50).is_none());
    assert!(named_widget(&retained, "music-audio-cache-stored").is_visible());
    adjustment.set_value(adjustment.upper() - adjustment.page_size() - 365.0);
    let before = adjustment.value();
    settle();
    for _ in 0..4 {
        native_pointer_button(&ui, &scroll, "5");
        if rows.row_at_index(52).is_some() {
            break;
        }
    }
    pump(|| rows.row_at_index(52).is_some());
    assert_eq!(rows.row_at_index(46), Some(retained.clone()));
    assert!(named_widget(&retained, "music-audio-cache-stored").is_visible());
    assert!(adjustment.value() >= before - 1.0);
    assert!(rows.row_at_index(53).is_none());
    ui.music.close();
    ui.window.close();
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
#[ignore = "isolated GTK/X11 design evidence; run under Xvfb with GDK_SCALE=1 and2"]
fn native_design_matched_matrix_and_populated_surfaces() {
    gtk::init().unwrap();
    adw::init().unwrap();
    let _manager = WindowManager::start();
    let (fixture, _app, ui, liked, album) = populated_window(false);
    let this = &ui.music.controller;
    set_panel(&ui, workspace::PanelMode::Closed);
    // Queue selection is deliberately idle. The footer must stay absent until
    // the real resolver/worker request below; hidden captures are not a forced
    // visibility facsimile or evidence of service audibility.
    for (width, height, shape) in [
        (420, 720, "compact"),
        (900, 650, "medium"),
        (1440, 900, "wide"),
    ] {
        resize(&ui, width, height);
        assert!(!this.widgets.player_revealer.reveals_child());
        evidence(&ui, &format!("surface-player-hidden-{shape}"));
    }
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(true);
    activate_design_player_observed(&ui, &fixture, true);
    evidence(&ui, "surface-player-visible-paused");
    // Nine geometries × four genuine panel modes × two themes × two
    // separate scale processes =144 current images. The archived 2e3 baseline
    // adds only this reference-size tuple to its original test harness; its
    // application source and complete motion checks remain unchanged.
    let mut previous_entry_width = 0;
    for (width, height, name) in [
        (420, 720, "compact"),
        (720, 650, "narrow"),
        (850, 750, "reference"),
        (900, 650, "medium"),
        (1280, 800, "desktop"),
        (1440, 900, "wide"),
        (1650, 930, "owner-wide"),
        (1920, 1080, "large"),
    ] {
        set_pane(&ui, false);
        resize(&ui, width, height);
        let entry_width = current_collection_search(&ui).width();
        assert!(
            entry_width > previous_entry_width,
            "collection entry must grow with the content allocation at {name}: {previous_entry_width} → {entry_width}"
        );
        previous_entry_width = entry_width;
        for (mode, label) in [
            (workspace::PanelMode::Closed, "closed"),
            (workspace::PanelMode::TrackInfo, "track"),
            (workspace::PanelMode::Lyrics, "lyrics"),
            (workspace::PanelMode::Queue, "queue"),
        ] {
            set_panel(&ui, mode);
            if mode == workspace::PanelMode::TrackInfo {
                pump(|| textures(&this.track_pane.widget) > 0);
                assert_short_info_actions_visible(&ui);
            } else if mode == workspace::PanelMode::Queue {
                pump(|| textures(&this.widgets.queue_rows) > 0);
            } else if mode == workspace::PanelMode::Lyrics {
                pump(|| {
                    tests::contains_text(
                        this.track_pane.extras.lyrics_widget.upcast_ref(),
                        "Original lyric verse 1",
                    )
                });
            } else {
                pump(|| textures(&this.widgets.library_rows) > 0);
            }
            evidence(&ui, &format!("matrix-{name}-panel-{label}"));
            if name == "medium"
                && mode == workspace::PanelMode::Closed
                && std::env::var_os("KARIN_V04_ASSERT_DENSITY").is_some()
            {
                let (_, visible) = row_metrics(&ui);
                // The owner now requests a real 144px collection cover plus
                // its native search row, replacing the earlier 64px summary.
                // Preserve useful visible music without shrinking typography
                // or artwork to imitate the obsolete six-row composition.
                assert!(
                    visible >= 3,
                    "900x650 collection hero/search must leave at least three whole track rows; observed {visible}"
                );
            }
        }
    }
    set_pane(&ui, false);
    ui.window.maximize();
    pump(|| ui.window.is_maximized());
    settle_geometry(&ui, "maximized");
    for (mode, label) in [
        (workspace::PanelMode::Closed, "closed"),
        (workspace::PanelMode::TrackInfo, "track"),
        (workspace::PanelMode::Lyrics, "lyrics"),
        (workspace::PanelMode::Queue, "queue"),
    ] {
        set_panel(&ui, mode);
        if mode == workspace::PanelMode::TrackInfo {
            assert_short_info_actions_visible(&ui);
        }
        evidence(&ui, &format!("matrix-maximized-panel-{label}"));
    }
    set_pane(&ui, false);
    ui.window.unmaximize();
    pump(|| !ui.window.is_maximized());
    resize(&ui, 1440, 900);

    primary_destination(&ui, "home");
    responsive_collection_evidence(&ui, "surface-home");
    primary_destination(&ui, "library");
    evidence(&ui, "surface-liked-tab");
    set_collection_query(&ui, "гОриЗоНт", 1);
    responsive_collection_evidence(&ui, "surface-liked-filter");
    let full_width = current_collection_search(&ui).width();
    set_panel(&ui, workspace::PanelMode::Queue);
    let narrowed = current_collection_search(&ui);
    assert!(narrowed.width() < full_width);
    assert_eq!(narrowed.text(), "гОриЗоНт");
    evidence(&ui, "surface-liked-filter-wide-queue");
    // Closing the native panel invalidates allocation immediately. Sample the first
    // GTK frame actually painted with the panel closed, even on slow software GL.
    let reveal = this
        .info_host
        .borrow()
        .as_ref()
        .unwrap()
        .revealer()
        .unwrap();
    let clock = ui.window.frame_clock().unwrap();
    let painted_width = Rc::new(Cell::new(None));
    let handler = clock.connect_after_paint({
        let width = painted_width.clone();
        move |_| {
            if width.get().is_none() && !reveal.reveals_child() && reveal.progress() <= f64::EPSILON
            {
                width.set(Some(narrowed.width()));
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    set_panel(&ui, workspace::PanelMode::Closed);
    pump(|| painted_width.get().is_some() || Instant::now() >= deadline);
    clock.disconnect(handler);
    assert_eq!(painted_width.get(), Some(full_width));
    assert_eq!(current_collection_search(&ui).width(), full_width);
    set_collection_query(&ui, "Нет такой синтетической композиции", 0);
    resize(&ui, 850, 750);
    evidence(&ui, "surface-liked-filter-empty");
    set_collection_query(&ui, "", 8);
    collection_sort_evidence(&ui);
    // At the reference width the four owned/Create tiles wrap, placing the
    // liked section below the viewport. Its artwork correctly waits for real
    // visibility before HTTP. Admit all four decoded covers in the wide view
    // first; the following responsive captures still exercise the smaller
    // layouts without weakening the decoded-artwork assertions.
    resize(&ui, 1440, 900);
    primary_destination(&ui, "playlists");
    pump(|| {
        !this.model.borrow().busy
            && textures(&this.playlist_grid.widget) >= 3
            && textures(&this.liked_playlist_grid.widget) >= 1
    });
    responsive_collection_evidence(&ui, "surface-playlists-tab");
    let playlist = this
        .model
        .borrow()
        .playlists
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .items[0]
        .clone();
    this.open_playlist(playlist, 0);
    pump(|| !this.model.borrow().busy && textures(&this.widgets.detail) >= 6);
    evidence(&ui, "surface-playlist");
    set_collection_query(&ui, "mIRA", 2);
    responsive_collection_evidence(&ui, "surface-playlist-filter");
    set_collection_query(&ui, "", 8);
    let cover = album.cover.clone();
    this.render_album(Rc::new(album), 0);
    pump(|| textures(&this.widgets.detail) >= 6);
    evidence(&ui, "surface-album");
    set_collection_query(&ui, "mIRA", 2);
    resize(&ui, 900, 650);
    evidence(&ui, "surface-album-filter-medium");
    set_collection_query(&ui, "", 8);
    this.open_artist(
        Artist {
            id: "11".into(),
            name: "Aster Field".into(),
            cover: cover.clone(),
        },
        0,
    );
    pump(|| !this.model.borrow().busy && visible_collection_tracks(&ui) == 8);
    set_collection_query(&ui, "mIRA", 2);
    evidence(&ui, "surface-artist-filter-medium");
    this.open_search_playlist(
        SearchPlaylist {
            id: PlaylistId {
                owner: "4321".into(),
                kind: "8".into(),
            },
            title: "Открытый горизонт".into(),
            track_count: Some(8),
            cover,
        },
        0,
    );
    pump(|| !this.model.borrow().busy && visible_collection_tracks(&ui) == 8);
    set_collection_query(&ui, "mIRA", 2);
    evidence(&ui, "surface-open-playlist-filter-medium");

    let origin_page = this.widgets.stack.visible_child().unwrap();
    gtk::prelude::WidgetExt::activate_action(&ui.window, "win.music-search", None).unwrap();
    super::test_input::wait_for_layout(&ui.window, &this.widgets.search);
    assert_eq!(this.widgets.stack.visible_child().unwrap(), origin_page);
    evidence(&ui, "surface-global-search-open");
    this.widgets.search.set_text("Синтетическая музыка");
    this.widgets.search.emit_by_name::<()>("activate", &[]);
    pump(|| !this.model.borrow().busy && textures(&this.widgets.search_sections) >= 5);
    responsive_collection_evidence(&ui, "surface-global-search");
    evidence(&ui, "surface-unified-search");
    resize(&ui, 900, 650);
    evidence(&ui, "surface-global-search-medium");
    resize(&ui, 1920, 1080);
    evidence(&ui, "surface-global-search-large");
    ui.window.maximize();
    pump(|| ui.window.is_maximized());
    settle_geometry(&ui, "search-maximized");
    evidence(&ui, "surface-global-search-maximized");
    ui.window.unmaximize();
    pump(|| !ui.window.is_maximized());
    resize(&ui, 1440, 900);
    set_panel(&ui, workspace::PanelMode::Queue);
    pump(|| textures(&this.widgets.queue_rows) >= 6);
    evidence(&ui, "surface-queue");
    set_panel(&ui, workspace::PanelMode::TrackInfo);
    evidence(&ui, "surface-track-info");
    set_panel(&ui, workspace::PanelMode::Closed);

    // Real native window action/dialog rather than a fixture settings facsimile.
    gtk::prelude::WidgetExt::activate_action(&ui.window, "win.preferences", None).unwrap();
    pump(|| ui.window.visible_dialog().is_some());
    settle();
    evidence(&ui, "surface-preferences");
    ui.window.visible_dialog().unwrap().force_close();
    pump(|| ui.window.visible_dialog().is_none());

    assert_eq!(
        this.widgets.stack.visible_child_name().as_deref(),
        Some("search")
    );
    fixture.search_error.store(true, Ordering::Release);
    this.widgets.search.emit_by_name::<()>("activate", &[]);
    pump(|| !this.model.borrow().busy && this.widgets.search_feedback.is_visible());
    settle();
    evidence(&ui, "surface-search-error-retry");
    fixture.search_error.store(false, Ordering::Release);
    this.widgets.search.emit_by_name::<()>("activate", &[]);
    pump(|| !this.model.borrow().busy && textures(&this.widgets.search_sections) >= 5);
    gtk::prelude::WidgetExt::activate_action(&ui.window, "win.music-search", None).unwrap();
    pump(|| gtk::prelude::GtkWindowExt::focus(&ui.window).is_some());
    let found = Command::new("xdotool")
        .args([
            "search",
            "--onlyvisible",
            "--name",
            "^Karin synthetic HTTP fixture$",
        ])
        .output()
        .unwrap();
    assert!(found.status.success());
    let ids = String::from_utf8(found.stdout).unwrap();
    let id = ids.lines().next().unwrap();
    assert!(id.bytes().all(|byte| byte.is_ascii_digit()));
    assert!(
        Command::new("xdotool")
            .args(["windowfocus", id, "key", "--clearmodifiers", "Tab"])
            .status()
            .unwrap()
            .success()
    );
    settle();
    evidence(&ui, "surface-keyboard-focus");
    this.widgets.search.set_text("Нет совпадений");
    pump(|| {
        !this.model.borrow().busy
            && tests::contains_text(
                this.widgets.search_sections.upcast_ref(),
                "Ничего не найдено. Попробуйте другой запрос.",
            )
    });
    settle();
    evidence(&ui, "surface-search-empty");

    // The hold is a real pending loopback request, rather than a painted mock
    // spinner or a production demo state. Release before fixture cleanup.
    fixture.search_hold.store(true, Ordering::Release);
    this.model.borrow_mut().search_scope = None;
    this.widgets.search.set_text("Синтетическая задержка");
    this.widgets.search.emit_by_name::<()>("activate", &[]);
    pump(|| this.model.borrow().busy);
    evidence(&ui, "surface-search-loading");
    fixture.search_hold.store(false, Ordering::Release);
    pump(|| !this.model.borrow().busy);

    primary_destination(&ui, "library");
    this.set_music_shuffle(true);
    this.set_music_repeat(crate::queue::RepeatMode::Queue);
    set_panel(&ui, workspace::PanelMode::Queue);
    let repeat_geometry = this.widgets.repeat.compute_bounds(&ui.window).unwrap();
    let repeat_surface = this.widgets.repeat.child().unwrap();
    evidence(&ui, "surface-player-shuffle-repeat-queue");
    this.set_music_repeat(crate::queue::RepeatMode::One);
    settle();
    assert_eq!(
        repeat_surface,
        this.widgets.repeat.child().unwrap(),
        "mode changes reuse one native overlay"
    );
    assert_eq!(
        repeat_geometry,
        this.widgets.repeat.compute_bounds(&ui.window).unwrap(),
        "literal1 must not move transport"
    );
    evidence(&ui, "surface-player-shuffle-repeat-one");
    this.set_music_shuffle(false);
    this.set_music_repeat(crate::queue::RepeatMode::Off);
    set_panel(&ui, workspace::PanelMode::Closed);

    primary_destination(&ui, "library");
    pump(|| !this.model.borrow().busy);
    let mut unusual = liked.items.clone();
    unusual[0].title = "Длинное синтетическое название композиции — несколько частей ночного путешествия, продолжение и финал".into();
    unusual[0].artists =
        vec!["Очень длинное синтетическое имя исполнителя и приглашённые музыканты".into()];
    unusual[0].cover = None;
    unusual[1].available = false;
    let previous_occurrence = this.model.borrow().queue.current_occurrence_id().cloned();
    this.render_liked(
        Ok(Page {
            items: unusual,
            has_more: true,
        }),
        0,
    );
    resize(&ui, 900, 650);
    let first = this.widgets.library_rows.row_at_index(0).unwrap();
    native_click(&ui, &first);
    pump(|| {
        this.music_snapshot()
            .is_some_and(|snapshot| snapshot.state == crate::playback::PlaybackState::Playing)
    });
    let occurrence = this.model.borrow().queue.current_occurrence_id().cloned();
    assert!(occurrence.is_some() && occurrence != previous_occurrence);
    native_click(&ui, &this.widgets.play);
    pump(|| {
        this.music_snapshot()
            .is_some_and(|snapshot| snapshot.state == crate::playback::PlaybackState::Paused)
            && this.widgets.player_revealer.is_child_revealed()
    });
    evidence(&ui, "surface-long-metadata-missing-art-unavailable-partial");
    set_panel(&ui, workspace::PanelMode::TrackInfo);
    evidence(&ui, "surface-long-metadata-information");
    resize(&ui, 420, 720);
    evidence(&ui, "surface-long-metadata-compact-information");
    set_panel(&ui, workspace::PanelMode::Closed);
    this.render_liked(
        Ok(Page {
            items: Vec::new(),
            has_more: false,
        }),
        0,
    );
    evidence(&ui, "surface-empty-library");

    resize(&ui, 1440, 900);
    primary_destination(&ui, "playlists");
    {
        let mut model = this.model.borrow_mut();
        model.liked = Some(Ok(liked.clone()));
        let mut page = model.playlists.as_ref().unwrap().as_ref().unwrap().clone();
        page.items.truncate(1);
        model.playlists = Some(Ok(page));
    }
    let owned = this.model.borrow().playlists.as_ref().unwrap().clone();
    this.render_playlists(owned, 0);
    settle();
    evidence(&ui, "surface-playlists-few-owned");
    {
        let mut model = this.model.borrow_mut();
        let first = model.playlists.as_ref().unwrap().as_ref().unwrap().items[0].clone();
        let items = (0..24)
            .map(|index| {
                let mut playlist = first.clone();
                playlist.id.kind = (index + 3).to_string();
                playlist.title = format!("Синтетическая коллекция {}", index + 1);
                playlist
            })
            .collect();
        model.playlists = Some(Ok(Page {
            items,
            has_more: true,
        }));
    }
    let owned = this.model.borrow().playlists.as_ref().unwrap().clone();
    this.render_playlists(owned, 0);
    settle();
    evidence(&ui, "surface-playlists-large-collection");
    {
        let mut model = this.model.borrow_mut();
        model.liked = Some(Ok(Page {
            items: Vec::new(),
            has_more: false,
        }));
        model.playlists = Some(Ok(Page {
            items: Vec::new(),
            has_more: false,
        }));
    }
    let owned = this.model.borrow().playlists.as_ref().unwrap().clone();
    this.render_playlists(owned, 0);
    settle();
    evidence(&ui, "surface-playlists-empty-owned");
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(true);
    observe_footer_transition(&ui, "explicit-stop", false, || this.stop_music());
    assert!(!this.widgets.player_revealer.reveals_child());
    evidence(&ui, "surface-player-hidden-after-stop");
    ui.music.close();
    ui.window.close();
    settle();
}

#[test]
#[ignore = "fresh-process native first-footer observation; ordinary damage, no graphics initialization"]
fn native_first_footer_reveal_after_startup_without_graphics_initialization() {
    gtk::init().unwrap();
    adw::init().unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(true);
    // The opt-in desktop diagnostic also runs on native Wayland, where XTest
    // and an X11 window manager cannot drive the application. CI keeps XTest.
    let desktop = std::env::var_os("KARIN_COLD_DESKTOP").is_some();
    let _manager = (!desktop).then(WindowManager::start);
    // Only normal startup readiness (mapped library rows/decoded visible art)
    // precedes Play. In particular there is no static capture, resize, settle,
    // initialized-panel fixture or offscreen renderer call before this click.
    let (fixture, _app, ui, _, _) = populated_window_with_fixture(Fixture::new(4), false, false);
    let this = &ui.music.controller;
    assert!(this.model.borrow().queue.context().is_none());
    assert!(this.model.borrow().queue.items().is_empty());
    assert!(this.music_snapshot().is_none());
    assert!(this.info_selection.borrow().is_none());
    let panel = this
        .info_host
        .borrow()
        .as_ref()
        .unwrap()
        .revealer()
        .unwrap();
    // A retained preference may still express TrackInfo intent. Without any
    // selected/current occurrence, actual information is unavailable and its
    // surface must stay closed; the first real Play may reveal it naturally.
    assert!(!panel.reveals_child());
    assert!(panel.progress() <= f64::EPSILON);
    assert!(!panel.surface().unwrap().is_mapped());
    assert!(!this.widgets.player_revealer.reveals_child());
    assert_eq!(this.widgets.player_revealer.height(), 0);
    assert_hidden_footer_geometry(&ui);
    let activate_row = |row: &gtk::ListBoxRow| {
        if desktop {
            assert!(row.is_mapped());
            assert!(gtk::prelude::WidgetExt::activate(row));
        } else {
            native_click(&ui, row);
        }
    };
    let first = this.widgets.library_rows.row_at_index(0).unwrap();
    observe_footer_transition_with_baseline(&ui, "startup-first-start", true, false, false, || {
        activate_row(&first)
    });
    pump(|| {
        this.music_snapshot()
            .is_some_and(|snapshot| snapshot.state == crate::playback::PlaybackState::Playing)
    });
    assert!(fixture.media_requests.load(Ordering::Acquire) > 0);
    this.toggle_music();
    pump(|| {
        this.music_snapshot()
            .is_some_and(|snapshot| snapshot.state == crate::playback::PlaybackState::Paused)
    });
    assert!(this.widgets.player_revealer.is_child_revealed());
    if !desktop {
        super::tests::capture_native(&format!(
            "startup-footer-paused-scale{}",
            ui.window.scale_factor()
        ));
    }
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(true);
    observe_footer_transition(&ui, "startup-explicit-stop", false, || this.stop_music());
    assert_eq!(this.widgets.player_revealer.height(), 0);
    assert!(!this.widgets.play.is_mapped());

    // Measure a real repeated request separately, after the unchanged cold
    // observation and completed Stop. This never initializes graphics before
    // the first click and is not evidence of cold first-use responsiveness.
    let repeat = this.widgets.library_rows.row_at_index(0).unwrap();
    observe_footer_transition_with_baseline(&ui, "startup-repeat-start", true, false, true, || {
        activate_row(&repeat)
    });
    pump(|| {
        this.music_snapshot()
            .is_some_and(|snapshot| snapshot.state == crate::playback::PlaybackState::Playing)
    });
    observe_footer_transition_with_baseline(&ui, "startup-repeat-stop", false, true, true, || {
        this.stop_music()
    });
    assert_eq!(this.widgets.player_revealer.height(), 0);
    assert!(!this.widgets.play.is_mapped());
    ui.music.close();
    ui.window.close();
    settle();
}

// Raw first-use evidence is intentionally separate from the initialized panel
// quality gate. Never turn a missing cold intermediate into a synthetic frame,
// alter the normal reveal duration, or describe this as a cold-latency PASS.
fn observe_footer_transition(
    ui: &crate::ui::MainWindow,
    name: &str,
    opening: bool,
    activate: impl FnOnce(),
) {
    observe_footer_transition_with_baseline(ui, name, opening, true, false, activate);
}

fn observe_footer_transition_with_baseline(
    ui: &crate::ui::MainWindow,
    name: &str,
    opening: bool,
    capture_initial_frame: bool,
    prior_playback: bool,
    activate: impl FnOnce(),
) {
    struct Frame {
        time: i64,
        callback_enter_us: u128,
        observation_duration_us: u128,
        height: i32,
        requested: bool,
        revealed: bool,
        child_visible: bool,
        child_mapped: bool,
        child: Option<gtk::graphene::Rect>,
        node: Option<gtk::gsk::RenderNode>,
    }
    let reveal = &ui.music.controller.widgets.player_revealer;
    assert_eq!(
        reveal.transition_type(),
        gtk::RevealerTransitionType::SlideUp
    );
    assert_eq!(reveal.transition_duration(), 240);
    assert!(gtk::Settings::default().unwrap().is_gtk_enable_animations());
    let frames = Rc::new(RefCell::new(Vec::new()));
    let captured = frames.clone();
    let window = ui.window.clone();
    let observed = reveal.clone();
    let clock = window.frame_clock().unwrap();
    let started = Instant::now();
    let initial_height = reveal.height();
    let initial_requested = reveal.reveals_child();
    let initial_hidden_geometry =
        (initial_height == 0 && !initial_requested).then(|| hidden_footer_geometry(ui));
    let handler = clock.connect_after_paint(move |clock| {
        let entered = started.elapsed().as_micros();
        let paintable = gtk::WidgetPaintable::new(Some(&window));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(
            &snapshot,
            f64::from(window.width()),
            f64::from(window.height()),
        );
        let node = snapshot.to_node();
        let child_widget = observed.child().expect("one actual native footer child");
        let child = child_widget.compute_bounds(&window);
        captured.borrow_mut().push(Frame {
            time: clock.frame_time(),
            callback_enter_us: entered,
            observation_duration_us: started.elapsed().as_micros() - entered,
            height: observed.height(),
            requested: observed.reveals_child(),
            revealed: observed.is_child_revealed(),
            child_visible: child_widget.is_visible(),
            child_mapped: child_widget.is_mapped(),
            child,
            node,
        });
    });
    if capture_initial_frame {
        ui.window.queue_draw();
        pump(|| !frames.borrow().is_empty());
    }
    let activation_started_us = started.elapsed().as_micros();
    let activation_started_monotonic_us = glib::monotonic_time();
    activate();
    let activation_returned_us = started.elapsed().as_micros();
    pump(|| {
        reveal.reveals_child() == opening
            && if opening {
                reveal.is_child_revealed()
            } else {
                reveal.height() == 0 && !ui.music.controller.widgets.play.is_mapped()
            }
    });
    let endpoint_observed_us = started.elapsed().as_micros();
    let endpoint_observed_monotonic_us = glib::monotonic_time();
    ui.window.queue_draw();
    let endpoint_count = frames.borrow().len();
    pump(|| frames.borrow().len() > endpoint_count);
    clock.disconnect(handler);
    let final_hidden_geometry = (!opening).then(|| hidden_footer_geometry(ui));
    let frames = frames.borrow();
    let maximum_height = frames.iter().map(|frame| frame.height).max().unwrap();
    let intermediate: Vec<_> = frames
        .iter()
        .enumerate()
        .filter(|(_, frame)| {
            frame.height > 0
                && frame.height < maximum_height
                && frame.requested == opening
                && (!opening || !frame.revealed)
        })
        .map(|(index, _)| index)
        .collect();
    let directory = motion_diagnostic_directory();
    std::fs::create_dir_all(&directory).unwrap();
    let scale = ui.window.scale_factor();
    let records = frames
        .iter()
        .enumerate()
        .map(|(index, frame)| {
            json!({
                "native_frame_index":index,"frame_time":frame.time,"height":frame.height,
                "callback_enter_us":frame.callback_enter_us,"observation_duration_us":frame.observation_duration_us,
                "native_frame_gap_us":index.checked_sub(1).map(|previous|frame.time-frames[previous].time),
                "requested":frame.requested,"child_revealed":frame.revealed,
                "child_visible":frame.child_visible,"child_mapped":frame.child_mapped,
                "child":frame.child.map(|rect|[rect.x(),rect.y(),rect.width(),rect.height()]),
                "has_render_node":frame.node.is_some()
            })
        })
        .collect::<Vec<_>>();
    let mut selected = std::collections::BTreeSet::from([0, frames.len() - 1]);
    for percent in [25, 50, 75] {
        if let Some(index) = intermediate.iter().copied().min_by_key(|index| {
            (i64::from(frames[*index].height) * 100 - i64::from(maximum_height) * percent).abs()
        }) {
            selected.insert(index);
        }
    }
    let reversals = frames
        .windows(2)
        .enumerate()
        .filter_map(|(index, pair)| {
            let reversed = if opening {
                pair[1].height < pair[0].height
            } else {
                pair[1].height > pair[0].height
            };
            (reversed && pair.iter().all(|frame| frame.requested == opening))
                .then_some([index, index + 1])
        })
        .collect::<Vec<_>>();
    let saved_reversals = reversals.iter().take(4).copied().collect::<Vec<_>>();
    for pair in &saved_reversals {
        selected.extend(pair.iter().copied());
    }
    selected.retain(|index| frames[*index].node.is_some());
    let desktop = std::env::var_os("KARIN_COLD_DESKTOP").is_some();
    if desktop {
        // The existing-display diagnostic writes timing/structure only.
        selected.clear();
    }
    let natural_child_heights = frames
        .iter()
        .filter_map(|frame| frame.child.map(|rect| rect.height() as i32))
        .collect::<std::collections::BTreeSet<_>>();
    let visible_child_heights = frames
        .iter()
        .filter(|frame| frame.child_visible && frame.child_mapped && frame.height > 0)
        .filter_map(|frame| frame.child.filter(|rect| rect.height() > 0.0))
        .map(|rect| rect.height() as i32)
        .collect::<std::collections::BTreeSet<_>>();
    let concealed_child_heights = frames
        .iter()
        .filter(|frame| !frame.child_visible || !frame.child_mapped || frame.height == 0)
        .filter_map(|frame| frame.child.map(|rect| rect.height() as i32))
        .collect::<std::collections::BTreeSet<_>>();
    let scope = if prior_playback {
        "raw-repeat-start-or-stop-observation"
    } else {
        "raw-first-start-or-stop-observation"
    };
    let mut summary = json!({"transition":name,"scope":scope,
        "cold_first_use_latency_accepted":false,"synthetic_frames":false,
        "animations_enabled":gtk::Settings::default().unwrap().is_gtk_enable_animations(),
        "transition_type":"SlideUp","transition_duration_ms":240,
        "baseline_frame_before_activation":capture_initial_frame,
        "initial_height":initial_height,"initial_requested":initial_requested,
        "initial_hidden_geometry":initial_hidden_geometry,"final_hidden_geometry":final_hidden_geometry,
        "activation_started_us":activation_started_us,
        "graphics_initialization_before_play":prior_playback,
        "prior_playback_completed":prior_playback,
        "scale":scale,"renderer":ui.window.renderer().unwrap().type_().name(),
        "after_paint_count":frames.len(),"intermediate_frame_count":intermediate.len(),
        "node_none_count":frames.iter().filter(|frame|frame.node.is_none()).count(),
        "intermediate_evidence_available":!intermediate.is_empty(),"frames":records,
        "natural_child_heights":natural_child_heights,"saved_frame_indices":selected,
        "visible_child_heights":visible_child_heights,"concealed_child_heights":concealed_child_heights,
        "observed_height_reversal_count":reversals.len(),"reversal_capture_limit":4,
        "selected_reversal_frame_pairs":saved_reversals,
        "selection_coordinate":"nearest-observed-allocation-height-not-animation-time-or-progress"});
    let Value::Object(metrics) = json!({
        "activation_started_monotonic_us":activation_started_monotonic_us,
        "activation_returned_us":activation_returned_us,
        "activation_duration_us":activation_returned_us-activation_started_us,
        "endpoint_observed_us":endpoint_observed_us,
        "endpoint_observed_monotonic_us":endpoint_observed_monotonic_us,
        "activation_to_endpoint_us":endpoint_observed_us-activation_started_us,
        "first_requested_after_paint_us":frames.iter().find(|frame| frame.requested == opening).map(|frame|frame.callback_enter_us),
        "first_visible_after_paint_us":frames.iter().find(|frame|frame.height > 0 && frame.child_mapped).map(|frame|frame.callback_enter_us),
        "maximum_native_frame_gap_us":frames.windows(2).map(|pair|pair[1].time-pair[0].time).max(),
        "sum_native_frame_gaps_us":frames.windows(2).map(|pair|pair[1].time-pair[0].time).sum::<i64>(),
        "observation_callback_total_us":frames.iter().map(|frame|frame.observation_duration_us).sum::<u128>(),
        "observation_callback_max_us":frames.iter().map(|frame|frame.observation_duration_us).max(),
        "display":gtk::gdk::Display::default().unwrap().type_().name(),
        "input_driver":if desktop{"gtk-row-activation"}else{"x11-xtest"},
        "image_exports_enabled":!desktop,
    }) else {
        unreachable!()
    };
    summary.as_object_mut().unwrap().extend(metrics);
    std::fs::write(
        directory.join(format!("footer-{name}-scale{scale}.json")),
        serde_json::to_vec_pretty(&summary).unwrap(),
    )
    .unwrap();
    eprintln!("Karin native footer observation: {summary}");
    // Save only actual native observations, never representative static poses.
    for index in selected {
        let Some(node) = &frames[index].node else {
            continue;
        };
        let snapshot = gtk::Snapshot::new();
        snapshot.scale(scale as f32, scale as f32);
        snapshot.append_node(node);
        let texture = ui.window.renderer().unwrap().render_texture(
            snapshot.to_node().unwrap(),
            Some(&gtk::graphene::Rect::new(
                0.0,
                0.0,
                (ui.window.width() * scale) as f32,
                (ui.window.height() * scale) as f32,
            )),
        );
        texture
            .save_to_png(directory.join(format!("footer-{name}-frame{index:03}-scale{scale}.png")))
            .unwrap();
    }
    // Keep the full raw evidence even when a real lifecycle invariant fails.
    // Concealed/unmapped allocations are deliberately excluded from the
    // visible child's stable height; GTK may retain an old allocation there.
    assert_eq!(
        visible_child_heights.len(),
        1,
        "normal visible footer content must keep its native height: {summary}"
    );
    for frame in frames
        .iter()
        .filter(|frame| !frame.requested && frame.height > 0)
    {
        assert!(
            frame.child_visible,
            "a positive-height closing frame must retain its actual visible child: {summary}"
        );
    }
    if let Some(geometry) = initial_hidden_geometry.as_ref() {
        assert_eq!(geometry["child_revealed"], false, "{geometry}");
        assert_eq!(geometry["child_visible"], false, "{geometry}");
        assert_eq!(geometry["child_mapped"], false, "{geometry}");
        assert_eq!(geometry["revealer_horizontal"], json!([0, 0]), "{geometry}");
        assert_eq!(geometry["host_horizontal"], json!([0, 0]), "{geometry}");
    }
    if !opening {
        let endpoint = frames.last().unwrap();
        assert_eq!(endpoint.height, 0, "{summary}");
        assert!(
            !endpoint.child_visible && !endpoint.child_mapped,
            "{summary}"
        );
        assert_hidden_footer_geometry(ui);
    }
}

#[derive(Clone)]
struct MotionFrame {
    progress: f64,
    time: i64,
    node: gtk::gsk::RenderNode,
    host: gtk::graphene::Rect,
    viewport: Option<gtk::graphene::Rect>,
    trailing_gap: i32,
    central: Option<gtk::graphene::Rect>,
    surface: Option<gtk::graphene::Rect>,
    children: Vec<Option<gtk::graphene::Rect>>,
    mapped: Vec<bool>,
}

struct MotionTick {
    time: i64,
    progress: f64,
    callback_enter_us: u128,
    elapsed_us: u128,
    has_render_node: bool,
}

pub(super) fn named_widget(root: &impl IsA<gtk::Widget>, name: &str) -> gtk::Widget {
    descendants(root.as_ref())
        .into_iter()
        .find(|widget| widget.widget_name() == name)
        .unwrap_or_else(|| panic!("missing real native widget: {name}"))
}

fn native_click(ui: &crate::ui::MainWindow, widget: &impl IsA<gtk::Widget>) {
    native_pointer_button(ui, widget, "1");
}

fn native_pointer_button(ui: &crate::ui::MainWindow, widget: &impl IsA<gtk::Widget>, button: &str) {
    let started = Instant::now();
    let clock = ui.window.frame_clock().unwrap();
    let initial_frame_time = clock.frame_time();
    let (x, y) = super::test_input::pointer(&ui.window, widget, super::test_input::Target::Center);
    let target_ready_us = started.elapsed().as_micros();
    let mut search = Command::new("xdotool")
        .args([
            "search",
            "--onlyvisible",
            "--name",
            "^Karin synthetic HTTP fixture$",
        ])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Searching X11 also crosses into another process. Keep GTK dispatching
    // throughout input preparation, not only while delivering the click.
    pump(|| search.try_wait().unwrap().is_some());
    let result = search.wait_with_output().unwrap();
    assert!(result.status.success());
    let windows = String::from_utf8(result.stdout).unwrap();
    let id = windows.lines().next().unwrap();
    assert!(id.bytes().all(|byte| byte.is_ascii_digit()));
    let search_completed_us = started.elapsed().as_micros();
    // Keep GTK's frame clock advancing while X11 delivers the real press and
    // release. Waiting synchronously for xdotool can make an animation start
    // from an old frame timestamp and skip its first quarter in the fixture.
    let mut child = Command::new("xdotool")
        .args([
            "mousemove",
            "--window",
            id,
            &x.to_string(),
            &y.to_string(),
            "click",
            button,
        ])
        .spawn()
        .unwrap();
    let mut result = None;
    pump(|| {
        result = child.try_wait().unwrap();
        result.is_some()
    });
    assert!(result.unwrap().success());
    eprintln!(
        "Karin synthetic motion input: {}",
        json!({"widget":widget.as_ref().widget_name().as_str(),"target_ready_us":target_ready_us,"search_completed_us":search_completed_us,"command_completed_us":started.elapsed().as_micros(),"initial_frame_time":initial_frame_time,"returned_frame_time":clock.frame_time()})
    );
}

fn assert_window_header_drag(ui: &crate::ui::MainWindow, handle: &gtk::WindowHandle) -> String {
    let find = Command::new("xdotool")
        .args([
            "search",
            "--onlyvisible",
            "--name",
            "^Karin synthetic HTTP fixture$",
        ])
        .output()
        .unwrap();
    assert!(find.status.success());
    let windows = String::from_utf8(find.stdout).unwrap();
    let id = windows.lines().next().unwrap();
    let position = || {
        let geometry = Command::new("xdotool")
            .args(["getwindowgeometry", "--shell", id])
            .output()
            .unwrap();
        assert!(geometry.status.success());
        let geometry = String::from_utf8(geometry.stdout).unwrap();
        ["X=", "Y="].map(|key| {
            geometry
                .lines()
                .find_map(|line| line.strip_prefix(key))
                .unwrap()
                .parse::<i32>()
                .unwrap()
        })
    };
    let before = position();
    let (x, y) = super::test_input::pointer(&ui.window, handle, super::test_input::Target::Center);
    let mut drag = Command::new("xdotool")
        .args([
            "mousemove",
            "--window",
            id,
            &x.to_string(),
            &y.to_string(),
            "mousedown",
            "1",
            "sleep",
            "0.08",
            "mousemove_relative",
            "--",
            "24",
            "16",
            "sleep",
            "0.12",
            "mousemove_relative",
            "--",
            "52",
            "36",
            "sleep",
            "0.12",
            "mouseup",
            "1",
        ])
        .spawn()
        .unwrap();
    pump(|| drag.try_wait().unwrap().is_some());
    assert!(drag.wait().unwrap().success());
    settle();
    let after = position();
    assert!(
        after[0] - before[0] >= 20 && after[1] - before[1] >= 20,
        "dragging the Now Playing heading should move the real window: {before:?} -> {after:?}"
    );
    id.to_owned()
}

fn snapshot_motion_frame(
    window: &adw::ApplicationWindow,
    panel: &super::sliding_panel::SlidingPanel,
    children: &[gtk::Widget],
    time: i64,
) -> Option<MotionFrame> {
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(
        &snapshot,
        f64::from(window.width()),
        f64::from(window.height()),
    );
    Some(MotionFrame {
        progress: panel.progress(),
        time,
        node: snapshot.to_node()?,
        host: panel
            .compute_bounds(window)
            .unwrap_or_else(|| gtk::graphene::Rect::new(0.0, 0.0, 0.0, 0.0)),
        viewport: panel
            .parent()
            .and_then(|widget| widget.compute_bounds(window)),
        trailing_gap: panel.margin_end(),
        // Compact is a dedicated subview; desktop content must remain outside
        // the moving pane even during its first/last partial frame.
        central: if panel.property::<bool>("compact-presentation") {
            None
        } else {
            panel
                .parent()
                .and_downcast::<gtk::Overlay>()
                .and_then(|overlay| overlay.child())
                .filter(|content| content.is_visible())
                .and_then(|content| content.compute_bounds(window))
        },
        surface: panel
            .surface()
            .and_then(|surface| surface.compute_bounds(window)),
        children: children
            .iter()
            .map(|widget| widget.compute_bounds(window))
            .collect(),
        mapped: children.iter().map(|widget| widget.is_mapped()).collect(),
    })
}

// Choose a globally close, strictly distinct native frame for each phase.
// Independent nearest-neighbour picks can incorrectly reuse a 62.5% frame
// for both 50% and 75%; that is not five-stage motion evidence.
fn motion_phase_indices(frames: &[MotionFrame]) -> [usize; 5] {
    let mut order: Vec<_> = (0..frames.len()).collect();
    order.sort_by(|a, b| frames[*a].progress.total_cmp(&frames[*b].progress));
    assert!(
        order.len() >= 5,
        "five distinct completed native frames are required"
    );
    let first = order[0];
    let last = *order.last().unwrap();
    assert!(frames[first].progress <= 0.001 && frames[last].progress >= 0.999);
    let mut best: Option<(f64, [usize; 5])> = None;
    for a in 1..order.len() - 1 {
        let da = (frames[order[a]].progress - 0.25).abs();
        if da > 0.17 {
            continue;
        }
        for b in a + 1..order.len() - 1 {
            let db = (frames[order[b]].progress - 0.5).abs();
            if db > 0.17 {
                continue;
            }
            for c in b + 1..order.len() - 1 {
                let dc = (frames[order[c]].progress - 0.75).abs();
                if dc > 0.17 {
                    continue;
                }
                let indices = [first, order[a], order[b], order[c], last];
                let times: std::collections::BTreeSet<_> =
                    indices.iter().map(|index| frames[*index].time).collect();
                if times.len() != 5 {
                    continue;
                }
                let score = da + db + dc;
                if best.as_ref().is_none_or(|(previous, _)| score < *previous) {
                    best = Some((score, indices));
                }
            }
        }
    }
    best.unwrap_or_else(|| {
        panic!(
            "five DISTINCT native quarter frames unavailable; sampled={:?}",
            frames
                .iter()
                .map(|frame| (frame.progress, frame.time))
                .collect::<Vec<_>>()
        )
    })
    .1
}

fn assert_whole_surface(frames: &[MotionFrame], opening: bool) -> [usize; 5] {
    let moving: Vec<_> = frames
        .iter()
        .filter(|frame| frame.progress > 0.01 && frame.progress < 0.99)
        .collect();
    assert!(
        moving.len() >= 3,
        "ordinary native motion must expose intermediate frames"
    );
    let complete = frames
        .iter()
        .max_by(|a, b| a.progress.total_cmp(&b.progress))
        .unwrap();
    let surface = complete.surface.expect("fully open surface allocation");
    assert!(surface.width() >= 280.0);
    let child_offsets: Vec<_> = complete
        .children
        .iter()
        .map(|rect| {
            rect.map(|rect| {
                (
                    rect.x() - surface.x(),
                    rect.y() - surface.y(),
                    rect.width(),
                    rect.height(),
                )
            })
        })
        .collect();
    for frame in &moving {
        let current = frame.surface.expect("moving full surface allocation");
        assert!(
            frame.mapped.iter().all(|mapped| *mapped),
            "actual visible heading/art/credits/album/actions must stay mapped throughout motion: {:?}",
            frame.mapped
        );
        assert!(
            (current.width() - surface.width()).abs() <= 1.0,
            "surface must translate at full width, never reflow during reveal"
        );
        assert!((current.height() - surface.height()).abs() <= 1.0);
        let viewport = frame.viewport.expect("the real workspace stays allocated");
        assert_eq!(frame.trailing_gap, complete.trailing_gap);
        assert!(
            (viewport.x() + viewport.width()
                - frame.host.x()
                - frame.host.width()
                - frame.trailing_gap as f32)
                .abs()
                <= 0.5,
            "the outer gap stays inside the actual workspace during motion"
        );
        let expected_x = viewport.x() + viewport.width()
            - (frame.host.width() + frame.trailing_gap as f32) * frame.progress as f32;
        assert!(
            (current.x() - expected_x).abs() <= 1.5,
            "whole surface translation differs from native animation progress"
        );
        if let Some(central) = frame.central {
            assert!(
                central.x() + central.width() <= current.x() + 1.5,
                "desktop reservation must clear the moving pane in every native frame"
            );
        }
        for (rect, expected) in frame.children.iter().zip(&child_offsets) {
            let rect = rect.expect("heading/artwork/text/actions remain allocated during motion");
            let expected = expected.unwrap();
            let actual = (
                rect.x() - current.x(),
                rect.y() - current.y(),
                rect.width(),
                rect.height(),
            );
            assert!(
                (actual.0 - expected.0).abs() <= 1.5
                    && (actual.1 - expected.1).abs() <= 1.5
                    && (actual.2 - expected.2).abs() <= 1.5
                    && (actual.3 - expected.3).abs() <= 1.5,
                "every child must move with the same fixed-size surface: {actual:?} vs {expected:?}"
            );
        }
    }
    for pair in frames.windows(2) {
        assert!(pair[1].time >= pair[0].time);
        assert!(
            if opening {
                pair[1].progress + 0.001 >= pair[0].progress
            } else {
                pair[1].progress <= pair[0].progress + 0.001
            },
            "motion direction reversed unexpectedly"
        );
    }
    motion_phase_indices(frames)
}

fn save_motion_frames(
    ui: &crate::ui::MainWindow,
    frames: &[MotionFrame],
    phases: [usize; 5],
    name: &str,
) {
    let Ok(directory) = std::env::var("KARIN_TEST_CAPTURE_DIR") else {
        return;
    };
    let directory = std::path::Path::new(&directory);
    std::fs::create_dir_all(directory).unwrap();
    let scale = ui.window.scale_factor();
    let renderer = ui.window.renderer().unwrap();
    let mut manifest = OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join(format!("panel-motion-scale{scale}.jsonl")))
        .unwrap();
    for (percent, index) in [0, 25, 50, 75, 100].into_iter().zip(phases) {
        let target = f64::from(percent) / 100.0;
        let frame = &frames[index];
        // These are actual after-paint GTK render nodes. Render their original
        // vector scene at the native scale; no screenshot is resized or edited.
        let snapshot = gtk::Snapshot::new();
        snapshot.scale(scale as f32, scale as f32);
        snapshot.append_node(&frame.node);
        let node = snapshot.to_node().unwrap();
        let texture = renderer.render_texture(
            &node,
            Some(&gtk::graphene::Rect::new(
                0.0,
                0.0,
                (ui.window.width() * scale) as f32,
                (ui.window.height() * scale) as f32,
            )),
        );
        let file = format!("animation-{name}-{percent:03}-scale{scale}.png");
        texture.save_to_png(directory.join(&file)).unwrap();
        let rectangles = frame
            .children
            .iter()
            .map(|rect| rect.map(|rect| [rect.x(), rect.y(), rect.width(), rect.height()]))
            .collect::<Vec<_>>();
        writeln!(manifest,"{}",json!({"capture":file,"requested_progress":target,"actual_progress":frame.progress,
            "frame_time":frame.time,"native_frame_index":index,"phase_convention":"openness","scale":scale,"renderer":ui.window.renderer().unwrap().type_().name(),"animations_enabled":true,
            "measurement_scope":"graphics-initialized-normal-animation","cold_first_use_latency_accepted":false,
            "graphics_initialization":"one-normal-open-close-and-six-native-offscreen-priming-renders",
            "host":[frame.host.x(),frame.host.y(),frame.host.width(),frame.host.height()],
            "viewport":frame.viewport.map(|rect| [rect.x(),rect.y(),rect.width(),rect.height()]),
            "trailing_gap_logical":frame.trailing_gap,
            "central":frame.central.map(|rect| [rect.x(),rect.y(),rect.width(),rect.height()]),
            "surface":frame.surface.map(|rect| [rect.x(),rect.y(),rect.width(),rect.height()]),"children":rectangles,"children_mapped":frame.mapped,
            "source":"native-after-paint-gtk-render-node-synthetic-fixture"})).unwrap();
    }
}

fn motion_diagnostic_directory() -> std::path::PathBuf {
    std::env::var_os("KARIN_TEST_CAPTURE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from("build/ui-captures/fixtures/native-music-motion-diagnostics")
        })
}

fn dump_motion_observations(
    ui: &crate::ui::MainWindow,
    panel: &super::sliding_panel::SlidingPanel,
    frames: &[MotionFrame],
    ticks: &[MotionTick],
    name: &str,
    activation: Value,
) {
    let scale = ui.window.scale_factor();
    let renderer = ui.window.renderer().unwrap().type_().name().to_string();
    let after_paint = ticks
        .iter()
        .enumerate()
        .map(|(index, tick)| {
            json!({"after_paint_index":index,"frame_time":tick.time,"progress":tick.progress,"elapsed_us":tick.elapsed_us,
                "callback_enter_us":tick.callback_enter_us,"snapshot_completed_us":tick.elapsed_us,
                "snapshot_duration_us":tick.elapsed_us-tick.callback_enter_us,
                "since_previous_callback_enter_us":index.checked_sub(1).map(|previous|tick.callback_enter_us-ticks[previous].callback_enter_us),
                "native_frame_gap_us":index.checked_sub(1).map(|previous|tick.time-ticks[previous].time),"has_render_node":tick.has_render_node})
        })
        .collect::<Vec<_>>();
    let graphics_initialization = name.starts_with("graphics-initialization-");
    let summary = json!({"trajectory":name,"renderer":renderer,"scale":scale,
        "scope":if graphics_initialization {"graphics-initialization"} else {"measured-normal-motion"},
        "quarter_phase_acceptance":if graphics_initialization {"not-assessed"} else {"strict-assertion-follows"},
        "window":[ui.window.width(),ui.window.height()],"native_surface":ui.window.surface().map(|surface|[surface.width(),surface.height()]),
        "animations_enabled":gtk::Settings::default().unwrap().is_gtk_enable_animations(),"transition_duration_ms":panel.transition_duration(),
        "after_paint_count":ticks.len(),"node_none_count":ticks.iter().filter(|tick|!tick.has_render_node).count(),
        "retained_frame_count":frames.len(),"retained_intermediate_count":frames.iter().filter(|frame|frame.progress>0.01&&frame.progress<0.99).count(),
        "activation":activation,"after_paint":after_paint});
    // Emit before every assertion: even the first failed moving-frame guard
    // must retain the actual callback observations, not just a generic panic.
    eprintln!("Karin native motion observation: {summary}");
    let directory = motion_diagnostic_directory();
    std::fs::create_dir_all(&directory).unwrap();
    let mut file =
        std::fs::File::create(directory.join(format!("observed-{name}-scale{scale}.jsonl")))
            .unwrap();
    writeln!(file, "{}", json!({"event":"summary","observation":summary})).unwrap();
    for (index, frame) in frames.iter().enumerate() {
        let rectangle =
            |rect: gtk::graphene::Rect| [rect.x(), rect.y(), rect.width(), rect.height()];
        writeln!(file,"{}",json!({"event":"renderable-frame","trajectory":name,"renderer":renderer,"scale":scale,
            "native_frame_index":index,"frame_time":frame.time,"progress":frame.progress,"host":rectangle(frame.host),
            "viewport":frame.viewport.map(rectangle),"trailing_gap_logical":frame.trailing_gap,"central":frame.central.map(rectangle),
            "surface":frame.surface.map(rectangle),"children":frame.children.iter().map(|rect|rect.map(rectangle)).collect::<Vec<_>>(),"children_mapped":frame.mapped})).unwrap();
    }
}

fn observe_motion(
    ui: &crate::ui::MainWindow,
    panel: &super::sliding_panel::SlidingPanel,
    children: Vec<gtk::Widget>,
    opening: bool,
    name: &str,
    activate: impl FnOnce(),
) -> Vec<MotionFrame> {
    let clock = ui.window.frame_clock().expect("mapped native frame clock");
    let started = Instant::now();
    let frames = Rc::new(RefCell::new(Vec::new()));
    let captured = frames.clone();
    let ticks = Rc::new(RefCell::new(Vec::new()));
    let observed_ticks = ticks.clone();
    let window = ui.window.downgrade();
    let panel_weak = panel.downgrade();
    let signal = clock.connect_after_paint(move |clock| {
        let (Some(window), Some(panel)) = (window.upgrade(), panel_weak.upgrade()) else {
            return;
        };
        // Observe every callback, including an absent paintable render node.
        // This separates an observation failure on another GTK version from
        // missing animation progress; no callback is silently discarded.
        let callback_enter_us = started.elapsed().as_micros();
        let frame = snapshot_motion_frame(&window, &panel, &children, clock.frame_time());
        observed_ticks.borrow_mut().push(MotionTick {
            time: clock.frame_time(),
            progress: panel.progress(),
            callback_enter_us,
            elapsed_us: started.elapsed().as_micros(),
            has_render_node: frame.is_some(),
        });
        if let Some(frame) = frame {
            let mut frames = captured.borrow_mut();
            if frames
                .last()
                .is_none_or(|last: &MotionFrame| (last.progress - frame.progress).abs() > 0.00001)
            {
                frames.push(frame);
            }
        }
    });
    ui.window.queue_draw();
    pump(|| !frames.borrow().is_empty());
    let activation_started_us = started.elapsed().as_micros();
    let activation_frame_time = clock.frame_time();
    let activation_progress = panel.progress();
    activate();
    let activation_returned_us = started.elapsed().as_micros();
    let activation_returned_frame_time = clock.frame_time();
    let activation_returned_progress = panel.progress();
    let end = if opening { 1.0 } else { 0.0 };
    pump(|| {
        frames
            .borrow()
            .last()
            .is_some_and(|frame| (frame.progress - end).abs() <= f64::EPSILON)
    });
    clock.disconnect(signal);
    let frames = frames.borrow();
    dump_motion_observations(
        ui,
        panel,
        &frames,
        &ticks.borrow(),
        name,
        json!({"started_us":activation_started_us,"returned_us":activation_returned_us,
            "started_frame_time":activation_frame_time,"returned_frame_time":activation_returned_frame_time,
            "started_progress":activation_progress,"returned_progress":activation_returned_progress,
            "requested_reveal":panel.reveals_child(),"child_revealed":panel.is_child_revealed(),"mapped":panel.is_mapped()}),
    );
    frames.to_vec()
}

fn initialize_motion_graphics(
    ui: &crate::ui::MainWindow,
    panel: &super::sliding_panel::SlidingPanel,
    children: Vec<gtk::Widget>,
    name: &str,
    open: impl FnOnce(),
    close: impl FnOnce(),
) {
    // One fixed setup cycle, never a conditional retry. Software GPU pipeline
    // initialization can stall a first paint longer than the animation itself.
    // Retain that raw cold observation separately; it is NOT quarter-frame or
    // first-use responsiveness acceptance. Production performs no prewarming.
    assert_eq!(panel.transition_duration(), 240);
    assert!(gtk::Settings::default().unwrap().is_gtk_enable_animations());
    {
        let frames = observe_motion(
            ui,
            panel,
            children.clone(),
            true,
            &format!("graphics-initialization-{name}-opening"),
            open,
        );
        assert_eq!(frames.first().unwrap().progress, 0.0);
        assert_eq!(frames.last().unwrap().progress, 1.0);
    }
    prime_native_panel_graphics(ui, panel, name);
    {
        let frames = observe_motion(
            ui,
            panel,
            children,
            false,
            &format!("graphics-initialization-{name}-closing"),
            close,
        );
        assert_eq!(frames.first().unwrap().progress, 1.0);
        assert_eq!(frames.last().unwrap().progress, 0.0);
    }
    assert!(gtk::Settings::default().unwrap().is_gtk_enable_animations());
}

fn prime_native_panel_graphics(
    ui: &crate::ui::MainWindow,
    panel: &super::sliding_panel::SlidingPanel,
    name: &str,
) {
    // A cold paint can jump over partial-clip materials entirely. Initialize
    // those GPU resources with a finite offscreen pass over the REAL mapped
    // surface. These static renderer poses are never animation evidence: no
    // UI progress/clock changes, screenshots or quarter-frame claims occur.
    assert_eq!(panel.progress(), 1.0);
    let surface = panel.surface().unwrap();
    assert!(surface.is_mapped());
    let paintable = gtk::WidgetPaintable::new(Some(&surface));
    // Widget.width() excludes CSS borders. Paintable snapshots use the full
    // border box; requesting 319 for a 320px pane silently fits it to 319/320.
    // Prepare the actual unscaled material and the same clip/translation that
    // SlidingPanel uses, rather than a resampled, narrower offscreen surface.
    let width = paintable.intrinsic_width();
    let height = paintable.intrinsic_height();
    assert!(width > 0 && height > 0);
    assert_eq!((width, height), (panel.width(), panel.height()));
    let bounds = surface.compute_bounds(panel).unwrap();
    assert!((bounds.width() - width as f32).abs() < 0.01);
    assert!((bounds.height() - height as f32).abs() < 0.01);
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(width), f64::from(height));
    let node = snapshot
        .to_node()
        .expect("graphics initialization requires the actual mapped native surface node");
    let renderer = ui.window.renderer().unwrap();
    let scale = ui.window.scale_factor();
    let mut passes = Vec::new();
    for fraction in [0.137_f32, 0.317, 0.533, 0.787, 0.941, 1.0] {
        let started = Instant::now();
        let snapshot = gtk::Snapshot::new();
        snapshot.scale(scale as f32, scale as f32);
        snapshot.push_clip(&gtk::graphene::Rect::new(
            0.0,
            0.0,
            width as f32,
            height as f32,
        ));
        snapshot.translate(&gtk::graphene::Point::new(
            (width + panel.margin_end()) as f32 * (1.0 - fraction),
            0.0,
        ));
        snapshot.append_node(&node);
        snapshot.pop();
        let clipped = snapshot.to_node().unwrap();
        let texture = renderer.render_texture(
            &clipped,
            Some(&gtk::graphene::Rect::new(
                0.0,
                0.0,
                (width * scale) as f32,
                (height * scale) as f32,
            )),
        );
        // Native readback completes resource initialization; no image is
        // saved, retained as evidence, or substituted for a measured frame.
        let (pixels, _) = gdk::TextureDownloader::new(&texture).download_bytes();
        assert!(!pixels.is_empty());
        passes.push(json!({"static_fraction":fraction,"elapsed_us":started.elapsed().as_micros(),"physical_pixels":[texture.width(),texture.height()]}));
    }
    assert_eq!(panel.progress(), 1.0);
    let record = json!({"scope":"graphics-initialization","stage":"renderer-priming","animation_proof":false,
        "quarter_phase_acceptance":"not-assessed","trajectory":name,"renderer":renderer.type_().name().to_string(),"scale":scale,
        "surface_content":[surface.width(),surface.height()],"paintable_intrinsic":[width,height],"host_allocation":[panel.width(),panel.height()],"passes":passes});
    eprintln!("Karin native graphics initialization: {record}");
    let directory = motion_diagnostic_directory();
    std::fs::create_dir_all(&directory).unwrap();
    let mut file = std::fs::File::create(directory.join(format!(
        "graphics-initialization-renderer-priming-{name}-scale{scale}.jsonl"
    )))
    .unwrap();
    writeln!(file, "{record}").unwrap();
}

fn record_motion(
    ui: &crate::ui::MainWindow,
    panel: &super::sliding_panel::SlidingPanel,
    children: Vec<gtk::Widget>,
    opening: bool,
    name: &str,
    activate: impl FnOnce(),
) {
    let frames = observe_motion(ui, panel, children, opening, name, activate);
    let phases = assert_whole_surface(&frames, opening);
    if opening {
        assert_information_spacing(ui);
    }
    save_motion_frames(ui, &frames, phases, name);
}

fn native_open_panel_mode(ui: &crate::ui::MainWindow, mode: workspace::PanelMode) {
    let this = &ui.music.controller;
    match mode {
        workspace::PanelMode::TrackInfo => native_click(ui, &this.widgets.current_info),
        workspace::PanelMode::Lyrics => native_click(ui, &this.widgets.lyrics),
        workspace::PanelMode::Queue => native_click(ui, &this.widgets.queue),
        workspace::PanelMode::Closed => panic!("this native action opens a panel mode"),
    }
}

#[test]
#[ignore = "requires real Gtk/X11 input and a local playback fixture"]
fn native_now_playing_switches_shared_views_and_restores_workspace() {
    use super::now_playing::Section;
    use crate::{playback::PlaybackState, queue::RepeatMode};
    use workspace::PanelMode;

    gtk::init().unwrap();
    adw::init().unwrap();
    let settings = gtk::Settings::default().unwrap();
    settings.set_property("gtk-decoration-layout", ":minimize,maximize,close");
    let _manager = WindowManager::start();
    let (fixture, _app, ui, liked, _album) = populated_window(true);
    settings.set_gtk_enable_animations(true);
    let this = &ui.music.controller;
    resize(&ui, 1080, 720);
    this.select_track_info(liked.items[1].clone(), None, false);
    this.set_panel_mode(PanelMode::TrackInfo);
    pump(|| this.info_is_open());
    settle();
    let scroll = this
        .content_scroll
        .borrow()
        .upgrade()
        .unwrap()
        .vadjustment();
    let wanted = (scroll.upper() - scroll.page_size()).clamp(0.0, 100.0);
    assert!(wanted > 0.0, "the existing library can actually scroll");
    scroll.set_value(wanted);
    let occurrence = this.model.borrow().queue.current_occurrence_id().cloned();
    let serial = this.music_serial();
    let media_requests = fixture.media_requests.load(Ordering::Acquire);
    let nav = &this.widgets.primary_navigation;
    let now = named_widget(&ui.window, "music-now-playing");
    let part = |name| named_widget(&now, name);
    let click = |name| native_click(&ui, &part(name));
    let outgoing_body = part("music-now-playing-body-departing")
        .downcast::<gtk::Picture>()
        .unwrap();
    let outgoing_details = part("music-now-playing-details-departing")
        .downcast::<gtk::Picture>()
        .unwrap();
    let body_surface = part("music-now-playing-body-transition");
    let body_live = body_surface.first_child().unwrap();
    let detail_surface = part("music-now-playing-details-transition");
    let detail_live = detail_surface.first_child().unwrap();
    let ghost_start = |ghost: &gtk::Picture| {
        let count = Rc::new(Cell::new(0));
        ghost.connect_visible_notify({
            let count = Rc::clone(&count);
            move |ghost| {
                if ghost.is_visible() {
                    assert!(ghost.paintable().is_some() && !ghost.can_target());
                    count.set(count.get() + 1);
                }
            }
        });
        count
    };
    let body_departures = ghost_start(&outgoing_body);
    let detail_departures = ghost_start(&outgoing_details);
    let x_position = |widget: &gtk::Widget, surface: &gtk::Widget| {
        widget
            .is_mapped()
            .then(|| widget.compute_bounds(surface))
            .flatten()
            .map(|bounds| bounds.x())
    };
    // The panel's normal CSS inset is stable throughout its translated motion.
    let detail_offset = move |widget: &gtk::Widget, surface: &gtk::Widget| {
        x_position(widget, surface).map(|x| x - 12.0)
    };
    let motion = Rc::new(RefCell::new(Vec::new()));
    let _motion_tick = now.add_tick_callback({
        let motion = Rc::clone(&motion);
        let body = body_surface.clone();
        let body_live = body_live.clone();
        let details = detail_surface.clone();
        let detail_live = detail_live.clone();
        let old_body = outgoing_body.clone();
        let old_details = outgoing_details.clone();
        move |_, _| {
            motion.borrow_mut().push([
                x_position(&body_live, &body),
                detail_offset(&detail_live, &details),
                x_position(old_body.upcast_ref(), &body),
                x_position(old_details.upcast_ref(), &details),
                x_position(&detail_live, &body),
            ]);
            glib::ControlFlow::Continue
        }
    });
    let finish_section_motion = || {
        pump(|| {
            !outgoing_body.is_visible()
                && !outgoing_details.is_visible()
                && x_position(&body_live, &body_surface).is_none_or(|x| x.abs() < 0.1)
                && detail_offset(&detail_live, &detail_surface).is_none_or(|x| x.abs() < 0.1)
        });
        assert!(outgoing_body.paintable().is_none() && outgoing_details.paintable().is_none());
    };
    let saw = |column: usize, below: bool, bound: f32| {
        motion
            .borrow()
            .iter()
            .any(|frame| frame[column].is_some_and(|x| if below { x < bound } else { x > bound }))
    };
    let animated = !adw::StyleManager::default().is_high_contrast();
    let presentation = now.parent().and_downcast::<gtk::Stack>().unwrap();
    let directions = Rc::new(RefCell::new(Vec::new()));
    let track_title = part("music-now-playing-title")
        .downcast::<gtk::Label>()
        .unwrap();
    let transition_track = track_title.downgrade();
    let playing_title = liked.items[0].title.clone();
    let transition_directions = directions.clone();
    let _transition = presentation.connect_transition_running_notify(move |stack| {
        if stack.is_transition_running() {
            let page = stack.visible_child_name().unwrap();
            if page == "workspace" {
                assert_eq!(transition_track.upgrade().unwrap().text(), playing_title);
            }
            transition_directions.borrow_mut().push(page);
        }
    });

    assert!(nav.is_mapped());
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    native_click(&ui, &this.widgets.current_art_button);
    pump(|| now.is_mapped() && !nav.is_mapped() && !presentation.is_transition_running());
    assert_eq!(directions.borrow().as_slice(), ["now-playing"]);
    let back = part("music-now-playing-back");
    assert!(back.has_focus());
    let back_label = part("music-back-label").downcast::<gtk::Label>().unwrap();
    assert!(back_label.is_mapped());
    crate::ui::fonts::assert_label_font(&back_label, "Montserrat", gtk::pango::Weight::Semibold);
    let handle = part("music-now-playing-window-handle")
        .downcast::<gtk::WindowHandle>()
        .unwrap();
    assert!(back.is_ancestor(&handle));
    assert!(back.compute_bounds(&handle).unwrap().y() >= 6.0);
    let window_id = assert_window_header_drag(&ui, &handle);
    let window_control = |class| {
        descendants(handle.upcast_ref())
            .into_iter()
            .find(|widget| widget.is::<gtk::Button>() && widget.has_css_class(class))
            .unwrap_or_else(|| panic!("missing native window control: {class}"))
    };
    for class in ["minimize", "maximize", "close"] {
        assert!(window_control(class).is_mapped());
    }
    let cover = part("music-now-playing-artwork")
        .downcast::<gtk::Picture>()
        .unwrap();
    pump(|| cover.paintable().is_some());
    assert!(cover.width() >= 220 && cover.height() >= 220);
    assert!(now.width() >= ui.window.width() - 4);
    assert_eq!(
        part("music-now-playing-title")
            .downcast::<gtk::Label>()
            .unwrap()
            .text(),
        liked.items[0].title
    );
    if std::env::var_os("KARIN_TEST_CAPTURE_DIR").is_some() {
        compare_render_readback(&ui, "now-playing-wide");
    }
    let shuffle = part("music-now-playing-shuffle")
        .downcast::<gtk::ToggleButton>()
        .unwrap();
    click("music-now-playing-shuffle");
    pump(|| this.model.borrow().queue.shuffle() && shuffle.is_active());
    click("music-now-playing-shuffle");
    pump(|| !this.model.borrow().queue.shuffle() && !shuffle.is_active());
    for expected in [RepeatMode::Queue, RepeatMode::One, RepeatMode::Off] {
        click("music-now-playing-repeat");
        pump(|| this.model.borrow().queue.repeat_mode() == expected);
    }
    let volume_menu = part("music-now-playing-volume-menu")
        .downcast::<gtk::MenuButton>()
        .unwrap();
    let volume_popover = volume_menu.popover().unwrap();
    let wheel_percent = part("music-now-playing-volume-wheel-percent")
        .downcast::<gtk::Label>()
        .unwrap();
    let volume = part("music-now-playing-volume")
        .downcast::<gtk::Scale>()
        .unwrap();
    let volume_readout = part("music-now-playing-volume-percent")
        .downcast::<gtk::Label>()
        .unwrap();
    this.set_music_volume(0.423);
    assert!(!volume_popover.is_mapped() && !volume.is_mapped());
    assert_eq!(
        volume_menu.tooltip_text().as_deref(),
        Some("Громкость: 42%")
    );
    assert!((this.music_volume() - 0.423).abs() < f64::EPSILON);
    assert!((volume.value() - 0.423).abs() < f64::EPSILON);
    native_pointer_button(&ui, &volume_menu, "4");
    pump(|| wheel_percent.is_mapped() && wheel_percent.text() == "47%");
    assert!((this.music_volume() - 0.473).abs() < f64::EPSILON);
    assert!(!volume_popover.is_mapped() && !volume.is_mapped());
    native_click(&ui, &volume_menu);
    pump(|| volume_readout.is_mapped() && volume_readout.text() == "47%");
    let font = volume_readout
        .layout()
        .iter()
        .run_readonly()
        .unwrap()
        .item()
        .analysis()
        .font();
    assert_eq!(font.describe().family().as_deref(), Some("Inter Variable"));
    assert!(volume.grab_focus());
    assert!(
        Command::new("xdotool")
            .args(["key", "End"])
            .status()
            .unwrap()
            .success()
    );
    pump(|| (this.music_volume() - 1.0).abs() < 0.005);
    assert_eq!(volume_readout.text(), "100%");
    assert_eq!(
        volume_menu.icon_name().as_deref(),
        Some("karin-volume-symbolic")
    );
    assert!(
        Command::new("xdotool")
            .args(["key", "Escape"])
            .status()
            .unwrap()
            .success()
    );
    pump(|| !volume_popover.is_mapped());
    assert!(now.is_mapped());
    assert!(part("music-current-like").is_mapped());
    let split_player_geometry = {
        let body = body_surface.clone();
        let transport = part("music-now-playing-transport-view");
        let cover = cover.clone();
        let play = part("music-now-playing-play");
        move || {
            let center = |widget: &gtk::Widget| {
                widget.is_mapped().then_some(())?;
                let bounds = widget.compute_bounds(&body)?;
                Some(bounds.x() + bounds.width() * 0.5)
            };
            Some([
                transport.width() as f32,
                center(cover.upcast_ref())?,
                center(&play)?,
            ])
        }
    };
    let record_switch = |section| {
        let frames = Rc::new(RefCell::new(Vec::new()));
        let clock = body_surface.frame_clock().unwrap();
        let observe = clock.connect_after_paint({
            let frames = Rc::clone(&frames);
            let geometry = split_player_geometry.clone();
            move |_| {
                if let Some(position) = geometry() {
                    frames.borrow_mut().push(position);
                }
            }
        });
        click(section);
        finish_section_motion();
        settle();
        clock.disconnect(observe);
        (frames.take(), split_player_geometry().unwrap())
    };
    let assert_player_shift = |section,
                               start: [f32; 3],
                               end: [f32; 3],
                               frames: &[[f32; 3]],
                               moves| {
        for (index, item) in [(1, "cover"), (2, "play button")] {
            let low = start[index].min(end[index]);
            let high = start[index].max(end[index]);
            assert!(
                high - low > 6.0,
                "{section}: the {item} endpoints must differ"
            );
            assert_eq!(
                frames
                    .iter()
                    .any(|frame| (low + 1.0..high - 1.0).contains(&frame[index])),
                moves,
                "{section}: expected smooth={moves} for {item} between {start:?} and {end:?}, painted {frames:?}",
            );
        }
    };
    motion.borrow_mut().clear();
    let player_geometry = split_player_geometry().unwrap();
    let (opening, open_info_geometry) = record_switch("music-now-playing-info");
    assert!(open_info_geometry[0] < player_geometry[0]);
    assert_player_shift(
        "Player → Info",
        player_geometry,
        open_info_geometry,
        &opening,
        animated,
    );
    pump(|| {
        this.effective_panel_mode() == PanelMode::TrackInfo && this.track_pane.widget.is_mapped()
    });
    assert!(
        this.track_pane
            .widget
            .is_ancestor(&part("music-now-playing-panel"))
    );
    assert_eq!(this.track_pane.selected().unwrap().id, liked.items[0].id);
    assert!(cover.is_mapped());
    finish_section_motion();
    assert_eq!(body_departures.get(), 0);
    let panel_x = x_position(&detail_live, &body_surface).unwrap();
    assert_eq!(
        saw(4, false, panel_x + 4.0),
        animated,
        "wide details must enter from the right"
    );
    assert!(!saw(0, false, 1.0) && !saw(0, true, -1.0));

    motion.borrow_mut().clear();
    click("music-now-playing-queue");
    pump(|| this.widgets.queue_rows.is_mapped());
    // The pinned detail can switch pages while the wide player's controls
    // remain active throughout the panel-only transition.
    assert!(part("music-now-playing-play").is_sensitive() && cover.is_mapped());
    finish_section_motion();
    assert_eq!(detail_departures.get(), usize::from(animated));
    assert_eq!(
        saw(1, false, 4.0),
        animated,
        "the next detail enters from the right"
    );
    assert_eq!(
        saw(3, true, -4.0),
        animated,
        "the former detail exits to the left"
    );
    let queue_geometry = split_player_geometry().unwrap();
    click("music-now-playing-info");
    pump(|| this.effective_panel_mode() == PanelMode::TrackInfo);
    finish_section_motion();

    this.show_now_playing_section(Section::Queue);
    this.show_now_playing_section(Section::Info);
    assert_eq!(this.effective_panel_mode(), PanelMode::TrackInfo);
    if animated {
        assert!(
            !outgoing_details.is_visible(),
            "a superseded section image is discarded"
        );
    }
    finish_section_motion();
    let paused = this.music_snapshot().unwrap();
    assert_eq!(paused.state, PlaybackState::Paused);
    let info_geometry = split_player_geometry().unwrap();
    assert_eq!(info_geometry, open_info_geometry);
    settings.set_gtk_enable_animations(false);
    let (reduced, player_again) = record_switch("music-now-playing-player");
    assert_eq!(player_again, player_geometry);
    assert_player_shift(
        "Info → Player, reduced motion",
        info_geometry,
        player_geometry,
        &reduced,
        false,
    );
    let (reduced, info_again) = record_switch("music-now-playing-info");
    assert_eq!(info_again, info_geometry);
    assert_player_shift(
        "Player → Info, reduced motion",
        player_geometry,
        info_geometry,
        &reduced,
        false,
    );
    let (reduced, lyrics_geometry) = record_switch("music-now-playing-lyrics");
    assert!(lyrics_geometry[0] < info_geometry[0]);
    assert_player_shift(
        "Info → Lyrics, reduced motion",
        info_geometry,
        lyrics_geometry,
        &reduced,
        false,
    );
    let (reduced, info_again) = record_switch("music-now-playing-info");
    assert_eq!(info_again, info_geometry);
    assert_player_shift(
        "Lyrics → Info, reduced motion",
        lyrics_geometry,
        info_geometry,
        &reduced,
        false,
    );
    settings.set_gtk_enable_animations(true);
    let (frames, lyrics_end) = record_switch("music-now-playing-lyrics");
    assert_eq!(lyrics_end, lyrics_geometry);
    assert_player_shift(
        "Info → Lyrics",
        info_geometry,
        lyrics_geometry,
        &frames,
        animated,
    );
    pump(|| this.track_pane.extras.lyrics_widget.is_mapped());
    assert!(this.information_follows_current_playback());
    let lyrics = &this.track_pane.extras.lyrics_widget;
    assert!(lyrics.has_css_class("karin-lyrics-expanded"));
    assert!(!part("music-lyrics-title").is_visible());
    let source = part("music-lyrics-source")
        .downcast::<gtk::Label>()
        .unwrap();
    let lines = part("music-lyrics-lines");
    let external = part("music-lyrics-external");
    // The plain lyric list expands before the external lookup button. Wait
    // for that result before native_click measures the button's X11 position.
    pump(|| {
        source.is_mapped()
            && source.text() == "Яндекс Музыка"
            && lines.is_mapped()
            && external.is_mapped()
            && external.is_sensitive()
    });
    native_click(&ui, &external);
    pump(|| ui.window.visible_dialog().is_some());
    let dialog = ui.window.visible_dialog().unwrap();
    let accept = descendants(dialog.upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
        .find(|button| button.label().as_deref() == Some("Искать"))
        .unwrap();
    native_click(&ui, &accept);
    pump(|| ui.window.visible_dialog().is_none());
    let visible_lines = |class| {
        descendants(lyrics.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
            .filter(|label| label.is_mapped() && label.has_css_class(class))
            .collect::<Vec<_>>()
    };
    pump(|| {
        !visible_lines("lyrics-active").is_empty() && !visible_lines("lyrics-future").is_empty()
    });
    let active = visible_lines("lyrics-active").pop().unwrap();
    let next = visible_lines("lyrics-future").pop().unwrap();
    assert_eq!(active.justify(), gtk::Justification::Center);
    assert_eq!(next.justify(), gtk::Justification::Center);
    assert!((active.xalign() - 0.5).abs() < f32::EPSILON);
    assert!(active.layout().pixel_size().1 >= 20);
    if !adw::StyleManager::default().is_high_contrast() {
        assert!(active.opacity() - next.opacity() >= 0.25);
    }
    if std::env::var_os("KARIN_TEST_CAPTURE_DIR").is_some() {
        settle();
        compare_render_readback(&ui, "now-playing-lyrics");
    }
    let (frames, queue_end) = record_switch("music-now-playing-queue");
    assert_eq!(queue_end, queue_geometry);
    assert_player_shift(
        "Lyrics → Queue",
        lyrics_geometry,
        queue_geometry,
        &frames,
        animated,
    );
    pump(|| this.widgets.queue_rows.is_mapped());
    assert_eq!(this.track_pane.selected().unwrap().id, liked.items[0].id);
    assert_eq!(
        this.model.borrow().queue.current_occurrence_id().cloned(),
        occurrence
    );
    assert_eq!(this.music_serial(), serial);
    assert_eq!(
        fixture.media_requests.load(Ordering::Acquire),
        media_requests
    );
    let panel_x = detail_live.compute_bounds(&body_surface).unwrap().x();
    motion.borrow_mut().clear();
    let (closing, player_end) = record_switch("music-now-playing-player");
    assert_eq!(player_end, player_geometry);
    assert_player_shift(
        "Queue → Player",
        queue_geometry,
        player_geometry,
        &closing,
        animated,
    );
    assert!(!detail_live.is_mapped());
    let snapshot = this.music_snapshot().unwrap();
    assert_eq!(snapshot.state, PlaybackState::Paused);
    assert_eq!(snapshot.position, paused.position);
    assert_eq!(
        saw(2, false, panel_x + 4.0),
        animated,
        "the wide detail exits toward its edge"
    );
    assert!(!saw(0, true, -1.0) && !saw(0, false, 1.0));
    click("music-now-playing-play");
    pump(|| {
        this.music_snapshot()
            .is_some_and(|state| state.state == PlaybackState::Playing)
    });
    click("music-now-playing-play");
    pump(|| {
        this.music_snapshot()
            .is_some_and(|state| state.state == PlaybackState::Paused)
    });

    assert!(
        Command::new("xdotool")
            .args(["key", "Escape"])
            .status()
            .unwrap()
            .success()
    );
    pump(|| {
        !presentation.is_transition_running()
            && !this.now_playing.is_active()
            && !now.is_mapped()
            && nav.is_mapped()
    });
    assert_eq!(directions.borrow().as_slice(), ["now-playing", "workspace"]);
    assert_eq!(track_title.text(), "Трек не выбран");
    assert!(!lyrics.has_css_class("karin-lyrics-expanded"));
    assert_eq!(
        this.widgets.stack.visible_child_name().as_deref(),
        Some("library")
    );
    assert!((scroll.value() - wanted).abs() < 1.0);
    assert!(this.widgets.current_art_button.has_focus());
    assert_eq!(this.panel_mode.get(), PanelMode::TrackInfo);
    assert_eq!(this.track_pane.selected().unwrap().id, liked.items[1].id);

    native_click(&ui, &this.widgets.current_info);
    pump(|| {
        this.track_pane
            .selected()
            .is_some_and(|track| track.id == liked.items[0].id)
    });
    assert!(!now.is_mapped());
    this.set_panel_mode(PanelMode::Closed);
    resize(&ui, 420, 520);
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight);
    settings.set_gtk_enable_animations(false);
    native_click(&ui, &this.widgets.current_art_button);
    pump(|| now.is_mapped() && part("music-now-playing-play").is_mapped());
    assert!(!presentation.is_transition_running());
    assert!(back.compute_bounds(&handle).unwrap().y() >= 6.0);
    let play_bounds = part("music-now-playing-play").compute_bounds(&now).unwrap();
    assert!(play_bounds.y() + play_bounds.height() <= now.height() as f32);
    let volume_bounds = volume_menu.compute_bounds(&now).unwrap();
    assert!(volume_bounds.y() + volume_bounds.height() <= now.height() as f32);
    assert!(!volume_popover.is_mapped() && !volume_readout.is_mapped());
    if std::env::var_os("KARIN_TEST_CAPTURE_DIR").is_some() {
        compare_render_readback(&ui, "now-playing-compact");
    }
    native_click(&ui, &volume_menu);
    pump(|| volume_popover.is_mapped() && volume_readout.is_mapped());
    let readout_bounds = volume_readout.compute_bounds(&volume_popover).unwrap();
    assert!(readout_bounds.x() + readout_bounds.width() <= volume_popover.width() as f32);
    assert!(readout_bounds.y() + readout_bounds.height() <= volume_popover.height() as f32);
    assert!(
        Command::new("xdotool")
            .args(["key", "Escape"])
            .status()
            .unwrap()
            .success()
    );
    pump(|| !volume_popover.is_mapped());
    let reduced_counts = (body_departures.get(), detail_departures.get());
    motion.borrow_mut().clear();
    click("music-now-playing-lyrics");
    pump(|| lyrics.is_mapped() && !cover.is_mapped());
    assert!(part("music-lyrics-title").is_visible());
    click("music-now-playing-queue");
    pump(|| this.widgets.queue_rows.is_mapped() && !cover.is_mapped());
    assert_eq!(
        (body_departures.get(), detail_departures.get()),
        reduced_counts
    );
    assert!(!saw(0, false, 1.0) && !saw(0, true, -1.0));
    assert!(!outgoing_body.is_visible() && !outgoing_details.is_visible());
    settings.set_gtk_enable_animations(true);
    motion.borrow_mut().clear();
    click("music-now-playing-info");
    pump(|| this.effective_panel_mode() == PanelMode::TrackInfo && !cover.is_mapped());
    finish_section_motion();
    assert_eq!(
        saw(0, true, -4.0),
        animated,
        "compact previous section enters from the left"
    );
    assert_eq!(
        body_departures.get(),
        reduced_counts.0 + usize::from(animated)
    );
    motion.borrow_mut().clear();
    click("music-now-playing-player");
    pump(|| cover.is_mapped());
    finish_section_motion();
    assert_eq!(
        saw(2, false, 4.0),
        animated,
        "compact detail exits to the right"
    );
    assert_eq!(
        body_departures.get(),
        reduced_counts.0 + 2 * usize::from(animated)
    );
    settings.set_gtk_enable_animations(false);
    click("music-now-playing-back");
    pump(|| !now.is_mapped() && nav.is_mapped() && this.widgets.current_art_button.is_mapped());
    assert!(!presentation.is_transition_running());
    assert_eq!(directions.borrow().as_slice(), ["now-playing", "workspace"]);
    assert_eq!(this.panel_mode.get(), PanelMode::Closed);
    native_click(&ui, &this.widgets.current_art_button);
    pump(|| window_control("close").is_mapped());
    native_click(&ui, &window_control("maximize"));
    pump(|| ui.window.is_maximized());
    native_click(&ui, &window_control("maximize"));
    pump(|| !ui.window.is_maximized());
    let minimized = || {
        ui.window
            .surface()
            .and_downcast::<gdk::Toplevel>()
            .is_some_and(|surface| surface.state().contains(gdk::ToplevelState::MINIMIZED))
    };
    native_click(&ui, &window_control("minimize"));
    pump(minimized);
    let mut restore = Command::new("xdotool")
        .args(["windowactivate", "--sync", &window_id])
        .spawn()
        .unwrap();
    pump(|| restore.try_wait().unwrap().is_some());
    assert!(restore.wait().unwrap().success());
    pump(|| !minimized() && now.is_mapped() && ui.window.is_active());
    native_click(&ui, &window_control("close"));
    pump(|| !ui.window.is_visible());
    ui.music.close();
    settle();
}

#[test]
#[ignore = "real ordinary GTK animation after recorded graphics initialization; run at both scales"]
fn native_universal_panel_whole_surface_motion_and_mode_switch() {
    gtk::init().unwrap();
    adw::init().unwrap();
    let _manager = WindowManager::start();
    let (_fixture, _app, ui, _liked, _album) = populated_window(true);
    let this = &ui.music.controller;
    let settings = gtk::Settings::default().unwrap();
    settings.set_gtk_enable_animations(true);
    assert!(settings.is_gtk_enable_animations());
    let panel = this
        .info_host
        .borrow()
        .as_ref()
        .unwrap()
        .revealer()
        .unwrap();
    assert_eq!(panel.transition_duration(), 240);
    for (theme, scheme) in [
        ("light", adw::ColorScheme::ForceLight),
        ("dark", adw::ColorScheme::ForceDark),
    ] {
        adw::StyleManager::default().set_color_scheme(scheme);
        for (width, height, shape) in [
            (1440, 900, "wide"),
            (900, 650, "medium"),
            (420, 720, "compact"),
        ] {
            set_panel(&ui, workspace::PanelMode::Closed);
            resize(&ui, width, height);
            for (mode, label) in [
                (workspace::PanelMode::TrackInfo, "track"),
                (workspace::PanelMode::Lyrics, "lyrics"),
                (workspace::PanelMode::Queue, "queue"),
            ] {
                let surface = panel.surface().unwrap();
                let heading = named_widget(&surface, "music-panel-heading");
                let mut children = vec![
                    heading.parent().unwrap(),
                    this.track_pane.close.clone().upcast(),
                ];
                if heading.is_visible() {
                    children.push(heading);
                }
                if mode == workspace::PanelMode::TrackInfo {
                    children.extend(
                        [
                            "music-track-pane-cover",
                            "music-track-pane-title",
                            "music-track-pane-actions",
                        ]
                        .map(|name| named_widget(&surface, name)),
                    );
                    let credits = named_widget(&surface, "music-track-pane-artist");
                    if credits.is_visible() {
                        children.push(credits);
                    }
                    if this.track_pane.album.is_visible() {
                        children.push(this.track_pane.album.clone().upcast());
                    }
                } else if mode == workspace::PanelMode::Lyrics {
                    children.extend([
                        this.track_pane.back_info.clone().upcast(),
                        this.track_pane.extras.lyrics_widget.clone().upcast(),
                    ]);
                } else {
                    children.extend([
                        this.widgets.queue_count.clone().upcast(),
                        this.widgets.clear_queue.clone().upcast(),
                        this.widgets.queue_rows.clone().upcast(),
                    ]);
                }
                initialize_motion_graphics(
                    &ui,
                    &panel,
                    children.clone(),
                    &format!("{shape}-{theme}-{label}"),
                    || native_open_panel_mode(&ui, mode),
                    || native_click(&ui, &this.track_pane.close),
                );
                assert_eq!(this.panel_mode.get(), workspace::PanelMode::Closed);
                record_motion(
                    &ui,
                    &panel,
                    children.clone(),
                    true,
                    &format!("{shape}-{theme}-{label}-opening"),
                    || native_open_panel_mode(&ui, mode),
                );
                assert_eq!(this.panel_mode.get(), mode);
                record_motion(
                    &ui,
                    &panel,
                    children,
                    false,
                    &format!("{shape}-{theme}-{label}-closing"),
                    || {
                        native_click(&ui, &this.track_pane.close);
                    },
                );
                assert_eq!(this.panel_mode.get(), workspace::PanelMode::Closed);
            }
            // Switching modes keeps one already-open surface at its endpoint.
            set_panel(&ui, workspace::PanelMode::TrackInfo);
            let surface = panel.surface().unwrap();
            let before = surface.compute_bounds(&ui.window).unwrap();
            let close = this.track_pane.close.compute_bounds(&ui.window).unwrap();
            native_click(&ui, &this.widgets.lyrics);
            pump(|| this.panel_mode.get() == workspace::PanelMode::Lyrics);
            settle();
            assert!(panel.is_child_revealed());
            assert_eq!(surface, panel.surface().unwrap());
            assert_eq!(before, surface.compute_bounds(&ui.window).unwrap());
            let lyrics_close = this.track_pane.close.compute_bounds(&ui.window).unwrap();
            if this.info_host.borrow().as_ref().unwrap().presentation()
                == super::workspace::InfoPresentation::Compact
            {
                // Compact Info/Queue have Back to Music. Lyrics has the
                // different Back to Info action in that same leading slot,
                // plus an explicit Close at the trailing edge.
                assert_eq!(
                    close,
                    this.track_pane
                        .back_info
                        .compute_bounds(&ui.window)
                        .unwrap()
                );
                let trailing = before.x() + before.width();
                assert!((trailing - lyrics_close.x() - lyrics_close.width()).abs() <= 24.0);
            } else {
                assert_eq!(close, lyrics_close);
            }
            native_click(
                &ui,
                &named_widget(&ui.music.player_bar, "music-queue-toggle"),
            );
            pump(|| this.panel_mode.get() == workspace::PanelMode::Queue);
            settle();
            assert!(panel.is_child_revealed());
            assert_eq!(surface, panel.surface().unwrap());
            assert_eq!(before, surface.compute_bounds(&ui.window).unwrap());
            assert_eq!(
                close,
                this.track_pane.close.compute_bounds(&ui.window).unwrap()
            );
            native_click(&ui, &this.widgets.current_info);
            pump(|| this.panel_mode.get() == workspace::PanelMode::TrackInfo);
            assert!(panel.is_child_revealed());
            assert_eq!(surface, panel.surface().unwrap());
            set_panel(&ui, workspace::PanelMode::Closed);
        }
    }
    settings.set_gtk_enable_animations(false);
    set_panel(&ui, workspace::PanelMode::Queue);
    pump(|| panel.is_child_revealed());
    set_panel(&ui, workspace::PanelMode::Closed);
    pump(|| panel.progress() == 0.0);
    ui.music.close();
    ui.window.close();
    settle();
}

mod system_visual;

#[test]
#[ignore = "requires native GTK/X11 input, decoded covers, and a local playback fixture"]
fn native_now_playing_personalization_reuses_transport_and_renders_backdrops() {
    use crate::{
        playback::PlaybackState,
        settings::{ColorScheme, NowPlayingBackground, NowPlayingLayout, NowPlayingVisualization},
    };

    gtk::init().unwrap();
    adw::init().unwrap();
    let settings = gtk::Settings::default().unwrap();
    settings.set_gtk_enable_animations(false);
    let _manager = WindowManager::start();
    // Software HiDPI rendering and PNG capture also take time during playback.
    let (fixture, _app, ui, _, _) =
        populated_window_with_fixture(Fixture::with_similar_tracks(30, true), true, true);
    let this = &ui.music.controller;
    let serial = this.music_serial();
    let occurrence = this.model.borrow().queue.current_occurrence_id().cloned();
    let high_contrast = adw::StyleManager::default().is_high_contrast();

    resize(&ui, 1280, 820);
    native_click(&ui, &this.widgets.current_art_button);
    let now = named_widget(&ui.window, "music-now-playing");
    let layout = named_widget(&now, "music-now-playing-layout")
        .downcast::<gtk::Box>()
        .unwrap();
    let cover = named_widget(&now, "music-now-playing-artwork")
        .downcast::<gtk::Picture>()
        .unwrap();
    let play = named_widget(&now, "music-now-playing-play");
    let backdrop = named_widget(&now, "music-now-playing-backdrop")
        .downcast::<super::now_playing::TestBackdrop>()
        .unwrap();
    pump(|| backdrop.is_mapped() && cover.paintable().is_some());
    assert_eq!(layout.orientation(), gtk::Orientation::Vertical);

    let apply = |theme, background, layout| {
        let mut values = this.persistence.borrow().values.clone();
        values.appearance = theme;
        values.personalization.now_playing_background = background;
        values.personalization.now_playing_layout = layout;
        this.preferences_changed(values);
    };
    native_click(&ui, &play);
    pump(|| {
        this.music_snapshot()
            .is_some_and(|state| state.state == PlaybackState::Playing)
    });
    let starting_position = this.music_snapshot().unwrap().position;
    let requests_during_playback = fixture.media_requests.load(Ordering::Acquire);
    apply(
        ColorScheme::Light,
        NowPlayingBackground::Glow,
        NowPlayingLayout::Auto,
    );
    pump(|| {
        layout.orientation() == gtk::Orientation::Vertical
            && this.music_snapshot().is_some_and(|state| {
                state.state == PlaybackState::Playing && state.position > starting_position
            })
    });
    assert_eq!(serial, this.music_serial());
    assert_eq!(
        requests_during_playback,
        fixture.media_requests.load(Ordering::Acquire)
    );
    native_click(&ui, &play);
    pump(|| {
        this.music_snapshot()
            .is_some_and(|state| state.state == PlaybackState::Paused)
    });
    let media_requests = fixture.media_requests.load(Ordering::Acquire);

    let background_node = || {
        if backdrop.width() <= 0 || backdrop.height() <= 0 {
            return None;
        }
        let snapshot = gtk::Snapshot::new();
        gtk::WidgetPaintable::new(Some(&backdrop)).snapshot(
            &snapshot,
            f64::from(backdrop.width()),
            f64::from(backdrop.height()),
        );
        snapshot.to_node()
    };
    let background = || background_node().map(|node| node.serialize());
    let capture = |name: &str| {
        let Some(directory) = std::env::var_os("KARIN_TEST_CAPTURE_DIR") else {
            return;
        };
        settle();
        let scale = ui.window.scale_factor();
        let mut frame = None;
        pump(|| {
            let paintable = gtk::WidgetPaintable::new(Some(&ui.window)).current_image();
            let snapshot = gtk::Snapshot::new();
            snapshot.scale(scale as f32, scale as f32);
            paintable.snapshot(
                &snapshot,
                f64::from(paintable.intrinsic_width()),
                f64::from(paintable.intrinsic_height()),
            );
            frame = snapshot.to_node();
            frame.is_some()
        });
        let filename = format!("{name}-scale{scale}.png");
        let output = std::path::PathBuf::from(directory).join(filename);
        ui.window
            .renderer()
            .unwrap()
            .render_texture(frame.as_ref().unwrap(), None)
            .save_to_png(output)
            .unwrap();
    };

    for (theme, name) in [(ColorScheme::Dark, "dark"), (ColorScheme::Light, "light")] {
        let mut rendered = Vec::new();
        for (background_mode, backdrop_name) in [
            (NowPlayingBackground::System, "system"),
            (NowPlayingBackground::Gradient, "gradient"),
            (NowPlayingBackground::Glow, "glow"),
            (NowPlayingBackground::Atmosphere, "atmosphere"),
        ] {
            apply(theme, background_mode, NowPlayingLayout::Vertical);
            if high_contrast || background_mode == NowPlayingBackground::System {
                settle();
                assert!(background().is_none());
            } else {
                pump(|| {
                    background()
                        .is_some_and(|value| rendered.iter().all(|previous| *previous != value))
                });
                rendered.push(background().unwrap());
            }
            assert_eq!(layout.orientation(), gtk::Orientation::Vertical);
            capture(&format!("personalized-now-playing-{name}-{backdrop_name}"));
        }
        for widget in ["music-now-playing-title", "music-now-playing-artist"] {
            let label = named_widget(&now, widget).downcast::<gtk::Label>().unwrap();
            let contrast = system_visual::text_contrast(&ui, &label);
            eprintln!(
                "Now Playing {name} {widget} contrast: {:.2}:1",
                contrast.ratio
            );
            assert!(
                contrast.ratio >= 4.5,
                "{widget} must maintain 4.5:1 contrast on the atmospheric {name} background, measured {}",
                contrast.ratio,
            );
        }
    }

    apply(
        ColorScheme::Dark,
        NowPlayingBackground::Atmosphere,
        NowPlayingLayout::Auto,
    );
    pump(|| layout.orientation() == gtk::Orientation::Vertical);
    settle();
    let art_bounds = cover.compute_bounds(&now).unwrap();
    let play_bounds = play.compute_bounds(&now).unwrap();
    assert!(art_bounds.y() + art_bounds.height() < play_bounds.y());
    assert!(
        ((art_bounds.x() + art_bounds.width() / 2.0)
            - (play_bounds.x() + play_bounds.width() / 2.0))
            .abs()
            < 3.0
    );
    assert!(play_bounds.y() + play_bounds.height() <= now.height() as f32);
    assert_eq!(play, named_widget(&now, "music-now-playing-play"));
    capture("personalized-now-playing-centered");
    let panel = named_widget(&now, "music-now-playing-panel");
    let panel_slot = named_widget(&now, "music-now-playing-panel-slot");
    let detail_surface = named_widget(&now, "music-now-playing-details-transition");
    let split_body = panel_slot.parent().unwrap();
    let body_clamp = split_body.parent().unwrap();
    let transport = named_widget(&now, "music-now-playing-transport-view");
    let split_geometry = || {
        let transport = transport.compute_bounds(&split_body).unwrap();
        let cover = cover.compute_bounds(&split_body).unwrap();
        let details = panel.compute_bounds(&split_body).unwrap();
        [
            split_body.width() as f32,
            transport.x(),
            transport.width(),
            cover.x(),
            cover.width(),
            details.x(),
        ]
    };
    let info_tab = named_widget(&now, "music-now-playing-info");
    let lyrics_tab = named_widget(&now, "music-now-playing-lyrics");
    let player_tab = named_widget(&now, "music-now-playing-player");
    let similar_rows = named_widget(&panel, "music-similar-rows");
    let similar_insets = || {
        if !similar_rows.is_mapped() || similar_rows.first_child().is_none() {
            return None;
        }
        similar_rows.compute_bounds(&panel).map(|bounds| {
            let left = bounds.x();
            let right = panel.width() as f32 - left - bounds.width();
            (left, right, bounds.width())
        })
    };
    let filled_info = || {
        similar_insets().is_some_and(|(left, right, _)| {
            (16.0..=24.0).contains(&left) && (16.0..=24.0).contains(&right)
        })
    };
    let open_paused_details = |window_mode| {
        native_click(&ui, &info_tab);
        pump(filled_info);
        if high_contrast {
            return;
        }

        // Warm the already populated detail before replaying its opening slide.
        // A static system backdrop avoids a cover-render completion healing the
        // stale blur frame while the transport is paused.
        apply(
            ColorScheme::Dark,
            NowPlayingBackground::System,
            NowPlayingLayout::Auto,
        );
        native_click(&ui, &player_tab);
        pump(|| !panel.is_mapped() && backdrop.panel_blur_for_test().is_none());
        settings.set_gtk_enable_animations(true);
        settle();
        let frame_clock = backdrop.frame_clock().unwrap();
        let rightmost = Rc::new(Cell::new(f32::NEG_INFINITY));
        let observe = frame_clock.connect_after_paint({
            let panel = panel.clone();
            let backdrop = backdrop.clone();
            let rightmost = Rc::clone(&rightmost);
            move |_| {
                if panel.is_mapped()
                    && let Some(bounds) = panel.compute_bounds(&backdrop)
                {
                    rightmost.set(rightmost.get().max(bounds.x()));
                }
            }
        });
        let size = (backdrop.width(), backdrop.height());
        let paused = this.music_snapshot().unwrap();
        assert_eq!(paused.state, PlaybackState::Paused);
        assert!(backdrop.audio_motion_idle_for_test());
        native_click(&ui, &info_tab);
        pump(filled_info);
        // Let the real frame clock finish the slide without requesting another
        // backdrop snapshot, resizing the window or advancing the transport.
        settle();
        settle();
        frame_clock.disconnect(observe);
        let settled = panel.compute_bounds(&backdrop).unwrap();
        assert!(
            rightmost.get() > settled.x() + 4.0,
            "{window_mode}: no opening slide was painted"
        );
        let canvas = gtk::graphene::Rect::new(0.0, 0.0, size.0 as f32, size.1 as f32);
        for _ in 0..2 {
            let visible_panel = panel
                .compute_bounds(&backdrop)
                .unwrap()
                .intersection(&canvas);
            let painted_panel = backdrop.panel_blur_for_test().map(|node| node.bounds());
            assert_eq!(
                painted_panel, visible_panel,
                "{window_mode}: paused blur must match the painted panel after the slide"
            );
            settle();
        }
        assert_eq!((backdrop.width(), backdrop.height()), size);
        let state = this.music_snapshot().unwrap();
        assert_eq!(state.state, PlaybackState::Paused);
        assert_eq!(state.position, paused.position);
        assert_eq!(
            fixture.media_requests.load(Ordering::Acquire),
            media_requests
        );
        settings.set_gtk_enable_animations(false);
        apply(
            ColorScheme::Dark,
            NowPlayingBackground::Atmosphere,
            NowPlayingLayout::Auto,
        );
    };
    open_paused_details("windowed");
    pump(filled_info);
    let original_info_split = split_geometry();
    native_click(&ui, &lyrics_tab);
    pump(|| panel.is_mapped() && cover.is_mapped());
    if high_contrast {
        assert!(backdrop.panel_blur_for_test().is_none());
    } else {
        pump(|| {
            backdrop
                .panel_blur_for_test()
                .zip(panel.compute_bounds(&backdrop))
                .is_some_and(|(node, bounds)| node.bounds() == bounds)
        });
        capture("personalized-now-playing-panel-blur");
    }
    let panel_insets = || {
        panel.compute_bounds(&panel_slot).map(|bounds| {
            let top = bounds.y();
            let bottom = panel_slot.height() as f32 - top - bounds.height();
            let right = panel_slot.width() as f32 - bounds.x() - bounds.width();
            (top, bottom, right)
        })
    };
    let panel_windowed = || {
        panel_insets().is_some_and(|(top, bottom, right)| {
            top.abs() <= 1.0 && (11.0..=13.0).contains(&bottom) && (11.0..=13.0).contains(&right)
        })
    };
    pump(panel_windowed);
    let original_split = split_geometry();
    let panel_uses_right_gutter = || {
        let clamp = body_clamp.compute_bounds(&ui.window).unwrap();
        let slot = panel_slot.compute_bounds(&ui.window).unwrap();
        let pane = panel.compute_bounds(&ui.window).unwrap();
        let clamped_right = slot.x() + slot.width();
        let expanded_right = pane.x() + pane.width();
        let gutter = (clamp.x() + clamp.width() - clamped_right).min(192.0);
        let closest_hit = ui.window.pick(
            f64::from((clamped_right + expanded_right) / 2.0),
            f64::from(pane.y() + pane.height() / 2.0),
            gtk::PickFlags::DEFAULT,
        );
        expanded_right > clamped_right + 40.0
            && (expanded_right - clamped_right + 12.0 - gutter).abs() <= 1.0
            && closest_hit.is_some_and(|widget| widget == panel || widget.is_ancestor(&panel))
            && split_geometry() == original_split
    };
    let panel_balanced = || {
        panel.is_mapped()
            && cover.is_mapped()
            && panel_insets().is_some_and(|(top, bottom, _)| {
                (16.0..=64.0).contains(&top) && (top - bottom).abs() <= 1.0
            })
            && panel_uses_right_gutter()
            && (high_contrast
                || backdrop
                    .panel_blur_for_test()
                    .zip(panel.compute_bounds(&backdrop))
                    .is_some_and(|(node, bounds)| node.bounds() == bounds))
    };
    ui.window.maximize();
    pump(|| ui.window.is_maximized() && panel_balanced());
    capture("personalized-now-playing-panel-maximized");
    open_paused_details("maximized");
    pump(|| panel.width() >= 500 && filled_info());
    assert_eq!(split_geometry(), original_info_split);
    capture("personalized-now-playing-info-maximized");
    native_click(&ui, &lyrics_tab);
    pump(panel_balanced);
    ui.window.fullscreen();
    pump(|| ui.window.is_fullscreen() && panel_balanced());
    apply(
        ColorScheme::Dark,
        NowPlayingBackground::Atmosphere,
        NowPlayingLayout::Vertical,
    );
    pump(|| {
        panel.is_mapped()
            && !cover.is_mapped()
            && panel_windowed()
            && backdrop.panel_blur_for_test().is_none()
    });
    ui.window.unfullscreen();
    pump(|| !ui.window.is_fullscreen());
    ui.window.unmaximize();
    pump(|| !ui.window.is_maximized());
    apply(
        ColorScheme::Dark,
        NowPlayingBackground::Atmosphere,
        NowPlayingLayout::Auto,
    );
    pump(|| panel.is_mapped() && cover.is_mapped() && panel_windowed());
    native_click(&ui, &player_tab);
    pump(|| !panel.is_mapped());

    // Only the active stack page receives a current allocation. The workspace
    // resize helper measures the main HeaderBar, so measure this page directly.
    let resize_player = |width: i32, height: i32| {
        ui.window.set_default_size(width, height);
        pump(|| {
            now.is_mapped()
                && (now.width() - width).abs() <= 32
                && (now.height() - height).abs() <= 32
        });
        settle();
    };
    resize_player(440, 540);
    pump(|| layout.orientation() == gtk::Orientation::Vertical);
    for name in [
        "music-now-playing-back",
        "music-now-playing-tabs",
        "music-now-playing-progress",
        "music-now-playing-play",
        "music-now-playing-volume-menu",
    ] {
        let widget = named_widget(&now, name);
        let bounds = widget.compute_bounds(&now).unwrap();
        assert!(
            widget.is_mapped()
                && bounds.x() >= 0.0
                && bounds.y() >= 0.0
                && bounds.x() + bounds.width() <= now.width() as f32
                && bounds.y() + bounds.height() <= now.height() as f32,
            "the narrow layout must keep {name} within the expanded player: {bounds:?}",
        );
    }
    super::test_input::assert_inline_order(
        &now,
        &[
            "music-current-dislike",
            "music-now-playing-shuffle",
            "music-now-playing-previous",
            "music-now-playing-play",
            "music-now-playing-next",
            "music-now-playing-repeat",
            "music-current-like",
            "music-now-playing-volume-menu",
        ]
        .map(|name| named_widget(&now, name)),
    );
    assert_eq!(
        this.persistence
            .borrow()
            .values
            .personalization
            .now_playing_layout,
        NowPlayingLayout::Auto
    );
    capture("personalized-now-playing-narrow");
    native_click(&ui, &info_tab);
    pump(|| {
        !cover.is_mapped()
            && similar_insets().is_some_and(|(left, right, width)| {
                left >= 19.0 && right >= 19.0 && (left - right).abs() <= 1.0 && width <= 345.0
            })
    });
    native_click(&ui, &player_tab);
    pump(|| cover.is_mapped() && !panel.is_mapped());
    resize_player(1280, 820);
    pump(|| layout.orientation() == gtk::Orientation::Vertical);
    assert_eq!(serial, this.music_serial());
    assert_eq!(
        occurrence,
        this.model.borrow().queue.current_occurrence_id().cloned()
    );
    assert_eq!(
        media_requests,
        fixture.media_requests.load(Ordering::Acquire)
    );

    settings.set_gtk_enable_animations(true);
    let audio = this.music_audio_visualization().unwrap();
    let set_visualization = |mode| {
        let mut values = this.persistence.borrow().values.clone();
        values.personalization.now_playing_visualization = mode;
        this.preferences_changed(values);
    };
    let static_layer = || backdrop.static_background_for_test();
    if !high_contrast {
        pump(|| static_layer().is_some() && background_node().is_some());
        settle();
    }
    let still = background();
    settle();
    assert_eq!(background(), still, "the paused backdrop remains static");
    native_click(&ui, &play);
    pump(|| {
        this.music_snapshot()
            .is_some_and(|snapshot| snapshot.state == PlaybackState::Playing)
    });
    settle();
    assert_eq!(background(), still, "static mode ignores decoded sound");
    assert!(audio.sample().is_none());
    let original_static_layer = static_layer();
    let node_ptr =
        |node: &gsk::RenderNode| -> *const gsk::ffi::GskRenderNode { node.to_glib_none().0 };
    let assert_static_layer_reused = || {
        assert_eq!(
            static_layer().as_ref().map(node_ptr),
            original_static_layer.as_ref().map(node_ptr),
        );
    };
    set_visualization(NowPlayingVisualization::Wave);
    if !high_contrast {
        pump(|| {
            audio.sample().is_some_and(|sample| sample.energy > 0.0)
                && !backdrop.audio_motion_is_neutral()
        });
        settle();
        assert_ne!(
            background(),
            still,
            "live Wave must paint over the backdrop"
        );
        capture("personalized-now-playing-wave");
        // Change the decoded signal's amplitude through the existing playback
        // pipeline. The leading accent should settle while the sustained tone
        // still lights up the contour.
        let volume = this.music_volume();
        this.apply_music_volume(0.06);
        pump(|| {
            audio.sample().is_some_and(|sample| sample.energy < 0.1)
                && backdrop.wave_pulse_for_test() < 0.015
                && backdrop.wave_glow_for_test() < 0.10
        });
        let quiet_glow = backdrop.wave_glow_for_test();
        this.apply_music_volume(1.0);
        pump(|| {
            audio.sample().is_some_and(|sample| sample.energy > 0.13)
                && backdrop.wave_pulse_for_test() > 0.025
        });
        pump(|| {
            audio.sample().is_some_and(|sample| sample.energy > 0.13)
                && backdrop.wave_pulse_for_test() < 0.015
                && backdrop.wave_glow_for_test() > quiet_glow + 0.035
        });
        capture("personalized-now-playing-wave-sustained");
        this.apply_music_volume(volume);
    }
    let wave = background();
    assert_static_layer_reused();
    let pause_at_rest = |capture_name| {
        native_click(&ui, &play);
        pump(|| {
            this.music_snapshot()
                .is_some_and(|snapshot| snapshot.state == PlaybackState::Paused)
                && audio.subscriber_count() == 0
        });
        pump(|| backdrop.audio_motion_is_neutral() && backdrop.audio_motion_idle_for_test());
        assert!(audio.sample().is_none());
        settle();
        let resting = background();
        if !high_contrast {
            assert_ne!(resting, still, "the paused effect remains visible");
            capture(capture_name);
        }
        settle();
        assert_eq!(background(), resting, "the paused effect stays still");
        resting
    };
    let resting_wave = pause_at_rest("personalized-now-playing-wave-paused");
    set_visualization(NowPlayingVisualization::Off);
    pump(|| backdrop.audio_motion_is_neutral() && audio.sample().is_none());
    settle();
    let static_background = background();
    settle();
    assert_eq!(
        background(),
        static_background,
        "the background settles after switching off"
    );
    set_visualization(NowPlayingVisualization::Spectrum);
    native_click(&ui, &play);
    if !high_contrast {
        pump(|| {
            audio.sample().is_some_and(|sample| sample.energy > 0.0)
                && background() != static_background
                && background() != wave
        });
        assert_static_layer_reused();
        capture("personalized-now-playing-spectrum");
        let resting_spectrum = pause_at_rest("personalized-now-playing-spectrum-paused");
        assert_ne!(resting_spectrum, resting_wave);
        native_click(&ui, &play);
        pump(|| audio.sample().is_some_and(|sample| sample.energy > 0.0));
    }
    apply(
        ColorScheme::Dark,
        NowPlayingBackground::System,
        NowPlayingLayout::Auto,
    );
    if !high_contrast {
        pump(|| {
            static_layer().is_none()
                && !backdrop.audio_motion_is_neutral()
                && background_node()
                    .is_some_and(|node| node.node_type() != gsk::RenderNodeType::TextureNode)
        });
        let volume = this.music_volume();
        this.apply_music_volume(0.0);
        pump(|| backdrop.audio_motion_is_neutral() && audio.sample().is_none());
        this.apply_music_volume(volume);
        pump(|| audio.sample().is_some_and(|sample| sample.energy > 0.0));
    }
    apply(
        ColorScheme::Dark,
        NowPlayingBackground::Atmosphere,
        NowPlayingLayout::Auto,
    );
    if !high_contrast {
        resize_player(900, 650);
        native_click(&ui, &named_widget(&now, "music-now-playing-lyrics"));
        pump(|| {
            panel.is_mapped()
                && cover.is_mapped()
                // The live blur follows both the panel slot and its contents.
                // Wait for the slot's final trailing edge and the CSS inset.
                && panel_slot.compute_bounds(&split_body).is_some_and(|bounds| {
                    (bounds.x() + bounds.width() - split_body.width() as f32).abs() <= f32::EPSILON
                })
                && panel
                    .compute_bounds(&detail_surface)
                    .is_some_and(|bounds| (bounds.x() - 12.0).abs() <= f32::EPSILON)
                && backdrop
                    .panel_blur_for_test()
                    .zip(panel.compute_bounds(&backdrop))
                    .is_some_and(|(node, bounds)| node.bounds() == bounds)
                && static_layer().is_some()
                && !backdrop.audio_motion_is_neutral()
        });
        // The worker can make the prepared gradient available between painted
        // frames. Wait for the blur to pick it up before checking node reuse.
        let frame_clock = backdrop.frame_clock().unwrap();
        let painted = Rc::new(Cell::new(0));
        let observe = frame_clock.connect_after_paint({
            let painted = Rc::clone(&painted);
            move |_| painted.set(painted.get() + 1)
        });
        pump(|| painted.get() >= 2);
        frame_clock.disconnect(observe);
        capture("personalized-now-playing-split-spectrum");
        let panel_layer = backdrop.panel_blur_for_test().unwrap();
        settle();
        assert_eq!(
            backdrop.panel_blur_for_test().as_ref().map(node_ptr),
            Some(node_ptr(&panel_layer)),
            "the details pane reuses its blurred backdrop during audio frames"
        );
        resize_player(440, 540);
        pump(|| {
            panel.is_mapped() && !cover.is_mapped() && backdrop.panel_blur_for_test().is_none()
        });
        native_click(&ui, &named_widget(&now, "music-now-playing-player"));
        pump(|| !panel.is_mapped() && cover.is_mapped() && !backdrop.audio_motion_is_neutral());
        capture("personalized-now-playing-narrow-spectrum");
        set_visualization(NowPlayingVisualization::Wave);
        settle();
        capture("personalized-now-playing-narrow-wave");
        resize_player(1280, 820);
    }
    settings.set_gtk_enable_animations(false);
    if !high_contrast {
        pump(|| static_layer().is_some());
    }
    settle();
    let reduced_motion = background();
    settle();
    assert_eq!(background(), reduced_motion);
    assert!(audio.sample().is_none());
    settings.set_gtk_enable_animations(true);
    let previous = background();
    native_click(&ui, &named_widget(&now, "music-now-playing-next"));
    pump(|| this.music_serial() != serial);
    if !high_contrast {
        pump(|| background().is_some_and(|paint| Some(paint) != previous));
    }
    native_click(&ui, &named_widget(&now, "music-now-playing-back"));
    pump(|| !backdrop.is_mapped() && !this.now_playing.is_active());
    assert!(background().is_none());
    ui.window.close();
}
