// SPDX-License-Identifier: GPL-3.0-or-later
//! Rendered search retry, normalized results and useful list density.

mod geometry;
mod header;

use super::tests::{capture_native, contains_text, pump_until};
use super::*;
use serde_json::json;
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Counts {
    searches: Vec<(String, u32)>,
    queries: Vec<String>,
    batches: Vec<Vec<String>>,
    offers: std::collections::BTreeMap<String, usize>,
    accounts: usize,
}

fn input(arguments: &[&str]) {
    assert!(
        std::process::Command::new("xdotool")
            .args(arguments)
            .status()
            .expect("xdotool is required for native search input")
            .success()
    );
}

fn descendants(widget: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut found = vec![widget.clone()];
    let mut child = widget.first_child();
    while let Some(widget) = child {
        found.extend(descendants(&widget));
        child = widget.next_sibling();
    }
    found
}

fn named_button(widget: &gtk::Widget, name: &str) -> gtk::Button {
    descendants(widget)
        .into_iter()
        .find(|widget| widget.widget_name() == name)
        .and_then(|widget| widget.downcast().ok())
        .expect("rendered native search action")
}

fn settle() {
    let deadline = Instant::now() + Duration::from_millis(120);
    pump_until(|| Instant::now() >= deadline);
}

fn wait_for_step(step: &'static str, condition: impl FnMut() -> bool) {
    eprintln!("Karin synthetic search step={step} state=waiting");
    pump_until(condition);
    eprintln!("Karin synthetic search step={step} state=complete");
}

/// A mouse user scrolls a long unified page before clicking a lower section.
/// A direct grab_focus succeeds even when a lower section is still outside the
/// viewport; it is not evidence that a mouse target has become visible.
/// Use actual wheel events and observed geometry, never adjustment teleporting.
fn reveal_by_wheel(window: &adw::ApplicationWindow, id: &str, widget: &impl IsA<gtk::Widget>) {
    let widget = widget.as_ref();
    if widget.native().and_then(|native| native.surface()) != window.surface() {
        // Native popups are positioned by GTK; scrolling their parent while a
        // popover is open would test a different action and coordinate frame.
        return;
    }
    let mut parent = widget.parent();
    let mut scroller = None;
    while let Some(current) = parent {
        if let Some(found) = current.downcast_ref::<gtk::ScrolledWindow>() {
            scroller = Some(found.clone());
            break;
        }
        parent = current.parent();
    }
    let Some(scroller) = scroller else { return };
    super::test_input::wait_for_layout(window, widget);
    for _ in 0..24 {
        let bounds = widget.compute_bounds(window).expect("mapped scroll target");
        let viewport = scroller.compute_bounds(window).expect("mapped scroller");
        if bounds.y() >= viewport.y() + 4.0
            && bounds.y() + bounds.height() <= viewport.y() + viewport.height() - 4.0
        {
            return;
        }
        let direction = if bounds.y() < viewport.y() + 4.0 {
            "4"
        } else {
            "5"
        };
        let (x, y) =
            super::test_input::pointer(window, &scroller, super::test_input::Target::Center);
        // One X connection preserves move-before-wheel order. --sync would
        // wait unnecessarily when another notch uses the same pointer point.
        input(&[
            "mousemove",
            "--window",
            id,
            &x.to_string(),
            &y.to_string(),
            "click",
            direction,
        ]);
        settle();
    }
    panic!(
        "synthetic wheel could not expose type={} name={} target={:?} viewport={:?}",
        widget.type_().name(),
        widget.widget_name(),
        widget.compute_bounds(window),
        scroller.compute_bounds(window),
    );
}

fn click(window: &adw::ApplicationWindow, id: &str, widget: &impl IsA<gtk::Widget>) {
    reveal_by_wheel(window, id, widget);
    let (x, y) = super::test_input::pointer(window, widget, super::test_input::Target::Leading);
    let widget = widget.as_ref();
    if widget.native().and_then(|native| native.surface()) == window.surface() {
        // Allocation alone is insufficient: a pinned nonmodal pane can still
        // cover a catalog action. Check GTK's real event target before sending
        // XTest input; popup targets have their own native coordinate system.
        let scale = f64::from(window.scale_factor());
        let (dx, dy) = window.surface_transform();
        let picked = window.pick(
            f64::from(x) / scale - dx,
            f64::from(y) / scale - dy,
            gtk::PickFlags::DEFAULT,
        );
        let reaches_target = picked
            .as_ref()
            .is_some_and(|picked| picked == widget || picked.is_ancestor(widget));
        if !reaches_target {
            capture_native("search-native-action-occluded");
        }
        assert!(
            reaches_target,
            "native click target {} ({}) is covered by {:?}",
            widget.widget_name(),
            widget.type_().name(),
            picked
                .as_ref()
                .map(|picked| (picked.widget_name(), picked.type_().name())),
        );
    }
    input(&[
        "mousemove",
        "--window",
        id,
        &x.to_string(),
        &y.to_string(),
        "click",
        "1",
    ]);
    settle();
}

fn click_expander_heading(window: &adw::ApplicationWindow, id: &str, expander: &gtk::Expander) {
    let (x, y) = super::test_input::pointer(
        window,
        expander,
        super::test_input::Target::DisclosureHeading,
    );
    input(&[
        "mousemove",
        "--window",
        id,
        &x.to_string(),
        &y.to_string(),
        "click",
        "1",
    ]);
    settle();
}

fn rows(list: &gtk::ListBox) -> Vec<gtk::ListBoxRow> {
    let mut found = Vec::new();
    let mut child = list.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        found.push(widget.downcast().expect("catalog result row"));
    }
    found
}

