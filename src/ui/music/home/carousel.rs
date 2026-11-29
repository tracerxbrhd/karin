// SPDX-License-Identifier: GPL-3.0-or-later
//! Account-scoped catalog recommendations in a looping native card rail.

use super::*;
use crate::music::home_recommendations::HomeRecommendation;

const GAP: i32 = 12;
const CARD_SIZE: i32 = 136;
const WHEEL_STEP: f64 = 112.0;

#[derive(Clone)]
struct Rail {
    viewport: gtk::ScrolledWindow,
    copies: [gtk::Box; 3],
    backwards: gtk::Button,
    forwards: gtk::Button,
    period: Rc<Cell<f64>>,
    centered: Rc<Cell<bool>>,
    wrapping: Rc<Cell<bool>>,
}

impl Rail {
    fn new() -> Self {
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(false)
            .hexpand(true)
            .build();
        scroller.set_widget_name("music-home-recommendations-rail");
        let track = gtk::Box::new(gtk::Orientation::Horizontal, GAP);
        track.set_halign(gtk::Align::Start);
        let copies = std::array::from_fn(|index| {
            let copy = gtk::Box::new(gtk::Orientation::Horizontal, GAP);
            copy.set_visible(index == 1);
            if index != 1 {
                // The seam mirrors remain available to the pointer while the
                // center strip owns the accessible cards and keyboard order.
                copy.update_state(&[gtk::accessible::State::Hidden(true)]);
            }
            track.append(&copy);
            copy
        });
        let viewport = gtk::Viewport::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
        viewport.set_scroll_to_focus(true);
        viewport.set_hscroll_policy(gtk::ScrollablePolicy::Natural);
        viewport.set_child(Some(&track));
        scroller.set_child(Some(&viewport));

        let backwards = icon_button("karin-chevron-left-symbolic", "Предыдущие подборки");
        let forwards = icon_button("go-next-symbolic", "Следующие подборки");
        for (button, name) in [
            (&backwards, "music-home-recommendations-previous"),
            (&forwards, "music-home-recommendations-next"),
        ] {
            button.set_widget_name(name);
            button.add_css_class("flat");
            button.add_css_class("circular");
            button.set_visible(false);
        }
        let rail = Self {
            viewport: scroller,
            copies,
            backwards,
            forwards,
            period: Rc::default(),
            centered: Rc::default(),
            wrapping: Rc::default(),
        };
        rail.connect_motion();
        rail
    }

