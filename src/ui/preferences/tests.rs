// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic view snapshots/callbacks; no settings, keyring or account access.

use super::*;
use crate::settings::Appearance;
use gtk::{gio, glib};
use std::{
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn usage_text_reports_actual_file_bytes_and_record_count() {
    assert_eq!(usage_text(CacheStats::default()), "0 Б · 0 записей");
    assert_eq!(
        usage_text(CacheStats {
            bytes: 512,
            entries: 1
        }),
        "512 Б · 1 запись"
    );
    assert_eq!(
        usage_text(CacheStats {
            bytes: 2048,
            entries: 2
        }),
        "2,0 КиБ · 2 записи"
    );
    assert_eq!(
        usage_text(CacheStats {
            bytes: 2 * MIB,
            entries: 11
        }),
        "2,0 МиБ · 11 записей"
    );
    assert_eq!(
        usage_text(CacheStats {
            bytes: 1024 * MIB,
            entries: 21
        }),
        "1,0 ГиБ · 21 запись"
    );
}

#[test]
fn cache_limit_scale_has_exact_discrete_choices_and_rejects_nonfinite_values() {
    for (raw, expected) in [
        (-100.0, CacheLimit::MiB500),
        (0.49, CacheLimit::MiB500),
        (0.5, CacheLimit::GiB1),
        (1.49, CacheLimit::GiB1),
        (2.2, CacheLimit::GiB2),
        (3.5, CacheLimit::GiB4),
        (4.7, CacheLimit::Unlimited),
        (100.0, CacheLimit::Unlimited),
    ] {
        assert_eq!(limit_from_scale(raw), Some(expected));
    }
    for raw in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(limit_from_scale(raw), None);
    }
}

#[test]
fn unavailable_storage_allows_forget_intent_but_not_enabling() {
    assert!(remember_change_allowed(true, false, false));
    assert!(!remember_change_allowed(false, true, false));
    assert!(!remember_change_allowed(false, false, false));
    assert!(!remember_change_allowed(true, true, false));
    assert!(remember_change_allowed(true, false, true));
    assert!(remember_change_allowed(false, true, true));
}

#[test]
fn preference_edits_preserve_nonvisible_lifecycle_and_pane_fields() {
    let changes = Rc::new(RefCell::new(Vec::new()));
    let values = Preferences {
        ui_style: UiStyle::Karin,
        appearance: Appearance::Light,
        personalization: Default::default(),
        remember_login: false,
        forget_pending: true,
        cache_enabled: false,
        cache_limit: CacheLimit::Unlimited,
        track_info_open: false,
        lyrics_external_auto: true,
        discord_presence: true,
        close_to_tray: false,
        volume_percent: crate::settings::DEFAULT_VOLUME_PERCENT,
        audio_quality: AudioQuality::Standard,
        auto_audio_cache: Default::default(),
    };
    let state = State {
        values: RefCell::new(values.clone()),
        updating: Cell::new(false),
        ready: Cell::new(true),
        storage_supported: Cell::new(true),
        session_busy: Cell::new(false),
        cache_busy: Cell::new(false),
        can_retry_session: Cell::new(false),
        can_retry_cache: Cell::new(false),
        callbacks: PreferencesCallbacks {
            changed: Rc::new({
                let changes = Rc::clone(&changes);
                move |value| changes.borrow_mut().push(value)
            }),
            clear_cache: Rc::new(|| {}),
            retry_session: Rc::new(|| {}),
            reload_stats: Rc::new(|| {}),
            retry_cache: Rc::new(|| {}),
        },
    };
    state.change(|value| value.appearance = Appearance::Dark);
    assert_eq!(changes.borrow().len(), 1);
    let changed = changes.borrow()[0].clone();
    assert!(changed.forget_pending);
    assert!(!changed.track_info_open);
    assert_eq!(changed.remember_login, values.remember_login);
    assert_eq!(changed.ui_style, UiStyle::Karin);
    state.change(|value| value.ui_style = UiStyle::System);
    let mut expected = values;
    expected.appearance = Appearance::Dark;
    expected.ui_style = UiStyle::System;
    assert_eq!(changes.borrow().last(), Some(&expected));
    state.change(|value| value.ui_style = UiStyle::System);
    assert_eq!(changes.borrow().len(), 2, "selected style is idempotent");
    state.updating.set(true);
    state.change(|value| value.ui_style = UiStyle::Karin);
    state.updating.set(false);
    state.ready.set(false);
    state.change(|value| value.lyrics_external_auto = false);
    assert_eq!(changes.borrow().len(), 2);
}

