// SPDX-License-Identifier: GPL-3.0-or-later
//! One native footer around the existing controller; no playback ownership.

use super::*;
use crate::i18n::tr;

mod responsive_layout;
pub(super) use responsive_layout::{allow_child_to_shrink, toolbar_frame};

pub(super) struct PlayerBarParts {
    pub player_bar: gtk::Box,
    pub arrange_for_width: Rc<dyn Fn(i32)>,
    pub player_revealer: gtk::Revealer,
    pub player_main: gtk::Box,
    pub current: gtk::Label,
    pub current_artist: gtk::Label,
    pub current_cache: gtk::Box,
    pub current_art: gtk::Box,
    pub current_art_button: gtk::Button,
    pub current_info: gtk::Button,
    pub footer_reactions: ReactionSlots,
    pub position: gtk::Label,
    pub player_status: gtk::Label,
    pub play: gtk::Button,
    pub stop: gtk::Button,
    pub previous: gtk::Button,
    pub next: gtk::Button,
    pub queue: gtk::Button,
    pub lyrics: gtk::ToggleButton,
    pub shuffle: gtk::ToggleButton,
    pub repeat: gtk::Button,
    pub progress: gtk::Scale,
    pub volume: gtk::Scale,
    #[cfg(test)]
    pub volume_menu: gtk::MenuButton,
}