    fn connect_motion(&self) {
        // Avoid cycles between the widget/controller closures and the rail.
        let viewport = self.viewport.downgrade();
        let copies = self.copies.each_ref().map(|copy| copy.downgrade());
        let backwards = self.backwards.downgrade();
        let forwards = self.forwards.downgrade();
        let period = self.period.clone();
        let centered = self.centered.clone();
        let adjustment = self.viewport.hadjustment();
        adjustment.connect_changed(move |adjustment| {
            let (
                Some(viewport),
                [Some(left), Some(center), Some(right)],
                Some(back),
                Some(forward),
            ) = (
                viewport.upgrade(),
                copies.each_ref().map(glib::WeakRef::upgrade),
                backwards.upgrade(),
                forwards.upgrade(),
            )
            else {
                return;
            };
            let content_width = center.measure(gtk::Orientation::Horizontal, -1).1;
            let page = adjustment.page_size();
            if page <= 0.0 || !viewport.is_mapped() {
                return;
            }
            let looping = content_width > 0 && f64::from(content_width) > page + 1.0;
            let changed = left.is_visible() != looping;
            if changed {
                centered.set(false);
                left.set_visible(looping);
                right.set_visible(looping);
                back.set_sensitive(looping);
                forward.set_sensitive(looping);
                // This signal runs during viewport allocation. Reallocate the
                // strip after GTK finishes that pass so the mirrors get space.
                if let Some(track) = center.parent() {
                    let track = track.downgrade();
                    glib::idle_add_local_once(move || {
                        if let Some(track) = track.upgrade() {
                            track.queue_resize();
                        }
                    });
                }
            }
            if !looping {
                period.set(0.0);
                adjustment.set_value(0.0);
                return;
            }
            let span = f64::from(content_width + GAP);
            if adjustment.upper() + 2.0 < span * 3.0 - f64::from(GAP) {
                return; // The new mirror allocations are still pending.
            }
            period.set(span);
            if !centered.replace(true) {
                adjustment.set_value(span);
            }
        });

        let period = self.period.clone();
        let centered = self.centered.clone();
        let wrapping = self.wrapping.clone();
        adjustment.connect_value_changed(move |adjustment| {
            let span = period.get();
            if span <= 0.0 || !centered.get() || wrapping.replace(true) {
                return;
            }
            let value = adjustment.value();
            let wrapped = loop_position(value, span);
            if (value - wrapped).abs() > 0.1 {
                adjustment.set_value(wrapped);
            }
            wrapping.set(false);
        });

        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
        let adjustment = self.viewport.hadjustment().downgrade();
        let period = self.period.clone();
        wheel.connect_scroll(move |controller, horizontal, vertical| {
            let span = period.get();
            let Some(adjustment) = adjustment.upgrade().filter(|_| span > 0.0) else {
                return glib::Propagation::Proceed;
            };
            let delta = if horizontal.abs() >= vertical.abs() {
                horizontal
            } else {
                vertical
            };
            if delta == 0.0 {
                return glib::Propagation::Proceed;
            }
            let step = if controller.unit() == gtk::gdk::ScrollUnit::Wheel {
                WHEEL_STEP
            } else {
                1.0
            };
            adjustment.set_value(loop_position(adjustment.value() + delta * step, span));
            glib::Propagation::Stop
        });
        self.viewport.add_controller(wheel);

        for (button, direction) in [(&self.backwards, -1.0), (&self.forwards, 1.0)] {
            let adjustment = self.viewport.hadjustment().downgrade();
            let period = self.period.clone();
            button.connect_clicked(move |_| {
                let span = period.get();
                if let Some(adjustment) = adjustment.upgrade().filter(|_| span > 0.0) {
                    let step = f64::from(CARD_SIZE + 16 + GAP) * direction;
                    adjustment.set_value(loop_position(adjustment.value() + step, span));
                }
            });
        }
    }

    fn clear(&self) {
        self.period.set(0.0);
        self.centered.set(false);
        for (index, copy) in self.copies.iter().enumerate() {
            clear_box(copy);
            copy.set_visible(index == 1);
        }
        self.backwards.set_sensitive(false);
        self.forwards.set_sensitive(false);
    }
}

