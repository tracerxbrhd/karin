// SPDX-License-Identifier: GPL-3.0-or-later
//! Native component/input checks, with synthetic metadata and no service audio.

use super::super::{
    test_input,
    tests::{capture_native, pump_until},
};
use super::*;
use gtk::gio;
use std::{
    process::Command,
    time::{Duration, Instant},
};

fn track(id: &str, title: &str) -> Track {
    Track {
        id: id.into(),
        title: title.into(),
        artists: vec!["Synthetic artist".into()],
        artist_links: vec![Artist {
            id: "11".into(),
            name: "Synthetic artist".into(),
            cover: None,
        }],
        album_id: Some("7".into()),
        album_title: Some("Synthetic album".into()),
        duration_ms: Some(123_000),
        cover: None,
        explicit: false,
        available: true,
    }
}

fn input(args: &[&str]) {
    assert!(
        Command::new("timeout")
            .args(["5", "xdotool"])
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

fn settle() {
    let deadline = Instant::now() + Duration::from_millis(120);
    pump_until(|| Instant::now() >= deadline);
}

fn resize(window: &adw::ApplicationWindow, pane: &TrackPane, width: i32, height: i32) {
    let (minimum, natural, _, _) = pane.widget.measure(gtk::Orientation::Horizontal, -1);
    assert!(
        minimum <= width,
        "pane minimum={minimum} natural={natural} exceeds requested width={width}"
    );
    window.set_default_size(width, height);
    let previous = Cell::new(None);
    pump_until(|| {
        let current = (window.width(), window.height(), pane.widget.width());
        if previous.replace(Some(current)) != Some(current) {
            eprintln!(
                "Synthetic track pane resize: requested={width}x{height} window={}x{} pane={} minimum={minimum} natural={natural}",
                current.0, current.1, current.2,
            );
        }
        // Wait for the actual GTK allocation; a fixed delay can inspect the
        // preceding frame. Native CSD shadows account for a small size delta.
        (current.0 - width).abs() <= 24 && (current.1 - height).abs() <= 24
    });
    pane.set_available_size(pane.widget.width(), pane.widget.height());
    settle();
}

fn click(window: &adw::ApplicationWindow, id: &str, widget: &impl IsA<gtk::Widget>) {
    let (x, y) = test_input::pointer(window, widget, test_input::Target::Center);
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

fn menu_action(pane: &TrackPane, name: &str) -> gtk::Widget {
    let popover = pane.menu.popover().unwrap();
    pump_until(|| {
        test_input::menu_action_widget(&popover, name)
            .is_some_and(|item| item.is_mapped() && item.width() > 0)
    });
    test_input::menu_action_widget(&popover, name).unwrap()
}

fn focus_menu_action(window: &adw::ApplicationWindow, pane: &TrackPane, name: &str) {
    let item = menu_action(pane, name);
    // Mapping alone precedes the popover's native initial-focus/pointer
    // processing. Observe its real frames before selecting the keyboard
    // destination, particularly after a preceding mouse menu action.
    test_input::wait_for_layout(window, &item);
    assert!(item.grab_focus());
    pump_until(|| item.has_focus());
}

fn click_menu_action(window: &adw::ApplicationWindow, id: &str, pane: &TrackPane, name: &str) {
    click(window, id, &pane.menu);
    let item = menu_action(pane, name);
    click(window, id, &item);
}

fn assert_centered_heading(pane: &TrackPane) {
    let bounds = pane.heading.compute_bounds(&pane.widget).unwrap();
    let (offset, _) = pane.heading.layout_offsets();
    let layout = pane.heading.layout();
    assert_eq!(layout.line_count(), 1, "the pane heading stays on one line");
    let (_, text) = layout.pixel_extents();
    let visual_center = bounds.x() + (offset + text.x()) as f32 + text.width() as f32 / 2.0;
    assert!(
        (visual_center - pane.widget.width() as f32 / 2.0).abs() <= 1.0,
        "the heading's text must be centered on the pane: center={visual_center} pane={}",
        pane.widget.width()
    );
}

fn assert_centered_music_cluster(pane: &TrackPane) {
    let cover = pane.cover.compute_bounds(&pane.widget).unwrap();
    let expected = cover.x() + cover.width() / 2.0;
    for widget in [
        pane.title.clone().upcast::<gtk::Widget>(),
        pane.play.parent().unwrap(),
        pane.album.clone().upcast(),
        pane.credits.clone().upcast(),
    ] {
        let bounds = widget.compute_bounds(&pane.widget).unwrap();
        assert!(
            (bounds.x() + bounds.width() / 2.0 - expected).abs() <= 1.0,
            "artwork, metadata and actions must share the music-cluster axis: widget={} cover={cover:?} bounds={bounds:?}",
            widget.widget_name()
        );
        assert!(
            bounds.x() >= 0.0 && bounds.x() + bounds.width() <= pane.widget.width() as f32,
            "the music cluster stays inside the allocated pane: {bounds:?}"
        );
    }
}

fn assert_track_replacement(window: &adw::ApplicationWindow, pane: &TrackPane) {
    let settings = pane.widget.settings();
    let animations = settings.is_gtk_enable_animations();
    settings.set_gtk_enable_animations(true);
    let high_contrast = adw::StyleManager::default().is_high_contrast();
    let (loader, cover) = crate::artwork::cached_cover_fixture();

    let first = track("42", "Leaving track");
    pane.set_track(Some(&first), None);
    pane.set_playback("", true, true);
    test_input::wait_for_layout(window, &pane.play);
    let previous = pane.transition.previous();
    let mut second = track("43", "Incoming track");
    second.cover = Some(cover);
    pane.set_track(Some(&second), Some(&loader));
    pane.set_playback("", true, true);
    assert_eq!(pane.selected().as_ref(), Some(&second));
    assert_eq!(pane.title.text(), "Incoming track");
    assert_eq!(previous.is_visible(), !high_contrast);
    assert_eq!(pane.play.is_sensitive(), high_contrast);
    assert!(!previous.can_target() && !previous.is_focusable());
    if let Some(texture) = previous.paintable().and_downcast::<gtk::gdk::Texture>() {
        assert!(texture.width() <= 560 && texture.height() <= 900);
        let stride = texture.width() as usize * 4;
        let mut pixels = vec![0; stride * texture.height() as usize];
        texture.download(&mut pixels, stride);
        assert!(pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0));
        if let Some(directory) = std::env::var_os("KARIN_TEST_CAPTURE_DIR") {
            texture
                .save_to_png(std::path::PathBuf::from(directory).join("track-pane-departing.png"))
                .unwrap();
        }
    } else {
        assert!(high_contrast, "the departing viewport is captured once");
    }
    pane.focus_menu();
    pump_until(|| {
        !previous.is_visible()
            && pane.play.is_sensitive()
            && gtk::prelude::GtkWindowExt::focus(window).is_some_and(|focus| {
                focus == *pane.menu.upcast_ref::<gtk::Widget>() || focus.is_ancestor(&pane.menu)
            })
    });
    assert!(previous.paintable().is_none());
    assert_eq!(pane.scroll.opacity(), 1.0);

    settings.set_gtk_enable_animations(false);
    pane.set_track(Some(&first), Some(&loader));
    pane.set_playback("", true, true);
    assert_eq!(pane.scroll.opacity(), 1.0);
    assert!(pane.play.is_sensitive() && previous.paintable().is_none());

    settings.set_gtk_enable_animations(true);
    test_input::wait_for_layout(window, &pane.play);
    if !high_contrast {
        let late = pane.transition.begin(true).expect("mapped old details");
        assert!(previous.is_visible() && !pane.play.is_sensitive());
        // A cover that cannot start or finish cannot keep the pane locked.
        pump_until(|| !previous.is_visible() && pane.play.is_sensitive());
        late();
        assert!(previous.paintable().is_none());
    }
    pane.set_track(Some(&second), Some(&loader));
    // Closing or clearing the pane retires the captured pixels immediately,
    // even while its replaced thumbnail has a completion queued.
    pane.set_track(None, None);
    assert!(previous.paintable().is_none() && !previous.is_visible());
    assert!(!pane.content.is_visible() && pane.empty.is_visible());
    settings.set_gtk_enable_animations(animations);
}

#[test]
#[ignore = "requires isolated Xvfb, xdotool and GTK; synthetic metadata only"]
fn native_workspace_track_pane_actions_state_and_cleanup() {
    gtk::init().unwrap();
    adw::init().unwrap();
    crate::ui::style::install();
    let app = adw::Application::builder()
        .application_id("io.github.tracerxbrhd.Karin.TrackPaneFixture")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>).unwrap();
    let events = Rc::new(RefCell::new(Vec::<&'static str>::new()));
    let reenter = Rc::new(Cell::new(false));
    let weak = Rc::new(RefCell::new(std::rc::Weak::<TrackPane>::new()));
    let pane = Rc::new(TrackPane::new(Rc::new({
        let events = Rc::clone(&events);
        let reenter = Rc::clone(&reenter);
        let weak = Rc::clone(&weak);
        move |action| {
            events.borrow_mut().push(match action {
                PaneAction::Close => "close",
                PaneAction::Play(track) => {
                    assert_eq!(track.id, "42");
                    "play"
                }
                PaneAction::Wave(track) => {
                    assert_eq!(track.id, "42");
                    "wave"
                }
                PaneAction::Enqueue(track) => {
                    assert_eq!(track.id, "42");
                    "enqueue"
                }
                PaneAction::EnqueueNext(track) => {
                    assert_eq!(track.id, "42");
                    "enqueue_next"
                }
                PaneAction::AddToPlaylist(track) => {
                    assert_eq!(track.id, "42");
                    "add_playlist"
                }
                PaneAction::CopyLink(track) => {
                    assert_eq!(track.id, "42");
                    "copy_link"
                }
                PaneAction::Lyrics(track) => {
                    assert_eq!(track.id, "42");
                    "lyrics"
                }
                PaneAction::BackInfo => "back_info",
                PaneAction::OpenMenu(_) => return,
                PaneAction::DeliveryProbe(track) => {
                    assert_eq!(track.id, "42");
                    "delivery"
                }
                PaneAction::Album(id) => {
                    assert_eq!(id, "7");
                    "album"
                }
                PaneAction::Artist(artist) => {
                    if artist.id == "11" {
                        "artist"
                    } else {
                        assert_eq!(artist.id, "12");
                        "second_artist"
                    }
                }
                PaneAction::Extras(_) => return,
            });
            if reenter.get()
                && let Some(pane) = weak.borrow().upgrade()
            {
                // A synchronous controller render must not reborrow a
                // selected Track that the signal dispatcher still holds.
                pane.set_track(None, None);
            }
        }
    })));
    *weak.borrow_mut() = Rc::downgrade(&pane);
    let mut selected = track(
        "42",
        "Synthetic selected track with a long but readable title",
    );
    selected
        .artists
        .extend(["Unlinked & <guest>".into(), "River Echo".into()]);
    selected.artist_links.push(Artist {
        id: "12".into(),
        name: "River Echo".into(),
        cover: None,
    });
    pane.set_track(Some(&selected), None);
    pane.set_playback("Приостановлено", true, true);
    pane.set_navigation_enabled(true);
    pane.set_context(Some("Понравившиеся треки · загруженная часть коллекции"));
    assert!(
        !pane.status.is_visible(),
        "the Player Bar owns transport status"
    );
    assert!(
        !pane.album_title.is_visible(),
        "verified album is shown once as a link"
    );
    assert!(pane.credits.is_visible());
    let artist = pane
        .credits
        .first_child()
        .and_downcast::<gtk::Button>()
        .unwrap();
    let guest = artist.next_sibling().and_downcast::<gtk::Label>().unwrap();
    let second_artist = guest.next_sibling().and_downcast::<gtk::Button>().unwrap();
    assert_eq!(artist.accessible_role(), gtk::AccessibleRole::Button);
    assert_eq!(second_artist.accessible_role(), gtk::AccessibleRole::Button);
    assert_eq!(
        artist.child().and_downcast::<gtk::Label>().unwrap().text(),
        "Synthetic artist, "
    );
    assert_eq!(guest.text(), "Unlinked & <guest>, ");
    assert_eq!(
        second_artist
            .child()
            .and_downcast::<gtk::Label>()
            .unwrap()
            .text(),
        "River Echo"
    );
    assert!(second_artist.next_sibling().is_none());
    assert!(pane.play.label().is_none());
    assert!(pane.menu.label().is_none());
    assert_eq!(pane.play.parent(), pane.enqueue.parent());
    assert_eq!(pane.play.parent(), pane.menu.parent());
    let mut transport_children = 0;
    let mut child = pane.transport.first_child();
    while let Some(widget) = child {
        transport_children += 1;
        child = widget.next_sibling();
    }
    assert_eq!(
        transport_children, 3,
        "Play, compact enqueue and one native menu"
    );
    let host = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    spacer.set_visible(false);
    host.append(&spacer);
    pane.widget.set_hexpand(true);
    host.append(&pane.widget);
    let window = adw::ApplicationWindow::builder()
        .application(&app)
        .title("Karin synthetic HTTP fixture")
        .default_width(420)
        .default_height(980)
        .content(&host)
        .build();
    crate::ui::style::attach(&window);
    assert!(window.has_css_class("karin-style-system"));
    window.present();
    pump_until(|| pane.play.is_mapped() && pane.play.width() > 0);
    settle();
    assert_centered_music_cluster(&pane);
    assert_centered_heading(&pane);
    let first = artist.compute_bounds(&pane.credits).unwrap();
    let second = guest.compute_bounds(&pane.credits).unwrap();
    assert!(
        (first.x() + first.width() - second.x()).abs() <= 1.0
            && (first.y() - second.y()).abs() <= 1.0,
        "credits must be directly adjacent on the same line when they fit"
    );
    let direction = pane.credits.direction();
    pane.credits.set_direction(gtk::TextDirection::Rtl);
    settle();
    let rtl_first = artist.compute_bounds(&pane.credits).unwrap();
    let rtl_second = guest.compute_bounds(&pane.credits).unwrap();
    assert!(
        (rtl_first.x() - rtl_second.x() - rtl_second.width()).abs() <= 1.0
            && (rtl_first.y() - rtl_second.y()).abs() <= 1.0,
        "RTL credits must stay adjacent in reverse visual order"
    );
    assert!(
        (first.x() + rtl_first.x() + rtl_first.width() - pane.credits.width() as f32).abs() <= 1.0,
        "the RTL arrangement must retain the same center"
    );
    pane.credits.set_direction(direction);
    settle();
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
    let id = String::from_utf8(output.stdout).unwrap();
    let id = id.lines().next().unwrap();
    input(&["windowfocus", id]);
    click(&window, id, &pane.play);
    assert_eq!(events.borrow().as_slice(), &["play"]);
    pane.enqueue.grab_focus();
    input(&["key", "space"]);
    pump_until(|| events.borrow().len() == 2);
    pane.menu.grab_focus();
    input(&["key", "space"]);
    focus_menu_action(&window, &pane, "track-pane.next");
    input(&["key", "Return"]);
    pump_until(|| events.borrow().len() == 3);
    assert!(!pane.menu.popover().unwrap().is_visible());
    click_menu_action(&window, id, &pane, "track-pane.playlist");
    pump_until(|| events.borrow().len() == 4);
    pane.menu.grab_focus();
    input(&["key", "space"]);
    focus_menu_action(&window, &pane, "track-pane.lyrics");
    input(&["key", "Return"]);
    pump_until(|| events.borrow().len() == 5);
    pane.album.grab_focus();
    settle();
    click(&window, id, &pane.album);
    artist.grab_focus();
    settle();
    click(&window, id, &artist);
    second_artist.grab_focus();
    input(&["key", "Return"]);
    pump_until(|| events.borrow().last() == Some(&"second_artist"));
    click_menu_action(&window, id, &pane, "track-pane.copy-link");
    pump_until(|| events.borrow().last() == Some(&"copy_link"));
    click_menu_action(&window, id, &pane, "track-pane.wave");
    pump_until(|| events.borrow().last() == Some(&"wave"));
    assert_eq!(
        events.borrow().as_slice(),
        &[
            "play",
            "enqueue",
            "enqueue_next",
            "add_playlist",
            "lyrics",
            "album",
            "artist",
            "second_artist",
            "copy_link",
            "wave",
        ]
    );

    pane.set_track(Some(&selected), None);
    pane.set_playback("Воспроизведение", true, true);
    assert_eq!(pane.status.text(), "Воспроизведение");
    assert_eq!(pane.selected().as_ref(), Some(&selected));
    let cover = pane.cover.first_child().unwrap();
    assert_eq!(cover.width_request(), 224);
    assert_eq!(cover.height_request(), 224);
    assert_eq!(cover.width(), cover.height());
    assert!((196..=240).contains(&cover.width()));
    capture_native("workspace-track-info");
    resize(&window, &pane, 420, 720);
    pane.set_compact(true);
    assert_eq!(
        pane.header.start_widget(),
        Some(pane.close.clone().upcast())
    );
    assert!(pane.header.end_widget().is_none());
    assert!(!pane.heading.is_visible());
    assert_eq!(
        pane.close.icon_name().as_deref(),
        Some("karin-chevron-left-symbolic")
    );
    assert_eq!(pane.close.tooltip_text().as_deref(), Some("Назад к музыке"));
    pane.close.grab_focus();
    settle();
    let scale = window.scale_factor();
    input(&[
        "mousemove",
        "--window",
        id,
        &(200 * scale).to_string(),
        &(250 * scale).to_string(),
        "click",
        "--repeat",
        "24",
        "--delay",
        "30",
        "4",
    ]);
    settle();
    assert!(
        window.width() <= 444,
        "compact pane must not force a wider window"
    );
    capture_native("workspace-track-info-compact");
    pane.set_mode(super::super::workspace::PanelMode::Lyrics);
    assert_eq!(
        pane.header.start_widget(),
        Some(pane.back_info.clone().upcast())
    );
    assert_eq!(pane.header.end_widget(), Some(pane.close.clone().upcast()));
    assert!(!pane.heading.is_visible());
    click(&window, id, &pane.back_info);
    assert_eq!(events.borrow().last(), Some(&"back_info"));
    pane.set_mode(super::super::workspace::PanelMode::TrackInfo);

    // AdwApplicationWindow itself has a native minimum outer width near 360 px.
    // Exercise the actual 300 px sidebar inside a valid window, rather than
    // mistaking the window's own minimum for information-content overflow.
    let (minimum, natural, _, _) = pane.widget.measure(gtk::Orientation::Horizontal, -1);
    assert!(
        minimum <= 300,
        "pane minimum={minimum} natural={natural} exceeds 300 px"
    );
    spacer.set_visible(true);
    pane.widget.set_hexpand(false);
    pane.widget.set_halign(gtk::Align::End);
    pane.widget.set_width_request(300);
    resize(&window, &pane, 420, 650);
    pump_until(|| pane.widget.width() == 300);
    pane.set_compact(false);
    assert_eq!(pane.header.end_widget(), Some(pane.close.clone().upcast()));
    settle();
    assert!(
        pane.widget.width() == 300,
        "pane retains its real sidebar allocation: window={} pane={}",
        window.width(),
        pane.widget.width(),
    );
    let cover_bounds = cover.compute_bounds(&pane.widget).unwrap();
    assert!(cover_bounds.x() >= 0.0);
    assert!(cover_bounds.x() + cover_bounds.width() <= pane.widget.width() as f32);
    assert_centered_music_cluster(&pane);
    assert_centered_heading(&pane);
    assert_eq!(pane.close.icon_name().as_deref(), Some("karin-x-symbolic"));
    pane.menu.grab_focus();
    settle();
    assert!(
        gtk::prelude::GtkWindowExt::focus(&window)
            .is_some_and(|focus| focus == *pane.menu.upcast_ref::<gtk::Widget>()
                || focus.is_ancestor(&pane.menu))
    );
    capture_native("native-music-track-info-sidebar");
    let mut many_credits = selected.clone();
    many_credits
        .artists
        .push("Northern Signals Collective".into());
    pane.set_track(Some(&many_credits), None);
    test_input::wait_for_layout(&window, &pane.credits);
    let first = pane
        .credits
        .first_child()
        .unwrap()
        .compute_bounds(&pane.credits)
        .unwrap();
    let last = pane
        .credits
        .last_child()
        .unwrap()
        .compute_bounds(&pane.credits)
        .unwrap();
    assert!(
        last.y() > first.y(),
        "long credits must wrap on a 300 px sidebar"
    );
    capture_native("native-music-track-info-wrapped-artist-credits");

    // A short ordinary track must expose primary actions even in the smaller
    // viewport left by a visible player. Resize the existing art in place;
    // long metadata remains an independent native scrolling case above.
    let short = track("42", "Synthetic short track");
    pane.set_track(Some(&short), None);
    pane.set_playback("", true, true);
    let art = pane.cover.first_child().unwrap();
    for height in [420, 650, 420] {
        resize(&window, &pane, 420, height);
        assert_eq!(pane.cover.first_child().as_ref(), Some(&art));
        assert!((96..=256).contains(&art.width_request()));
        assert_eq!(art.width_request(), art.height_request());
        let actions = pane.transport.compute_bounds(&pane.scroll).unwrap();
        assert!(
            actions.y() >= 0.0 && actions.y() + actions.height() <= pane.scroll.height() as f32,
            "short metadata actions must fit the actual viewport: actions={actions:?} viewport={}x{} art={}",
            pane.scroll.width(),
            pane.scroll.height(),
            art.width_request()
        );
        assert!(pane.play.width() >= 44 && pane.play.height() >= 44);
        assert_centered_music_cluster(&pane);
    }
    capture_native("native-music-track-info-height-responsive");

    let mut unavailable = track("43", "Synthetic unavailable track");
    unavailable.available = false;
    unavailable.artist_links.clear();
    unavailable.album_id = None;
    unavailable.album_title = Some("Album without a verified catalog ID".into());
    pane.set_track(Some(&unavailable), None);
    pane.set_playback("Недоступен", true, false);
    assert!(!pane.play.is_sensitive());
    assert!(!pane.enqueue.is_sensitive());
    assert!(!pane.album.is_visible());
    assert!(pane.album_title.is_visible());
    assert!(
        pane.credits.is_visible(),
        "unlinked credit remains honest display text"
    );
    assert_eq!(
        pane.credits
            .first_child()
            .and_downcast::<gtk::Label>()
            .unwrap()
            .text(),
        "Synthetic artist"
    );
    let events_before_late_click = events.borrow().len();
    artist.emit_clicked();
    assert_eq!(
        events.borrow().len(),
        events_before_late_click,
        "late old link must not navigate a new selection"
    );

    pane.set_track(Some(&selected), None);
    pane.set_playback("", true, true);
    reenter.set(true);
    pane.play.grab_focus();
    input(&["key", "Return"]);
    pump_until(|| pane.selected().is_none());
    assert_eq!(events.borrow().last(), Some(&"play"));
    assert!(!pane.content.is_visible());
    assert!(pane.empty.is_visible());
    assert!(!pane.play.is_sensitive());
    assert!(pane.title.tooltip_text().is_none());
    assert!(pane.state.context.borrow().is_none());
    assert!(!pane.playlist_action.is_enabled());
    // Add-to-playlist is another synchronous controller action. A render which
    // clears the selection must not reborrow the dispatcher's selected track.
    pane.set_track(Some(&short), None);
    pane.set_playback("", true, true);
    resize(&window, &pane, 420, 650);
    click_menu_action(&window, id, &pane, "track-pane.playlist");
    pump_until(|| pane.selected().is_none());
    assert_eq!(events.borrow().last(), Some(&"add_playlist"));
    assert!(!pane.playlist_action.is_enabled());
    reenter.set(false);
    assert_track_replacement(&window, &pane);
    click(&window, id, &pane.close);
    assert_eq!(events.borrow().last(), Some(&"close"));
    window.set_content(gtk::Widget::NONE);
    window.close();
    drop(host);
    drop(spacer);
    drop(artist);
    drop(second_artist);
    drop(guest);
    drop(window);
    let widget = pane.widget.downgrade();
    drop(pane);
    pump_until(|| widget.upgrade().is_none());
}