impl PlayerBarParts {
    pub(super) fn new() -> Self {
        // The zero-height host still receives the real allocated width while
        // its player content is hidden. Responsive layout must observe it,
        // rather than wait for the inner content's first visible frame.
        let footer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        footer.set_widget_name("music-player-bar");
        // The full toolbar surface paints through the safe inset to the
        // window edge; only its revealed content owns the internal spacing.
        footer.add_css_class("music-player-surface");
        let player_bar = gtk::Box::new(gtk::Orientation::Vertical, 0);
        player_bar.set_widget_name("music-player-content");
        // A closed vertical GtkRevealer still measures its child's horizontal
        // request. Conceal this inner widget at the closed endpoint as well,
        // so an idle desktop arrangement cannot constrain a compact window.
        player_bar.set_visible(false);
        player_bar.add_css_class("music-player");
        player_bar.set_margin_start(12);
        player_bar.set_margin_end(12);
        player_bar.set_margin_top(8);
        // Keep the complete seek/button hit targets clear of desktop edge
        // gestures. The inset collapses with the same native revealer.
        player_bar.set_margin_bottom(24);
        // Start with the compact minimum so a first 420px allocation is never
        // forced wider by the desktop timeline before the initial frame.
        player_bar.add_css_class("music-player-compact");

        let player_main = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        player_main.set_widget_name("music-player-main");
        player_main.add_css_class("music-player-main");
        let columns = gtk::Grid::new();
        columns.set_column_spacing(8);
        columns.set_row_spacing(4);
        columns.set_hexpand(true);
        player_main.append(&columns);
        player_bar.append(&player_main);

        let metadata = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        metadata.set_widget_name("music-player-metadata");
        metadata.set_hexpand(true);
        metadata.set_valign(gtk::Align::Center);
        metadata.add_css_class("music-player-metadata");
        let current_track = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        current_track.set_widget_name("music-current-track-content");
        let current_art = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        current_art.set_valign(gtk::Align::Center);
        current_track.append(&current_art);
        let current_art_button = gtk::Button::builder()
            .has_frame(false)
            .child(&current_track)
            .tooltip_text(tr!("Открыть «Сейчас играет»", "Open Now Playing"))
            .sensitive(false)
            .build();
        current_art_button.add_css_class("flat");
        current_art_button.add_css_class("music-current-track-button");
        // One native button owns the whole available metadata wing, including
        // whitespace after short titles. Reactions live in the transport row.
        current_art_button.set_halign(gtk::Align::Fill);
        current_art_button.set_hexpand(true);
        current_art_button.set_widget_name("music-now-playing-open");
        current_art_button.update_property(&[gtk::accessible::Property::Label(tr!(
            "Открыть «Сейчас играет»",
            "Open Now Playing"
        ))]);
        metadata.append(&current_art_button);
        let labels = gtk::Box::new(gtk::Orientation::Vertical, 2);
        labels.set_valign(gtk::Align::Center);
        labels.set_hexpand(false);
        labels.set_widget_name("music-current-labels");
        let current = metadata_label(
            tr!("Трек не выбран", "No track selected"),
            "music-current-title",
        );
        current.add_css_class("music-player-title");
        let current_artist = metadata_label(
            tr!("Выберите трек", "Choose a track"),
            "music-current-artist",
        );
        current.set_max_width_chars(26);
        current_artist.set_max_width_chars(26);
        current_artist.add_css_class("music-player-artist");
        current_artist.add_css_class("dim-label");
        let player_status = metadata_label("", "music-player-status");
        player_status.add_css_class("caption");
        // Unlike personal metadata, a fixed error/loading caption must remain
        // readable in full. Keep it outside the homogeneous grid: wrapping in
        // a wing can produce a GTK height-for-width min/natural-size conflict.
        player_status.set_wrap(true);
        player_status.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        player_status.set_lines(-1);
        player_status.set_ellipsize(gtk::pango::EllipsizeMode::None);
        player_status.set_margin_start(4);
        player_status.set_margin_end(4);
        player_status.set_margin_bottom(4);
        player_status.set_visible(false);
        // The metadata group uses its natural text width inside the expanded
        // track button. Extra clickable space stays after the group, rather
        // than separating the cache mark from its two text lines.
        let text_and_cache = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        text_and_cache.set_widget_name("music-current-metadata-group");
        text_and_cache.set_hexpand(false);
        text_and_cache.set_halign(gtk::Align::Start);
        let current_cache = cache_presence::indicator("music-current-cache");
        labels.append(&current);
        labels.append(&current_artist);
        text_and_cache.append(&labels);
        text_and_cache.append(&current_cache);
        // The bottom bar grows upward only while feedback is visible; the
        // transport and timeline keep their existing bottom anchoring.
        player_bar.prepend(&player_status);
        current_track.append(&text_and_cache);
        columns.attach(&metadata, 0, 0, 2, 1);

        let transport = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        transport.set_halign(gtk::Align::Center);
        transport.set_valign(gtk::Align::Center);
        transport.add_css_class("music-transport");
        transport.set_widget_name("music-transport");
        let shuffle = gtk::ToggleButton::new();
        shuffle.set_icon_name("karin-arrows-shuffle-symbolic");
        shuffle.set_widget_name("music-shuffle");
        shuffle.set_tooltip_text(Some(tr!("Перемешать очередь", "Shuffle Queue")));
        shuffle.update_property(&[gtk::accessible::Property::Label(tr!(
            "Перемешать очередь",
            "Shuffle Queue"
        ))]);
        shuffle.add_css_class("flat");
        shuffle.set_size_request(44, 44);
        let previous = icon_button(
            "karin-player-skip-back-symbolic",
            tr!("Предыдущий трек", "Previous Track"),
        );
        previous.set_widget_name("music-previous");
        let play = gtk::Button::new();
        play.set_valign(gtk::Align::Center);
        play.set_tooltip_text(Some(tr!(
            "Воспроизвести выбранный трек",
            "Play Selected Track"
        )));
        play.update_property(&[gtk::accessible::Property::Label(tr!(
            "Воспроизвести выбранный трек",
            "Play Selected Track"
        ))]);
        let play_surface = gtk::Overlay::new();
        let play_icon = gtk::Image::from_icon_name("karin-player-play-symbolic");
        play_icon.set_pixel_size(16);
        play_surface.set_child(Some(&play_icon));
        let play_loading = gtk::Spinner::new();
        play_loading.set_widget_name("music-play-loading");
        play_loading.set_size_request(16, 16);
        play_loading.set_halign(gtk::Align::Center);
        play_loading.set_valign(gtk::Align::Center);
        play_loading.set_can_target(false);
        play_loading.set_visible(false);
        play_surface.add_overlay(&play_loading);
        play_surface.set_measure_overlay(&play_loading, false);
        play.set_child(Some(&play_surface));
        play.set_widget_name("music-play");
        play.set_sensitive(false);
        play.add_css_class("circular");
        play.add_css_class("suggested-action");
        play.set_size_request(48, 48);
        let next = icon_button(
            "karin-player-skip-forward-symbolic",
            tr!("Следующий трек", "Next Track"),
        );
        next.set_widget_name("music-next");
        let repeat = repeat_button();
        repeat.set_valign(gtk::Align::Center);
        repeat.set_widget_name("music-repeat");
        repeat.add_css_class("flat");
        for control in [&previous, &next, &repeat] {
            control.add_css_class("flat");
            control.set_size_request(44, 44);
        }
        transport.append(&shuffle);
        transport.append(&previous);
        transport.append(&play);
        transport.append(&next);
        transport.append(&repeat);
        let footer_reactions = ReactionSlots::new(44);
        let transport_row = footer_reactions.surround(&transport, None);
        transport_row.set_valign(gtk::Align::Center);
        columns.attach(&transport_row, 0, 1, 3, 1);

        let timeline = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        timeline.add_css_class("music-player-timeline");
        timeline.set_widget_name("music-player-timeline");
        let progress = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.01);
        progress.set_draw_value(false);
        progress.set_hexpand(true);
        progress.set_sensitive(false);
        progress.set_widget_name("music-progress");
        progress.set_tooltip_text(Some(tr!("Позиция воспроизведения", "Playback Position")));
        progress.update_property(&[gtk::accessible::Property::Label(tr!(
            "Позиция воспроизведения",
            "Playback Position"
        ))]);
        let position = text("— / —", "caption");
        position.set_wrap(false);
        position.set_hexpand(false);
        position.set_widget_name("music-position");
        timeline.append(&progress);
        timeline.append(&position);
        let timeline_clamp = adw::Clamp::builder()
            .maximum_size(420)
            .tightening_threshold(240)
            .child(&timeline)
            .build();
        timeline_clamp.set_widget_name("music-player-timeline-clamp");
        columns.attach(&timeline_clamp, 0, 2, 3, 1);

