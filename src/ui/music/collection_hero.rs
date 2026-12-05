// SPDX-License-Identifier: GPL-3.0-or-later
//! A liked collection's native identity and truthful loaded-source summary.
//!
//! The controller supplies the buttons and the admitted source snapshot.
//! This component neither requests music nor owns playback.

use crate::i18n::{tr, tr_format};
use std::cell::Cell;

use adw::prelude::*;
use gtk::glib;

use super::wrap_row::{RowAlignment, WrapRow};
use crate::music::Track;

#[derive(Clone)]
pub(super) struct LikedCollectionHero {
    widget: gtk::Box,
    facts: gtk::Label,
    wave: gtk::Button,
}

impl LikedCollectionHero {
    /// The caller retains action sensitivity, request epochs and lifecycle.
    /// Supplied buttons must be unparented before insertion into this hero.
    pub(super) fn new(
        play: &gtk::Button,
        wave: &gtk::Button,
        download: &gtk::Button,
        refresh: &gtk::Button,
        download_status: &gtk::Label,
    ) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        widget.set_widget_name("music-liked-hero");
        widget.add_css_class("music-liked-hero");
        widget.set_hexpand(true);
        widget.set_margin_top(8);
        widget.set_margin_bottom(8);

        // A stock symbolic heart and theme color are Karin's own composition,
        // not an image/asset copied from another music client or account.
        let cover = gtk::Image::from_icon_name(super::interactions::like_icon_name(Some(true)));
        cover.set_widget_name("music-liked-cover");
        cover.add_css_class("music-liked-cover");
        cover.set_pixel_size(40);
        cover.set_size_request(88, 88);
        cover.set_halign(gtk::Align::Start);
        cover.set_valign(gtk::Align::Center);
        cover.update_property(&[gtk::accessible::Property::Label(tr!(
            "Коллекция понравившихся треков",
            "Liked Tracks Collection"
        ))]);
        widget.append(&cover);

        let metadata = gtk::Box::new(gtk::Orientation::Vertical, 10);
        metadata.set_widget_name("music-liked-metadata");
        metadata.set_hexpand(true);
        metadata.set_valign(gtk::Align::Center);
        let title = gtk::Label::new(Some(tr!("Мне нравится", "Liked Tracks")));
        title.set_widget_name("music-liked-title");
        title.add_css_class("music-collection-title");
        title.set_xalign(0.0);
        title.set_wrap(true);
        title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        title.set_width_chars(1);
        metadata.append(&title);
        let facts = gtk::Label::new(Some(tr!("Загрузка коллекции…", "Loading collection…")));
        facts.set_widget_name("music-liked-facts");
        facts.add_css_class("music-collection-facts");
        facts.add_css_class("dim-label");
        facts.set_xalign(0.0);
        facts.set_wrap(true);
        facts.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        facts.set_width_chars(1);
        metadata.append(&facts);

        // Wrapping participates in GTK's width measurement, including the
        // first frame of a resize from a wide layout to a compact one.
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        actions.set_layout_manager(Some(WrapRow::new(RowAlignment::Start, 8, 6)));
        actions.set_widget_name("music-liked-actions");
        actions.add_css_class("music-liked-actions");
        play.add_css_class("suggested-action");
        play.add_css_class("pill");
        wave.add_css_class("pill");
        refresh.set_widget_name("music-liked-refresh");
        for button in [play, wave, download, refresh] {
            button.set_valign(gtk::Align::Center);
            actions.append(button);
        }
        metadata.append(&actions);
        metadata.append(download_status);
        widget.append(&metadata);

        // Observe the real content width, including an open pinned panel. No
        // controller is borrowed from map/layout, no widgets are reparented on
        // resize, and unchanged tiers cause no property writes or relayout.
        // Weak children avoid retaining private views after logout/removal.
        let weak_cover = cover.downgrade();
        let profile = Cell::new(0);
        widget.add_tick_callback(move |host, _| {
            let width = host.width();
            let Some(cover) = weak_cover.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if width > 0 {
                let next = width_profile(width);
                if profile.replace(next) != next {
                    let (art_size, icon_size) = profile_sizes(next);
                    cover.set_size_request(art_size, art_size);
                    cover.set_pixel_size(icon_size);
                    host.set_spacing(if next == 0 { 16 } else { 24 });
                }
            }
            glib::ControlFlow::Continue
        });

