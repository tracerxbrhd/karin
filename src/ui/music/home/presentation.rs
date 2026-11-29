// SPDX-License-Identifier: GPL-3.0-or-later
//! The Home player presents the selected track and the same transport as the footer.

use super::*;

#[derive(Clone, Copy, Default)]
pub(in crate::ui::music) struct PlaybackControls {
    pub playing: bool,
    pub play_pause: bool,
    pub previous: bool,
    pub next: bool,
}

#[derive(Clone)]
pub(in crate::ui::music) struct Player {
    pub widget: gtk::Box,
    pub(in crate::ui::music) play: gtk::Button,
    previous: gtk::Button,
    next: gtk::Button,
    art: gtk::Box,
    idle: gtk::Box,
    content: gtk::Box,
    title: gtk::Label,
    artist: gtk::Label,
    cover: Rc<RefCell<Option<CoverArt>>>,
}

impl Player {
    pub(super) fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        widget.set_widget_name("music-home-player");
        widget.add_css_class("music-home-player");
        widget.set_vexpand(true);
        widget.set_height_request(284);
        widget.set_overflow(gtk::Overflow::Hidden);

        let idle = gtk::Box::new(gtk::Orientation::Vertical, 16);
        idle.set_widget_name("music-home-player-idle");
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
        let invitation = centered("Выберите музыку, чтобы начать", "music-home-description");
        invitation.add_css_class("heading");
        idle.append(&invitation);
        widget.append(&idle);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 7);
        content.set_widget_name("music-home-player-content");
        content.set_valign(gtk::Align::Center);
        content.set_vexpand(true);
        super::super::super::margins(&content, 16);
        content.set_visible(false);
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

        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        controls.set_halign(gtk::Align::Center);
        controls.set_margin_top(4);
        let previous = icon_button("karin-player-skip-back-symbolic", "Предыдущий трек");
        previous.add_css_class("flat");
        previous.add_css_class("circular");
        let play = icon_button("karin-player-play-symbolic", "Воспроизвести");
        play.set_widget_name("music-home-player-play");
        play.add_css_class("music-home-player-play");
        play.add_css_class("suggested-action");
        play.add_css_class("circular");
        let next = icon_button("karin-player-skip-forward-symbolic", "Следующий трек");
        next.add_css_class("flat");
        next.add_css_class("circular");
        controls.append(&previous);
        controls.append(&play);
        controls.append(&next);
        content.append(&controls);
        widget.append(&content);

        Self {
            widget,
            play,
            previous,
            next,
            art,
            idle,
            content,
            title,
            artist,
            cover: Rc::default(),
        }
    }

    pub(in crate::ui::music) fn render(
        &self,
        track: Option<&Track>,
        controls: PlaybackControls,
        artwork: Option<&ArtworkLoader>,
    ) {
        self.idle.set_visible(track.is_none());
        self.content.set_visible(track.is_some());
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
                .append(&cover_widget(artwork, track.cover.as_ref(), 144));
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

        let (icon, label) = if controls.playing {
            ("karin-player-pause-symbolic", "Пауза")
        } else {
            ("karin-player-play-symbolic", "Воспроизвести")
        };
        if self.play.icon_name().as_deref() != Some(icon) {
            self.play.set_icon_name(icon);
            self.play.set_tooltip_text(Some(label));
            self.play
                .update_property(&[gtk::accessible::Property::Label(label)]);
        }
        self.play.set_sensitive(controls.play_pause);
        self.previous.set_sensitive(controls.previous);
        self.next.set_sensitive(controls.next);
    }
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

impl Controller {
    pub(in crate::ui::music) fn connect_home_player(self: &Rc<Self>) {
        let player = &self.widgets.home_player;
        let weak = Rc::downgrade(self);
        player.play.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.toggle_music();
            }
        });
        for (button, forward) in [(&player.previous, false), (&player.next, true)] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.skip_music(forward, false);
                }
            });
        }
    }
}