// Adwaita reads its documented debug settings once, at initialization. Isolate
// them in fresh processes rather than mutating GTK/global environment in a
// running test. These are synthetic system settings, not a KDE portal claim.
fn appearance_system_matrix() -> bool {
    const SELECTOR: &str = "ui::preferences::tests::native_preferences_persistent_controls_snapshot_updates_and_cleanup";
    if let Ok(mode) = std::env::var("KARIN_TEST_APPEARANCE_MODE") {
        native_system_appearance(&mode);
        return true;
    }
    for (mode, scheme, contrast) in [
        ("system-light", "prefer-light", "0"),
        ("system-dark", "prefer-dark", "0"),
        ("contrast-light", "prefer-light", "1"),
        ("contrast-dark", "prefer-dark", "1"),
    ] {
        let output = Command::new("timeout")
            .arg("20")
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                SELECTOR,
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env("KARIN_TEST_APPEARANCE_MODE", mode)
            .env("ADW_DEBUG_COLOR_SCHEME", scheme)
            .env("ADW_DEBUG_HIGH_CONTRAST", contrast)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "native appearance {mode}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    false
}

fn native_system_appearance(mode: &str) {
    gtk::init().unwrap();
    adw::init().unwrap();
    let dark = mode.ends_with("dark");
    let high_contrast = mode.starts_with("contrast-");
    let manager = adw::StyleManager::default();
    assert_eq!(manager.is_high_contrast(), high_contrast);
    let window = adw::ApplicationWindow::builder()
        .title("Karin native appearance fixture")
        .default_width(420)
        .default_height(720)
        .build();
    window.add_css_class("music-shell");
    crate::ui::style::attach(&window);
    assert!(window.has_css_class("karin-style-system"));
    let label = gtk::Label::new(Some("Системное оформление · Native appearance"));
    window.set_content(Some(&label));
    let parent = label.parent();
    let settings = gtk::Settings::default().unwrap();
    settings.set_gtk_enable_animations(false);
    let font = settings.gtk_font_name();
    let values = Preferences::default();
    let applied = super::super::style::apply(&values, &window);
    assert_eq!(applied.requested, UiStyle::System);
    assert_eq!(applied.effective, UiStyle::System);
    assert_eq!(manager.color_scheme(), adw::ColorScheme::Default);
    pump_until(|| manager.is_dark() == dark);
    window.present();
    pump_until(|| window.is_mapped());
    assert_eq!(window.has_css_class("karin-high-contrast"), high_contrast);
    if let Ok(scale) = std::env::var("GDK_SCALE") {
        assert_eq!(window.scale_factor(), scale.parse::<i32>().unwrap());
    }
    for color in [Appearance::Light, Appearance::Dark, Appearance::System] {
        let mut next = values.clone();
        next.ui_style = UiStyle::Karin;
        next.appearance = color;
        let selected = super::super::style::apply(&next, &window);
        assert_eq!(selected.requested, UiStyle::Karin);
        assert_eq!(selected.effective, UiStyle::System);
        assert!(window.has_css_class("karin-style-system"));
        assert!(!window.has_css_class("karin-style-custom"));
        pump_until(|| {
            manager.is_dark()
                == match color {
                    Appearance::System => dark,
                    Appearance::Light => false,
                    Appearance::Dark => true,
                }
        });
        assert_eq!(manager.is_high_contrast(), high_contrast);
        assert_eq!(
            settings.gtk_font_name(),
            font,
            "appearance must inherit system font"
        );
        assert!(
            !settings.is_gtk_enable_animations(),
            "appearance must preserve reduced motion"
        );
        assert_eq!(
            label.parent(),
            parent,
            "a scheme change does not rebuild the view"
        );
    }
    // Returning to System picks the settings source again after both overrides.
    assert_eq!(manager.color_scheme(), adw::ColorScheme::Default);
    window.close();
    eprintln!(
        "Karin synthetic appearance: mode={mode} system-return=pass overrides=pass font=preserved reduced-motion=preserved"
    );
}

fn pump_until(mut condition: impl FnMut() -> bool) {
    let context = glib::MainContext::default();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if condition() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "synthetic preferences operation timed out"
        );
        if context.pending() {
            context.iteration(false);
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn settle() {
    let deadline = Instant::now() + Duration::from_millis(150);
    pump_until(|| Instant::now() >= deadline);
}

fn input(arguments: &[&str]) {
    assert!(
        Command::new("timeout")
            .args(["5", "xdotool"])
            .args(arguments)
            .status()
            .unwrap()
            .success()
    );
}

fn coordinates(window: &adw::ApplicationWindow, widget: &gtk::Widget) -> Option<(i32, i32)> {
    if !widget.is_mapped() || widget.width() <= 0 || widget.height() <= 0 {
        return None;
    }
    let native = widget.native()?;
    let bounds = widget.compute_bounds(native.upcast_ref::<gtk::Widget>())?;
    // A mapped allocation can still be clipped by the preferences viewport
    // while focus scrolling is animating. Require the actual GTK hit target,
    // rather than accepting any center inside the toplevel surface.
    let center_x = f64::from(bounds.x()) + f64::from(bounds.width()) / 2.0;
    let center_y = f64::from(bounds.y()) + f64::from(bounds.height()) / 2.0;
    let picked =
        native
            .upcast_ref::<gtk::Widget>()
            .pick(center_x, center_y, gtk::PickFlags::DEFAULT)?;
    if picked != *widget && !picked.is_ancestor(widget) {
        return None;
    }
    let (dx, dy) = native.surface_transform();
    let mut x = f64::from(bounds.x()) + f64::from(bounds.width()) / 2.0 + dx;
    let mut y = f64::from(bounds.y()) + f64::from(bounds.height()) / 2.0 + dy;
    let mut surface = native.surface()?;
    let target = window.surface()?;
    // A live popup has its own native hit area. Its valid local coordinate
    // can translate past the main window's bounds in the X11 coordinate space.
    if !surface.is_mapped()
        || !target.is_mapped()
        || !(0.0..f64::from(surface.width())).contains(&x)
        || !(0.0..f64::from(surface.height())).contains(&y)
    {
        return None;
    }
    for _ in 0..8 {
        if surface == target {
            let scale = f64::from(window.scale_factor());
            return Some(((x * scale).round() as i32, (y * scale).round() as i32));
        }
        let popup = surface.dynamic_cast::<gtk::gdk::Popup>().ok()?;
        x += f64::from(popup.position_x());
        y += f64::from(popup.position_y());
        surface = popup.parent()?;
    }
    None
}

thread_local! {
    static LAST_POINTER_CLICK: RefCell<Option<(String, Instant, i32, i32)>> = const { RefCell::new(None) };
}

pub(super) fn click(window: &adw::ApplicationWindow, id: &str, widget: &impl IsA<gtk::Widget>) {
    let widget = widget.as_ref();
    let focus_accepted = widget.grab_focus();
    // AdwSwitchRow owns keyboard focus; its internal GtkSwitch can report
    // focusable=true while rejecting grab_focus(). When it is clipped, waiting
    // for a hit alone cannot scroll it into view. Focus the native row, then
    // keep targeting the actual switch with the same strict pointer checks.
    let row_focus = if !focus_accepted {
        widget.ancestor(adw::SwitchRow::static_type()).map(|row| {
            assert!(
                row.grab_focus(),
                "native switch row must accept keyboard focus"
            );
            row.type_().name().to_string()
        })
    } else {
        None
    };
    eprintln!(
        "Karin synthetic preferences pointer requested: widget={} target={} focus-accepted={focus_accepted} focus-owner={}",
        widget.type_().name(),
        widget.widget_name(),
        row_focus.as_deref().unwrap_or("target")
    );
    // Accepted focus is not a viewport-position acknowledgment on every
    // supported GTK/Adwaita version. Scroll the real native adjustment when
    // necessary, without substituting activation for an actual pointer hit.
    let reveal = |widget: &gtk::Widget| {
        let Some(scroller) = widget
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_then(|widget| widget.downcast::<gtk::ScrolledWindow>().ok())
        else {
            return;
        };
        if let Some(bounds) = widget.compute_bounds(&scroller) {
            let adjustment = scroller.vadjustment();
            let start = adjustment.value() + f64::from(bounds.y());
            adjustment.clamp_page(start, start + f64::from(bounds.height()));
        }
    };
    if coordinates(window, widget).is_none() {
        reveal(widget);
    }
    // Observe the mapped window's frames, including while the target is
    // clipped. Require two settled native hits before one real mouse click.
    let ready = Rc::new(Cell::new(None));
    let previous = Rc::new(Cell::new(None));
    let stable = Rc::new(Cell::new(0));
    let admitted = ready.clone();
    let target = widget.downgrade();
    window.add_tick_callback(move |window, _| {
        let Some(widget) = target.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let current = coordinates(window, &widget);
        if current.is_none() {
            reveal(&widget);
        }
        if current.is_some() && previous.get() == current {
            stable.set(stable.get() + 1);
        } else {
            stable.set(1);
        }
        previous.set(current);
        if stable.get() >= 2 && current.is_some() {
            admitted.set(current);
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
    pump_until(|| ready.get().is_some());
    let (x, y) = ready.get().unwrap();
    eprintln!(
        "Karin synthetic preferences pointer: widget={} target={} physical=({x},{y}) scale={} focus-accepted={focus_accepted} focusable={} native-hit=true stable-frames=2",
        widget.type_().name(),
        widget.widget_name(),
        window.scale_factor(),
        widget.is_focusable(),
    );
    // These calls express separate single-click intents. GTK retains the
    // pointer's multi-click sequence across intervening keyboard input. Honor
    // its configured time/distance before clicking the same location again;
    // screenshots must not accidentally supply this separation for one lane.
    let settings = gtk::Settings::default().unwrap();
    let interval = Duration::from_millis(settings.gtk_double_click_time().max(0) as u64);
    let distance = settings.gtk_double_click_distance().max(0) * window.scale_factor();
    if let Some((previous_id, at, previous_x, previous_y)) =
        LAST_POINTER_CLICK.with(|last| last.borrow().clone())
        && previous_id == id
        && (previous_x - x).abs() <= distance
        && (previous_y - y).abs() <= distance
    {
        pump_until(|| at.elapsed() > interval);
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
    // Completion is later than the native press timestamp, even if process
    // creation or dispatch is delayed under CI load.
    LAST_POINTER_CLICK.with(|last| {
        *last.borrow_mut() = Some((id.to_owned(), Instant::now(), x, y));
    });
    settle();
}

fn capture(window_id: &str, name: &str) {
    let Ok(directory) = std::env::var("KARIN_TEST_CAPTURE_DIR") else {
        return;
    };
    let directory = std::path::PathBuf::from(directory);
    std::fs::create_dir_all(&directory).unwrap();
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_enable_animations(false);
    }
    for (theme, scheme) in [
        ("light", adw::ColorScheme::ForceLight),
        ("dark", adw::ColorScheme::ForceDark),
    ] {
        adw::StyleManager::default().set_color_scheme(scheme);
        settle();
        assert!(
            Command::new("import")
                .args(["-silent", "-screen", "-window", window_id])
                .arg(directory.join(format!("{name}-{theme}.png")))
                .status()
                .unwrap()
                .success()
        );
    }
}

fn preferences_named(view: &PreferencesView, name: &str) -> gtk::Widget {
    fn find(node: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
        if node.widget_name() == name {
            return Some(node.clone());
        }
        let mut next = node.first_child();
        while let Some(child) = next {
            if let Some(found) = find(&child, name) {
                return Some(found);
            }
            next = child.next_sibling();
        }
        None
    }
    find(view.dialog.upcast_ref(), name)
        .unwrap_or_else(|| panic!("preferences widget {name} is missing"))
}

fn mapped_label(widget: &gtk::Widget, text: &str) -> Option<gtk::Label> {
    if !widget.is_mapped() {
        return None;
    }
    if let Some(label) = widget.downcast_ref::<gtk::Label>()
        && label.label() == text
    {
        return Some(label.clone());
    }
    std::iter::successors(widget.first_child(), gtk::Widget::next_sibling)
        .find_map(|child| mapped_label(&child, text))
}

fn assert_audio_quality_readable(view: &PreferencesView) -> [gtk::Widget; 3] {
    [
        ("economy", "Экономное", "До 128 кбит/с"),
        ("standard", "Стандартное", "До 192 кбит/с"),
        ("high", "Высокое", "Максимальный битрейт для трека"),
    ]
    .map(|(id, title, subtitle)| {
        let row = preferences_named(view, &format!("preferences-audio-quality-{id}-row"));
        let viewport = &view.page.widget;
        for text in [title, subtitle] {
            let label = mapped_label(&row, text)
                .unwrap_or_else(|| panic!("audio quality text {text:?} is missing"));
            let bounds = label.compute_bounds(viewport).unwrap();
            assert!(
                !label.layout().is_ellipsized()
                    && bounds.x() >= 0.0
                    && bounds.y() >= 0.0
                    && bounds.x() + bounds.width() <= viewport.width() as f32
                    && bounds.y() + bounds.height() <= viewport.height() as f32,
                "audio quality text {text:?} must fit in the viewport: {bounds:?}",
            );
        }
        row
    })
}

fn section(view: &PreferencesView, name: &str) -> gtk::ToggleButton {
    preferences_named(view, &format!("preferences-section-{name}"))
        .downcast()
        .unwrap()
}

fn assert_accent_palette_placement(view: &PreferencesView) {
    let palette = &view.personalization.color_row;
    let appearance = preferences_named(view, "preferences-group-appearance");
    let style = preferences_named(view, "preferences-group-interface-style");
    let content = appearance.parent().unwrap();
    let palette_bounds = palette.compute_bounds(&content).unwrap();
    let style_bounds = style.compute_bounds(&content).unwrap();
    assert!(
        palette_bounds.y() + palette_bounds.height() <= style_bounds.y(),
        "the accent palette and interface style groups must not overlap",
    );
    let picker = view.personalization.color.upcast_ref::<gtk::Widget>();
    for control in (0..6)
        .map(|index| {
            view.personalization
                .preset(index)
                .upcast_ref::<gtk::Widget>()
        })
        .chain(std::iter::once(picker))
    {
        let bounds = control.compute_bounds(palette).unwrap();
        assert!(
            control.is_mapped()
                && bounds.width() > 0.0
                && bounds.height() > 0.0
                && bounds.x() >= 0.0
                && bounds.y() >= 0.0
                && bounds.x() + bounds.width() <= palette.width() as f32 + 0.5
                && bounds.y() + bounds.height() <= palette.height() as f32 + 0.5,
            "accent control {} must be inside the palette: {bounds:?}",
            control.widget_name(),
        );
    }
}

fn assert_now_playing_order(container: &gtk::Widget, rows: &[gtk::Widget]) {
    let mut previous_bottom = None;
    for row in rows.iter().filter(|row| row.is_visible()) {
        let bounds = row.compute_bounds(container).unwrap();
        assert!(
            bounds.height() > 0.0
                && bounds.x() >= -1.0
                && bounds.x() + bounds.width() <= container.width() as f32 + 1.0,
            "{} must fit the settings column: {bounds:?}",
            row.widget_name()
        );
        if let Some(bottom) = previous_bottom {
            assert!(
                bounds.y() >= bottom + 7.0,
                "{} needs space below the previous control: {bounds:?}, previous bottom {bottom}",
                row.widget_name()
            );
        }
        previous_bottom = Some(bounds.y() + bounds.height());
    }
}

fn reveal_discord_group(view: &PreferencesView) {
    section(view, "integrations").set_active(true);
    pump_until(|| view.discord.is_mapped());
    let group = view
        .discord
        .ancestor(adw::PreferencesGroup::static_type())
        .unwrap();
    let scroller = group
        .ancestor(gtk::ScrolledWindow::static_type())
        .unwrap()
        .downcast::<gtk::ScrolledWindow>()
        .unwrap();
    let bounds = group.compute_bounds(&scroller).unwrap();
    let adjustment = scroller.vadjustment();
    let start = adjustment.value() + f64::from(bounds.y());
    adjustment.clamp_page(start, start + f64::from(bounds.height()));
    settle();
}

#[test]
#[ignore = "requires isolated Xvfb, xdotool and GTK; synthetic snapshots only"]
fn native_preferences_persistent_controls_snapshot_updates_and_cleanup() {
    if appearance_system_matrix() {
        return;
    }
    gtk::init().unwrap();
    adw::init().unwrap();
    crate::ui::style::install();
    let app = adw::Application::builder()
        .application_id("io.github.tracerxbrhd.Karin.PreferencesFixture")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>).unwrap();
    let window = adw::ApplicationWindow::builder()
        .application(&app)
        .title("Karin preferences synthetic fixture")
        .default_width(900)
        .default_height(650)
        .build();
    crate::ui::style::attach(&window);
    assert!(window.has_css_class("karin-style-system"));
    window.set_content(Some(&gtk::Box::new(gtk::Orientation::Vertical, 0)));
    let changes = Rc::new(RefCell::new(Vec::<Preferences>::new()));
    let clear = Rc::new(Cell::new(0));
    let retry = Rc::new(Cell::new(0));
    let stats = Rc::new(Cell::new(0));
    let cache_retry = Rc::new(Cell::new(0));
    let snapshot = Rc::new(RefCell::new(PreferencesSnapshot {
        values: Preferences {
            track_info_open: false,
            ..Preferences::default()
        },
        settings_ready: true,
        storage_supported: true,
        session_status: "Сохранённый вход можно проверить повторно.".into(),
        session_busy: false,
        can_retry_session: true,
        cache_stats: Some(CacheStats {
            bytes: 2 * MIB,
            entries: 3,
        }),
        cache_busy: false,
        can_retry_cache: false,
        message: None,
    }));
    let view_pointer = Rc::new(RefCell::new(std::rc::Weak::<PreferencesView>::new()));
    let reenter = Rc::new(Cell::new(false));
    let callbacks = PreferencesCallbacks {
        changed: Rc::new({
            let changes = Rc::clone(&changes);
            let pointer = Rc::clone(&view_pointer);
            let snapshot = Rc::clone(&snapshot);
            let reenter = Rc::clone(&reenter);
            move |values| {
                changes.borrow_mut().push(values.clone());
                if reenter.get() {
                    snapshot.borrow_mut().values = values;
                    if let Some(view) = pointer.borrow().upgrade() {
                        view.update(&snapshot.borrow());
                    }
                }
            }
        }),
        clear_cache: Rc::new({
            let clear = Rc::clone(&clear);
            move || clear.set(clear.get() + 1)
        }),
        retry_session: Rc::new({
            let retry = Rc::clone(&retry);
            move || retry.set(retry.get() + 1)
        }),
        retry_cache: Rc::new({
            let retry = Rc::clone(&cache_retry);
            move || retry.set(retry.get() + 1)
        }),
        reload_stats: Rc::new({
            let stats = Rc::clone(&stats);
            move || stats.set(stats.get() + 1)
        }),
    };
    let view = Rc::new(PreferencesView::new(&snapshot.borrow(), &callbacks));
    let discord_status = Rc::new(Cell::new(DiscordStatus::Waiting));
    view.watch_discord_status({
        let status = Rc::clone(&discord_status);
        move || status.get()
    });
    *view_pointer.borrow_mut() = Rc::downgrade(&view);
    assert!(
        changes.borrow().is_empty(),
        "initial render must not save settings"
    );
    assert!(view.remember.is_active());
    assert!(view.style_system.is_active());
    assert!(view.style_system.is_sensitive());
    assert!(!view.style_karin.is_active());
    assert!(!view.style_karin.is_sensitive());
    assert!(matches!(
        view.style_system.accessible_role(),
        gtk::AccessibleRole::Radio | gtk::AccessibleRole::Checkbox
    ));
    assert_eq!(
        view.style_system.accessible_role(),
        view.style_karin.accessible_role()
    );
    assert_eq!(view.cache_limit.value(), 2.0);
    assert_eq!(view.cache_limit_label.label(), "2 ГБ");
    assert_eq!(view.cache_limit.adjustment().lower(), 0.0);
    assert_eq!(view.cache_limit.adjustment().upper(), 5.0);
    assert_eq!(view.cache_limit.adjustment().step_increment(), 1.0);
    assert_eq!(
        view.cache_limit.accessible_role(),
        gtk::AccessibleRole::Slider
    );
    assert_eq!(
        view.cache_usage.subtitle().as_deref(),
        Some("2,0 МиБ · 3 записи")
    );
    window.present();
    view.present(&window);
    pump_until(|| view.dialog.is_mapped());
    assert!(section(&view, "general").is_active());
    assert_eq!(view.dialog.content_width(), 1020);
    assert_eq!(view.dialog.content_height(), 840);
    assert!(!view.discord.is_mapped());
    assert!(!view.system_style_row.is_mapped());
    let output = Command::new("xdotool")
        .args([
            "search",
            "--onlyvisible",
            "--name",
            "^Karin preferences synthetic fixture$",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let id = String::from_utf8(output.stdout).unwrap();
    let id = id.lines().next().unwrap();
    input(&["windowfocus", id]);
    let sidebar = preferences_named(&view, "preferences-navigation");
    let cache_jump = preferences_named(&view, "preferences-category-cache");
    let discord_jump = preferences_named(&view, "preferences-category-discord");
    let left_of_content = |content: &gtk::ScrolledWindow| {
        let sidebar = sidebar.compute_bounds(&window).unwrap();
        let content = content.compute_bounds(&window).unwrap();
        assert!(sidebar.x() + sidebar.width() <= content.x() + 1.0);
    };
    settle();
    capture(id, "preferences-seamless-medium");
    left_of_content(&view.page.widget);
    assert_audio_quality_readable(&view);
    assert!(
        cache_jump.is_mapped() && !discord_jump.is_mapped(),
        "only current categories show in the wide rail (dialog width {}, sidebar width {}, cache mapped {}, discord mapped {})",
        view.dialog.width(),
        sidebar.width(),
        cache_jump.is_mapped(),
        discord_jump.is_mapped(),
    );
    let switch = view
        .remember
        .activatable_widget()
        .expect("native remember switch");
    click(&window, id, &switch);
    pump_until(|| changes.borrow().len() == 1);
    assert!(!changes.borrow()[0].remember_login);
    assert!(!changes.borrow()[0].track_info_open);
    view.personalization.scheme.set_selected(2);
    assert_eq!(changes.borrow().len(), 2);
    assert_eq!(
        changes.borrow().last().unwrap().appearance,
        Appearance::Dark
    );
    assert!(!view.close_to_tray.is_active());
    let tray_switch = view.close_to_tray.activatable_widget().unwrap();
    click(&window, id, &tray_switch);
    pump_until(|| changes.borrow().last().unwrap().close_to_tray);
    click(&window, id, &tray_switch);
    pump_until(|| !changes.borrow().last().unwrap().close_to_tray);
    let general_branch = preferences_named(&view, "preferences-branch-general")
        .downcast::<gtk::Revealer>()
        .unwrap();
    let integrations_branch = preferences_named(&view, "preferences-branch-integrations")
        .downcast::<gtk::Revealer>()
        .unwrap();
    let full_general_height = general_branch.height();
    let heights = Rc::new(RefCell::new(Vec::new()));
    let record_height = sidebar.add_tick_callback({
        let general = general_branch.clone();
        let integrations = integrations_branch.clone();
        let heights = Rc::clone(&heights);
        move |_, _| {
            heights
                .borrow_mut()
                .push((general.height(), integrations.height()));
            glib::ControlFlow::Continue
        }
    });
    let gtk_settings = window.settings();
    gtk_settings.set_gtk_enable_animations(true);
    let integrations_tab = section(&view, "integrations");
    click(&window, id, &integrations_tab);
    pump_until(|| {
        integrations_branch.is_child_revealed()
            && !general_branch.is_child_revealed()
            && !cache_jump.is_mapped()
            && discord_jump.is_mapped()
            && view.discord.is_mapped()
    });
    record_height.remove();
    let full_integrations_height = integrations_branch.height();
    assert!(
        heights
            .borrow()
            .iter()
            .any(|(old, _)| *old > 0 && *old < full_general_height),
        "the outgoing categories collapse through intermediate heights"
    );
    assert!(
        heights
            .borrow()
            .iter()
            .any(|(_, new)| *new > 0 && *new < full_integrations_height),
        "the incoming categories expand through intermediate heights"
    );

    gtk_settings.set_gtk_enable_animations(false);
    section(&view, "general").set_active(true);
    assert!(general_branch.is_child_revealed());
    assert!(!integrations_branch.is_child_revealed());
    integrations_tab.set_active(true);
    assert!(!general_branch.is_child_revealed());
    assert!(integrations_branch.is_child_revealed());
    pump_until(|| discord_jump.is_mapped() && view.discord.is_mapped());
    assert!(!cache_jump.is_mapped());
    assert!(!view.close_to_tray.is_mapped());
    assert!(view.discord.is_active());
    assert_eq!(
        view.discord_status.subtitle().as_deref(),
        Some(DiscordStatus::Waiting.label())
    );
    let discord = view.discord.activatable_widget().unwrap();
    click(&window, id, &discord);
    pump_until(|| !changes.borrow().last().unwrap().discord_presence);
    click(&window, id, &discord);
    pump_until(|| changes.borrow().last().unwrap().discord_presence);
    for status in [
        DiscordStatus::Waiting,
        DiscordStatus::Connected,
        DiscordStatus::Unavailable,
        DiscordStatus::Failed,
        DiscordStatus::PrivateListening,
    ] {
        discord_status.set(status);
        pump_until(|| view.discord_status.subtitle().as_deref() == Some(status.label()));
        assert!(view.discord.is_active());
    }
    discord_status.set(DiscordStatus::Connected);
    pump_until(|| {
        view.discord_status.subtitle().as_deref() == Some(DiscordStatus::Connected.label())
    });
    reveal_discord_group(&view);
    capture(id, "preferences-discord-connected");
    click(&window, id, &discord);
    pump_until(|| !changes.borrow().last().unwrap().discord_presence);
    discord_status.set(DiscordStatus::Disabled);
    pump_until(|| {
        view.discord_status.subtitle().as_deref() == Some(DiscordStatus::Disabled.label())
    });
    click(&window, id, &section(&view, "general"));
    pump_until(|| view.page.widget.is_mapped() && cache_jump.is_mapped());
    let general_scroll = view.page.widget.vadjustment();
    let cache = preferences_named(&view, "preferences-group-cache");
    let highlight = "karin-preferences-jump-highlight";
    let recorded_positions = Rc::new(RefCell::new(Vec::new()));
    let record_position = general_scroll.connect_value_changed({
        let recorded_positions = Rc::clone(&recorded_positions);
        move |scroll| recorded_positions.borrow_mut().push(scroll.value())
    });
    let gtk_settings = window.settings();
    gtk_settings.set_gtk_enable_animations(true);
    general_scroll.set_value(0.0);
    recorded_positions.borrow_mut().clear();
    click(&window, id, &cache_jump);
    pump_until(|| {
        cache.has_css_class(highlight)
            && general_scroll.value() > 0.0
            && coordinates(&window, view.cache_limit.upcast_ref()).is_some()
    });
    let final_position = general_scroll.value();
    assert!(
        recorded_positions
            .borrow()
            .iter()
            .any(|position| { *position > 1.0 && *position < final_position - 1.0 }),
        "animated category navigation passes through intermediate scroll positions"
    );
    let focus = GtkWindowExt::focus(&window).unwrap();
    assert!(focus == cache || focus.is_ancestor(&cache));
    pump_until(|| !cache.has_css_class(highlight));

    general_scroll.set_value(0.0);
    cache_jump
        .clone()
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    pump_until(|| general_scroll.value() > 0.0 && general_scroll.value() < final_position);
    general_scroll.set_value(0.0);
    settle();
    assert_eq!(
        general_scroll.value(),
        0.0,
        "external scrolling cancels the jump"
    );
    assert!(!cache.has_css_class(highlight));

    gtk_settings.set_gtk_enable_animations(false);
    general_scroll.set_value(0.0);
    recorded_positions.borrow_mut().clear();
    click(&window, id, &cache_jump);
    pump_until(|| cache.has_css_class(highlight));
    let final_position = general_scroll.value();
    assert!(final_position > 0.0);
    assert!(
        recorded_positions
            .borrow()
            .iter()
            .all(|position| (*position - final_position).abs() < 1.01),
        "reduced motion goes straight to the category"
    );
    general_scroll.disconnect(record_position);
    // Exercise the real native Scale with keyboard input, not only set_value.
    assert!(view.cache_limit.grab_focus());
    input(&["key", "End"]);
    pump_until(|| changes.borrow().last().unwrap().cache_limit == CacheLimit::Unlimited);
    assert_eq!(view.cache_limit.value(), 5.0);
    assert_eq!(view.cache_limit_label.label(), "Без ограничений");
    input(&["key", "Home"]);
    pump_until(|| changes.borrow().last().unwrap().cache_limit == CacheLimit::MiB500);
    input(&["key", "Right"]);
    pump_until(|| changes.borrow().last().unwrap().cache_limit == CacheLimit::GiB1);
    // A real pointer activation hits the Scale's native slider surface. This
    // exact target uses the same clipping and two-frame checks as other controls.
    click(&window, id, &view.cache_limit);
    assert_eq!(view.cache_limit.value().fract(), 0.0);
    // Show the full cache group in the proof captures, including ticks, usage
    // and Clear, instead of accepting only the Scale's visible center.
    let cache_scroller = view
        .cache_limit
        .ancestor(gtk::ScrolledWindow::static_type())
        .unwrap()
        .downcast::<gtk::ScrolledWindow>()
        .unwrap();
    let cache_adjustment = cache_scroller.vadjustment();
    cache_adjustment.set_value(cache_adjustment.upper() - cache_adjustment.page_size());
    pump_until(|| {
        view.cache_limit
            .compute_bounds(&cache_scroller)
            .is_some_and(|bounds| {
                bounds.y() >= 0.0 && bounds.y() + bounds.height() <= cache_scroller.height() as f32
            })
    });
    for limit in CacheLimit::ALL {
        view.cache_limit.set_value(f64::from(limit.index()));
        assert_eq!(view.cache_limit_label.label(), limit.label());
        assert_eq!(changes.borrow().last().unwrap().cache_limit, limit);
        capture(id, &format!("preferences-unified-limit-{}", limit.index()));
    }
    let count_before_fraction = changes.borrow().len();
    view.cache_limit.set_value(3.4);
    assert_eq!(view.cache_limit.value(), 3.0);
    assert_eq!(
        changes.borrow().last().unwrap().cache_limit,
        CacheLimit::GiB3
    );
    assert!(changes.borrow().len() <= count_before_fraction + 1);
    click(&window, id, &view.cache_clear);
    pump_until(|| clear.get() > 0);
    assert_eq!(clear.get(), 1);
    view.cache_refresh.grab_focus();
    input(&["key", "Return"]);
    pump_until(|| stats.get() == 1);
    click(&window, id, &view.session_retry);
    pump_until(|| retry.get() > 0);
    assert_eq!(retry.get(), 1);

    let count = changes.borrow().len();
    {
        let mut next = snapshot.borrow_mut();
        next.values.cache_enabled = false;
        next.values.appearance = Appearance::Light;
        next.values.cache_limit = CacheLimit::MiB500;
        next.cache_stats = Some(CacheStats::default());
    }
    view.update(&snapshot.borrow());
    assert_eq!(
        changes.borrow().len(),
        count,
        "snapshot updates must not dispatch callbacks"
    );
    assert!(view.cache_enabled.subtitle().unwrap().contains("остаются"));
    assert_eq!(
        view.cache_usage.subtitle().as_deref(),
        Some("0 Б · 0 записей")
    );
    window.set_default_size(420, 720);
    // Resize is acknowledged asynchronously by GTK/X11, especially at 2x
    // while another native fixture is rendering. Wait for the existing
    // compact-width gate instead of sampling after a fixed 150 ms sleep.
    pump_until(|| window.width() <= 444);
    assert!(window.width() <= 444);
    assert!(view.cache_limit.grab_focus());
    pump_until(|| coordinates(&window, view.cache_limit.upcast_ref()).is_some());
    let bounds = view.cache_limit.compute_bounds(&window).unwrap();
    assert!(bounds.x() >= 0.0 && bounds.x() + bounds.width() <= window.width() as f32);
    assert_eq!(view.cache_limit.value(), 0.0);
    capture(id, "preferences-seamless-compact");
    reveal_discord_group(&view);
    pump_until(|| coordinates(&window, &discord).is_some());
    capture(id, "preferences-discord-compact");
    window.set_default_size(1440, 900);
    pump_until(|| window.width() >= 1400);
    section(&view, "general").set_active(true);
    pump_until(|| view.page.widget.is_mapped());
    assert!(view.cache_limit.grab_focus());
    pump_until(|| coordinates(&window, view.cache_limit.upcast_ref()).is_some());
    capture(id, "preferences-seamless-wide");
    snapshot.borrow_mut().session_busy = true;
    view.update(&snapshot.borrow());
    assert!(
        view.personalization.scheme.row.is_sensitive(),
        "ordinary session work must not freeze unrelated settings"
    );
    assert!(view.cache_clear.is_sensitive());
    assert!(!view.remember.is_sensitive());
    {
        let mut next = snapshot.borrow_mut();
        next.session_busy = true;
        next.settings_ready = false;
    }
    view.update(&snapshot.borrow());
    assert!(!view.personalization.scheme.row.is_sensitive());
    assert!(!view.style_system.is_sensitive());
    assert!(!view.close_to_tray.is_sensitive());
    assert!(!view.remember.is_sensitive());
    assert!(!view.cache_clear.is_sensitive());
    view.session_retry.emit_clicked();
    view.cache_clear.emit_clicked();
    view.cache_refresh.emit_clicked();
    view.personalization.scheme.set_selected(0);
    assert_eq!(changes.borrow().len(), count);
    assert_eq!(retry.get(), 1);
    assert_eq!(clear.get(), 1);
    assert_eq!(stats.get(), 1);
    capture(id, "preferences-seamless-session-busy");
    {
        let mut next = snapshot.borrow_mut();
        next.session_busy = false;
        next.settings_ready = true;
        next.cache_busy = true;
        next.message = Some("Обновляем данные кеша…".into());
    }
    view.update(&snapshot.borrow());
    assert!(
        view.cache_enabled.is_sensitive(),
        "cache off remains available during work"
    );
    assert!(
        view.cache_limit.is_sensitive(),
        "quota gestures coalesce while work is running"
    );
    assert!(!view.cache_clear.is_sensitive());
    assert!(view.personalization.scheme.row.is_sensitive());
    capture(id, "preferences-seamless-cache-busy");
    {
        let mut next = snapshot.borrow_mut();
        next.cache_busy = false;
        next.message = None;
    }
    view.update(&snapshot.borrow());
    window.set_default_size(420, 720);
    settle();
    assert!(view.cache_clear.grab_focus());
    settle();
    snapshot.borrow_mut().message =
        Some("Не удалось полностью очистить кеш. Повторите попытку.".into());
    snapshot.borrow_mut().can_retry_cache = true;
    view.update(&snapshot.borrow());
    pump_until(|| {
        view.operation_status.has_focus()
            && view
                .operation_status
                .compute_bounds(&window)
                .is_some_and(|bounds| {
                    bounds.y() >= 0.0 && bounds.y() + bounds.height() <= window.height() as f32
                })
    });
    let bounds = view
        .operation_status
        .compute_bounds(&window)
        .expect("inline operation status");
    assert!(bounds.y() >= 0.0 && bounds.y() + bounds.height() <= window.height() as f32);
    assert!(
        view.operation_status
            .subtitle()
            .unwrap()
            .contains("Не удалось")
    );
    assert!(view.cache_retry.is_visible());
    click(&window, id, &view.cache_retry);
    pump_until(|| cache_retry.get() == 1);
    capture(id, "preferences-seamless-compact-operation-error");
    assert!(view.cache_clear.grab_focus());
    settle();
    for _ in 0..3 {
        view.update(&snapshot.borrow());
        settle();
        assert!(
            view.cache_clear.has_focus(),
            "unchanged periodic status must not steal focus"
        );
    }
    snapshot.borrow_mut().message =
        Some("Настройки не сохранены. Изменения действуют в этом запуске.".into());
    view.update(&snapshot.borrow());
    pump_until(|| view.operation_status.has_focus());
    capture(id, "preferences-seamless-compact-save-error");
    {
        let mut next = snapshot.borrow_mut();
        next.cache_busy = false;
        next.storage_supported = false;
        next.can_retry_session = true;
        next.session_status = "Защищённое хранилище сейчас недоступно.".into();
        next.message = Some("Не удалось выполнить очистку. Повторите попытку.".into());
    }
    // A new inline error reveals itself from an idle callback. A screenshot
    // happens to drain that callback, but a no-capture run must acknowledge it
    // explicitly before beginning the next independent focus/scroll scenario.
    assert!(view.cache_clear.grab_focus());
    assert!(!view.operation_status.has_focus());
    view.update(&snapshot.borrow());
    pump_until(|| view.operation_status.has_focus());
    assert!(view.remember.is_active());
    assert!(view.remember.is_sensitive());
    assert!(view.session_retry.is_visible());
    assert_eq!(changes.borrow().len(), count);
    capture(id, "preferences-seamless-unavailable");
    let switch = view
        .remember
        .activatable_widget()
        .expect("native remember switch");
    // The unified cache group is shorter than the former two-quota layout.
    // The standard 420×720 case above now legitimately shows this switch even
    // at the bottom. Use a separate smaller native viewport to establish the
    // original clipped-target precondition, keeping its actual hit/focus gates.
    window.set_default_size(420, 520);
    pump_until(|| window.height() <= 544);
    // Scroll to the bottom while the row already owns focus. Reasserting focus
    // alone must not substitute for bringing this real pointer target back.
    assert!(view.remember.grab_focus());
    let scroller = switch
        .ancestor(gtk::ScrolledWindow::static_type())
        .expect("preferences viewport")
        .downcast::<gtk::ScrolledWindow>()
        .unwrap();
    let adjustment = scroller.vadjustment();
    assert!(adjustment.upper() > adjustment.page_size());
    adjustment.set_value(adjustment.upper() - adjustment.page_size());
    pump_until(|| {
        coordinates(&window, &switch).is_none()
            && coordinates(&window, view.cache_clear.upcast_ref()).is_some()
    });
    assert!(coordinates(&window, &switch).is_none());
    assert!(view.remember.has_focus());
    eprintln!("Karin synthetic preferences regression: clipped remember switch");
    click(&window, id, &switch);
    pump_until(|| changes.borrow().len() == count + 1);
    assert!(!changes.borrow().last().unwrap().remember_login);
    assert!(!view.remember.is_active());
    assert!(!view.remember.is_sensitive());
    view.remember.set_active(true);
    assert!(
        !view.remember.is_active(),
        "unsupported store cannot enable remembering"
    );
    assert_eq!(changes.borrow().len(), count + 1);
    {
        let mut next = snapshot.borrow_mut();
        next.settings_ready = false;
        next.session_busy = false;
        next.can_retry_session = true;
        next.session_status = "Каталог настроек пока недоступен.".into();
    }
    view.update(&snapshot.borrow());
    assert!(!view.personalization.scheme.row.is_sensitive());
    assert!(
        view.session_retry.is_sensitive(),
        "typed setup Retry remains available while editable settings are frozen"
    );
    click(&window, id, &view.session_retry);
    pump_until(|| retry.get() == 2);
    {
        let mut next = snapshot.borrow_mut();
        next.settings_ready = true;
        next.storage_supported = true;
        next.can_retry_session = false;
        next.values.remember_login = true;
        next.message = None;
    }
    view.update(&snapshot.borrow());
    assert!(!view.session_retry.is_visible());
    reenter.set(true);
    view.personalization.scheme.set_selected(2);
    assert_eq!(
        changes.borrow().len(),
        count + 2,
        "reentrant update must not loop"
    );
    // A persisted future design is an explicit fallback, not a fake active
    // theme. A real keyboard activation confirms System exactly once and
    // preserves the independent color, auth/barrier, pane and cache choices.
    {
        let mut next = snapshot.borrow_mut();
        next.values.ui_style = UiStyle::Karin;
        next.values.forget_pending = true;
        next.values.cache_limit = CacheLimit::GiB4;
        next.values.track_info_open = false;
    }
    view.update(&snapshot.borrow());
    assert_eq!(changes.borrow().len(), count + 2);
    section(&view, "personalization").set_active(true);
    pump_until(|| view.system_style_row.is_mapped());
    assert!(view.style_system.is_active());
    assert!(!view.style_karin.is_active());
    assert!(!view.style_karin.is_sensitive());
    assert!(
        view.system_style_row
            .subtitle()
            .unwrap()
            .contains("пока недоступен")
    );
    click(&window, id, &view.system_style_row);
    pump_until(|| changes.borrow().len() == count + 3);
    let confirmed = changes.borrow().last().unwrap().clone();
    let mut expected = snapshot.borrow().values.clone();
    expected.ui_style = UiStyle::System;
    assert_eq!(confirmed, expected);
    assert!(view.style_system.grab_focus());
    input(&["key", "--window", id, "space"]);
    settle();
    assert_eq!(
        changes.borrow().len(),
        count + 3,
        "already selected native radio is idempotent"
    );
    // Independent color changes preserve System and the nonvisual choices,
    // including during a reentrant render of the real preferences dialog.
    let before_color = changes.borrow().len();
    let mut expected = snapshot.borrow().values.clone();
    view.personalization.scheme.set_selected(1);
    expected.appearance = Appearance::Light;
    assert_eq!(changes.borrow().last(), Some(&expected));
    assert_eq!(changes.borrow().len(), before_color + 1);
    assert!(view.style_system.is_active());
    assert!(!view.style_karin.is_active());
    assert!(!view.style_karin.is_sensitive());
    click(&window, id, &view.system_style_row);
    settle();
    assert_eq!(changes.borrow().len(), before_color + 1);
    assert_eq!(snapshot.borrow().values, expected);
    section(&view, "personalization").set_active(true);
    pump_until(|| view.personalization.page.widget.is_mapped());
    capture(id, "preferences-personalization-narrow");
    window.set_default_size(1200, 960);
    pump_until(|| window.width() >= 1160 && window.height() >= 920);
    left_of_content(&view.personalization.page.widget);
    let wave_button = preferences_named(&view, "preferences-visualization-wave");
    let spectrum_button = preferences_named(&view, "preferences-visualization-spectrum");
    let off = preferences_named(&view, "preferences-visualization-off");
    let player_jump = preferences_named(&view, "preferences-category-now-playing");
    let player_group = preferences_named(&view, "preferences-group-now-playing");
    let player_controls = preferences_named(&view, "preferences-now-playing-controls");
    let mini_visualization = preferences_named(&view, "preferences-mini-visualization")
        .downcast::<adw::SwitchRow>()
        .unwrap();
    let player_rows = [
        preferences_named(&view, "preferences-now-playing-background"),
        preferences_named(&view, "preferences-now-playing-visualization"),
        mini_visualization.clone().upcast(),
        preferences_named(&view, "preferences-now-playing-layout"),
    ];
    let scroll = view.personalization.page.widget.vadjustment();
    scroll.set_value(0.0);
    let sampled_frames = Rc::new(Cell::new(0));
    let scroll_watch = scroll.connect_value_changed({
        let control = player_controls.clone();
        let rows = player_rows.clone();
        let sampled_frames = sampled_frames.clone();
        move |_| {
            if rows
                .iter()
                .filter(|widget| widget.is_visible())
                .all(|widget| widget.height() > 0)
            {
                assert_now_playing_order(&control, &rows);
                sampled_frames.set(sampled_frames.get() + 1);
            }
        }
    });
    let animations = window.settings().is_gtk_enable_animations();
    window.settings().set_gtk_enable_animations(true);
    click(&window, id, &player_jump);
    pump_until(|| {
        player_group.has_css_class(highlight) && coordinates(&window, &wave_button).is_some()
    });
    scroll.disconnect(scroll_watch);
    window.settings().set_gtk_enable_animations(animations);
    assert!(
        sampled_frames.get() > 1,
        "check order across the animated scroll"
    );
    assert_now_playing_order(&player_controls, &player_rows);
    use crate::settings::NowPlayingVisualization::{Off, Spectrum, Wave};
    let before_choice = changes.borrow().len();
    let prior = snapshot.borrow().values.personalization;
    for (index, (choice, widget)) in [
        (Off, &off),
        (Wave, &wave_button),
        (Spectrum, &spectrum_button),
    ]
    .iter()
    .cycle()
    .skip(prior.now_playing_visualization as usize + 1)
    .take(3)
    .enumerate()
    {
        click(&window, id, *widget);
        pump_until(|| changes.borrow().len() == before_choice + index + 1);
        let value = changes.borrow().last().unwrap().personalization;
        assert_eq!(value.now_playing_visualization, *choice);
        assert_eq!(value.now_playing_background, prior.now_playing_background);
        assert_eq!(mini_visualization.is_sensitive(), *choice != Off);
    }
    assert!(!mini_visualization.is_active());
    assert_eq!(
        mini_visualization.is_sensitive(),
        prior.now_playing_visualization != Off,
    );
    if prior.now_playing_visualization != Wave {
        click(&window, id, &wave_button);
    }
    pump_until(|| mini_visualization.is_mapped() && mini_visualization.is_sensitive());
    assert_now_playing_order(&player_controls, &player_rows);
    click(
        &window,
        id,
        &mini_visualization.activatable_widget().unwrap(),
    );
    pump_until(|| {
        snapshot
            .borrow()
            .values
            .personalization
            .mini_player_visualization
    });
    assert!(mini_visualization.grab_focus());
    input(&["key", "space"]);
    pump_until(|| {
        !snapshot
            .borrow()
            .values
            .personalization
            .mini_player_visualization
    });
    input(&["key", "space"]);
    pump_until(|| {
        snapshot
            .borrow()
            .values
            .personalization
            .mini_player_visualization
    });
    click(&window, id, &spectrum_button);
    assert!(mini_visualization.is_active() && mini_visualization.is_sensitive());
    click(&window, id, &off);
    pump_until(|| !mini_visualization.is_sensitive());
    assert!(mini_visualization.is_active());
    let design_changes = changes.borrow().len();
    capture(id, "preferences-personalization");
    let appearance_jump = preferences_named(&view, "preferences-category-appearance");
    let appearance_group = preferences_named(&view, "preferences-group-appearance");
    click(&window, id, &appearance_jump);
    pump_until(|| {
        // The jump targets the group, whose header must be visible. GTK's
        // focus scroll and center-point picking within the first preview
        // button are independent from a successful category jump.
        appearance_group.has_css_class(highlight)
            && appearance_group
                .compute_bounds(&view.personalization.page.widget)
                .is_some_and(|bounds| (-1.0..64.0).contains(&bounds.y()))
    });
    assert!(!view.personalization.color_row.is_visible());
    click(&window, id, view.personalization.accent.button(2));
    pump_until(|| view.personalization.color_row.is_mapped());
    assert_accent_palette_placement(&view);
    assert_eq!(
        changes.borrow().last().unwrap().personalization.accent_mode,
        crate::settings::AccentMode::Custom
    );
    let pink_preset = view.personalization.preset(4);
    pump_until(|| pink_preset.is_mapped() && pink_preset.width() > 0 && pink_preset.height() > 0);
    assert!(pink_preset.grab_focus());
    // The swatch row was just inserted by the Custom selection. After GTK
    // transfers focus, position the swatch well inside the real viewport
    // rather than relying on a center hit at the clipped scroll boundary.
    let scroll_area = &view.personalization.page.widget;
    let bounds = pink_preset.compute_bounds(scroll_area).unwrap();
    let position = scroll.value() + f64::from(bounds.y() + bounds.height() / 2.0);
    let maximum = (scroll.upper() - scroll.page_size()).max(scroll.lower());
    scroll.set_value((position - scroll.page_size() / 2.0).clamp(scroll.lower(), maximum));
    click(&window, id, pink_preset);
    assert!(pink_preset.is_active());
    assert_eq!(
        changes
            .borrow()
            .last()
            .unwrap()
            .personalization
            .custom_accent,
        crate::settings::AccentColor::new(0xc1, 0x4d, 0x79)
    );
    // The native dialog button emits the same property notification after
    // a user selects an arbitrary opaque color.
    view.personalization
        .color
        .set_rgba(&gtk::gdk::RGBA::new(0.2, 0.4, 0.6, 1.0));
    assert_eq!(
        changes
            .borrow()
            .last()
            .unwrap()
            .personalization
            .custom_accent
            .channels(),
        [51, 102, 153]
    );
    capture(id, "preferences-personalization-custom");
    click(&window, id, &view.personalization.reset);
    pump_until(|| changes.borrow().len() == design_changes + 4);
    let mut expected = expected.clone();
    expected.reset_appearance();
    assert_eq!(changes.borrow().last(), Some(&expected));
    assert_eq!(view.personalization.scheme.selected(), 0);
    assert!(!view.personalization.reset.is_sensitive());

    let background = &view.personalization.background;
    assert!(background.button(3).is_mapped());
    assert!(background.button(2).grab_focus());
    pump_until(|| coordinates(&window, background.button(2).upcast_ref()).is_some());
    let rows = [0, 1, 2, 3].map(|index| {
        background
            .button(index)
            .compute_bounds(&background.row)
            .unwrap()
            .y()
    });
    capture(id, "preferences-background-previews");
    assert!(
        rows.iter().all(|row| *row == rows[0]),
        "four background options must fit in one row in the wide settings: {rows:?}"
    );

    let navigation = &view.personalization.navigation;
    let labels = &view.personalization.labels;
    let before_navigation = changes.borrow().len();
    assert!(navigation.button(1).is_mapped());
    assert!(labels.button(1).is_mapped());
    assert_eq!(navigation.selected(), 0);
    let left = navigation.button(1);
    click(&window, id, left);
    pump_until(|| left.is_active() && changes.borrow().len() == before_navigation + 1);
    click(&window, id, left);
    assert!(left.is_active());
    assert_eq!(changes.borrow().len(), before_navigation + 1);
    capture(id, "preferences-navigation-previews-wide");
    let right = navigation.button(2);
    assert!(right.grab_focus());
    input(&["key", "space"]);
    pump_until(|| right.is_active() && changes.borrow().len() == before_navigation + 2);
    assert!(!left.is_active());
    assert_eq!(
        changes
            .borrow()
            .last()
            .unwrap()
            .personalization
            .navigation_position,
        crate::settings::NavigationPosition::Right
    );

    assert!(labels.button(1).grab_focus());
    pump_until(|| coordinates(&window, labels.button(1).upcast_ref()).is_some());
    assert!(right.is_active() && right.is_mapped());
    assert!(background.button(3).is_mapped());
    let rows = [0, 1, 2].map(|index| {
        labels
            .button(index)
            .compute_bounds(&labels.row)
            .unwrap()
            .y()
    });
    assert!(rows.iter().all(|row| *row == rows[0]));
    capture(id, "preferences-navigation-labels");

    assert!(player_jump.grab_focus());
    let personalization_tab = section(&view, "personalization");
    window.set_default_size(420, 720);
    pump_until(|| {
        window.width() <= 444 && !player_jump.is_mapped() && personalization_tab.has_focus()
    });
    let narrow_snapshot = snapshot.borrow().clone();
    assert!(!view.personalization.color_row.is_visible());
    let mut custom_snapshot = narrow_snapshot.clone();
    custom_snapshot.values.personalization.accent_mode = crate::settings::AccentMode::Custom;
    view.update(&custom_snapshot);
    pump_until(|| view.personalization.color_row.is_mapped());
    settle();
    assert_accent_palette_placement(&view);
    view.update(&narrow_snapshot);
    assert!(!view.personalization.color_row.is_visible());
    assert!(right.grab_focus());
    pump_until(|| coordinates(&window, right.upcast_ref()).is_some());
    capture(id, "preferences-navigation-previews-compact");
    left_of_content(&view.personalization.page.widget);
    assert!(!player_jump.is_mapped());
    let compact = preferences_named(&view, "preferences-categories-personalization");
    assert!(compact.is_mapped());
    click(&window, id, &compact);
    let compact_jump = preferences_named(&view, "preferences-compact-category-now-playing");
    pump_until(|| compact_jump.is_mapped());
    click(&window, id, &compact_jump);
    let now_playing_group = preferences_named(&view, "preferences-group-now-playing");
    pump_until(|| {
        !compact_jump.is_mapped()
            && now_playing_group.has_css_class(highlight)
            && coordinates(
                &window,
                view.personalization.background.button(0).upcast_ref(),
            )
            .is_some()
    });
    assert_eq!(changes.borrow().len(), before_navigation + 2);
    assert_now_playing_order(&player_controls, &player_rows);
    click(&window, id, &wave_button);
    pump_until(|| mini_visualization.is_mapped() && mini_visualization.is_sensitive());
    assert_now_playing_order(&player_controls, &player_rows);

    click(&window, id, &section(&view, "general"));
    pump_until(|| view.page.widget.is_mapped());
    let before_external = changes.borrow().len();
    assert!(!view.external_lyrics.is_active());
    let external_switch = view.external_lyrics.activatable_widget().unwrap();
    click(&window, id, &external_switch);
    pump_until(|| changes.borrow().len() == before_external + 1);
    assert!(changes.borrow().last().unwrap().lyrics_external_auto);
    click(&window, id, &external_switch);
    pump_until(|| changes.borrow().len() == before_external + 2);
    assert!(!changes.borrow().last().unwrap().lyrics_external_auto);

    let compact_general = preferences_named(&view, "preferences-categories-general");
    click(&window, id, &compact_general);
    let quality_jump = preferences_named(&view, "preferences-compact-category-playback");
    pump_until(|| quality_jump.is_mapped());
    click(&window, id, &quality_jump);
    pump_until(|| {
        !quality_jump.is_mapped() && view.audio_quality.iter().all(|button| button.is_mapped())
    });
    let quality_rows = assert_audio_quality_readable(&view);
    capture(id, "preferences-audio-quality-compact");
    let active_quality = || {
        view.audio_quality
            .iter()
            .map(|button| button.is_active())
            .collect::<Vec<_>>()
    };
    assert_eq!(active_quality(), [false, false, true]);
    for (offset, quality) in AudioQuality::ALL.into_iter().enumerate() {
        let index = quality.index() as usize;
        click(&window, id, &quality_rows[index]);
        pump_until(|| view.audio_quality[index].is_active());
        assert_eq!(
            active_quality(),
            AudioQuality::ALL.map(|value| value == quality)
        );
        assert_eq!(changes.borrow().len(), before_external + 3 + offset);
        assert_eq!(changes.borrow().last().unwrap().audio_quality, quality);
    }
    click(&window, id, &quality_rows[2]);
    assert_eq!(active_quality(), [false, false, true]);
    assert_eq!(changes.borrow().len(), before_external + 5);
    input(&["key", "Escape"]);
    pump_until(|| !view.dialog.is_mapped());
    window.close();
    let weak = view.dialog.downgrade();
    drop(view);
    drop(window);
    pump_until(|| weak.upgrade().is_none());
}