        let utilities = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        utilities.set_widget_name("music-player-utilities");
        utilities.set_halign(gtk::Align::End);
        utilities.set_valign(gtk::Align::Center);
        utilities.set_hexpand(true);
        let current_info = icon_button(
            "karin-info-circle-symbolic",
            tr!(
                "Показать сведения о текущем треке",
                "Show Current Track Info"
            ),
        );
        current_info.set_widget_name("music-current-info");
        current_info.add_css_class("flat");
        current_info.set_sensitive(false);
        current_info.set_size_request(44, 44);
        utilities.append(&current_info);
        let lyrics = gtk::ToggleButton::new();
        lyrics.set_icon_name("karin-file-text-symbolic");
        lyrics.set_widget_name("music-lyrics-toggle");
        lyrics.set_tooltip_text(Some(tr!("Текст песни", "Lyrics")));
        lyrics.update_property(&[gtk::accessible::Property::Label(tr!(
            "Текст песни",
            "Lyrics"
        ))]);
        lyrics.add_css_class("flat");
        lyrics.set_size_request(44, 44);
        lyrics.set_sensitive(false);
        utilities.append(&lyrics);
        let queue = icon_button(
            "karin-playlist-symbolic",
            tr!("Показать очередь", "Show Queue"),
        );
        queue.set_widget_name("music-queue-toggle");
        queue.set_action_name(Some("win.music-queue"));
        queue.add_css_class("flat");
        queue.set_size_request(44, 44);
        utilities.append(&queue);

        let volume = crate::ui::volume_readout::control("music-volume", 0.7);
        utilities.append(&volume.widget);
        #[cfg(test)]
        let volume_menu = volume.menu;
        let volume = volume.scale;
        columns.attach(&utilities, 2, 0, 1, 1);
        // Equal expanding wings keep the transport and seek bar exactly in
        // the middle without forcing the larger transport width on both sides.
        let wings = gtk::SizeGroup::new(gtk::SizeGroupMode::None);
        wings.add_widget(&metadata);
        wings.add_widget(&utilities);
        let layout = columns.layout_manager().expect("native player grid layout");
        let grid_cell = |widget: &gtk::Widget| {
            layout
                .layout_child(widget)
                .downcast::<gtk::GridLayoutChild>()
                .expect("native player grid cell")
                .downgrade()
        };
        let metadata_cell = grid_cell(metadata.upcast_ref());
        let transport_cell = grid_cell(transport_row.upcast_ref());
        let timeline_cell = grid_cell(timeline_clamp.upcast_ref());
        let utility_cell = grid_cell(utilities.upcast_ref());

        // Stop remains an internal/system command. Keeping its existing object
        // preserves controller/test hooks without placing it in the music UI.
        let stop = icon_button(
            "karin-player-stop-symbolic",
            tr!("Остановить воспроизведение", "Stop Playback"),
        );
        stop.set_widget_name("music-stop");
        stop.set_visible(false);
        stop.set_sensitive(false);