fn loop_position(value: f64, span: f64) -> f64 {
    span + (value - span).rem_euclid(span)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Request {
    #[default]
    Idle,
    Loading(u64),
    Finished,
}

#[derive(Clone)]
pub(in crate::ui::music) struct Recommendations {
    pub widget: gtk::Box,
    rail: Rail,
    feedback: gtk::Box,
    status: gtk::Label,
    spinner: gtk::Spinner,
    retry: gtk::Button,
    request: Rc<Cell<Request>>,
    serial: Rc<Cell<u64>>,
}

impl Recommendations {
    pub(super) fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.set_widget_name("music-home-recommendations");
        widget.set_margin_bottom(8);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let heading = text("Подборки", "title-3");
        heading.set_hexpand(true);
        header.append(&heading);
        let rail = Rail::new();
        header.append(&rail.backwards);
        header.append(&rail.forwards);
        widget.append(&header);
        rail.viewport.set_visible(false);
        widget.append(&rail.viewport);

        let feedback = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let spinner = gtk::Spinner::new();
        spinner.set_visible(false);
        feedback.append(&spinner);
        let status = text("", "dim-label");
        status.set_visible(false);
        feedback.append(&status);
        feedback.set_visible(false);
        widget.append(&feedback);

        let retry = gtk::Button::with_label("Повторить");
        retry.set_halign(gtk::Align::Start);
        retry.set_visible(false);
        widget.append(&retry);
        Self {
            widget,
            rail,
            feedback,
            status,
            spinner,
            retry,
            request: Rc::default(),
            serial: Rc::default(),
        }
    }

    pub(in crate::ui::music) fn clear(&self) {
        if self.request.replace(Request::Idle) != Request::Idle {
            self.rail.clear();
            self.rail.viewport.set_visible(false);
            self.rail.backwards.set_visible(false);
            self.rail.forwards.set_visible(false);
            self.feedback("", false, false);
        }
    }

    pub(in crate::ui::music) fn loading(&self) -> bool {
        matches!(self.request.get(), Request::Loading(_))
    }

    fn feedback(&self, message: &str, loading: bool, retry: bool) {
        self.feedback.set_visible(!message.is_empty() || loading);
        self.status.set_text(message);
        self.status.set_visible(!message.is_empty());
        self.spinner.set_visible(loading);
        self.spinner.set_spinning(loading);
        self.retry.set_visible(retry);
    }

    fn populate(
        &self,
        this: &Rc<Controller>,
        generation: u64,
        recommendations: Vec<HomeRecommendation>,
    ) {
        self.rail.clear();
        let has_cards = !recommendations.is_empty();
        self.rail.viewport.set_visible(has_cards);
        self.rail.backwards.set_visible(recommendations.len() > 1);
        self.rail.forwards.set_visible(recommendations.len() > 1);
        for (copy_index, copy) in self.rail.copies.iter().enumerate() {
            for recommendation in &recommendations {
                let button = recommendation_card(this.artwork.as_ref(), recommendation);
                button.set_focusable(copy_index == 1);
                let weak = Rc::downgrade(this);
                let recommendation = recommendation.clone();
                button.connect_clicked(move |_| {
                    let Some(this) = weak.upgrade() else { return };
                    let model = this.model.borrow();
                    if model.closed || !model.account_valid || model.generation != generation {
                        return;
                    }
                    drop(model);
                    match &recommendation {
                        HomeRecommendation::Album { id, .. } => this.open_album(id.clone()),
                        HomeRecommendation::Playlist(playlist) => {
                            this.open_search_playlist(playlist.clone(), 0)
                        }
                    }
                });
                copy.append(&button);
            }
        }
        self.feedback(
            if has_cards {
                ""
            } else {
                "Подборок пока нет."
            },
            false,
            false,
        );
    }
}

fn recommendation_card(
    artwork: Option<&ArtworkLoader>,
    recommendation: &HomeRecommendation,
) -> gtk::Button {
    let title = recommendation.title();
    let button = gtk::Button::new();
    button.set_width_request(CARD_SIZE + 16);
    button.set_widget_name("music-home-recommendation-card");
    button.add_css_class("flat");
    button.add_css_class("music-home-recommendation-card");
    button.set_tooltip_text(Some(title));
    button.update_property(&[gtk::accessible::Property::Label(title)]);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 7);
    let art = cover_widget(artwork, recommendation.cover(), CARD_SIZE);
    art.add_css_class("music-home-recommendation-art");
    art.set_halign(gtk::Align::Center);
    body.append(&art);
    let caption = text(title, "heading");
    caption.set_wrap(false);
    caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
    caption.set_width_chars(1);
    caption.set_max_width_chars(14);
    body.append(&caption);
    button.set_child(Some(&body));
    button
}

