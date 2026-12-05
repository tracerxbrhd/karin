// SPDX-License-Identifier: GPL-3.0-or-later
//! The Home track card opens Now Playing and routes horizontal swipes to the shared queue.

use super::track_motion::TrackMotion;
use super::*;
use crate::i18n::tr;
use crate::queue::OccurrenceId;

#[derive(Clone)]
pub(in crate::ui::music) struct Player {
    pub widget: gtk::Box,
    pub(in crate::ui::music) open: gtk::Button,
    art: gtk::Box,
    idle: gtk::Box,
    title: gtk::Label,
    artist: gtk::Label,
    motion: TrackMotion,
    waiting_swipe: Rc<RefCell<Option<OccurrenceId>>>,
    cover: Rc<RefCell<Option<CoverArt>>>,
}

impl Player {
    pub(super) fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        widget.set_widget_name("music-home-player");
        widget.add_css_class("music-home-player");
        widget.set_vexpand(false);
        widget.set_layout_manager(Some(glib::Object::new::<hero_layout::Layout>()));
        widget.set_overflow(gtk::Overflow::Hidden);

        let idle = gtk::Box::new(gtk::Orientation::Vertical, 16);
        idle.set_valign(gtk::Align::Center);
        idle.set_vexpand(true);
        super::super::super::margins(&idle, 20);
        let emblem = gtk::Box::new(gtk::Orientation::Vertical, 0);
        emblem.add_css_class("music-home-idle-emblem");
        emblem.set_halign(gtk::Align::Center);
        let symbol = gtk::Image::from_icon_name("karin-disc-symbolic");
        symbol.set_pixel_size(56);
        symbol.update_state(&[gtk::accessible::State::Hidden(true)]);
        emblem.append(&symbol);
        idle.append(&emblem);
        let invitation = centered(
            tr!(
                "Выберите музыку, чтобы начать",
                "Choose music to get started"
            ),
            "music-home-description",
        );
        invitation.add_css_class("heading");
        idle.append(&invitation);
        widget.append(&idle);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 7);
        content.set_valign(gtk::Align::Center);
        content.set_vexpand(true);
        super::super::super::margins(&content, 8);
        content.set_margin_start(16);
        content.set_margin_end(16);
        let art = gtk::Box::new(gtk::Orientation::Vertical, 0);
        art.set_widget_name("music-home-player-art");
        art.add_css_class("music-home-player-art");
        art.set_overflow(gtk::Overflow::Hidden);
        art.set_halign(gtk::Align::Center);
        content.append(&art);
        let title = centered("", "music-home-player-title");
        title.set_widget_name("music-home-player-title");
        content.append(&title);
        let artist = centered("", "music-home-player-artist");
        artist.add_css_class("dim-label");
        content.append(&artist);

        let open = gtk::Button::new();
        open.set_widget_name("music-home-open-now-playing");
        open.add_css_class("flat");
        open.add_css_class("music-home-player-button");
        open.set_cursor_from_name(Some("pointer"));
        open.set_tooltip_text(Some(tr!(
            "Открыть «Сейчас играет». Смахните влево или вправо, чтобы сменить трек.",
            "Open Now Playing. Swipe left or right to change tracks."
        )));
        open.update_property(&[
            gtk::accessible::Property::Label(tr!("Открыть «Сейчас играет»", "Open Now Playing")),
            gtk::accessible::Property::Description(tr!(
                "Смахните влево для следующего трека или вправо для предыдущего.",
                "Swipe left for the next track or right for the previous track."
            )),
        ]);
        let motion = TrackMotion::new(&content);
        open.set_child(Some(&motion));
        open.set_visible(false);
        widget.append(&open);

        Self {
            widget,
            open,
            art,
            idle,
            title,
            artist,
            motion,
            waiting_swipe: Rc::default(),
            cover: Rc::default(),
        }
    }

    pub(in crate::ui::music) fn render(
        &self,
        track: Option<&Track>,
        artwork: Option<&ArtworkLoader>,
    ) {
        self.idle.set_visible(track.is_none());
        self.open.set_visible(track.is_some());
        let Some(track) = track else {
            if self.art.first_child().is_some() {
                self.cover.take();
                clear_box(&self.art);
                self.title.set_text("");
                self.artist.set_text("");
            }
            return;
        };

        if self.art.first_child().is_none() || self.cover.borrow().as_ref() != track.cover.as_ref()
        {
            clear_box(&self.art);
            self.art
                .append(&cover_widget(artwork, track.cover.as_ref(), 132));
            self.cover.replace(track.cover.clone());
        }
        if self.title.text() != track.title {
            self.title.set_text(&track.title);
            self.title.set_tooltip_text(Some(&track.title));
        }
        let artists = track.artists.join(", ");
        if self.artist.text() != artists {
            self.artist.set_text(&artists);
            self.artist.set_tooltip_text(Some(&artists));
        }
        self.artist.set_visible(!artists.is_empty());
    }

    fn connect_swipe(&self, skip: impl Fn(bool) -> bool + 'static) {
        let gesture = gtk::GestureDrag::new();
        gesture.set_button(gtk::gdk::BUTTON_PRIMARY);
        gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
        let claimed = Rc::new(Cell::new(false));
        let open = self.open.downgrade();
        let motion = self.motion.downgrade();
        let waiting_swipe = self.waiting_swipe.clone();
        let started = Rc::clone(&claimed);
        gesture.connect_drag_begin(move |gesture, _, _| {
            started.set(false);
            waiting_swipe.take();
            if open.upgrade().is_none_or(|button| !button.is_mapped()) {
                gesture.set_state(gtk::EventSequenceState::Denied);
            } else if let Some(motion) = motion.upgrade() {
                motion.reset();
            }
        });

        let moved = Rc::clone(&claimed);
        let motion = self.motion.downgrade();
        gesture.connect_drag_update(move |gesture, dx, dy| {
            if !moved.get() {
                let threshold = swipe_threshold(gesture);
                if swipe_forward(dx, dy, threshold).is_some() {
                    // Claim before the button receives release, even at the queue edge.
                    moved.set(gesture.set_state(gtk::EventSequenceState::Claimed));
                } else if dy.abs() > threshold && dy.abs() >= dx.abs() {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                }
            }
            if moved.get()
                && let Some(motion) = motion.upgrade()
            {
                motion.drag(dx);
            }
        });
        let finished = Rc::clone(&claimed);
        let open = self.open.downgrade();
        let motion = self.motion.downgrade();
        gesture.connect_drag_end(move |gesture, dx, dy| {
            if finished.replace(false)
                && open.upgrade().is_some_and(|button| button.is_mapped())
                && let Some(motion) = motion.upgrade()
            {
                motion.release(swipe_forward(dx, dy, swipe_threshold(gesture)), &skip);
            }
        });
        let motion = self.motion.downgrade();
        gesture.connect_cancel(move |_, _| {
            if claimed.replace(false)
                && let Some(motion) = motion.upgrade()
            {
                motion.release(None, |_| false);
            }
        });
        let drag = gesture.downgrade();
        let motion = self.motion.downgrade();
        let waiting_swipe = self.waiting_swipe.clone();
        self.open.connect_unmap(move |_| {
            waiting_swipe.take();
            if let Some(gesture) = drag.upgrade() {
                gesture.reset();
            }
            if let Some(motion) = motion.upgrade() {
                motion.reset();
            }
        });
        self.widget.add_controller(gesture);
    }
}