fn mapped_text(widget: &gtk::Widget) -> String {
    descendants(widget)
        .into_iter()
        .filter(|widget| widget.is_mapped())
        .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
        .map(|label| label.text().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

fn normalized_track(id: &str) -> serde_json::Value {
    json!({
        "id":id,
        "title":format!("Normalized synthetic track {id}"),
        "available":id != "47",
        "durationMs":123000,
        "artists":[{"id":11,"name":"Synthetic artist"}]
    })
}

fn section(this: &Rc<Controller>, name: &str) -> gtk::Box {
    descendants(this.widgets.search_sections.upcast_ref())
        .into_iter()
        .find(|widget| widget.widget_name() == name)
        .and_then(|widget| widget.downcast().ok())
        .expect("rendered unified section")
}

fn labelled_button(widget: &gtk::Widget, label: &str) -> gtk::Button {
    descendants(widget)
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
        .find(|button| button.label().as_deref() == Some(label))
        .expect("explicit section action")
}

fn copy_from_menu(
    window: &adw::ApplicationWindow,
    id: &str,
    menu: &gtk::MenuButton,
    expected: &str,
    capture: Option<&str>,
) {
    click(window, id, menu);
    let popover = menu.popover().unwrap();
    pump_until(|| popover.is_mapped());
    let copy = named_button(popover.upcast_ref(), "music-copy-link");
    assert!(copy.is_sensitive());
    if let Some(capture) = capture {
        capture_native(capture);
    }
    click(window, id, &copy);
    pump_until(|| !popover.is_mapped());
    let clipboard = window.clipboard();
    let actual = glib::MainContext::default()
        .block_on(clipboard.read_text_future())
        .unwrap()
        .unwrap();
    assert_eq!(actual, expected);
    pump_until(|| contains_text(window.upcast_ref(), "Ссылка скопирована"));
}

fn open_details(window: &adw::ApplicationWindow, id: &str, row: &gtk::ListBoxRow) {
    assert!(row.grab_focus());
    settle();
    reveal_by_wheel(window, id, row);
    let menu = descendants(row.upcast_ref())
        .into_iter()
        .find_map(|widget| widget.downcast::<gtk::MenuButton>().ok())
        .unwrap();
    click(window, id, &menu);
    wait_for_step("track-actions-open", || {
        menu.popover().unwrap().is_visible()
    });
    let details = labelled_button(
        menu.popover().unwrap().upcast_ref(),
        "Открыть сведения о треке",
    );
    click(window, id, &details);
}

fn fixture_hits(page: u32) -> Vec<serde_json::Value> {
    let ids: &[u64] = if page == 0 {
        &[50, 42, 43, 44, 45, 46, 47, 48, 49, 51, 52, 53, 42, 54]
    } else {
        &[60]
    };
    ids.iter().enumerate().map(|(index,id)| json!({
        "id":if index%2==0 {json!(id)}else{json!(id.to_string())},
        "title":{"ignored":"synthetic-search-display"},"available":[false,null],
        "artists":[null,false,17,{"name":["odd","display"],"id":{"nested":"display"}}],
        "albums":false,"durationMs":{"not":"duration"},"explicit":[true,false],"coverUri":{"not":"image"}
    })).collect()
}

#[test]
#[ignore = "requires an isolated GTK/X11 display and xdotool; run explicitly under Xvfb"]
fn native_search_retry_normalized_results_and_density() {
    gtk::init().unwrap();
    adw::init().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let counts = Arc::new(Mutex::new(Counts::default()));
    let (release_reply, held_replies) = std::sync::mpsc::channel();
    let server = {
        let stop = stop.clone();
        let counts = counts.clone();
        thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let (mut stream, _) = match listener.accept() {
                    Ok(stream) => stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(_) => panic!("synthetic search fixture listener failed"),
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut byte = [0];
                while !bytes.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap() == 0 {
                        break;
                    }
                    bytes.push(byte[0]);
                    assert!(bytes.len() < 16 * 1024);
                }
                if !bytes.ends_with(b"\r\n\r\n") {
                    continue;
                }
                let request = String::from_utf8(bytes).unwrap();
                assert!(request.contains("authorization: OAuth synthetic-search-ux-token"));
                assert!(
                    !request
                        .to_ascii_lowercase()
                        .contains("x-yandex-music-client:")
                );
                assert!(!request.to_ascii_lowercase().contains("cookie:"));
                let length = request
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                assert!(length < 16 * 1024);
                let mut form = vec![0; length];
                stream.read_exact(&mut form).unwrap();
                let target = request
                    .lines()
                    .next()
                    .unwrap()
                    .split_whitespace()
                    .nth(1)
                    .unwrap();
                let url = reqwest::Url::parse(&format!("http://127.0.0.1{target}")).unwrap();
                let (status, body) = match url.path() {
                    "/account/status" => {
                        counts.lock().unwrap().accounts += 1;
                        (
                            200,
                            json!({"result":{"account":{"uid":1234,"displayName":"Synthetic search account"}}}),
                        )
                    }
                    "/search" => {
                        assert!(request.starts_with("GET /search?"));
                        let kind = url
                            .query_pairs()
                            .find(|(k, _)| k == "type")
                            .unwrap()
                            .1
                            .into_owned();
                        let page = url
                            .query_pairs()
                            .find(|(k, _)| k == "page")
                            .unwrap()
                            .1
                            .parse::<u32>()
                            .unwrap();
                        let query = url
                            .query_pairs()
                            .find(|(k, _)| k == "text")
                            .unwrap()
                            .1
                            .into_owned();
                        let hold_reply = query.starts_with("held-header-");
                        let sparse = query == "sparse-query";
                        let partial = query == "partial-query";
                        let first = {
                            let mut c = counts.lock().unwrap();
                            c.searches.push((kind.clone(), page));
                            c.queries.push(query);
                            c.searches.len() == 1
                        };
                        if hold_reply {
                            held_replies
                                .recv_timeout(Duration::from_secs(8))
                                .expect("native navigation releases the held search response");
                        }
                        let append_failure = kind == "track"
                            && page == 1
                            && counts
                                .lock()
                                .unwrap()
                                .searches
                                .iter()
                                .filter(|(kind, page)| kind == "track" && *page == 1)
                                .count()
                                == 1;
                        if first || append_failure {
                            (
                                503,
                                json!({"error":{"name":"synthetic-private-search-name","message":"synthetic-private-search-response"}}),
                            )
                        } else {
                            let track_section = json!({"page":page,"perPage":20,"total":if sparse{80}else{40},"results":if sparse && page<3{vec![json!({"id":54})]}else{fixture_hits(page)}});
                            let album_section = json!({"page":page,"perPage":20,"total":1,"results":[{"id":7,"title":"Synthetic search album","artists":[]}]});
                            let artist_section = json!({"page":page,"perPage":20,"total":1,"results":[{"id":11,"name":"Synthetic search artist"}]});
                            // No trackCount is deliberately different from an empty playlist.
                            let playlist_section = json!({"page":page,"perPage":20,"total":1,"results":[{"kind":3,"title":"Synthetic search playlist","owner":{"uid":1234}}]});
                            let result = match kind.as_str() {
                                "all" => {
                                    json!({"text":"Synthetic", "tracks":track_section,"albums":if partial{json!({"results":"synthetic-private-section"})}else{album_section},"artists":artist_section,"playlists":playlist_section})
                                }
                                "track" => json!({"text":"Synthetic","tracks":track_section}),
                                "album" => json!({"text":"Synthetic","albums":album_section}),
                                "artist" => json!({"text":"Synthetic","artists":artist_section}),
                                "playlist" => {
                                    json!({"text":"Synthetic","playlists":playlist_section})
                                }
                                _ => panic!("unexpected synthetic search category"),
                            };
                            (200, json!({"result":result}))
                        }
                    }
                    "/tracks" => {
                        assert!(request.starts_with("POST /tracks "));
                        let form = String::from_utf8(form).unwrap();
                        let encoded =
                            reqwest::Url::parse(&format!("http://127.0.0.1/?{form}")).unwrap();
                        let ids = encoded
                            .query_pairs()
                            .filter(|(k, _)| k == "track-ids")
                            .map(|(_, v)| v.into_owned())
                            .collect::<Vec<_>>();
                        assert!(!ids.is_empty() && ids.len() <= 50);
                        assert_eq!(
                            ids.iter().collect::<std::collections::BTreeSet<_>>().len(),
                            ids.len()
                        );
                        counts.lock().unwrap().batches.push(ids.clone());
                        let values = ids
                            .iter()
                            .rev()
                            .map(|id| {
                                if id == "54" {
                                    serde_json::Value::Null
                                } else {
                                    normalized_track(id)
                                }
                            })
                            .collect::<Vec<_>>();
                        (200, json!({"result":values}))
                    }
                    // An explicitly unavailable loopback offer proves activation
                    // and context only. It cannot fetch or claim real service audio.
                    path if path.starts_with("/tracks/") && path.ends_with("/download-info") => {
                        let id = path
                            .strip_prefix("/tracks/")
                            .unwrap()
                            .strip_suffix("/download-info")
                            .unwrap();
                        assert!(
                            [
                                "50", "42", "43", "44", "45", "46", "47", "48", "49", "51", "52",
                                "53", "60"
                            ]
                            .contains(&id)
                        );
                        *counts
                            .lock()
                            .unwrap()
                            .offers
                            .entry(id.to_owned())
                            .or_default() += 1;
                        (200, json!({"result":[]}))
                    }
                    "/users/1234/likes/tracks" | "/users/1234/dislikes/tracks" => (
                        200,
                        json!({"result":{"library":{"uid":1234,"revision":1,"tracks":[]}}}),
                    ),
                    "/users/1234/playlists/list" | "/users/1234/likes/playlists" => {
                        assert!(request.starts_with("GET "));
                        (200, json!({"result":[]}))
                    }
                    "/users/1234/playlists/3" => (
                        200,
                        json!({"result":{"kind":3,"trackCount":1,"tracks":[{"id":50,"track":normalized_track("50")}]}}),
                    ),
                    "/albums/7/with-tracks" => (
                        200,
                        json!({"result":{"id":7,"title":"Synthetic search album","artists":[],"volumes":[[normalized_track("50")]]}}),
                    ),
                    "/artists/11/tracks" => (
                        200,
                        json!({"result":{"tracks":[normalized_track("50")],"pager":{"page":0,"perPage":20,"total":1}}}),
                    ),
                    path if request.starts_with("GET ")
                        && super::tests::empty_secondary_catalog_response(path).is_some() =>
                    {
                        (
                            200,
                            super::tests::empty_secondary_catalog_response(path).unwrap(),
                        )
                    }
                    _ => panic!("unexpected synthetic search fixture route"),
                };
                let body = body.to_string();
                if let Err(error) = write!(
                    stream,
                    "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ) {
                    assert!(
                        matches!(
                            error.kind(),
                            std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                        ),
                        "unexpected synthetic fixture write failure"
                    );
                }
            }
        })
    };
    let service = MusicService::for_test(&format!("http://{address}/"));
    let token = AccessToken::for_test("synthetic-search-ux-token", Duration::from_secs(300));
    service.account(&token).unwrap();
    let app = adw::Application::builder()
        .application_id("io.github.tracerxbrhd.Karin.SearchUXFixture")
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
    let window = &ui.window;
    window.set_title(Some("Karin synthetic HTTP fixture"));
    window.set_default_size(900, 650);
    window.present();
    let pane = &ui.music;
    let this = &pane.controller;
    let origin = format!("http://{address}/");
    this.set_fixture_resolver(crate::stream::StreamResolver::for_test(
        &origin, &origin, &origin,
    ));
    {
        let mut model = this.model.borrow_mut();
        model.token = Some(token);
        model.account_valid = true;
    }
    this.render_controls();
    pump_until(|| this.widgets.nav_search.is_mapped());
    assert_eq!(
        this.widgets.stack.visible_child_name().as_deref(),
        Some("home")
    );
    let id = header::window_id();
    let id = id.as_str();
    input(&["windowfocus", "--sync", id]);
    header::open_by_mouse(window, id, this);
    assert!(counts.lock().unwrap().searches.is_empty());
    // Separate real key bursts are drained by GTK while the same debounce is
    // pending. No Enter/submit action is used for this first search.
    let mut typed = String::new();
    for fragment in ["synth", "etic-", "query"] {
        input(&["type", "--clearmodifiers", "--delay", "0", fragment]);
        let deadline = Instant::now() + Duration::from_millis(35);
        pump_until(|| Instant::now() >= deadline);
        typed.push_str(fragment);
        assert_eq!(
            this.widgets.search.text().as_str(),
            typed,
            "header keyboard input after resize"
        );
        assert!(counts.lock().unwrap().searches.is_empty());
    }
    wait_for_step("initial-search-error", || {
        counts.lock().unwrap().searches.len() == 1 && !this.model.borrow().busy
    });
    assert_eq!(counts.lock().unwrap().searches[0], ("all".into(), 0));
    assert_eq!(counts.lock().unwrap().queries, ["synthetic-query"]);
    let retry = named_button(
        this.widgets.search_feedback.upcast_ref(),
        "music-search-retry",
    );
    pump_until(|| retry.is_mapped());
    assert!(this.widgets.search_rows.first_child().is_none());
    assert!(!this.widgets.status_revealer.reveals_child());
    assert_eq!(
        descendants(this.widgets.search_feedback.upcast_ref())
            .into_iter()
            .filter(|w| w.widget_name() == "music-search-error")
            .count(),
        1
    );
    let details = descendants(this.widgets.search_feedback.upcast_ref())
        .into_iter()
        .find_map(|w| w.downcast::<gtk::Expander>().ok())
        .unwrap();
    assert!(!details.is_expanded());
    let diagnostics = details
        .next_sibling()
        .and_downcast::<gtk::Revealer>()
        .unwrap();
    assert!(!diagnostics.is_child_revealed());
    let plain = mapped_text(this.widgets.search_feedback.upcast_ref());
    assert!(plain.contains("Не удалось выполнить поиск"));
    assert!(
        !plain.contains("HTTP")
            && !plain.contains("track-wire")
            && !plain.contains("http-rejected")
    );
    for value in [
        "synthetic-private-search-name",
        "synthetic-private-search-response",
        "synthetic-search-ux-token",
    ] {
        assert!(!contains_text(window.upcast_ref(), value));
    }
    capture_native("search-error-retry-collapsed");
    click_expander_heading(window, id, &details);
    wait_for_step("expand-safe-diagnostics", || {
        details.is_expanded() && diagnostics.is_child_revealed()
    });
    assert!(contains_text(diagnostics.upcast_ref(), "HTTP: 503"));
    click_expander_heading(window, id, &details);
    wait_for_step("collapse-safe-diagnostics", || {
        !details.is_expanded() && !diagnostics.is_child_revealed()
    });
    assert!(details.grab_focus());
    input(&["key", "space"]);
    wait_for_step("keyboard-expand-safe-diagnostics", || {
        diagnostics.is_child_revealed()
    });
    input(&["key", "space"]);
    wait_for_step("keyboard-collapse-safe-diagnostics", || {
        !diagnostics.is_child_revealed()
    });
    click(window, id, &retry);
    wait_for_step("unified-normalized-search", || {
        counts.lock().unwrap().searches.len() == 2 && !this.model.borrow().busy
    });
    assert!(this.model.borrow().search_scope.is_none());
    for name in [
        "music-results-tracks",
        "music-results-albums",
        "music-results-artists",
        "music-results-playlists",
    ] {
        let group = section(this, name);
        assert!(group.is_visible());
    }
    assert_eq!(
        rows(&this.widgets.search_rows).len(),
        5,
        "unified track preview has a bounded useful section"
    );
    let playlist_group = section(this, "music-results-playlists");
    assert!(contains_text(
        playlist_group.upcast_ref(),
        "Synthetic search playlist"
    ));
    assert!(!contains_text(playlist_group.upcast_ref(), "0 треков"));
    {
        let c = counts.lock().unwrap();
        assert_eq!(c.accounts, 1);
        assert_eq!(c.batches.len(), 1);
        assert_eq!(
            c.batches[0].len(),
            13,
            "duplicate positions share one batch, missing54 remains omitted"
        );
    }
    capture_native("search-unified-sections");
    let group = section(this, "music-results-tracks");
    let show_all = named_button(group.upcast_ref(), "music-search-show-all");
    assert!(show_all.grab_focus());
    settle();
    click(window, id, &show_all);
    wait_for_step("track-section-show-all", || {
        counts.lock().unwrap().searches.len() == 3 && !this.model.borrow().busy
    });
    assert_eq!(this.model.borrow().search_scope, Some(SearchKind::Tracks));
    assert!(this.widgets.search_all.is_visible());
    let result_rows = rows(&this.widgets.search_rows);
    assert_eq!(result_rows.len(), 13);
    let expected = [50, 42, 43, 44, 45, 46, 47, 48, 49, 51, 52, 53, 42];
    for (row, track_id) in result_rows.iter().zip(expected) {
        assert!(contains_text(
            row.upcast_ref(),
            &format!("Normalized synthetic track {track_id}")
        ));
        assert!(!contains_text(row.upcast_ref(), "synthetic-search-display"));
        assert_eq!(row.is_activatable(), track_id != 47);
        assert!(
            descendants(row.upcast_ref())
                .iter()
                .all(|widget| widget.widget_name() != "music-track-play")
        );
    }
    assert!(result_rows[0].grab_focus());
    reveal_by_wheel(window, id, &result_rows[0]);
    let track_menu = descendants(result_rows[0].upcast_ref())
        .into_iter()
        .find_map(|widget| widget.downcast::<gtk::MenuButton>().ok())
        .unwrap();
    copy_from_menu(
        window,
        id,
        &track_menu,
        "https://music.yandex.ru/track/50",
        Some("copy-track-link-menu"),
    );
    assert!(
        this.track_feeds
            .borrow()
            .iter()
            .find(|feed| feed.rows == this.widgets.search_rows)
            .unwrap()
            .data
            .borrow()
            .incomplete
    );
    assert!(!this.widgets.search_next.is_visible());
    assert!(!this.widgets.search_previous.is_visible());
    this.widgets.search.grab_focus();
    settle();
    let footer = pane.player_bar.compute_bounds(window).unwrap();
    let viewport = {
        let mut parent = this.widgets.search_rows.parent();
        let mut viewport = None;
        while let Some(widget) = parent {
            if widget.is::<gtk::ScrolledWindow>() {
                viewport = widget.compute_bounds(window);
                break;
            }
            parent = widget.parent();
        }
        viewport.expect("search tracks are inside the ordinary scroll viewport")
    };
    assert!(!this.widgets.cache_notice.is_revealed());
    assert!(
        !this.widgets.cache_notice.is_visible(),
        "a hidden cache notice must not consume an extra GtkBox interval"
    );
    let visible = result_rows
        .iter()
        .filter(|row| {
            row.compute_bounds(window).is_some_and(|b| {
                b.y() >= viewport.y() - 1.0
                    && b.y() + b.height()
                        <= if this.widgets.player_revealer.reveals_child() {
                            footer.y().min(viewport.y() + viewport.height()) + 1.0
                        } else {
                            viewport.y() + viewport.height() + 1.0
                        }
            })
        })
        .count();
    assert!(
        visible >= 6,
        "900x650 should expose at least six complete track rows, got {visible}"
    );
    for row in result_rows.iter().take(visible) {
        assert!(
            (60..=72).contains(&row.height()),
            "song row height must preserve the approved compact music rhythm"
        );
        let target = row.compute_bounds(window).unwrap();
        assert!(
            target.width() >= 32.0 && target.height() >= 32.0,
            "The song row remains a native usable hit target"
        );
    }
    capture_native("search-normalized-dense-medium");
    // Actual downward wheel input requests one append. A failed page keeps
    // the same rows/context/cursor, and the native Retry appends without a
    // replacement ListBox or jumping the viewport back to its beginning.
    let feed = this
        .track_feeds
        .borrow()
        .iter()
        .find(|feed| feed.rows == this.widgets.search_rows)
        .unwrap()
        .clone();
    this.model
        .borrow_mut()
        .queue
        .replace_context(feed.data.borrow().context(0).unwrap());
    let live_before = this.model.borrow().queue.context().unwrap().clone();
    reveal_by_wheel(window, id, result_rows.last().unwrap());
    let scroll = this.content_scroll.borrow().upgrade().unwrap();
    let (x, y) = super::test_input::pointer(window, &scroll, super::test_input::Target::Center);
    input(&[
        "mousemove",
        "--window",
        id,
        &x.to_string(),
        &y.to_string(),
        "click",
        "5",
    ]);
    wait_for_step("continuous-append-inline-error", || {
        counts.lock().unwrap().searches.len() == 4 && !this.model.borrow().busy
    });
    assert_eq!(rows(&this.widgets.search_rows).len(), 13);
    assert!(feed.data.borrow().error.is_some());
    assert_eq!(this.model.borrow().queue.context(), Some(&live_before));
    let retry = named_button(
        this.widgets.search_feedback.upcast_ref(),
        "music-feed-retry",
    );
    reveal_by_wheel(window, id, &retry);
    let anchor = scroll.vadjustment().value();
    click(window, id, &retry);
    wait_for_step("continuous-append-retry", || {
        counts.lock().unwrap().searches.len() == 5 && !this.model.borrow().busy
    });
    assert_eq!(rows(&this.widgets.search_rows).len(), 14);
    assert_eq!(
        this.widgets.search_rows.row_at_index(0).as_ref(),
        Some(&result_rows[0])
    );
    assert!(
        (scroll.vadjustment().value() - anchor).abs() < 1.0,
        "append preserves scroll position"
    );
    assert_eq!(
        this.model.borrow().queue.context(),
        Some(&live_before),
        "loading visible rows never replaces the active queue"
    );
    assert!(!feed.data.borrow().has_more);
    assert!(!this.widgets.search_next.is_visible() && !this.widgets.search_previous.is_visible());
    assert!(
        !descendants(this.widgets.search_feedback.upcast_ref())
            .iter()
            .any(|widget| widget.widget_name() == "music-feed-continue")
    );
    capture_native("search-continuous-append-retry");
    // Mouse/Enter/Space are primary playback actions. In particular a duplicate
    // ID at occurrence12 must not silently select its first occurrence1.
    for (index, key) in [(0, None), (12, Some("Return")), (1, Some("space"))] {
        let track_id = expected[index].to_string();
        let before = *counts.lock().unwrap().offers.get(&track_id).unwrap_or(&0);
        let row = &result_rows[index];
        assert!(row.grab_focus());
        settle();
        reveal_by_wheel(window, id, row);
        if let Some(key) = key {
            input(&["key", "--clearmodifiers", key]);
        } else {
            click(window, id, row);
        }
        pump_until(|| {
            *counts.lock().unwrap().offers.get(&track_id).unwrap_or(&0) == before + 1
                && !this.music_requested()
        });
        let model = this.model.borrow();
        assert_eq!(model.queue.current_index(), Some(index));
        assert_eq!(model.queue.items().len(), 14);
        assert_eq!(model.queue.current().unwrap().id, track_id);
        assert_eq!(
            model.queue.context().unwrap().source_kind(),
            ContextKind::Search
        );
        assert!(model.queue.context().unwrap().is_partial());
        assert_eq!(
            this.widgets.current.text(),
            format!("Normalized synthetic track {track_id}")
        );
        drop(model);
        assert_eq!(
            this.widgets.stack.visible_child_name().as_deref(),
            Some("search")
        );
        this.stop_music();
    }
    assert!(
        this.info_is_open(),
        "the ordinary pinned medium pane remains open while catalog actions stay usable"
    );
    assert_eq!(
        counts.lock().unwrap().batches.len(),
        3,
        "row playback does not do per-row metadata lookup"
    );
    open_details(window, id, &result_rows[0]);
    pump_until(|| {
        this.widgets.stack.visible_child_name().as_deref() == Some("search")
            && this.panel_mode.get() == workspace::PanelMode::TrackInfo
            && this
                .track_pane
                .selected()
                .is_some_and(|track| track.id == "50")
            && !this.model.borrow().busy
    });
    assert!(contains_text(
        this.track_pane.widget.upcast_ref(),
        "Normalized synthetic track 50"
    ));
    assert!(this.track_pane.play.is_sensitive());
    assert_eq!(
        counts.lock().unwrap().batches.len(),
        3,
        "opening normalized metadata uses the common Info pane without another batch"
    );
    capture_native("search-normalized-track-detail");
    click(window, id, &this.track_pane.close);
    pump_until(|| this.panel_mode.get() == workspace::PanelMode::Closed);
    for (width, height, name) in [(420, 720, "compact"), (1440, 900, "wide")] {
        window.set_default_size(width, height);
        pump_until(|| {
            window
                .surface()
                .is_some_and(|s| s.width() == width && s.height() == height)
        });
        this.widgets.search.grab_focus();
        settle();
        capture_native(&format!("search-normalized-{name}"));
    }
    window.set_default_size(900, 650);
    pump_until(|| {
        window
            .surface()
            .is_some_and(|s| s.width() == 900 && s.height() == 650)
    });
    assert!(this.widgets.search_all.grab_focus());
    settle();
    click(window, id, &this.widgets.search_all);
    pump_until(|| counts.lock().unwrap().searches.len() == 6 && !this.model.borrow().busy);
    assert!(this.model.borrow().search_scope.is_none());
    assert_eq!(
        counts.lock().unwrap().batches.len(),
        4,
        "returning to unified search adds one batch, without the removed track-page lookup"
    );
    for (name, kind, public_link) in [
        (
            "music-results-albums",
            ContextKind::Album,
            Some("https://music.yandex.ru/album/7"),
        ),
        (
            "music-results-artists",
            ContextKind::Artist,
            Some("https://music.yandex.ru/artist/11"),
        ),
        ("music-results-playlists", ContextKind::Playlist, None),
    ] {
        let group = section(this, name);
        let tile_name = match kind {
            ContextKind::Album => "music-search-album-tile",
            ContextKind::Artist => "music-search-artist-tile",
            ContextKind::Playlist => "music-search-playlist-tile",
            _ => unreachable!("only collection result sections are exercised here"),
        };
        let tile = named_button(group.upcast_ref(), tile_name);
        assert!(tile.grab_focus());
        settle();
        if let Some(link) = public_link {
            let menu = descendants(&tile.parent().unwrap())
                .into_iter()
                .find(|widget| widget.widget_name() == "music-entity-menu")
                .and_then(|widget| widget.downcast::<gtk::MenuButton>().ok())
                .unwrap();
            copy_from_menu(
                window,
                id,
                &menu,
                link,
                (kind == ContextKind::Album).then_some("copy-album-link-menu"),
            );
            assert!(tile.grab_focus());
            settle();
        }
        eprintln!(
            "Karin synthetic section: phase={name} bounds={:?} focused={} focusable={}",
            tile.compute_bounds(window),
            tile.has_focus(),
            tile.is_focusable(),
        );
        click(window, id, &tile);
        pump_until(|| {
            this.widgets.stack.visible_child_name().as_deref() == Some("detail")
                && !this.model.borrow().busy
        });
        let track_rows = descendants(this.widgets.detail.upcast_ref())
            .into_iter()
            .find_map(|w| w.downcast::<gtk::ListBox>().ok())
            .unwrap();
        let selected = track_rows.row_at_index(0).unwrap();
        assert!(selected.grab_focus());
        settle();
        let before = *counts.lock().unwrap().offers.get("50").unwrap_or(&0);
        click(window, id, &selected);
        pump_until(|| {
            *counts.lock().unwrap().offers.get("50").unwrap_or(&0) == before + 1
                && !this.music_requested()
        });
        {
            let m = this.model.borrow();
            assert_eq!(m.queue.context().unwrap().source_kind(), kind);
            assert!(
                m.queue
                    .context()
                    .unwrap()
                    .source_id()
                    .unwrap()
                    .starts_with("continuous:")
            );
            assert_eq!(m.queue.current().unwrap().id, "50");
            assert_eq!(m.queue.items().len(), 1);
        }
        this.stop_music();
        input(&["key", "--clearmodifiers", "alt+Left"]);
        pump_until(|| this.widgets.stack.visible_child_name().as_deref() == Some("search"));
    }
    // A section contract failure keeps successful sibling sections. Its actual
    // Retry opens only that category and must not refetch the track batch.
    click(window, id, &this.widgets.search);
    input(&["key", "--clearmodifiers", "ctrl+a"]);
    input(&["type", "--clearmodifiers", "partial-query"]);
    input(&["key", "--clearmodifiers", "Return"]);
    wait_for_step("partial-unified-search", || {
        counts.lock().unwrap().searches.len() == 7 && !this.model.borrow().busy
    });
    assert!(this.model.borrow().search_scope.is_none());
    assert_eq!(rows(&this.widgets.search_rows).len(), 5);
    assert!(!this.widgets.search_feedback.is_visible());
    for name in [
        "music-results-tracks",
        "music-results-artists",
        "music-results-playlists",
    ] {
        assert!(section(this, name).is_visible());
    }
    let failed = section(this, "music-results-albums");
    assert!(contains_text(
        failed.upcast_ref(),
        "Не удалось загрузить этот раздел"
    ));
    assert!(!contains_text(failed.upcast_ref(), "HTTP"));
    assert!(!contains_text(
        window.upcast_ref(),
        "synthetic-private-section"
    ));
    let retry = labelled_button(failed.upcast_ref(), "Повторить");
    assert!(retry.grab_focus());
    settle();
    capture_native("search-partial-section-retry");
    let batches = counts.lock().unwrap().batches.len();
    click(window, id, &retry);
    wait_for_step("partial-album-retry", || {
        counts.lock().unwrap().searches.len() == 8 && !this.model.borrow().busy
    });
    assert_eq!(this.model.borrow().search_scope, Some(SearchKind::Albums));
    assert!(contains_text(
        this.widgets.search_rows.upcast_ref(),
        "Synthetic search album"
    ));
    assert_eq!(counts.lock().unwrap().batches.len(), batches);
    assert_eq!(
        counts.lock().unwrap().searches.last().unwrap(),
        &("album".into(), 0)
    );
    // The compact collection card remains a real keyboard target after a
    // section-specific Retry; the inert wrapping row must never consume Play.
    let album = named_button(
        this.widgets.search_rows.upcast_ref(),
        "music-search-album-tile",
    );
    assert!(album.grab_focus());
    settle();
    input(&["key", "--clearmodifiers", "space"]);
    wait_for_step("retried-album-keyboard-open", || {
        this.widgets.stack.visible_child_name().as_deref() == Some("detail")
            && !this.model.borrow().busy
    });
    assert!(contains_text(
        this.widgets.detail.upcast_ref(),
        "Synthetic search album"
    ));
    assert_eq!(this.model.borrow().detail_origin, "search");
    let before_back = counts.lock().unwrap().searches.len();
    // Alt+Left is exercised after each earlier detail route. Here use the
    // visible native Back action after a keyboard-opened refreshed tile: its
    // old focus owner was removed while replacing loading/detail content.
    // This also proves the pinned pane does not cover collection navigation.
    let back = named_button(this.widgets.detail.upcast_ref(), "music-detail-back");
    click(window, id, &back);
    wait_for_step("retried-album-native-back", || {
        this.widgets.stack.visible_child_name().as_deref() == Some("search")
    });
    assert_eq!(this.model.borrow().search_scope, Some(SearchKind::Albums));
    assert_eq!(counts.lock().unwrap().searches.len(), before_back);
    // Raw hits with missing canonical track54 normalize to empty pages while
    // keeping a valid provider continuation. They must neither dead-end nor
    // drain the remote collection. Three bounded viewport-fill reads stop;
    // the next page requires an actual user wheel gesture, not a More button.
    let before_sparse = counts.lock().unwrap().searches.len();
    click(window, id, &this.widgets.search);
    input(&["key", "--clearmodifiers", "ctrl+a"]);
    input(&["type", "--clearmodifiers", "sparse-query"]);
    input(&["key", "--clearmodifiers", "Return"]);
    wait_for_step("sparse-unified-empty-section", || {
        counts.lock().unwrap().searches.len() == before_sparse + 1 && !this.model.borrow().busy
    });
    let sparse_group = section(this, "music-results-tracks");
    let show_all = named_button(sparse_group.upcast_ref(), "music-search-show-all");
    click(window, id, &show_all);
    wait_for_step("sparse-bounded-prefill", || {
        this.track_feeds
            .borrow()
            .iter()
            .find(|feed| feed.rows == this.widgets.search_rows)
            .is_some_and(|feed| feed.data.borrow().next_page == 3)
            && !this.model.borrow().busy
    });
    settle();
    let sparse_feed = this
        .track_feeds
        .borrow()
        .iter()
        .find(|feed| feed.rows == this.widgets.search_rows)
        .unwrap()
        .clone();
    assert!(sparse_feed.data.borrow().items.is_empty());
    assert!(sparse_feed.data.borrow().has_more);
    assert_eq!(counts.lock().unwrap().searches.len(), before_sparse + 4);
    let no_drain = Instant::now() + Duration::from_millis(350);
    pump_until(|| Instant::now() >= no_drain);
    assert_eq!(
        counts.lock().unwrap().searches.len(),
        before_sparse + 4,
        "an empty collection cannot spin through every provider page"
    );
    assert!(
        !descendants(this.widgets.search_feedback.upcast_ref())
            .iter()
            .any(|widget| widget.is::<gtk::Button>()),
        "no manual track pagination or fake end action"
    );
    let scroll = this.content_scroll.borrow().upgrade().unwrap();
    assert!(scroll.vadjustment().upper() <= scroll.vadjustment().page_size() + 1.0);
    let (x, y) = super::test_input::pointer(window, &scroll, super::test_input::Target::Center);
    input(&[
        "mousemove",
        "--window",
        id,
        &x.to_string(),
        &y.to_string(),
        "click",
        "5",
    ]);
    wait_for_step("sparse-wheel-continuation", || {
        sparse_feed.data.borrow().next_page == 4 && !this.model.borrow().busy
    });
    assert_eq!(rows(&this.widgets.search_rows).len(), 1);
    assert_eq!(sparse_feed.data.borrow().items[0].id, "60");
    assert!(!sparse_feed.data.borrow().has_more);
    assert_eq!(counts.lock().unwrap().searches.len(), before_sparse + 5);
    capture_native("search-continuous-sparse-wheel");
    let before_clear = counts.lock().unwrap().searches.len();
    let playing_context = this.model.borrow().queue.context().cloned();
    header::click_clear(window, id, &this.widgets.search);
    pump_until(|| {
        this.widgets.search.text().is_empty()
            && this.widgets.stack.visible_child_name().as_deref() == Some("home")
            && this.widgets.search.is_mapped()
    });
    assert!(!this.widgets.search_next.is_visible());
    assert!(!this.widgets.search_previous.is_visible());
    assert!(!this.widgets.search_feedback.is_visible());
    let clear_deadline = Instant::now() + Duration::from_millis(400);
    pump_until(|| Instant::now() >= clear_deadline);
    assert_eq!(counts.lock().unwrap().searches.len(), before_clear);
    assert_eq!(
        this.model.borrow().queue.context(),
        playing_context.as_ref()
    );

    assert!(this.widgets.search.grab_focus());
    input(&["type", "--clearmodifiers", "--delay", "0", "return-query"]);
    pump_until(|| this.widgets.search.text() == "return-query");
    ui.show_page("diagnostics");
    assert_eq!(
        this.widgets.stack.visible_child_name().as_deref(),
        Some("home"),
        "an unsubmitted query keeps its underlying page"
    );
    let hidden_deadline = Instant::now() + Duration::from_millis(400);
    pump_until(|| Instant::now() >= hidden_deadline);
    assert_eq!(counts.lock().unwrap().searches.len(), before_clear);
    ui.show_page("music-search");
    wait_for_step("debounce-resumes-on-return", || {
        counts.lock().unwrap().searches.len() == before_clear + 1 && !this.model.borrow().busy
    });
    assert_eq!(
        counts.lock().unwrap().queries.last().map(String::as_str),
        Some("return-query")
    );
    input(&["key", "--clearmodifiers", "Escape"]);
    wait_for_step("escape-restores-home", || {
        this.widgets.stack.visible_child_name().as_deref() == Some("home")
            && !this.widgets.search.is_mapped()
    });
    assert_eq!(
        this.model.borrow().queue.context(),
        playing_context.as_ref()
    );

    // Start again on an actual loaded detail. Clearing / closing the overlay
    // should bring back that very album, including its Back action.
    this.open_album("7".into());
    pump_until(|| {
        !this.model.borrow().busy
            && this.widgets.stack.visible_child_name().as_deref() == Some("detail")
    });
    input(&["key", "--clearmodifiers", "ctrl+f"]);
    pump_until(|| header::entry_focused(window, this));
    assert_eq!(
        this.widgets.stack.visible_child_name().as_deref(),
        Some("detail")
    );
    input(&["type", "--clearmodifiers", "--delay", "0", "album-origin"]);
    input(&["key", "--clearmodifiers", "Return"]);
    wait_for_step("search-from-album", || {
        this.widgets.stack.visible_child_name().as_deref() == Some("search")
            && !this.model.borrow().busy
    });
    let group = section(this, "music-results-artists");
    let artist = named_button(group.upcast_ref(), "music-search-artist-tile");
    click(window, id, &artist);
    pump_until(|| {
        this.widgets.stack.visible_child_name().as_deref() == Some("detail")
            && !this.model.borrow().busy
    });
    input(&["key", "--clearmodifiers", "alt+Left"]);
    pump_until(|| this.widgets.stack.visible_child_name().as_deref() == Some("search"));
    assert_eq!(this.widgets.search.text(), "album-origin");
    click(window, id, &this.widgets.search);
    input(&["key", "--clearmodifiers", "ctrl+a", "BackSpace"]);
    pump_until(|| {
        this.widgets.stack.visible_child_name().as_deref() == Some("detail")
            && !this.model.borrow().busy
            && contains_text(this.widgets.detail.upcast_ref(), "Synthetic search album")
    });
    let back = named_button(this.widgets.detail.upcast_ref(), "music-detail-back");
    assert!(header::entry_focused(window, this));
    assert!(contains_text(
        this.widgets.detail.upcast_ref(),
        "Synthetic search album"
    ));
    let before_escape = counts.lock().unwrap().searches.len();
    input(&[
        "type",
        "--clearmodifiers",
        "--delay",
        "0",
        "never-submitted",
    ]);
    input(&["key", "--clearmodifiers", "Escape"]);
    pump_until(|| !this.widgets.search.is_mapped() && this.widgets.nav_search.has_focus());
    let retired = Instant::now() + Duration::from_millis(400);
    pump_until(|| Instant::now() >= retired);
    assert_eq!(counts.lock().unwrap().searches.len(), before_escape);
    assert!(back.is_mapped());

    // The service has accepted the GET. Leave before it can return IDs:
    // a late response must neither fetch canonical tracks nor reopen results.
    for (query, destination) in [
        ("held-header-close", "detail"),
        ("held-header-outside", "detail"),
        ("held-header-tab", "library"),
    ] {
        input(&["key", "--clearmodifiers", "ctrl+f"]);
        pump_until(|| header::entry_focused(window, this));
        let batches = counts.lock().unwrap().batches.len();
        input(&["type", "--clearmodifiers", "--delay", "0", query]);
        input(&["key", "--clearmodifiers", "Return"]);
        pump_until(|| {
            counts
                .lock()
                .unwrap()
                .queries
                .last()
                .is_some_and(|sent| sent == query)
        });
        assert_eq!(
            this.widgets.stack.visible_child_name().as_deref(),
            Some("search")
        );
        if destination == "library" {
            // The keyboard route operates while the primary tabs are replaced.
            input(&["key", "--clearmodifiers", "ctrl+l"]);
        } else if query == "held-header-outside" {
            header::click_blank_content(window, id, this);
        } else {
            click(window, id, &this.widgets.nav_search);
        }
        pump_until(|| this.widgets.stack.visible_child_name().as_deref() == Some(destination));
        release_reply.send(()).unwrap();
        // A following query through the same serialized search lane is a
        // completion barrier for the retired GET and its cancellation checks.
        input(&["key", "--clearmodifiers", "ctrl+f"]);
        pump_until(|| header::entry_focused(window, this));
        assert!(this.widgets.search.text().is_empty());
        input(&["type", "--clearmodifiers", "--delay", "0", "new-after-held"]);
        input(&["key", "--clearmodifiers", "Return"]);
        pump_until(|| counts.lock().unwrap().batches.len() > batches && !this.model.borrow().busy);
        assert_eq!(counts.lock().unwrap().batches.len(), batches + 1);
        assert_eq!(this.widgets.search.text(), "new-after-held");
        if destination == "library" {
            // The historical Back destination of the result detail is Search
            // when the user next opens a collection from Library.
            let artists = section(this, "music-results-artists");
            let tile = named_button(artists.upcast_ref(), "music-search-artist-tile");
            click(window, id, &tile);
            pump_until(|| {
                this.widgets.stack.visible_child_name().as_deref() == Some("detail")
                    && !this.model.borrow().busy
            });
            // Expose the navigation, then send a physical click to its tab.
            click(window, id, &this.widgets.nav_search);
            pump_until(|| !this.widgets.search.is_mapped());
            click(window, id, &this.widgets.nav_liked);
            pump_until(|| this.widgets.stack.visible_child_name().as_deref() == Some("collection"));
            click(window, id, &this.collection_overview.open_liked);
            pump_until(|| {
                this.widgets.stack.visible_child_name().as_deref() == Some("library")
                    && !this.widgets.search.is_mapped()
                    && !this.model.borrow().busy
            });
            assert_eq!(this.model.borrow().detail_origin, "search");
            input(&["key", "--clearmodifiers", "ctrl+f"]);
            pump_until(|| header::entry_focused(window, this));
            let sent = counts.lock().unwrap().searches.len();
            input(&[
                "type",
                "--clearmodifiers",
                "--delay",
                "0",
                "pending-in-library",
            ]);
            pump_until(|| this.widgets.search.text() == "pending-in-library");
            this.open_album("7".into());
            pump_until(|| {
                this.widgets.stack.visible_child_name().as_deref() == Some("detail")
                    && !this.widgets.search.is_mapped()
                    && !this.model.borrow().busy
            });
            let retired = Instant::now() + Duration::from_millis(400);
            pump_until(|| Instant::now() >= retired);
            assert_eq!(counts.lock().unwrap().searches.len(), sent);
            assert_eq!(this.model.borrow().detail_origin, "library");
            assert!(contains_text(
                this.widgets.detail.upcast_ref(),
                "Synthetic search album"
            ));
            assert_eq!(
                this.model.borrow().queue.context(),
                playing_context.as_ref()
            );
            break;
        }
        input(&["key", "--clearmodifiers", "Escape"]);
        pump_until(|| {
            !this.widgets.search.is_mapped()
                && this.widgets.stack.visible_child_name().as_deref() == Some(destination)
        });
        assert_eq!(
            this.model.borrow().queue.context(),
            playing_context.as_ref()
        );
    }
    // The account menu and its confirmation remain usable while a real search
    // request is held on the service worker. Logout retires both UI and request.
    input(&["key", "--clearmodifiers", "ctrl+f"]);
    pump_until(|| header::entry_focused(window, this));
    input(&[
        "type",
        "--clearmodifiers",
        "--delay",
        "0",
        "held-header-logout",
    ]);
    input(&["key", "--clearmodifiers", "Return"]);
    pump_until(|| {
        counts
            .lock()
            .unwrap()
            .queries
            .last()
            .is_some_and(|q| q == "held-header-logout")
    });
    let batches = counts.lock().unwrap().batches.len();
    let running = Arc::downgrade(&this.search_cancellation().unwrap());
    click(window, id, &this.widgets.account_menu);
    pump_until(|| this.widgets.logout.is_mapped());
    assert!(this.widgets.search_header.is_open());
    click(window, id, &this.widgets.logout);
    pump_until(|| window.visible_dialog().is_some());
    let confirm = labelled_button(
        window.visible_dialog().unwrap().upcast_ref(),
        "Выйти из аккаунта",
    );
    click(window, id, &confirm);
    pump_until(|| !this.model.borrow().account_valid && !this.widgets.search.is_mapped());
    release_reply.send(()).unwrap();
    pump_until(|| running.upgrade().is_none());
    settle();
    assert_eq!(counts.lock().unwrap().batches.len(), batches);
    assert!(this.widgets.search.text().is_empty());
    assert!(!this.widgets.search_header.is_open());
    assert!(this.widgets.stack.visible_child_name().as_deref() != Some("search"));
    pane.close();
    window.close();
    stop.store(true, Ordering::Release);
    server.join().unwrap();
}