        Self {
            widget,
            facts,
            wave: wave.clone(),
        }
    }

    pub(super) fn widget(&self) -> &gtk::Box {
        &self.widget
    }

    /// Describe all admitted source occurrences, never just filtered matches.
    /// `complete` is false for remote continuation, omitted records, a local
    /// bound, retired data or an incomplete/error snapshot. No remote total is
    /// inferred from a page length or metadata's unverified count hint.
    pub(super) fn update<'a>(
        &self,
        count: usize,
        items: impl Iterator<Item = &'a Track>,
        complete: bool,
    ) {
        self.wave.set_sensitive(!complete || count > 0);
        let value = collection_facts(count, items, complete);
        self.facts.set_text(&value);
        self.facts
            .update_property(&[gtk::accessible::Property::Label(&value)]);
    }
}

fn width_profile(width: i32) -> u8 {
    if width >= 1_000 {
        2
    } else if width >= 640 {
        1
    } else {
        0
    }
}

fn profile_sizes(profile: u8) -> (i32, i32) {
    match profile {
        2 => (192, 88),
        1 => (144, 64),
        _ => (88, 40),
    }
}

pub(super) fn collection_facts<'a>(
    item_count: usize,
    mut items: impl Iterator<Item = &'a Track>,
    complete: bool,
) -> String {
    let count = super::track_count_text(item_count as u64);
    if !complete {
        return tr_format!("Загружено: {count}", "Loaded: {count}");
    }
    if item_count == 0 {
        return count;
    }
    // Sum musical occurrences, including repeated IDs. One missing duration
    // or overflow makes a total unknowable; it never becomes a partial sum.
    let duration = items.try_fold(0_u64, |total, track| total.checked_add(track.duration_ms?));
    match duration {
        Some(duration) => format!("{count} · {}", duration_summary(duration)),
        None => count,
    }
}

fn duration_summary(milliseconds: u64) -> String {
    let minutes = milliseconds / 60_000;
    let hours = minutes / 60;
    let remainder = minutes % 60;
    match (hours, remainder) {
        (0, 0) => tr!("менее минуты", "less than a minute").to_owned(),
        (0, minutes) => tr_format!("{minutes} мин", "{minutes} min"),
        (hours, 0) => tr_format!("{hours} ч", "{hours} hr"),
        (hours, minutes) => tr_format!("{hours} ч {minutes} мин", "{hours} hr {minutes} min"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(duration: Option<u64>) -> Track {
        Track {
            id: "1".to_owned(),
            title: "Синтетический трек".to_owned(),
            artists: Vec::new(),
            artist_links: Vec::new(),
            album_id: None,
            album_title: None,
            duration_ms: duration,
            cover: None,
            explicit: false,
            available: true,
        }
    }

    fn facts(items: &[Track], complete: bool) -> String {
        collection_facts(items.len(), items.iter(), complete)
    }

    #[test]
    fn partial_collection_never_claims_a_total_or_duration() {
        let items = [track(Some(180_000)), track(Some(240_000))];
        assert_eq!(facts(&items, false), "Загружено: 2 трека");
        assert_eq!(facts(&[], false), "Загружено: 0 треков");
    }

    #[test]
    fn complete_duration_counts_occurrences_not_distinct_ids() {
        let repeated = track(Some(180_000));
        assert_eq!(
            facts(&[repeated.clone(), repeated], true),
            "2 трека · 6 мин"
        );
        assert_eq!(duration_summary(3_660_000), "1 ч 1 мин");
        assert_eq!(duration_summary(3_600_000), "1 ч");
    }

    #[test]
    fn unknown_overflow_or_empty_duration_is_not_a_partial_total() {
        assert_eq!(facts(&[track(Some(180_000)), track(None)], true), "2 трека");
        assert_eq!(
            facts(&[track(Some(u64::MAX)), track(Some(1))], true),
            "2 трека"
        );
        assert_eq!(facts(&[], true), "0 треков");
    }

    #[test]
    fn cover_sizes_use_actual_collection_width_including_pinned_layout() {
        assert_eq!(profile_sizes(width_profile(362)), (88, 40));
        assert_eq!(profile_sizes(width_profile(584)), (88, 40));
        assert_eq!(profile_sizes(width_profile(850)), (144, 64));
        assert_eq!(profile_sizes(width_profile(1_040)), (192, 88));
    }
}
