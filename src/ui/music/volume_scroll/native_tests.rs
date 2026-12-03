// SPDX-License-Identifier: GPL-3.0-or-later
//! Real footer input over the existing synthetic HTTP/GStreamer application.

use super::super::{
    player::tests::resize_player_window,
    test_input::{assert_inline_order, wait_for_layout},
    tests::{capture_native, pump_until},
    track_extras::tests::{Fixture, fixture_window, track},
    workspace::PanelMode,
};
use super::*;
use crate::{
    playback::PlaybackState,
    queue::{ContextKind, PlaybackContext},
    settings::NowPlayingVisualization,
};
use std::{collections::BTreeMap, process::Command, thread};

fn input(arguments: &[&str]) {
    assert!(
        Command::new("timeout")
            .args(["5", "xdotool"])
            .args(arguments)
            .status()
            .unwrap()
            .success(),
        "native footer input failed"
    );
}

fn click(window: &adw::ApplicationWindow, id: &str, widget: &impl IsA<gtk::Widget>) {
    pointer_input(window, id, widget, "1");
}

fn pointer_input(
    window: &adw::ApplicationWindow,
    id: &str,
    widget: &impl IsA<gtk::Widget>,
    button: &str,
) {
    let (x, y) =
        super::super::test_input::pointer(window, widget, super::super::test_input::Target::Center);
    input(&[
        "mousemove",
        "--window",
        id,
        &x.to_string(),
        &y.to_string(),
        "click",
        button,
    ]);
}

fn wheel(
    window: &adw::ApplicationWindow,
    id: &str,
    widget: &impl IsA<gtk::Widget>,
    button: &str,
    delivered: &Cell<u32>,
) {
    let before = delivered.get();
    pointer_input(window, id, widget, button);
    pump_until(|| delivered.get() == before + 1);
}

fn desktop_background<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let client = thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
        sender.send(result).unwrap();
    });
    let mut result = None;
    pump_until(|| {
        result = receiver.try_recv().ok();
        result.is_some()
    });
    client.join().unwrap();
    match result.unwrap() {
        Ok(value) => value,
        Err(error) => std::panic::resume_unwind(error),
    }
}