        // A focused scale, transport button or utility never changes parents.
        // Only the attachments of the same grid children change with width.
        let weak_columns = columns.downgrade();
        let weak_content = player_bar.downgrade();
        let weak_transport = transport_row.downgrade();
        let weak_utilities = utilities.downgrade();
        let grid_state = Cell::new((true, false));
        let layout_player = Rc::new(move |width: i32| {
            let (Some(bar), Some(transport_row), Some(utilities_row)) = (
                weak_content.upgrade(),
                weak_transport.upgrade(),
                weak_utilities.upgrade(),
            ) else {
                return;
            };
            let usable = width - bar.margin_start() - bar.margin_end();
            let condensed = bar.has_css_class("music-player-condensed");
            let transport_min = transport_row.measure(gtk::Orientation::Horizontal, -1).0;
            let utilities_min = utilities_row.measure(gtk::Orientation::Horizontal, -1).0;
            let narrow = usable < 720.max(transport_min + 2 * utilities_min + 16);
            let target = (narrow, condensed);
            if width <= 0 || grid_state.replace(target) == target {
                return;
            }
            let (Some(columns), Some(metadata), Some(transport), Some(timeline), Some(utilities)) = (
                weak_columns.upgrade(),
                metadata_cell.upgrade(),
                transport_cell.upgrade(),
                timeline_cell.upgrade(),
                utility_cell.upgrade(),
            ) else {
                return;
            };
            wings.set_mode(if narrow {
                gtk::SizeGroupMode::None
            } else {
                gtk::SizeGroupMode::Horizontal
            });
            if narrow {
                metadata.set_column_span(2);
                metadata.set_row_span(1);
                utilities.set_row_span(1);
                transport.set_column(0);
                transport.set_row(1);
                transport.set_column_span(3);
                timeline.set_column(0);
                timeline.set_row(2);
                timeline.set_column_span(3);
                columns.set_row_spacing(if condensed { 1 } else { 4 });
                bar.add_css_class("music-player-compact");
            } else {
                metadata.set_column_span(1);
                metadata.set_row_span(2);
                utilities.set_row_span(2);
                transport.set_column(1);
                transport.set_row(0);
                transport.set_column_span(1);
                timeline.set_column(1);
                timeline.set_row(1);
                timeline.set_column_span(1);
                columns.set_row_spacing(if condensed { 0 } else { 2 });
                bar.remove_css_class("music-player-compact");
            }
        });
        allow_child_to_shrink(&footer);

        // No queue selection or placeholder makes a player appear. The
        // existing controller reveals this one native surface only for an
        // actual play request/runtime; a paused active track retains it.
        let player_revealer = gtk::Revealer::builder()
            .child(&player_bar)
            .transition_type(gtk::RevealerTransitionType::SlideUp)
            .transition_duration(240)
            .reveal_child(false)
            .build();
        player_revealer.set_widget_name("music-player-revealer");
        let weak_host = footer.downgrade();
        let weak_bar = player_bar.downgrade();
        let arrange_for_width = layout_player.clone();
        player_revealer.connect_reveal_child_notify(move |revealer| {
            if !revealer.reveals_child() {
                return;
            }
            if let (Some(host), Some(bar)) = (weak_host.upgrade(), weak_bar.upgrade()) {
                // The same idempotent arrangement runs before revealing a
                // previously unmapped child, using only actual host geometry.
                layout_player(host.width());
                bar.set_visible(true);
            }
        });
        let weak_bar = player_bar.downgrade();
        player_revealer.connect_child_revealed_notify(move |revealer| {
            // A Stop during an opening still animates back from its current
            // position. Keep every closing frame until GTK reaches zero.
            if !revealer.reveals_child()
                && !revealer.is_child_revealed()
                && let Some(bar) = weak_bar.upgrade()
            {
                bar.set_visible(false);
            }
        });
        footer.append(&player_revealer);

        Self {
            player_bar: footer,
            arrange_for_width,
            player_revealer,
            player_main,
            current,
            current_artist,
            current_cache,
            current_art,
            current_art_button,
            current_info,
            footer_reactions,
            position,
            player_status,
            play,
            stop,
            previous,
            next,
            queue,
            lyrics,
            shuffle,
            repeat,
            progress,
            volume,
            #[cfg(test)]
            volume_menu,
        }
    }
}

pub(super) fn apply_layout_preference(
    player_main: &gtk::Box,
    layout: crate::settings::PlayerBarLayout,
) {
    let Some(content) = player_main.parent() else {
        return;
    };
    let compact = layout == crate::settings::PlayerBarLayout::Compact;
    if content.has_css_class("music-player-condensed") == compact {
        return;
    }
    // Keep the bottom safe inset and the seek row under transport in both modes.
    content.set_margin_top(if compact { 2 } else { 8 });
    if compact {
        content.add_css_class("music-player-condensed");
    } else {
        content.remove_css_class("music-player-condensed");
    }
}

