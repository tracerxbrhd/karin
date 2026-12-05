// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use crate::i18n::tr;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Section {
    Home,
    Discovery,
    Playlists,
    Search,
}

impl Section {
    pub(super) const ALL: [Self; 4] = [Self::Home, Self::Discovery, Self::Playlists, Self::Search];

    pub(super) fn from_route(route: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|section| route == section.route() || route == section.page_name())
    }

    pub(super) fn is_status_route(route: &str) -> bool {
        Self::from_route(route).is_some_and(|section| route == section.page_name())
    }

    pub(super) const fn route(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Discovery => "discovery",
            Self::Playlists => "playlists",
            Self::Search => "search",
        }
    }

    pub(super) const fn page_name(self) -> &'static str {
        match self {
            Self::Home => "offline-home",
            Self::Discovery => "offline-discovery",
            Self::Playlists => "offline-playlists",
            Self::Search => "offline-search",
        }
    }
}

#[derive(Clone)]
pub(super) struct Page {
    description: gtk::Label,
    retry: gtk::Button,
    library: gtk::Button,
    section: Section,
}

impl Page {
    pub(super) fn new(stack: &gtk::Stack, section: Section) -> Self {
        let widget = adw::Clamp::builder()
            .maximum_size(360)
            .tightening_threshold(300)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .build();
        widget.set_widget_name(section.page_name());
        widget.add_css_class("music-offline-page");
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let title = text(tr!("Офлайн-режим", "Offline Mode"), "title-1");
        title.set_xalign(0.5);
        title.set_accessible_role(gtk::AccessibleRole::Heading);
        title.update_property(&[gtk::accessible::Property::Level(1)]);
        let description = text("", "dim-label");
        description.set_xalign(0.5);
        description.set_justify(gtk::Justification::Center);
        let retry = gtk::Button::new();
        retry.set_widget_name("music-offline-retry");
        retry.set_halign(gtk::Align::Center);
        let library = gtk::Button::with_label(if section == Section::Playlists {
            tr!("Сохранённые плейлисты", "Saved Playlists")
        } else {
            tr!("Моя коллекция", "My Collection")
        });
        library.set_widget_name("music-offline-library");
        library.set_halign(gtk::Align::Center);
        library.add_css_class("flat");
        content.append(&skull());
        content.append(&title);
        content.append(&description);
        content.append(&retry);
        content.append(&library);
        widget.set_child(Some(&content));
        stack.add_named(&widget, Some(section.page_name()));
        Self {
            description,
            retry,
            library,
            section,
        }
    }

    pub(super) fn bind(&self, controller: &Rc<Controller>) {
        let weak = Rc::downgrade(controller);
        self.retry.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.retry_offline_session_manually();
            }
        });
        let section = self.section;
        let weak = Rc::downgrade(controller);
        self.library.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade() {
                if section == Section::Playlists {
                    this.open_offline_playlists(button);
                } else {
                    this.navigate_music_section("collection");
                }
            }
        });
    }

    pub(super) fn update(&self, login: bool, checking: bool) {
        self.description.set_text(if login {
            tr!("Чтобы вернуться в Яндекс Музыку, войдите снова. Сохранённые треки доступны в «Моей коллекции».", "Sign in again to return to Yandex Music. Saved tracks are available in My Collection.")
        } else {
            tr!("Karin проверяет подключение автоматически. Сохранённые треки доступны в «Моей коллекции».", "Karin checks your connection automatically. Saved tracks are available in My Collection.")
        });
        self.retry.set_label(if login {
            tr!("Войти", "Sign In")
        } else if checking {
            tr!("Проверяем подключение…", "Checking connection…")
        } else {
            tr!("Проверить подключение", "Check Connection")
        });
        self.retry.set_sensitive(!checking);
    }
}