impl Controller {
    pub(in crate::ui::music) fn connect_home_recommendations(self: &Rc<Self>) {
        let parts = &self.widgets.home_recommendations;
        let weak = Rc::downgrade(self);
        parts.widget.connect_map(move |_| {
            if let Some(this) = weak.upgrade() {
                this.load_home_recommendations(false);
            }
        });
        let weak = Rc::downgrade(self);
        parts.retry.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.load_home_recommendations(true);
            }
        });
    }

    pub(in crate::ui::music) fn load_home_recommendations(self: &Rc<Self>, refresh: bool) {
        let parts = &self.widgets.home_recommendations;
        let request = parts.request.get();
        if matches!(request, Request::Loading(_)) || (!refresh && request != Request::Idle) {
            return;
        }
        let Some(service) = self.service.clone() else {
            return;
        };
        let (generation, token) = {
            let model = self.model.borrow();
            if !model.account_valid || model.closed {
                return;
            }
            let Some(token) = model.token.clone() else {
                return;
            };
            (model.generation, token)
        };
        let serial = parts.serial.get().wrapping_add(1);
        parts.serial.set(serial);
        parts.request.set(Request::Loading(serial));
        parts.feedback("Загружаем подборки…", true, false);
        self.render_catalog_refresh();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || service.home_recommendations(&token)).await;
            let Some(this) = weak.upgrade() else { return };
            let model = this.model.borrow();
            let parts = &this.widgets.home_recommendations;
            if model.closed
                || !model.account_valid
                || model.generation != generation
                || parts.request.get() != Request::Loading(serial)
            {
                return;
            }
            drop(model);
            parts.request.set(Request::Finished);
            match result {
                Ok(Ok(recommendations)) => parts.populate(&this, generation, recommendations),
                Ok(Err(_)) | Err(_) => {
                    parts.feedback("Не удалось загрузить подборки.", false, true)
                }
            }
            this.render_catalog_refresh();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_position_preserves_offset_and_wraps_both_directions() {
        assert_eq!(loop_position(500.0, 500.0), 500.0);
        assert_eq!(loop_position(475.0, 500.0), 975.0);
        assert_eq!(loop_position(1000.0, 500.0), 500.0);
        assert_eq!(loop_position(1030.0, 500.0), 530.0);
    }

    #[test]
    #[ignore = "requires Xvfb with native wheel input"]
    fn native_home_recommendation_rail_wheel_and_resize() {
        use crate::ui::music::tests::pump_until;
        use std::process::Command;

        gtk::init().unwrap();
        adw::init().unwrap();
        let window = gtk::Window::builder()
            .title("Karin synthetic Home recommendation rail")
            .default_width(340)
            .default_height(260)
            .build();
        let rail = Rail::new();
        let surface = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        for button in [&rail.backwards, &rail.forwards] {
            button.set_visible(true);
            button.set_sensitive(false);
            controls.append(button);
        }
        surface.append(&controls);
        surface.append(&rail.viewport);
        window.set_child(Some(&surface));
        for (index, copy) in rail.copies.iter().enumerate() {
            for card in 0..4 {
                let recommendation = HomeRecommendation::Album {
                    id: card.to_string(),
                    title: format!("Fixture card {card}"),
                    cover: None,
                };
                let button = recommendation_card(None, &recommendation);
                button.set_focusable(index == 1);
                copy.append(&button);
            }
        }
        window.present();
        pump_until(|| rail.viewport.is_mapped() && rail.period.get() > 0.0);
        let span = rail.period.get();
        let adjustment = rail.viewport.hadjustment();
        assert_eq!(adjustment.value(), span);
        assert!(rail.backwards.is_sensitive() && rail.forwards.is_sensitive());

        let search = Command::new("xdotool")
            .args([
                "search",
                "--onlyvisible",
                "--name",
                "^Karin synthetic Home recommendation rail$",
            ])
            .output()
            .unwrap();
        assert!(search.status.success());
        let ids = String::from_utf8(search.stdout).unwrap();
        let id = ids.lines().next().unwrap();
        let target = rail.viewport.compute_bounds(&window).unwrap();
        let x = (target.x() + target.width() / 2.0).round() as i32;
        let y = (target.y() + target.height() / 2.0).round() as i32;
        let wheel = |button: &str| {
            assert!(
                Command::new("xdotool")
                    .args([
                        "mousemove",
                        "--window",
                        id,
                        &x.to_string(),
                        &y.to_string(),
                        "click",
                        button
                    ])
                    .status()
                    .unwrap()
                    .success()
            );
        };
        wheel("4");
        pump_until(|| (adjustment.value() - (span * 2.0 - WHEEL_STEP)).abs() < 1.0);
        wheel("5");
        pump_until(|| (adjustment.value() - span).abs() < 1.0);
        wheel("5");
        pump_until(|| (adjustment.value() - (span + WHEEL_STEP)).abs() < 1.0);

        window.set_default_size(1100, 260);
        pump_until(|| {
            rail.period.get() == 0.0 && !rail.copies[0].is_mapped() && !rail.copies[2].is_mapped()
        });
        assert!(!rail.backwards.is_sensitive() && !rail.forwards.is_sensitive());
        assert_eq!(adjustment.value(), 0.0);
        window.set_default_size(340, 260);
        pump_until(|| rail.period.get() == span && adjustment.value() == span);
        assert!(rail.backwards.is_sensitive() && rail.forwards.is_sensitive());
        window.close();
    }
}