pub(in crate::ui) fn repeat_button() -> gtk::Button {
    let button = gtk::Button::new();
    let surface = gtk::Overlay::new();
    let icon = gtk::Image::from_icon_name("karin-repeat-symbolic");
    icon.set_pixel_size(16);
    surface.set_child(Some(&icon));
    let one = gtk::Label::new(Some("1"));
    one.set_widget_name("music-repeat-one-badge");
    one.add_css_class("music-repeat-one-badge");
    one.set_halign(gtk::Align::End);
    one.set_valign(gtk::Align::Start);
    one.set_can_target(false);
    one.set_visible(false);
    surface.add_overlay(&one);
    surface.set_measure_overlay(&one, false);
    button.set_child(Some(&surface));
    button.add_css_class("music-repeat-control");
    button.set_tooltip_text(Some(tr!("Повтор выключен", "Repeat Off")));
    button.update_property(&[gtk::accessible::Property::Label(tr!(
        "Повтор выключен",
        "Repeat Off"
    ))]);
    button
}

pub(in crate::ui) fn set_order_presentation(
    shuffle: &gtk::ToggleButton,
    repeat: &gtk::Button,
    shuffle_active: bool,
    repeat_mode: crate::queue::RepeatMode,
    can_change_order: bool,
) {
    use crate::queue::RepeatMode;

    shuffle.set_active(shuffle_active);
    shuffle.set_sensitive(can_change_order);
    repeat.set_sensitive(can_change_order);
    set_repeat_one_badge(repeat, repeat_mode == RepeatMode::One);
    if repeat_mode == RepeatMode::Off {
        repeat.remove_css_class("active");
    } else {
        repeat.add_css_class("active");
    }
    let shuffle_label = if shuffle_active {
        tr!("Перемешивание включено", "Shuffle On")
    } else {
        tr!("Перемешивание выключено", "Shuffle Off")
    };
    let repeat_label = match repeat_mode {
        RepeatMode::Off => tr!("Повтор выключен", "Repeat Off"),
        RepeatMode::Queue => tr!("Повтор очереди", "Repeat Queue"),
        RepeatMode::One => tr!("Повтор одного трека", "Repeat One"),
    };
    for (control, label) in [
        (shuffle.upcast_ref::<gtk::Widget>(), shuffle_label),
        (repeat.upcast_ref(), repeat_label),
    ] {
        if control.tooltip_text().as_deref() != Some(label) {
            control.set_tooltip_text(Some(label));
            control.update_property(&[gtk::accessible::Property::Label(label)]);
        }
    }
}

/// Only one existing label changes visibility. Playback mode remains queue
/// state, and the permanent overlay never changes the transport's measurement.
pub(super) fn set_repeat_one_badge(button: &gtk::Button, one: bool) {
    if let Some(badge) = repeat_one_badge(button) {
        badge.set_visible(one);
    }
}

pub(super) fn repeat_one_badge(button: &gtk::Button) -> Option<gtk::Label> {
    button
        .child()?
        .downcast::<gtk::Overlay>()
        .ok()?
        .last_child()?
        .downcast()
        .ok()
}

/// Normal source resolution/preparation uses the existing transport's native
/// spinner. Its stable icon remains measured, so loading -> playing does not
/// change the footer's height during the reveal. Real errors keep their row.
pub(super) fn set_play_presentation(button: &gtk::Button, playing: bool, loading: bool) {
    let Some(surface) = button.child().and_downcast::<gtk::Overlay>() else {
        return;
    };
    if let Some(icon) = surface.child().and_downcast::<gtk::Image>() {
        let name = if playing {
            "karin-player-pause-symbolic"
        } else {
            "karin-player-play-symbolic"
        };
        if icon.icon_name().as_deref() != Some(name) {
            icon.set_icon_name(Some(name));
        }
        icon.set_opacity(if loading { 0.0 } else { 1.0 });
    }
    if let Some(spinner) = play_loading_spinner(button) {
        spinner.set_spinning(loading);
        spinner.set_visible(loading);
    }
}

pub(super) fn play_loading_spinner(button: &gtk::Button) -> Option<gtk::Spinner> {
    button
        .child()?
        .downcast::<gtk::Overlay>()
        .ok()?
        .last_child()?
        .downcast()
        .ok()
}

fn metadata_label(value: &str, name: &str) -> gtk::Label {
    let label = text(value, "");
    label.set_widget_name(name);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_lines(1);
    label.set_wrap(false);
    label.set_width_chars(1);
    label.set_max_width_chars(26);
    label
}