fn skull() -> gtk::DrawingArea {
    let drawing = gtk::DrawingArea::new();
    drawing.set_content_width(112);
    drawing.set_content_height(112);
    drawing.set_widget_name("music-offline-skull");
    drawing.set_halign(gtk::Align::Center);
    drawing.set_can_target(false);
    drawing.add_css_class("music-offline-skull");
    let phase = Rc::new(Cell::new(0.0));
    drawing.set_draw_func({
        let phase = phase.clone();
        move |widget, context, width, height| {
            draw_skull(widget, context, width, height, phase.get())
        }
    });
    let tick: RefCell<Option<gtk::TickCallbackId>> = RefCell::new(None);
    let sync = Rc::new(move |widget: &gtk::DrawingArea, mapped: bool| {
        let mut tick = tick.borrow_mut();
        if mapped
            && widget.settings().is_gtk_enable_animations()
            && !adw::StyleManager::for_display(&widget.display()).is_high_contrast()
        {
            if tick.is_none() {
                let phase = phase.clone();
                let last = Cell::new(0);
                let start = Cell::new(None);
                *tick = Some(widget.add_tick_callback(move |widget, clock| {
                    let now = clock.frame_time();
                    if now - last.get() >= 33_333 {
                        let start = start.get().unwrap_or_else(|| {
                            start.set(Some(now));
                            now
                        });
                        last.set(now);
                        phase.set(((now - start) % 4_000_000) as f64 / 4_000_000.0);
                        widget.queue_draw();
                    }
                    glib::ControlFlow::Continue
                }));
            }
        } else if let Some(tick) = tick.take() {
            tick.remove();
            phase.set(0.0);
            widget.queue_draw();
        }
    });
    drawing.connect_map({
        let sync = sync.clone();
        move |widget| sync(widget, true)
    });
    drawing.connect_unmap({
        let sync = sync.clone();
        move |widget| sync(widget, false)
    });
    let settings = drawing.settings();
    let contrast = adw::StyleManager::for_display(&drawing.display());
    let weak = drawing.downgrade();
    let motion_watch = settings.connect_gtk_enable_animations_notify({
        let sync = sync.clone();
        let weak = weak.clone();
        move |_| {
            if let Some(drawing) = weak.upgrade() {
                sync(&drawing, drawing.is_mapped());
            }
        }
    });
    let contrast_watch = contrast.connect_high_contrast_notify(move |_| {
        if let Some(drawing) = weak.upgrade() {
            sync(&drawing, drawing.is_mapped());
        }
    });
    drawing.connect_destroy({
        let watches = RefCell::new(Some((motion_watch, contrast_watch)));
        move |_| {
            if let Some((motion, high_contrast)) = watches.borrow_mut().take() {
                settings.disconnect(motion);
                contrast.disconnect(high_contrast);
            }
        }
    });
    drawing
}

fn draw_skull(
    widget: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    width: i32,
    height: i32,
    phase: f64,
) {
    use std::f64::consts::TAU;

    let scale = f64::from(width.min(height)) / 112.0;
    let lift = (TAU * phase).sin();
    let color = widget.color();
    let set_color = |alpha| {
        cr.set_source_rgba(
            color.red().into(),
            color.green().into(),
            color.blue().into(),
            alpha,
        );
    };
    cr.translate(f64::from(width) / 2.0, f64::from(height) / 2.0);
    cr.scale(scale, scale);
    set_color(0.10);
    cr.arc(0.0, 0.0, 48.0, 0.0, TAU);
    let _ = cr.fill();
    set_color(0.42);
    cr.set_line_width(1.0);
    cr.arc(0.0, 0.0, 47.5, 0.0, TAU);
    let _ = cr.stroke();
    cr.translate(0.0, -4.0 * lift);
    set_color(1.0);
    cr.set_line_width(3.0);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.move_to(0.0, -27.0);
    cr.curve_to(-16.0, -27.0, -27.0, -17.0, -27.0, -3.0);
    cr.curve_to(-27.0, 8.0, -20.0, 13.0, -13.0, 14.0);
    cr.line_to(-13.0, 22.0);
    cr.curve_to(-13.0, 25.0, -11.0, 27.0, -8.0, 27.0);
    cr.line_to(8.0, 27.0);
    cr.curve_to(11.0, 27.0, 13.0, 25.0, 13.0, 22.0);
    cr.line_to(13.0, 14.0);
    cr.curve_to(20.0, 13.0, 27.0, 8.0, 27.0, -3.0);
    cr.curve_to(27.0, -17.0, 16.0, -27.0, 0.0, -27.0);
    cr.close_path();
    let _ = cr.stroke();
    let eye_height = (32.0 * (phase - 0.62).abs()).clamp(0.20, 1.0);
    for x in [-10.0, 10.0] {
        let _ = cr.save();
        cr.translate(x, -5.0);
        cr.scale(1.0, eye_height);
        cr.arc(0.0, 0.0, 4.5, 0.0, TAU);
        let _ = cr.fill();
        let _ = cr.restore();
    }
    cr.set_line_width(2.5);
    cr.move_to(0.0, 5.0);
    cr.line_to(0.0, 8.0);
    for x in [-5.0, 5.0] {
        cr.move_to(x, 21.0);
        cr.line_to(x, 26.0);
    }
    let _ = cr.stroke();
}