fn swipe_threshold(gesture: &gtk::GestureDrag) -> f64 {
    gesture.widget().map_or(0.0, |widget| {
        f64::from(widget.settings().property::<i32>("gtk-dnd-drag-threshold"))
    })
}

fn swipe_forward(dx: f64, dy: f64, threshold: f64) -> Option<bool> {
    (dx.abs() > threshold && dx.abs() > dy.abs()).then_some(dx < 0.0)
}

fn centered(value: &str, class: &str) -> gtk::Label {
    let label = text(value, class);
    label.set_xalign(0.5);
    label.set_justify(gtk::Justification::Center);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_lines(2);
    label.set_width_chars(1);
    label
}

mod hero_layout {
    use gtk::{glib, prelude::*, subclass::prelude::*};

    const MINIMUM_HEIGHT: i32 = 256;
    const NATURAL_HEIGHT: i32 = 460;

    fn visible_content(widget: &gtk::Widget) -> Option<gtk::Widget> {
        std::iter::successors(widget.first_child(), WidgetExt::next_sibling)
            .find(WidgetExt::should_layout)
    }

    mod imp {
        use super::*;

        #[derive(Default)]
        pub struct Layout;

        #[glib::object_subclass]
        impl ObjectSubclass for Layout {
            const NAME: &'static str = "KarinHomePlayerLayout";
            type Type = super::Layout;
            type ParentType = gtk::LayoutManager;
        }

