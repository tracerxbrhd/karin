// SPDX-License-Identifier: GPL-3.0-or-later
//! Real input and bounded loopback continuation; no account or service audio.
use super::*;
use crate::ui::music::{
    continuous_loading::Feed,
    test_input,
    tests::{capture_native, contains_text, pump_until},
};
use serde_json::{Value, json};
use std::{
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Counts {
    all: AtomicUsize,
    batches: AtomicUsize,
    second: AtomicUsize,
    late: AtomicBool,
    offers: AtomicUsize,
    likes: AtomicUsize,
    dislikes: AtomicUsize,
}
struct Server {
    stop: Arc<AtomicBool>,
    release: Arc<(Mutex<bool>, Condvar)>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Server {
    fn release(&self) {
        let (lock, changed) = &*self.release;
        *lock.lock().unwrap() = true;
        changed.notify_all();
    }
    fn finish(mut self) {
        self.release();
        self.stop.store(true, Ordering::Release);
        self.worker.take().unwrap().join().unwrap();
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.release();
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
fn wire(id: &str) -> Value {
    let title = if ["42", "1002", "1010", "1055", "1090"].contains(&id) {
        "Ёлка"
    } else {
        "Сосна"
    };
    json!({"id":id,"title":title,"available":true,"artists":[{"id":11,"name":"Тёплая группа"}],"albums":[{"id":7,"title":"Летний альбом"}],"durationMs":180000})
}
fn serve(mut stream: TcpStream, counts: &Counts, release: &(Mutex<bool>, Condvar)) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut byte = [0];
    while !bytes.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(0) => return,
            Ok(_) => bytes.push(byte[0]),
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionReset | ErrorKind::BrokenPipe
                ) =>
            {
                return;
            }
            Err(error) => panic!("synthetic collection request read: {}", error.kind()),
        }
        assert!(bytes.len() < 16 * 1024);
    }
    let request = String::from_utf8(bytes).unwrap();
    let headers = request.to_ascii_lowercase();
    assert!(headers.contains("authorization: oauth synthetic-local-collection-filter-token"));
    assert!(!headers.contains("cookie:") && !headers.contains("x-yandex-music-client:"));
    let length = request
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|value| value.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    assert!(length < 16 * 1024);
    let mut body = vec![0; length];
    if let Err(error) = stream.read_exact(&mut body) {
        if matches!(
            error.kind(),
            ErrorKind::ConnectionReset | ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof
        ) {
            return;
        }
        panic!("synthetic collection request body read: {}", error.kind());
    }
    let path = request
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .split('?')
        .next()
        .unwrap();
    let category = match path {
        "/account/status" => "account",
        "/users/1234/likes/tracks" => "membership",
        "/users/1234/dislikes/tracks" => "negative-membership",
        "/tracks" => "track-batch",
        "/users/1234/playlists/7" | "/users/4321/playlists/8" | "/users/4321/playlists/9" => {
            "playlist"
        }
        "/albums/7/with-tracks" => "album",
        "/artists/11/tracks" => "artist",
        path if path.starts_with("/tracks/") && path.ends_with("/download-info") => "delivery-info",
        path if crate::ui::music::tests::empty_secondary_catalog_response(path).is_some() => {
            "secondary-catalog"
        }
        _ => "unexpected",
    };
    let total = counts.all.fetch_add(1, Ordering::AcqRel) + 1;
    eprintln!("Karin synthetic collection request: category={category} total={total}");
    let (status, value) = match path {
        "/account/status" => (
            200,
            json!({"result":{"account":{"uid":1234,"displayName":"Synthetic filter account"}}}),
        ),
        "/users/1234/likes/tracks" => {
            assert!(request.starts_with("GET "));
            counts.likes.fetch_add(1, Ordering::AcqRel);
            (
                200,
                json!({"result":{"library":{"uid":1234,"revision":1,"tracks":(1000..1120).map(|id|json!({"id":id})).collect::<Vec<_>>()}}}),
            )
        }
        "/users/1234/dislikes/tracks" => {
            assert!(request.starts_with("GET "));
            counts.dislikes.fetch_add(1, Ordering::AcqRel);
            (
                200,
                json!({"result":{"library":{"uid":1234,"revision":1,"tracks":[]}}}),
            )
        }
        "/tracks" => {
            counts.batches.fetch_add(1, Ordering::AcqRel);
            let form = reqwest::Url::parse(&format!(
                "http://127.0.0.1/?{}",
                String::from_utf8(body).unwrap()
            ))
            .unwrap();
            let ids = form
                .query_pairs()
                .filter(|(key, _)| key == "track-ids")
                .map(|(_, id)| id.into_owned())
                .collect::<Vec<_>>();
            assert!(!ids.is_empty() && ids.len() <= 50);
            assert_eq!(
                ids.iter().collect::<std::collections::BTreeSet<_>>().len(),
                ids.len(),
                "the existing service batches distinct identities and restores occurrences"
            );
            if ids.first().map(String::as_str) == Some("1050")
                && counts.second.fetch_add(1, Ordering::AcqRel) == 0
            {
                (
                    503,
                    json!({"error":{"message":"synthetic-private-provider-diagnostic"}}),
                )
            } else {
                if ids.first().map(String::as_str) == Some("1100") {
                    counts.late.store(true, Ordering::Release);
                    let (lock, changed) = release;
                    let ready = lock.lock().unwrap();
                    let (ready, timed) = changed
                        .wait_timeout_while(ready, Duration::from_secs(15), |ready| !*ready)
                        .unwrap();
                    let released = *ready && !timed.timed_out();
                    drop(ready);
                    assert!(released, "late fixture read not released");
                }
                (
                    200,
                    json!({"result":ids.iter().rev().map(|id|wire(id)).collect::<Vec<_>>()}),
                )
            }
        }
        "/users/1234/playlists/7" | "/users/4321/playlists/8" | "/users/4321/playlists/9" => (
            200,
            json!({"result":{"kind":path.rsplit('/').next().unwrap(),"title":"Synthetic repeated playlist","trackCount":4,"tracks":[{"id":42},{"id":43},{"id":42},{"id":44}]}}),
        ),
        "/albums/7/with-tracks" => (
            200,
            json!({"result":{"id":7,"title":"Летний альбом","artists":[{"name":"Тёплая группа"}],"volumes":[[wire("42"),wire("43"),wire("42")]]}}),
        ),
        "/artists/11/tracks" => (
            200,
            json!({"result":{"tracks":[wire("42"),wire("43"),wire("42")],"pager":{"page":0,"perPage":50,"total":3}}}),
        ),
        path if path.starts_with("/tracks/") && path.ends_with("/download-info") => {
            counts.offers.fetch_add(1, Ordering::AcqRel);
            (200, json!({"result":[]}))
        }
        path if request.starts_with("GET ")
            && crate::ui::music::tests::empty_secondary_catalog_response(path).is_some() =>
        {
            (
                200,
                crate::ui::music::tests::empty_secondary_catalog_response(path).unwrap(),
            )
        }
        _ => panic!("unexpected synthetic collection-filter route"),
    };
    let body = value.to_string();
    let _ = write!(
        stream,
        "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}
fn input(args: &[&str]) {
    assert!(
        std::process::Command::new("xdotool")
            // Xdo decodes multibyte text with the caller's locale. The isolated
            // cloud process may intentionally start in C; keep real Unicode
            // XTest input rather than bypassing GtkEditable with set_text.
            .env("LC_ALL", "C.UTF-8")
            .env("LANG", "C.UTF-8")
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}
fn settle(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    pump_until(|| Instant::now() >= end);
}
fn click(window: &adw::ApplicationWindow, id: &str, widget: &impl IsA<gtk::Widget>) {
    test_input::wait_for_layout(window, widget);
    let (x, y) = test_input::pointer(window, widget, test_input::Target::Leading);
    // Keep motion and button input ordered on one X connection. Waiting
    // for a motion event hangs when a repeated click uses the same point.
    input(&[
        "mousemove",
        "--window",
        id,
        &x.to_string(),
        &y.to_string(),
        "click",
        "1",
    ]);
    settle(100);
}
fn drain(this: &Rc<Controller>) {
    pump_until(|| {
        if this.music_requested() || this.model.borrow().busy {
            return false;
        }
        let expects_reactions = {
            let model = this.model.borrow();
            !model.closed && model.account_valid && model.queue.current().is_some()
        } && this.widgets.player_revealer.reveals_child();
        // The native footer maps its reaction controls before an idle callback
        // admits both membership reads. Busy=false alone can precede them.
        // Require the mapped, confirmed pair before recording the HTTP baseline.
        !expects_reactions
            || [
                (&this.widgets.footer_reactions.like, "music-current-like"),
                (
                    &this.widgets.footer_reactions.dislike,
                    "music-current-dislike",
                ),
            ]
            .into_iter()
            .all(|(slot, name)| {
                find_button(slot.upcast_ref(), name)
                    .is_some_and(|button| button.is_mapped() && button.is_sensitive())
            })
    });
}
fn request_snapshot(this: &Rc<Controller>, counts: &Counts, phase: &'static str) {
    let like = find_button(
        this.widgets.footer_reactions.like.upcast_ref(),
        "music-current-like",
    );
    let dislike = find_button(
        this.widgets.footer_reactions.dislike.upcast_ref(),
        "music-current-dislike",
    );
    eprintln!(
        "Karin synthetic collection state: phase={phase} total={} busy={} requested={} footer-mapped={} like-mapped={} like-confirmed={} dislike-mapped={} dislike-confirmed={}",
        counts.all.load(Ordering::Acquire),
        this.model.borrow().busy,
        this.music_requested(),
        this.widgets.player_revealer.is_mapped(),
        like.as_ref().is_some_and(gtk::Button::is_mapped),
        like.as_ref().is_some_and(gtk::Button::is_sensitive),
        dislike.as_ref().is_some_and(gtk::Button::is_mapped),
        dislike.as_ref().is_some_and(gtk::Button::is_sensitive),
    );
}
fn find_button(widget: &gtk::Widget, name: &str) -> Option<gtk::Button> {
    if widget.widget_name() == name {
        return widget.clone().downcast().ok();
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Some(found) = find_button(&widget, name) {
            return Some(found);
        }
    }
    None
}
fn query(window: &adw::ApplicationWindow, id: &str, feed: &Feed, value: &str) {
    let entry = &feed.filter_ui.as_ref().unwrap().search;
    click(window, id, entry);
    input(&["key", "--clearmodifiers", "ctrl+a"]);
    if value.is_empty() {
        input(&["key", "--clearmodifiers", "BackSpace"]);
    } else {
        if value.is_ascii() && entry.text().is_empty() {
            input(&["type", "--clearmodifiers", value]);
        } else {
            // Real native Paste preserves replace-selection as one edit.
            // It also accepts Unicode on the fixture's Latin XKB map.
            entry.clipboard().set_text(value);
            input(&["key", "--clearmodifiers", "ctrl+v"]);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    pump_until(|| {
        let actual = entry.text();
        if actual.as_str() == value {
            return true;
        }
        assert!(
            Instant::now() < deadline,
            "synthetic collection input mismatch: expected-codepoints={:?} actual-codepoints={:?}",
            value.chars().map(u32::from).collect::<Vec<_>>(),
            actual.chars().map(u32::from).collect::<Vec<_>>()
        );
        false
    });
    settle(160);
}
fn visible(feed: &Feed) -> Vec<usize> {
    let indices = feed.data.borrow().filter.visible().to_vec();
    let mut child = feed.rows.first_child();
    let mut visible = 0;
    while let Some(row) = child {
        visible += usize::from(row.is_visible());
        child = row.next_sibling();
    }
    assert_eq!(
        visible,
        indices.len(),
        "the native rows match the admitted projection"
    );
    indices
}
fn detail_feed(this: &Rc<Controller>) -> Feed {
    this.track_feeds
        .borrow()
        .iter()
        .find(|feed| feed.rows.is_mapped() && feed.rows != this.widgets.library_rows)
        .cloned()
        .expect("current real detail source")
}
fn liked_marker(feed: &Feed) -> gtk::Widget {
    let body = feed.rows.row_at_index(0).unwrap().child().unwrap();
    let mut child = body.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if widget.widget_name() == "music-loaded-liked-marker" {
            return widget;
        }
    }
    panic!("passive loaded-membership marker must be present")
}
fn playlist(owner: &str, kind: &str) -> Playlist {
    Playlist {
        id: crate::music::PlaylistId {
            owner: owner.into(),
            kind: kind.into(),
        },
        title: "Synthetic repeated playlist".into(),
        track_count: 4,
        cover: None,
    }
}

#[test]
#[ignore = "requires isolated GTK/X11, xdotool and loopback HTTP; no real account"]
fn native_collection_filter_continuation_and_exact_occurrences() {
    gtk::init().unwrap();
    adw::init().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let counts = Arc::new(Counts::default());
    let worker = {
        let stop = stop.clone();
        let release = release.clone();
        let counts = counts.clone();
        thread::spawn(move || {
            let mut children = Vec::new();
            while !stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let counts = counts.clone();
                        let release = release.clone();
                        children.push(thread::spawn(move || serve(stream, &counts, &release)));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(_) => panic!("fixture listener failed"),
                }
            }
            for child in children {
                child.join().unwrap();
            }
        })
    };
    let server = Server {
        stop,
        release,
        worker: Some(worker),
    };
    let origin = format!("http://{address}/");
    let service = MusicService::for_test(&origin);
    let token = AccessToken::for_test(
        "synthetic-local-collection-filter-token",
        Duration::from_secs(300),
    );
    service.account(&token).unwrap();
    let app = adw::Application::builder()
        .application_id("io.github.tracerxbrhd.Karin.CollectionFilterFixture")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let ui = crate::ui::build_with_music_pane(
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
    let window = &ui.window;
    window.set_title(Some("Karin synthetic HTTP fixture"));
    window.set_default_size(900, 750);
    window.present();
    let this = &ui.music.controller;
    this.set_fixture_resolver(crate::stream::StreamResolver::for_test(
        &origin, &origin, &origin,
    ));
    {
        let mut model = this.model.borrow_mut();
        model.token = Some(token);
        model.account_valid = true;
    }
    this.render_controls();
    this.widgets.stack.set_visible_child_name("library");
    // Explicit search indexing remains the policy for other collections.
    // Seed this source without its background liked load to exercise that
    // lane's debounce and Retry independently of the automatic index test.
    let liked = this.new_track_feed(
        continuous_loading::FeedSource::Liked,
        ContextKind::LikedTracks,
        None,
        &this.widgets.library_rows,
        &this.widgets.library_feedback,
    );
    this.install_liked_hero(&liked);
    liked.suppress_prefill_for_test();
    this.request_track_feed(&liked, false);
    pump_until(|| liked.data.borrow().items.len() == 50 && !liked.data.borrow().loading);
    pump_until(|| liked.filter_ui.as_ref().unwrap().search.is_mapped());
    let found = std::process::Command::new("xdotool")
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
    input(&["windowfocus", "--sync", id]);
    assert_eq!(counts.batches.load(Ordering::Acquire), 1);
    assert!(liked_marker(&liked).is_visible());
    drain(this);
    let before = counts.all.load(Ordering::Acquire);
    query(window, id, &liked, "no-match");
    assert!(visible(&liked).is_empty());
    assert_eq!(
        counts.all.load(Ordering::Acquire),
        before,
        "local input and viewport collapse do not issue requests during debounce"
    );
    assert!(contains_text(
        liked.filter_ui.as_ref().unwrap().status.upcast_ref(),
        "В загруженной части (50 треков)"
    ));
    capture_native("collection-filter-partial");
    let filter = liked.filter_ui.as_ref().unwrap();
    pump_until(|| filter.index_action.label().as_deref() == Some("Повторить"));
    assert_eq!(liked.data.borrow().items.len(), 50);
    assert_eq!(counts.batches.load(Ordering::Acquire), 2);
    assert!(!contains_text(
        window.upcast_ref(),
        "synthetic-private-provider-diagnostic"
    ));
    capture_native("collection-filter-retry");
    click(window, id, &filter.index_action);
    pump_until(|| liked.data.borrow().items.len() == 100 && counts.late.load(Ordering::Acquire));
    assert_eq!(counts.batches.load(Ordering::Acquire), 4);
    assert!(visible(&liked).is_empty());
    let before = counts.all.load(Ordering::Acquire);
    query(window, id, &liked, "ёЛКА");
    assert_eq!(visible(&liked), [2, 10, 55, 90]);
    assert_eq!(counts.all.load(Ordering::Acquire), before);
    // Retire the deliberately held request without releasing its response.
    // The following playback/membership drain must not await that old lane.
    click(window, id, &filter.index_action);
    assert_eq!(filter.index_action.label().as_deref(), Some("Продолжить"));
    capture_native("collection-filter-append");
    let row = liked.rows.row_at_index(2).unwrap();
    click(window, id, &row);
    pump_until(|| counts.offers.load(Ordering::Acquire) > 0 && !this.music_requested());
    {
        let model = this.model.borrow();
        let context = model.queue.context().unwrap();
        assert_eq!(context.items().len(), 4);
        assert_eq!(context.current_index(), 2);
        assert_eq!(context.source_position(2), Some(55));
        assert!(context.is_partial());
    }
    drain(this);
    let active = this.model.borrow().queue.context().unwrap().clone();
    let original_serial = this.music_serial();
    let original_offers = counts.offers.load(Ordering::Acquire);
    query(window, id, &liked, "no-match");
    row.activate_action("catalog-row.activate", None).unwrap();
    settle(150);
    assert_eq!(
        this.model.borrow().queue.context(),
        Some(&active),
        "a filtered-out old action must not restart playback"
    );
    assert_eq!(
        this.music_serial(),
        original_serial,
        "a hidden old action cannot restart delivery"
    );
    assert_eq!(counts.offers.load(Ordering::Acquire), original_offers);
    query(window, id, &liked, "");
    assert_eq!(visible(&liked).len(), 100);
    assert_eq!(
        this.model.borrow().queue.context(),
        Some(&active),
        "clearing the filter never changes the active queue"
    );
    assert_eq!(
        this.music_serial(),
        original_serial,
        "clearing a local filter cannot restart delivery"
    );
    assert_eq!(counts.offers.load(Ordering::Acquire), original_offers);
    query(window, id, &liked, "ёЛКА");
    input(&["key", "--clearmodifiers", "Return"]);
    this.load_library_refresh(0);
    let fresh_liked = this
        .track_feeds
        .borrow()
        .iter()
        .find(|feed| feed.rows == this.widgets.library_rows)
        .unwrap()
        .clone();
    assert!(!Rc::ptr_eq(&fresh_liked, &liked));
    assert!(
        fresh_liked
            .filter_ui
            .as_ref()
            .unwrap()
            .search
            .text()
            .is_empty()
    );
    this.open_playlist(playlist("1234", "7"), 0);
    server.release();
    pump_until(|| {
        this.track_feeds.borrow().iter().any(|feed| {
            matches!(feed.source, continuous_loading::FeedSource::Playlist(_))
                && feed.data.borrow().items.len() == 4
        })
    });
    drain(this);
    let own = detail_feed(this);
    assert!(own.filter_ui.as_ref().unwrap().search.text().is_empty());
    settle(160);
    assert_eq!(
        liked.data.borrow().items.len(),
        100,
        "an explicitly refreshed source rejects its retired late page"
    );
    query(window, id, &own, "ёЛКА");
    assert_eq!(visible(&own), [0, 2]);
    let row = own.rows.row_at_index(2).unwrap();
    row.grab_focus();
    input(&["key", "--clearmodifiers", "space"]);
    pump_until(|| {
        this.model.borrow().queue.context().is_some_and(|context| {
            context.source_position(context.current_index()) == Some(2)
                && context.items().len() == 2
        })
    });
    drain(this);
    assert!(row.has_css_class("music-current"));
    assert!(
        !own.rows
            .row_at_index(0)
            .unwrap()
            .has_css_class("music-current")
    );
    let first = own.rows.row_at_index(0).unwrap();
    first.grab_focus();
    input(&["key", "--clearmodifiers", "Return"]);
    pump_until(|| {
        this.model.borrow().queue.context().is_some_and(|context| {
            context.source_position(context.current_index()) == Some(0)
                && context.items().len() == 2
        })
    });
    drain(this);
    // The failed delivery can enlarge the footer and shrink the viewport.
    // Wait for that layout, then reveal the row before the physical click.
    test_input::wait_for_layout(window, &row);
    let viewport = row
        .ancestor(gtk::Viewport::static_type())
        .and_downcast::<gtk::Viewport>()
        .unwrap();
    let adjustment = viewport.vadjustment().unwrap();
    pump_until(|| {
        let Some(in_viewport) = row.compute_bounds(&viewport) else {
            return false;
        };
        let top = f64::from(in_viewport.y());
        let height = f64::from(in_viewport.height());
        let page = adjustment.page_size();
        if top < 0.0 || top + height > page {
            adjustment.set_value(adjustment.value() + top + (height - page) / 2.0);
            return false;
        }
        let Some(bounds) = row.compute_bounds(window) else {
            return false;
        };
        let x = f64::from(bounds.x() + bounds.width().min(160.0) / 2.0);
        let y = f64::from(bounds.y() + bounds.height() / 2.0);
        window
            .pick(x, y, gtk::PickFlags::DEFAULT)
            .is_some_and(|widget| {
                widget == *row.upcast_ref::<gtk::Widget>() || widget.is_ancestor(&row)
            })
    });
    click(window, id, &row);
    pump_until(|| {
        row.has_css_class("music-current")
            && this.model.borrow().queue.context().is_some_and(|context| {
                context.source_position(context.current_index()) == Some(2)
                    && context.items().len() == 2
            })
    });
    drain(this);
    let active = this.model.borrow().queue.context().unwrap().clone();
    for (owner, kind) in [("4321", "8"), ("4321", "9")] {
        if kind == "9" {
            this.open_search_playlist(
                crate::music::SearchPlaylist {
                    id: crate::music::PlaylistId {
                        owner: owner.into(),
                        kind: kind.into(),
                    },
                    title: "Synthetic found playlist".into(),
                    track_count: Some(4),
                    cover: None,
                },
                0,
            );
        } else {
            this.open_playlist(playlist(owner, kind), 0);
        }
        pump_until(|| {
            this.track_feeds.borrow().iter().any(|feed| {
                feed.rows.is_mapped()
                    && feed.data.borrow().items.len() == 4
                    && feed.data.borrow().epoch != own.data.borrow().epoch
            })
        });
        let feed = detail_feed(this);
        assert!(feed.filter_ui.as_ref().unwrap().search.text().is_empty());
        drain(this);
        // Deterministically exercise a pending map-deferred footer read. It is
        // independent of this collection query and must finish before its
        // network baseline. The old busy-only drain returned too early here.
        let before_pending_reactions = counts.all.load(Ordering::Acquire);
        let before_membership_pair = (
            counts.likes.load(Ordering::Acquire),
            counts.dislikes.load(Ordering::Acquire),
        );
        let mini_slots = Rc::new(ReactionSlots::new(32));
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let row = mini_slots.surround(&controls, None);
        let mini_window = gtk::Window::builder().child(&row).build();
        this.set_mini_reactions_host(Some(&mini_slots));
        this.current_reactions.take();
        this.sync_current_like();
        mini_window.present();
        let footer_like = find_button(
            this.widgets.footer_reactions.like.upcast_ref(),
            "music-current-like",
        )
        .unwrap();
        let mini_like = find_button(mini_slots.like.upcast_ref(), "music-current-like").unwrap();
        assert!(!footer_like.is_sensitive());
        assert!(!mini_like.is_sensitive());
        pump_until(|| mini_like.is_mapped() && mini_like.is_sensitive());
        drain(this);
        assert!(footer_like.is_sensitive());
        this.set_mini_reactions_host(None);
        mini_window.close();
        assert_eq!(
            counts.all.load(Ordering::Acquire),
            before_pending_reactions + 2,
            "both pending footer membership reads complete before measuring local filtering"
        );
        assert_eq!(
            (
                counts.likes.load(Ordering::Acquire),
                counts.dislikes.load(Ordering::Acquire),
            ),
            (before_membership_pair.0 + 1, before_membership_pair.1 + 1),
            "the footer and Mini share one independent read of each membership"
        );
        request_snapshot(this, &counts, "before-query");
        let before = counts.all.load(Ordering::Acquire);
        query(window, id, &feed, "гРУППА аЛЬБОМ");
        request_snapshot(this, &counts, "after-query");
        assert_eq!(visible(&feed), [0, 1, 2, 3]);
        assert_eq!(counts.all.load(Ordering::Acquire), before);
        assert_eq!(this.model.borrow().queue.context(), Some(&active));
    }
    this.open_album("7".into());
    pump_until(|| {
        this.track_feeds.borrow().iter().any(|feed| {
            matches!(feed.source, continuous_loading::FeedSource::Album(_))
                && feed.data.borrow().items.len() == 3
        })
    });
    let album = detail_feed(this);
    query(window, id, &album, "ёЛКА");
    assert_eq!(visible(&album), [0, 2]);
    assert_eq!(this.model.borrow().queue.context(), Some(&active));
    this.open_artist(
        Artist {
            id: "11".into(),
            name: "Тёплая группа".into(),
            cover: None,
        },
        0,
    );
    pump_until(|| {
        this.track_feeds.borrow().iter().any(|feed| {
            matches!(feed.source, continuous_loading::FeedSource::Artist(_))
                && feed.data.borrow().items.len() == 3
        })
    });
    let artist = detail_feed(this);
    query(window, id, &artist, "ЁлКа");
    assert_eq!(visible(&artist), [0, 2]);
    pump_until(|| fresh_liked.data.borrow().items.len() == 50);
    assert!(liked_marker(&fresh_liked).is_visible());
    this.invalidate_liked_feeds();
    assert!(
        !liked_marker(&fresh_liked).is_visible(),
        "a known membership mutation hides the old snapshot indication"
    );
    assert_eq!(this.model.borrow().queue.context(), Some(&active));
    let retired_filter = fresh_liked.filter_ui.as_ref().unwrap();
    retired_filter.search.set_text("no-match");
    assert!(
        retired_filter
            .status
            .text()
            .contains("Коллекция изменилась")
    );
    assert_ne!(
        retired_filter.status.text().as_str(),
        "Совпадений нет",
        "an invalidated snapshot must not claim complete search coverage"
    );
    drain(this);
    this.logout();
    assert!(this.track_feeds.borrow().is_empty());
    assert!(this.widgets.library_hero.first_child().is_none());
    drain(this);
    let before = counts.all.load(Ordering::Acquire);
    artist.filter_ui.as_ref().unwrap().search.set_text("late");
    row.activate_action("catalog-row.activate", None).unwrap();
    settle(150);
    assert_eq!(counts.all.load(Ordering::Acquire), before);
    assert!(this.model.borrow().queue.items().is_empty());
    ui.music.close();
    window.close();
    server.finish();
}