#[test]
#[ignore = "requires an isolated GTK/X11 display and xdotool; run explicitly under Xvfb"]
fn native_application_exits_with_catalog_reply_held() {
    gtk::init().unwrap();
    adw::init().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}/", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let started = Arc::new(AtomicBool::new(false));
    let stopping = Arc::new(AtomicBool::new(false));
    let (release, held) = std::sync::mpsc::channel();
    let server = {
        let started = Arc::clone(&started);
        let stopping = Arc::clone(&stopping);
        thread::spawn(move || {
            let mut replies = 0;
            let mut normalizations = 0;
            while !stopping.load(Ordering::Acquire) {
                let (mut stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(error) => panic!("catalog fixture accept failed: {error}"),
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut headers = Vec::new();
                for byte in std::io::BufReader::new(&mut stream).bytes() {
                    headers.push(byte.unwrap());
                    assert!(headers.len() < 16 * 1024);
                    if headers.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                if headers.is_empty() {
                    continue;
                }
                let request = String::from_utf8(headers).unwrap();
                assert!(request.contains("authorization: OAuth synthetic-catalog-close-token"));
                let target = request.split_whitespace().nth(1).unwrap();
                let path = target.split('?').next().unwrap();
                let body = match path {
                    "/account/status" => json!({"result":{"account":{"uid":1234}}}),
                    "/search" => {
                        assert!(target.contains("catalog-close"));
                        started.store(true, Ordering::Release);
                        held.recv_timeout(Duration::from_secs(10)).unwrap();
                        replies += 1;
                        json!({"result":{"tracks":{"page":0,"perPage":20,"total":1,
                            "results":[{"id":42,"title":"Late synthetic catalog result"}]}}})
                    }
                    "/tracks" => {
                        normalizations += 1;
                        json!({"result":[normalized_track("42")]})
                    }
                    other => super::tests::empty_secondary_catalog_response(other)
                        .unwrap_or_else(|| panic!("unexpected route: {other}")),
                }
                .to_string();
                // The application is allowed to cancel the connection; the
                // server must still attempt the response after application exit.
                if let Err(error) = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ) {
                    assert!(matches!(
                        error.kind(),
                        std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                    ));
                }
            }
            (replies, normalizations)
        })
    };
    let service = MusicService::for_test(&origin);
    let token = AccessToken::for_test("synthetic-catalog-close-token", Duration::from_secs(120));
    service.account(&token).unwrap();
    let app = adw::Application::builder()
        .application_id("io.github.tracerxbrhd.Karin.CatalogCloseFixture")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(|_| {});
    app.register(gio::Cancellable::NONE).unwrap();
    app.set_accels_for_action("win.quit", &["<Primary>q"]);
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
    let window = &ui.window;
    let this = &ui.music.controller;
    {
        let mut model = this.model.borrow_mut();
        model.token = Some(token);
        model.account_valid = true;
    }
    this.render_controls();
    window.set_title(Some("Karin synthetic HTTP fixture"));
    window.present();
    pump_until(|| this.widgets.nav_search.is_mapped());
    let id = header::window_id();
    input(&["windowfocus", "--sync", &id]);
    input(&["key", "--clearmodifiers", "ctrl+f"]);
    pump_until(|| header::entry_focused(window, this));
    input(&["type", "--clearmodifiers", "--delay", "0", "catalog-close"]);
    input(&["key", "--clearmodifiers", "Return"]);
    pump_until(|| started.load(Ordering::Acquire));
    let running = Arc::downgrade(&this.search_cancellation().unwrap());
    let controller = Rc::downgrade(this);
    let search = this.widgets.search.downgrade();
    let deadline_reached = Rc::new(Cell::new(false));
    let deadline = glib::timeout_add_local_once(Duration::from_secs(5), {
        let deadline_reached = deadline_reached.clone();
        let app = app.clone();
        move || {
            deadline_reached.set(true);
            app.quit();
        }
    });
    glib::idle_add_local_once(|| input(&["key", "--clearmodifiers", "ctrl+q"]));
    assert_eq!(
        app.run_with_args(&["karin-catalog-close"]),
        glib::ExitCode::SUCCESS
    );
    assert!(
        !deadline_reached.get(),
        "Quit waited for the held catalog response"
    );
    deadline.remove();
    assert!(app.windows().is_empty());
    assert!(this.model.borrow().closed);
    drop(ui);
    release.send(()).unwrap();
    pump_until(|| {
        running.upgrade().is_none() && controller.upgrade().is_none() && search.upgrade().is_none()
    });
    stopping.store(true, Ordering::Release);
    assert_eq!(server.join().unwrap(), (1, 0));
}