        impl ObjectImpl for Layout {}

        impl LayoutManagerImpl for Layout {
            fn request_mode(&self, _widget: &gtk::Widget) -> gtk::SizeRequestMode {
                gtk::SizeRequestMode::HeightForWidth
            }

            fn measure(
                &self,
                widget: &gtk::Widget,
                orientation: gtk::Orientation,
                for_size: i32,
            ) -> (i32, i32, i32, i32) {
                let Some(content) = visible_content(widget) else {
                    return (0, 0, -1, -1);
                };
                let (minimum, natural, min_baseline, natural_baseline) =
                    content.measure(orientation, for_size);
                if orientation == gtk::Orientation::Vertical {
                    // A natural height participates in GTK's distribution
                    // without reserving desktop space in shorter windows.
                    return (
                        minimum.max(MINIMUM_HEIGHT),
                        natural.max(NATURAL_HEIGHT),
                        -1,
                        -1,
                    );
                }
                (minimum, natural, min_baseline, natural_baseline)
            }

            fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
                if let Some(content) = visible_content(widget) {
                    content.allocate(width, height, baseline, None);
                }
            }
        }
    }

    glib::wrapper! {
        pub struct Layout(ObjectSubclass<imp::Layout>) @extends gtk::LayoutManager;
    }
}