fn desktop_volume(value: Option<&str>) -> f64 {
    let value = value.map(str::to_owned);
    let result = desktop_background(move || {
        let mut command = Command::new("timeout");
        command.args([
            "5",
            "playerctl",
            "--player",
            "io.github.tracerxbrhd.Karin",
            "volume",
        ]);
        if let Some(value) = value {
            command.arg(value);
        }
        command.output().unwrap()
    });
    assert!(
        result.status.success(),
        "synthetic MPRIS volume client failed"
    );
    if result.stdout.is_empty() {
        return 0.0;
    }
    String::from_utf8(result.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn assert_desktop_volume(observed: &Cell<Option<f64>>, expected: f64) {
    // The worker command is acknowledged before the next ordinary UI poll
    // publishes its actual snapshot. Await that real D-Bus notification rather
    // than assuming a synchronous property update from set_music_volume().
    pump_until(|| {
        observed
            .get()
            .is_some_and(|value| (value - expected).abs() < 0.001)
    });
    assert!((desktop_volume(None) - expected).abs() < 0.001);
}

#[test]
#[ignore = "requires isolated session D-Bus, Xvfb, xdotool/playerctl and real GStreamer MP3 playback"]
fn native_v08_footer_lyrics_and_volume_scroll() {
    gtk::init().unwrap();
    adw::init().unwrap();
    let fixture = Fixture::new();
    let (app, ui) = fixture_window(&fixture);
    ui.window.set_title(Some("Karin synthetic HTTP fixture"));
    let this = Rc::clone(&ui.music.controller);
    this.play_music_context(
        PlaybackContext::new(
            ContextKind::Playlist,
            Some("synthetic-footer-context".into()),
            vec![track(42), track(43), track(42)],
            0,
            false,
        )
        .unwrap(),
    );
    pump_until(|| {
        this.music_snapshot()
            .is_some_and(|s| s.state == PlaybackState::Playing && !s.playing_time.is_zero())
    });
    this.pause_music();
    pump_until(|| {
        this.music_snapshot()
            .is_some_and(|s| s.state == PlaybackState::Paused)
            && this.widgets.player_revealer.is_child_revealed()
            && this.system_media_available()
    });
    let playing = this.music_controller_for_test().unwrap();
    let generation = playing.snapshot().generation;
    let serial = this.music_serial();
    let occurrence = this
        .model
        .borrow()
        .queue
        .current_occurrence_id()
        .unwrap()
        .clone();
    let host = this.track_pane.widget.clone();
    this.select_track_info(track(43), None, false);
    this.set_panel_mode(PanelMode::TrackInfo);
    pump_until(|| this.info_is_open() && this.widgets.lyrics.is_mapped());
    assert_eq!(this.track_pane.selected().unwrap().id, "43");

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
    let found = String::from_utf8(found.stdout).unwrap();
    let window = found.lines().next().unwrap();
    input(&["windowfocus", window]);

    let ordinary_preferences = this.persistence.borrow().values.clone();
    let mut compact_preferences = ordinary_preferences.clone();
    compact_preferences.personalization.player_bar_layout =
        crate::settings::PlayerBarLayout::Compact;
    let controls = [
        this.widgets.play.upcast_ref::<gtk::Widget>(),
        this.widgets.previous.upcast_ref::<gtk::Widget>(),
        this.widgets.next.upcast_ref::<gtk::Widget>(),
        this.widgets.current_info.upcast_ref::<gtk::Widget>(),
        this.widgets.volume_menu.upcast_ref::<gtk::Widget>(),
    ];
    let targets = controls.map(|control| control.compute_bounds(&ui.window).unwrap());
    let player_height = ui.music.player_bar.height();
    let worker_position = playing.snapshot().position;
    this.preferences_changed(compact_preferences.clone());
    pump_until(|| ui.music.player_bar.height() < player_height);
    for (control, ordinary) in controls.into_iter().zip(targets) {
        let bounds = control.compute_bounds(&ui.window).unwrap();
        assert!(control.is_mapped());
        assert!(bounds.height() >= ordinary.height() - 1.0);
        assert!(ui.window.height() as f32 - bounds.y() - bounds.height() >= 24.0);
    }
    assert!(this.widgets.progress.is_mapped());
    assert_eq!(playing.snapshot().generation, generation);
    assert_eq!(playing.snapshot().position, worker_position);
    assert_eq!(this.music_serial(), serial);
    let style = adw::StyleManager::default();
    let scheme = style.color_scheme();
    let gtk_settings = gtk::Settings::default().unwrap();
    let animations = gtk_settings.is_gtk_enable_animations();
    capture_native("personalization-player-compact");
    style.set_color_scheme(scheme);
    gtk_settings.set_gtk_enable_animations(animations);
    this.preferences_changed(ordinary_preferences);
    pump_until(|| ui.music.player_bar.height() == player_height);

    // Receipt at an ancestor's capture phase proves even a saturated gesture
    // was actually dispatched before checking its unchanged boundary value.
    let delivered = Rc::new(Cell::new(0));
    let observed = delivered.clone();
    let receipt = gtk::EventControllerLegacy::new();
    receipt.set_propagation_phase(gtk::PropagationPhase::Capture);
    receipt.connect_event(move |_, event| {
        if event.event_type() == gtk::gdk::EventType::Scroll {
            observed.set(observed.get() + 1);
        }
        glib::Propagation::Proceed
    });
    ui.window.add_controller(receipt);

    // The actual scroll event must stop at the menu target, without opening
    // its popover or reaching a scrollable ancestor behind the footer.
    let escaped = Rc::new(Cell::new(0));
    let outer = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    let observed = escaped.clone();
    outer.connect_scroll(move |_, _, _| {
        observed.set(observed.get() + 1);
        glib::Propagation::Proceed
    });
    ui.music.player_bar.add_controller(outer);
    this.set_music_volume(0.5);
    pump_until(|| (playing.snapshot().volume - 0.5).abs() < 0.001);
    let popup = this.widgets.volume_menu.popover().unwrap();
    let feedback = this
        .widgets
        .volume_menu
        .parent()
        .and_then(|overlay| overlay.last_child())
        .and_downcast::<gtk::Label>()
        .unwrap();
    assert!(!feedback.is_mapped());
    let percentage = this
        .widgets
        .volume
        .next_sibling()
        .and_downcast::<gtk::Label>()
        .unwrap();
    let bus = desktop_background(|| {
        gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap()
    });
    let observed_volume = Rc::new(Cell::new(None));
    let published = Rc::clone(&observed_volume);
    let volume_subscription = bus.subscribe_to_signal(
        Some(crate::mpris::BUS_NAME),
        Some("org.freedesktop.DBus.Properties"),
        Some("PropertiesChanged"),
        Some("/org/mpris/MediaPlayer2"),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let (interface, properties, _) = signal
                .parameters
                .get::<(String, BTreeMap<String, glib::Variant>, Vec<String>)>()
                .unwrap();
            if interface == "org.mpris.MediaPlayer2.Player"
                && let Some(value) = properties.get("Volume").and_then(|v| v.get::<f64>())
            {
                published.set(Some(value));
            }
        },
    );
    wheel(
        &ui.window,
        window,
        &this.widgets.volume_menu,
        "4",
        &delivered,
    );
    pump_until(|| (playing.snapshot().volume - 0.55).abs() < 0.001);
    assert!((this.widgets.volume.value() - 0.55).abs() < 0.001);
    assert_eq!(percentage.text(), "55%");
    assert_eq!(
        this.widgets.volume_menu.tooltip_text().as_deref(),
        Some("Громкость: 55%")
    );
    assert_eq!(
        this.widgets.volume_menu.icon_name().as_deref(),
        Some("karin-volume-medium-symbolic")
    );
    pump_until(|| feedback.is_mapped() && feedback.text() == "55%");
    assert_desktop_volume(&observed_volume, 0.55);
    assert!(!popup.is_mapped(), "wheel must not open the volume popup");
    assert_eq!(
        escaped.get(),
        0,
        "volume scroll cannot bubble into another surface"
    );
    assert_eq!(this.track_pane.selected().unwrap().id, "43");
    wheel(
        &ui.window,
        window,
        &this.widgets.volume_menu,
        "5",
        &delivered,
    );
    pump_until(|| (playing.snapshot().volume - 0.5).abs() < 0.001);

    this.set_music_volume(1.0);
    wheel(
        &ui.window,
        window,
        &this.widgets.volume_menu,
        "4",
        &delivered,
    );
    assert_eq!(this.music_volume(), 1.0);
    this.set_music_volume(0.0);
    wheel(
        &ui.window,
        window,
        &this.widgets.volume_menu,
        "5",
        &delivered,
    );
    assert_eq!(this.music_volume(), 0.0);
    assert_eq!(
        this.widgets.volume_menu.icon_name().as_deref(),
        Some("karin-volume-mute-symbolic")
    );
    desktop_volume(Some("0.35"));
    pump_until(|| (playing.snapshot().volume - 0.35).abs() < 0.001);
    assert!((this.widgets.volume.value() - 0.35).abs() < 0.001);
    assert_eq!(percentage.text(), "35%");
    wheel(
        &ui.window,
        window,
        &this.widgets.volume_menu,
        "4",
        &delivered,
    );
    pump_until(|| (playing.snapshot().volume - 0.4).abs() < 0.001);
    assert_desktop_volume(&observed_volume, 0.4);

    click(&ui.window, window, &this.widgets.volume_menu);
    pump_until(|| popup.is_mapped() && this.widgets.volume.is_mapped());
    assert!(percentage.is_mapped());
    assert_eq!(percentage.text(), "40%");
    assert_eq!(
        percentage.accessible_role(),
        gtk::AccessibleRole::Presentation
    );
    let font = percentage
        .layout()
        .iter()
        .run_readonly()
        .unwrap()
        .item()
        .analysis()
        .font();
    assert_eq!(font.describe().family().as_deref(), Some("Inter Variable"));
    assert!(this.widgets.volume.grab_focus());
    input(&["key", "--clearmodifiers", "Right"]);
    pump_until(|| (playing.snapshot().volume - 0.41).abs() < 0.001);
    assert_desktop_volume(&observed_volume, 0.41);
    assert_eq!(percentage.text(), "41%");
    input(&["key", "--clearmodifiers", "Escape"]);
    pump_until(|| !popup.is_mapped());
    assert_eq!(this.panel_mode.get(), PanelMode::TrackInfo);

    let reveal = this
        .info_host
        .borrow()
        .as_ref()
        .unwrap()
        .revealer()
        .unwrap();
    pump_until(|| reveal.is_child_revealed());
    let panel_width = host.width();
    let progress = Rc::new(RefCell::new(Vec::new()));
    let changes = progress.clone();
    let progress_handler = reveal.connect_notify_local(Some("progress"), move |panel, _| {
        changes.borrow_mut().push(panel.progress());
    });
    let activations = Rc::new(Cell::new(0));
    let observed = activations.clone();
    this.widgets
        .lyrics
        .connect_clicked(move |_| observed.set(observed.get() + 1));
    click(&ui.window, window, &this.widgets.lyrics);
    pump_until(|| this.panel_mode.get() == PanelMode::Lyrics && this.widgets.lyrics.is_active());
    assert_eq!(activations.get(), 1);
    assert_eq!(
        this.track_pane.selected().unwrap().id,
        "42",
        "footer Lyrics always selects the actual current occurrence"
    );
    assert_eq!(
        this.widgets.lyrics.tooltip_text().as_deref(),
        Some("Текст песни")
    );
    this.seek_music(std::time::Duration::ZERO);
    pump_until(|| {
        playing
            .snapshot()
            .position
            .is_some_and(|p| p < std::time::Duration::from_millis(200))
    });
    this.toggle_music();
    pump_until(|| playing.snapshot().state == PlaybackState::Playing);
    assert!(this.widgets.lyrics.grab_focus());
    input(&["key", "--clearmodifiers", "space"]);
    pump_until(|| {
        this.panel_mode.get() == PanelMode::TrackInfo && !this.widgets.lyrics.is_active()
    });
    assert!(this.info_is_open() && reveal.is_child_revealed());
    assert_eq!(host.width(), panel_width);
    assert_eq!(this.track_pane.selected().unwrap().id, "42");
    assert!(this.information_follows_current_playback());
    assert!(this.widgets.lyrics.has_focus());
    assert_eq!(playing.snapshot().state, PlaybackState::Playing);
    assert_eq!(playing.snapshot().generation, generation);
    this.pause_music();
    pump_until(|| playing.snapshot().state == PlaybackState::Paused);
    assert_eq!(activations.get(), 2);
    this.select_track_info(track(43), None, false);
    this.set_panel_mode(PanelMode::TrackInfo);
    assert!(this.widgets.lyrics.grab_focus());
    input(&["key", "--clearmodifiers", "Return"]);
    pump_until(|| this.panel_mode.get() == PanelMode::Lyrics);
    assert_eq!(activations.get(), 3);
    assert_eq!(this.track_pane.selected().unwrap().id, "42");
    click(&ui.window, window, &this.track_pane.back_info);
    pump_until(|| {
        this.panel_mode.get() == PanelMode::TrackInfo && this.track_pane.menu.is_mapped()
    });
    assert!(reveal.is_child_revealed());
    assert_eq!(host.width(), panel_width);
    assert_eq!(this.track_pane.selected().unwrap().id, "42");

    // A footer activation while inspecting another song first selects the
    // real current occurrence; the next activation returns its Info in place.
    this.show_track_lyrics(track(43), None);
    pump_until(|| this.panel_mode.get() == PanelMode::Lyrics);
    assert!(!this.information_follows_current_playback());
    click(&ui.window, window, &this.widgets.lyrics);
    pump_until(|| this.information_follows_current_playback());
    assert_eq!(this.panel_mode.get(), PanelMode::Lyrics);
    assert_eq!(this.track_pane.selected().unwrap().id, "42");
    click(&ui.window, window, &this.widgets.lyrics);
    pump_until(|| this.panel_mode.get() == PanelMode::TrackInfo);
    assert!(reveal.is_child_revealed());
    assert_eq!(host.width(), panel_width);
    assert!(
        progress.borrow().iter().all(|&p| p >= 0.999),
        "mode changes must keep the outer panel open"
    );
    reveal.disconnect(progress_handler);

    click(&ui.window, window, &this.widgets.queue);
    pump_until(|| this.panel_mode.get() == PanelMode::Queue && !this.widgets.lyrics.is_active());
    click(&ui.window, window, &this.widgets.current_info);
    pump_until(|| this.panel_mode.get() == PanelMode::TrackInfo);
    assert_eq!(this.track_pane.widget, host);
    click(&ui.window, window, &this.track_pane.close);
    pump_until(|| !this.info_is_open() && !reveal.reveals_child());
    assert_eq!(this.panel_mode.get(), PanelMode::Closed);
    click(&ui.window, window, &this.widgets.current_info);
    pump_until(|| this.panel_mode.get() == PanelMode::TrackInfo && reveal.is_child_revealed());

    let dislike = this.widgets.footer_reactions.dislike.first_child().unwrap();
    let like = this
        .widgets
        .footer_reactions
        .like
        .first_child()
        .unwrap()
        .first_child()
        .unwrap();
    let footer_controls = [
        dislike,
        this.widgets.shuffle.clone().upcast(),
        this.widgets.previous.clone().upcast(),
        this.widgets.play.clone().upcast(),
        this.widgets.next.clone().upcast(),
        this.widgets.repeat.clone().upcast(),
        like,
    ];
    let timeline = this.widgets.progress.parent().unwrap();
    for (width, height, label) in [
        (420, 720, "compact"),
        (900, 650, "medium"),
        (1440, 900, "wide"),
    ] {
        resize_player_window(&ui, width, height);
        wait_for_layout(&ui.window, &timeline);
        assert_inline_order(&ui.window, &footer_controls);
        pump_until(|| this.widgets.lyrics.is_mapped() && this.widgets.volume_menu.is_mapped());
        let footer = ui.music.player_bar.compute_bounds(&ui.window).unwrap();
        for control in [
            this.widgets.current_info.upcast_ref::<gtk::Widget>(),
            this.widgets.lyrics.upcast_ref::<gtk::Widget>(),
            this.widgets.queue.upcast_ref(),
            this.widgets.volume_menu.upcast_ref(),
        ] {
            let rect = control.compute_bounds(&ui.window).unwrap();
            assert!(
                rect.width() >= 44.0 && rect.height() >= 44.0,
                "footer utility retains a usable native target"
            );
            assert!(
                rect.x() >= footer.x() - 1.0
                    && rect.x() + rect.width() <= footer.x() + footer.width() + 1.0
            );
            assert!(
                rect.y() >= footer.y() - 1.0
                    && rect.y() + rect.height() <= footer.y() + footer.height() + 1.0
            );
        }
        capture_native(&format!("v08-footer-lyrics-volume-{label}"));
    }
    this.preferences_changed(compact_preferences);
    for (width, height) in [(1440, 900), (600, 720), (420, 720)] {
        resize_player_window(&ui, width, height);
        wait_for_layout(&ui.window, &timeline);
        assert_inline_order(&ui.window, &footer_controls);
        let track_position = timeline.compute_bounds(&ui.window).unwrap();
        let seek = this.widgets.progress.compute_bounds(&ui.window).unwrap();
        let play = this.widgets.play.compute_bounds(&ui.window).unwrap();
        let center = play.x() + play.width() / 2.0;
        assert!(
            track_position.y() >= play.y() + play.height() - 1.0,
            "compact seek bar remains below transport at width {width}"
        );
        assert!((track_position.x() + track_position.width() / 2.0 - center).abs() <= 2.0);
        assert!(seek.x() < center && center < seek.x() + seek.width());
    }
    assert_eq!(this.music_serial(), serial);
    assert_eq!(
        this.model.borrow().queue.current_occurrence_id(),
        Some(&occurrence)
    );
    assert_eq!(playing.snapshot().generation, generation);
    assert_eq!(playing.snapshot().state, PlaybackState::Paused);
    assert_eq!(escaped.get(), 0);

    ui.enable_tray_preferences();
    let mini = ui.tray.show_mini_for_test();
    pump_until(|| mini.is_mapped());
    let id = Command::new("xdotool")
        .args([
            "search",
            "--sync",
            "--onlyvisible",
            "--name",
            "^Karin Mini$",
        ])
        .output()
        .unwrap();
    assert!(id.status.success());
    let id = String::from_utf8(id.stdout).unwrap();
    let id = id.lines().next().unwrap();
    input(&["windowfocus", id]);
    let find = |name| {
        let mut pending = vec![mini.clone().upcast::<gtk::Widget>()];
        loop {
            let widget = pending.pop().expect("Mini control exists");
            if widget.widget_name() == name {
                break widget;
            }
            pending.extend(std::iter::successors(
                widget.first_child(),
                gtk::Widget::next_sibling,
            ));
        }
    };
    let mini_volume = find("karin-mini-volume").downcast::<gtk::Scale>().unwrap();
    let mini_menu = find("karin-mini-volume-menu")
        .downcast::<gtk::MenuButton>()
        .unwrap();
    let mini_controls = find("karin-mini-controls");
    wait_for_layout(&mini, &mini_controls);
    assert_inline_order(
        &mini,
        &[
            "music-current-dislike",
            "karin-mini-shuffle",
            "karin-mini-previous",
            "karin-mini-play",
            "karin-mini-next",
            "karin-mini-repeat",
            "music-current-like",
            "karin-mini-volume-menu",
        ]
        .map(find),
    );
    let play = find("karin-mini-play").compute_bounds(&mini).unwrap();
    for control in [
        find("music-current-like"),
        find("music-current-dislike"),
        mini_menu.clone().upcast(),
    ] {
        assert!(control.is_mapped());
        let bounds = control.compute_bounds(&mini).unwrap();
        assert!((bounds.y() + bounds.height() / 2.0 - play.y() - play.height() / 2.0).abs() <= 1.0);
        assert!(bounds.width() >= 32.0 && bounds.height() >= 32.0);
    }
    assert!(mini.width() < 360 && mini.height() <= 215);
    let mini_feedback = find("karin-mini-volume-wheel-percent")
        .downcast::<gtk::Label>()
        .unwrap();
    let mini_popup = mini_menu.popover().unwrap();
    assert!(!mini_popup.is_mapped() && !mini_volume.is_mapped());
    assert_eq!(mini_menu.tooltip_text().as_deref(), Some("Громкость: 41%"));
    pointer_input(&mini, id, &mini_menu, "5");
    pump_until(|| mini_feedback.is_mapped() && mini_feedback.text() == "36%");
    assert!(!mini_popup.is_mapped() && !mini_volume.is_mapped());
    assert_desktop_volume(&observed_volume, 0.36);
    click(&mini, id, &mini_menu);
    pump_until(|| mini_popup.is_mapped() && mini_volume.is_mapped());
    assert!(mini_volume.grab_focus());
    input(&["key", "--clearmodifiers", "Home"]);
    pump_until(|| playing.snapshot().volume == 0.0);
    assert_eq!(
        mini_menu.icon_name().as_deref(),
        Some("karin-volume-mute-symbolic")
    );
    input(&["key", "--clearmodifiers", "Escape"]);
    pump_until(|| !mini_popup.is_mapped());
    assert!(mini.is_mapped());

    let visualization = this.music_audio_visualization().unwrap();
    let backdrop = find("karin-mini-backdrop")
        .downcast::<crate::ui::music::MiniBackdrop>()
        .unwrap();
    let mini_size = (mini.width(), mini.height());
    let title_width = find("karin-mini-title").width();
    let backdrop_node = || {
        let snapshot = gtk::Snapshot::new();
        gtk::WidgetPaintable::new(Some(&backdrop)).snapshot(
            &snapshot,
            f64::from(backdrop.width()),
            f64::from(backdrop.height()),
        );
        snapshot.to_node().map(|node| node.serialize())
    };
    let configure = |mode, mini_enabled| {
        let mut values = this.persistence.borrow().values.clone();
        values.personalization.now_playing_visualization = mode;
        values.personalization.mini_player_visualization = mini_enabled;
        this.preferences_changed(values);
    };
    let settings = mini.settings();
    let animations = settings.is_gtk_enable_animations();
    settings.set_gtk_enable_animations(true);
    configure(NowPlayingVisualization::Wave, true);
    assert_eq!(visualization.subscriber_count(), 0, "paused and muted Mini");
    this.seek_music(std::time::Duration::ZERO);
    this.set_music_volume(0.35);
    this.toggle_music();
    let high_contrast =
        adw::StyleManager::for_display(&gtk::prelude::WidgetExt::display(&mini)).is_high_contrast();
    if !high_contrast {
        pump_until(|| {
            visualization.subscriber_count() == 1
                && !backdrop.audio_motion_is_neutral()
                && backdrop_node().is_some()
        });
        assert_eq!((mini.width(), mini.height()), mini_size);
        assert!(find("karin-mini-title").width() >= title_width);
        let capture_mini = |label| {
            if let Some(directory) = std::env::var_os("KARIN_TEST_CAPTURE_DIR") {
                let paintable = gtk::WidgetPaintable::new(Some(&mini));
                let snapshot = gtk::Snapshot::new();
                paintable.snapshot(&snapshot, f64::from(mini.width()), f64::from(mini.height()));
                let output = std::path::PathBuf::from(directory)
                    .join(format!("personalization-mini-spectrum-{label}.png"));
                mini.renderer()
                    .unwrap()
                    .render_texture(snapshot.to_node().unwrap(), None)
                    .save_to_png(output)
                    .unwrap();
            }
        };
        capture_mini("playing");
        this.toggle_music();
        pump_until(|| visualization.subscriber_count() == 0);
        pump_until(|| {
            backdrop.audio_motion_is_neutral()
                && backdrop.audio_motion_idle_for_test()
                && backdrop_node().is_some()
        });
        let resting_spectrum = backdrop_node().unwrap();
        capture_mini("paused");

        configure(NowPlayingVisualization::Spectrum, true);
        wait_for_layout(&mini, &backdrop);
        assert_eq!(backdrop_node().as_ref(), Some(&resting_spectrum));
        assert_eq!(visualization.subscriber_count(), 0);
        assert!(backdrop.audio_motion_idle_for_test());
        assert_eq!((mini.width(), mini.height()), mini_size);
        assert_eq!(find("karin-mini-title").width(), title_width);

        configure(NowPlayingVisualization::Off, true);
        pump_until(|| backdrop_node().is_none());
        assert_eq!(visualization.subscriber_count(), 0);
        configure(NowPlayingVisualization::Spectrum, true);
        pump_until(|| backdrop_node().as_ref() == Some(&resting_spectrum));
        this.toggle_music();
        pump_until(|| visualization.subscriber_count() == 1 && !backdrop.audio_motion_is_neutral());

        configure(NowPlayingVisualization::Spectrum, false);
        pump_until(|| visualization.subscriber_count() == 0 && backdrop_node().is_none());
        configure(NowPlayingVisualization::Spectrum, true);
        pump_until(|| visualization.subscriber_count() == 1 && !backdrop.audio_motion_is_neutral());
        this.open_now_playing();
        pump_until(|| visualization.subscriber_count() == 2);
        assert!(this.close_now_playing(false));
        pump_until(|| visualization.subscriber_count() == 1);
        assert!(mini.is_mapped());
        settings.set_gtk_enable_animations(false);
        pump_until(|| visualization.subscriber_count() == 0 && backdrop.audio_motion_is_neutral());
        settings.set_gtk_enable_animations(true);
        pump_until(|| visualization.subscriber_count() == 1);
        this.open_now_playing();
        pump_until(|| visualization.subscriber_count() == 2);
        mini.set_visible(false);
        pump_until(|| !mini.is_mapped() && visualization.subscriber_count() == 1);
        this.set_music_volume(0.0);
        pump_until(|| visualization.subscriber_count() == 0);
        assert!(this.close_now_playing(false));
    } else {
        pump_until(|| playing.snapshot().state == PlaybackState::Playing);
        assert_eq!(visualization.subscriber_count(), 0);
        assert!(backdrop.audio_motion_is_neutral());
        assert!(backdrop_node().is_none());
    }
    settings.set_gtk_enable_animations(animations);
    drop(volume_subscription);
    let cleanup = ui.close_for_smoke();
    drop(this);
    drop(app);
    pump_until(|| cleanup(false));
    assert!(cleanup(true));
    pump_until(|| !playing.snapshot().worker_running);
}