impl Controller {
    pub(in crate::ui::music) fn connect_home_player(self: &Rc<Self>) {
        let player = &self.widgets.home_player;
        let weak = Rc::downgrade(self);
        player.open.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade() {
                this.open_now_playing_from(button);
            }
        });
        let weak = Rc::downgrade(self);
        player.connect_swipe(move |forward| {
            let Some(this) = weak.upgrade() else {
                return false;
            };
            let transport = if forward {
                &this.widgets.next
            } else {
                &this.widgets.previous
            };
            if !transport.is_sensitive() {
                return false;
            }
            let before = this.model.borrow().queue.current_occurrence_id().cloned();
            this.skip_music(forward, false);
            let changed = before.as_ref() != this.model.borrow().queue.current_occurrence_id();
            if forward && !changed && this.radio_status().phase == RadioPhase::LoadingNext {
                this.widgets.home_player.waiting_swipe.replace(before);
            }
            changed
        });
    }

    pub(in crate::ui::music) fn advance_waiting_wave(self: &Rc<Self>, eos: bool) {
        let player = &self.widgets.home_player;
        let swipe = player.waiting_swipe.take();
        let previous = self.model.borrow().queue.current_occurrence_id().cloned();
        if swipe.is_some() && swipe == previous && player.open.is_mapped() {
            player.motion.release(Some(true), |_| {
                self.skip_music(true, eos);
                previous.as_ref() != self.model.borrow().queue.current_occurrence_id()
            });
        } else {
            self.skip_music(true, eos);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::music::tests::pump_until;
    use std::process::Command;

    #[test]
    fn home_swipe_requires_horizontal_distance_in_the_release_direction() {
        assert_eq!(swipe_forward(-34.0, 4.0, 8.0), Some(true));
        assert_eq!(swipe_forward(34.0, -4.0, 8.0), Some(false));
        assert_eq!(swipe_forward(8.0, 1.0, 8.0), None);
        assert_eq!(swipe_forward(20.0, 30.0, 8.0), None);
    }

    #[test]
    #[ignore = "requires Xvfb with native pointer and keyboard input"]
    fn native_home_track_card_swipe_and_activation() {
        const TITLE: &str = "Karin synthetic Home track card fixture";
        gtk::init().unwrap();
        adw::init().unwrap();
        let settings = gtk::Settings::default().unwrap();
        settings.set_gtk_enable_animations(true);
        let window = gtk::Window::builder()
            .title(TITLE)
            .default_width(420)
            .default_height(480)
            .build();
        let player = Player::new();
        let events = Rc::new(RefCell::new(Vec::new()));
        let swipes = Rc::clone(&events);
        player.connect_swipe(move |forward| {
            swipes.borrow_mut().push(Some(forward));
            forward
        });
        let activations = Rc::clone(&events);
        player
            .open
            .connect_clicked(move |_| activations.borrow_mut().push(None));
        window.set_child(Some(&player.widget));
        window.present();
        pump_until(|| player.idle.is_mapped());
        assert!(!player.open.is_visible());
        player.render(
            Some(&Track {
                id: "12".into(),
                title: "Synthetic title".into(),
                artists: vec!["Synthetic artist".into()],
                artist_links: Vec::new(),
                album_id: None,
                album_title: None,
                duration_ms: None,
                cover: None,
                explicit: false,
                available: true,
            }),
            None,
        );
        pump_until(|| player.open.width() > 0);
        assert!(player.open.has_css_class("music-home-player-button"));
        let bounds = player.open.compute_bounds(&window).unwrap();
        assert!((bounds.width() - window.width() as f32).abs() <= 2.0);
        assert_eq!(player.title.text(), "Synthetic title");

        let result = Command::new("xdotool")
            .args(["search", "--onlyvisible", "--name", &format!("^{TITLE}$")])
            .output()
            .unwrap();
        assert!(result.status.success());
        let ids = String::from_utf8(result.stdout).unwrap();
        let id = ids.lines().next().unwrap();
        let input = |args: &[&str]| {
            assert!(
                Command::new("xdotool")
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        let scale = f64::from(window.scale_factor());
        let (dx, dy) = window.surface_transform();
        let x = ((f64::from(bounds.x() + bounds.width() / 2.0) + dx) * scale).round() as i32;
        // Use the open space at the top of the card, outside the artwork.
        let y = ((f64::from(bounds.y() + 20.0) + dy) * scale).round() as i32;
        let x_string = x.to_string();
        let y = y.to_string();
        let drag = |step: i32| {
            input(&[
                "mousemove",
                "--window",
                id,
                &x_string,
                &y,
                "mousedown",
                "1",
                "mousemove",
                "--window",
                id,
                &(x + step * window.scale_factor()).to_string(),
                &y,
            ]);
        };
        for (index, forward) in [true, false].into_iter().enumerate() {
            drag(if forward { -64 } else { 64 });
            pump_until(|| player.motion.offset().abs() > 30.0);
            assert_eq!(player.motion.offset().is_sign_negative(), forward);
            assert_eq!(events.borrow().len(), index);
            input(&["mouseup", "1"]);
            pump_until(|| events.borrow().len() > index);
            assert_eq!(events.borrow()[index], Some(forward));
            pump_until(|| player.motion.offset() == 0.0);
        }
        settings.set_gtk_enable_animations(false);
        drag(-64);
        input(&["mouseup", "1"]);
        pump_until(|| events.borrow().len() >= 3);
        assert_eq!(player.motion.offset(), 0.0);
        input(&["mousemove", "--window", id, &x_string, &y, "click", "1"]);
        pump_until(|| events.borrow().len() >= 4);
        assert!(player.open.grab_focus());
        input(&["windowfocus", "--sync", id, "key", "space"]);
        pump_until(|| events.borrow().len() >= 5);
        assert_eq!(
            *events.borrow(),
            [Some(true), Some(false), Some(true), None, None]
        );
        assert_eq!(player.motion.offset(), 0.0);
        window.close();
    }
}
