// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded lyrics and related tracks in separate modes of the existing pane.

mod diagnostics;
mod lyric_row;

use crate::i18n::{tr, tr_format};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

use adw::prelude::*;
use gtk::{gio, glib};

use super::{Controller, MusicError, Operation, Track, icon_button};
use crate::{
    artwork::ArtworkLoader,
    lyrics::{Lyrics, LyricsSource},
    music::{
        interactions::{InteractionError, TrackReaction},
        track_extras::{LyricsRequest, SimilarTracks},
    },
    playback::{PlaybackSnapshot, PlaybackState},
};

const RELATED_PAGE: usize = 10;
const LINE_TRANSITION_MS: u32 = 300;
const MAX_LINE_FRAME_US: i64 = 30_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ticket {
    selection: u64,
    request: u64,
}

#[derive(Clone, Copy)]
pub(super) enum RelatedAction {
    Play,
    Wave,
    Next,
    Enqueue,
    Details,
    Like,
    Dislike,
}

#[derive(Clone)]
pub(super) enum ExtrasAction {
    RememberExternal(bool),
    Lyrics {
        track: Track,
        ticket: Ticket,
        request: LyricsRequest,
    },
    Similar {
        track: Track,
        ticket: Ticket,
    },
    Related {
        track: Track,
        ticket: Ticket,
        action: RelatedAction,
    },
}

// Both roots belong to the same TrackPane stack. Signal closures hold Weak;
// lyrics, recommendations and copy state disappear with that pane/session.
struct Inner {
    queue_available: gtk::Button,
    widget: gtk::Box,
    lyrics_widget: gtk::Box,
    action: Rc<dyn Fn(ExtrasAction)>,
    selected: RefCell<Option<Track>>,
    epoch: Cell<u64>,
    info_active: Cell<bool>,
    lyrics_active: Cell<bool>,
    expanded: Cell<bool>,
    visible_scheduled: Cell<bool>,
    lyrics_serial: Cell<u64>,
    similar_serial: Cell<u64>,
    lyrics_started: Cell<bool>,
    similar_started: Cell<bool>,
    lyrics_loading: Cell<bool>,
    similar_loading: Cell<bool>,
    lyrics_request: Cell<LyricsRequest>,
    auto_external: Cell<bool>,
    external_attempted: Cell<bool>,
    external_eligible: Cell<bool>,
    lyrics: RefCell<Option<Lyrics>>,
    synchronized: Cell<bool>,
    active: Cell<Option<u32>>,
    lyric_clock: Cell<Option<LyricClock>>,
    following: Cell<bool>,
    follow_revision: Cell<u64>,
    scroll_transition: Cell<Option<LineTransition>>,
    visible_lines: RefCell<BTreeMap<u32, glib::WeakRef<gtk::Label>>>,
    line_transitions: RefCell<BTreeMap<u32, LineTransition>>,
    presentation_tick: RefCell<Option<gtk::TickCallbackId>>,
    diagnostics: diagnostics::Trace,
    lyrics_title: gtk::Label,
    lyrics_artist: gtk::Label,
    lyrics_status: gtk::Label,
    lyrics_spinner: gtk::Spinner,
    source: gtk::Label,
    lyrics_retry: gtk::Button,
    external: gtk::Button,
    external_action: gio::SimpleAction,
    external_consent: RefCell<Option<adw::AlertDialog>>,
    copy: gio::SimpleAction,
    #[cfg(test)]
    lyrics_actions: gtk::MenuButton,
    follow: gtk::Button,
    lyrics_model: gtk::StringList,
    lyrics_list: gtk::ListView,
    lyrics_scroll: gtk::ScrolledWindow,
    similar_status: gtk::Label,
    similar_spinner: gtk::Spinner,
    similar_retry: gtk::Button,
    similar_rows: gtk::ListBox,
    similar_more: gtk::Button,
    related: RefCell<Vec<Track>>,
    shown: Cell<usize>,
    loader: RefCell<Option<ArtworkLoader>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LyricClock {
    playback_intent: u64,
    generation: u64,
    source_revision: u64,
    seek_serial: u64,
}

// Row emphasis and its Follow movement share a native presentation tick.
// The existing player clock decides the line independently of either effect.
#[derive(Clone, Copy)]
struct LineTransition {
    last_frame: Option<i64>,
    elapsed: i64,
    from: f64,
    to: f64,
    value: f64,
}

impl LineTransition {
    fn new(from: f64, to: f64) -> Self {
        Self {
            last_frame: None,
            elapsed: 0,
            from,
            to,
            value: from,
        }
    }

    fn advance(&mut self, frame_time: i64) -> bool {
        // GTK may deliver the next paint hundreds of milliseconds late.
        // Neither glyphs nor the viewport should cross the whole distance on
        // the first frame after such a stall.
        let previous = self.last_frame.replace(frame_time).unwrap_or(frame_time);
        self.elapsed += (frame_time - previous).clamp(0, MAX_LINE_FRAME_US);
        let duration = i64::from(LINE_TRANSITION_MS) * 1000;
        if self.elapsed >= duration {
            self.value = self.to;
            return false;
        }
        let progress = adw::Easing::EaseInOutSine.ease(self.elapsed as f64 / duration as f64);
        self.value = self.from + (self.to - self.from) * progress;
        true
    }
}

pub(super) struct ExtrasView {
    /// Normal Track Info contains recommendations, never the song text.
    pub widget: gtk::Box,
    pub(super) lyrics_widget: gtk::Box,
    inner: Rc<Inner>,
}

impl ExtrasView {
    pub(super) fn new(queue_available: &gtk::Button, action: Rc<dyn Fn(ExtrasAction)>) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 10);
        widget.set_widget_name("music-track-extras");
        let similar_heading = wrap(tr!("Похожие треки", "Similar Tracks"), "heading");
        similar_heading.set_widget_name("music-similar-heading");
        widget.append(&similar_heading);
        let (similar_status, similar_spinner, similar_retry) =
            feedback(&widget, "", "music-similar");
        similar_spinner.update_property(&[gtk::accessible::Property::Label(tr!(
            "Загрузка похожих треков",
            "Loading Similar Tracks"
        ))]);
        let similar_rows = super::list();
        similar_rows.set_widget_name("music-similar-rows");
        similar_rows.remove_css_class("boxed-list");
        similar_rows.add_css_class("music-track-list");
        similar_rows.set_visible(false);
        widget.append(&similar_rows);
        let similar_more = gtk::Button::with_label(tr!("Показать ещё", "Show More"));
        similar_more.set_widget_name("music-similar-more");
        similar_more.set_halign(gtk::Align::Start);
        similar_more.set_visible(false);
        widget.append(&similar_more);

        let lyrics_widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        lyrics_widget.set_widget_name("music-lyrics-view");
        lyrics_widget.set_vexpand(true);
        super::super::margins(&lyrics_widget, 16);
        lyrics_widget.set_margin_top(8);
        let lyrics_title = wrap("", "title-3");
        lyrics_title.set_widget_name("music-lyrics-title");
        lyrics_title.set_lines(2);
        lyrics_title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        lyrics_widget.append(&lyrics_title);
        let lyrics_artist = wrap("", "dim-label");
        lyrics_artist.set_widget_name("music-lyrics-artist");
        lyrics_artist.set_lines(1);
        lyrics_artist.set_ellipsize(gtk::pango::EllipsizeMode::End);
        lyrics_widget.append(&lyrics_artist);
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let source = wrap("", "caption");
        source.set_widget_name("music-lyrics-source");
        source.add_css_class("dim-label");
        source.set_hexpand(true);
        source.set_visible(false);
        toolbar.append(&source);
        let lyrics_actions = gtk::MenuButton::builder()
            .icon_name("karin-dots-vertical-symbolic")
            .build();
        lyrics_actions.set_widget_name("music-lyrics-actions");
        lyrics_actions.set_tooltip_text(Some(tr!("Действия с текстом", "Lyrics Actions")));
        lyrics_actions.update_property(&[gtk::accessible::Property::Label(tr!(
            "Действия с текстом",
            "Lyrics Actions"
        ))]);
        lyrics_actions.add_css_class("flat");
        let actions = gio::SimpleActionGroup::new();
        let copy = gio::SimpleAction::new("copy", None);
        copy.set_enabled(false);
        actions.add_action(&copy);
        let external_action = gio::SimpleAction::new("external", None);
        external_action.set_enabled(false);
        actions.add_action(&external_action);
        lyrics_widget.insert_action_group("lyrics", Some(&actions));
        let menu = gio::Menu::new();
        menu.append(
            Some(tr!("Копировать текст", "Copy Lyrics")),
            Some("lyrics.copy"),
        );
        menu.append(
            Some(tr!("Искать в LRCLIB…", "Search LRCLIB…")),
            Some("lyrics.external"),
        );
        lyrics_actions.set_menu_model(Some(&menu));
        toolbar.append(&lyrics_actions);
        lyrics_widget.append(&toolbar);
        let (lyrics_status, lyrics_spinner, lyrics_retry) = feedback(
            &lyrics_widget,
            tr!(
                "Выберите композицию, чтобы загрузить текст.",
                "Choose a track to load its lyrics."
            ),
            "music-lyrics",
        );
        lyrics_spinner.update_property(&[gtk::accessible::Property::Label(tr!(
            "Загрузка текста",
            "Loading Lyrics"
        ))]);
        let factory = gtk::SignalListItemFactory::new();
        let lyrics_model = gtk::StringList::new(&[]);
        let selection = gtk::NoSelection::new(Some(lyrics_model.clone()));
        let lyrics_list = gtk::ListView::new(Some(selection), Some(factory.clone()));
        lyrics_list.set_widget_name("music-lyrics-lines");
        lyrics_list.add_css_class("karin-lyrics-lines");
        lyrics_list.set_single_click_activate(false);
        let lyrics_scroll = gtk::ScrolledWindow::builder()
            // Give the wrapped text the clear column even when the native
            // scrollbar is revealed by a pointer or a Follow movement.
            .overlay_scrolling(false)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .vexpand(true)
            .hexpand(true)
            .child(&lyrics_list)
            .build();
        lyrics_scroll.set_widget_name("music-lyrics-scroll");
        lyrics_scroll.set_visible(false);
        lyrics_widget.append(&lyrics_scroll);
        let follow =
            gtk::Button::with_label(tr!("Вернуться к текущей строке", "Return to Current Line"));
        follow.set_widget_name("music-lyrics-follow");
        follow.set_halign(gtk::Align::Center);
        follow.set_visible(false);
        lyrics_widget.append(&follow);
        let external = gtk::Button::new();
        let external_label = wrap(
            tr!("Найти синхронизированный текст", "Find Synced Lyrics"),
            "body",
        );
        external_label.set_xalign(0.5);
        external.set_child(Some(&external_label));
        external.set_widget_name("music-lyrics-external");
        external.set_tooltip_text(Some(tr!(
            "Найти синхронизированный текст в LRCLIB",
            "Find Synced Lyrics in LRCLIB"
        )));
        external.set_halign(gtk::Align::Fill);
        external.add_css_class("suggested-action");
        external.set_sensitive(false);
        lyrics_widget.append(&external);

        let inner = Rc::new(Inner {
            queue_available: queue_available.clone(),
            widget: widget.clone(),
            lyrics_widget: lyrics_widget.clone(),
            action,
            selected: RefCell::new(None),
            epoch: Cell::new(0),
            info_active: Cell::new(false),
            lyrics_active: Cell::new(false),
            expanded: Cell::new(false),
            visible_scheduled: Cell::new(false),
            lyrics_serial: Cell::new(0),
            similar_serial: Cell::new(0),
            lyrics_started: Cell::new(false),
            similar_started: Cell::new(false),
            lyrics_loading: Cell::new(false),
            similar_loading: Cell::new(false),
            lyrics_request: Cell::new(LyricsRequest::Yandex),
            auto_external: Cell::new(false),
            external_attempted: Cell::new(false),
            external_eligible: Cell::new(false),
            lyrics: RefCell::new(None),
            synchronized: Cell::new(false),
            active: Cell::new(None),
            lyric_clock: Cell::new(None),
            following: Cell::new(true),
            follow_revision: Cell::new(0),
            scroll_transition: Cell::new(None),
            visible_lines: RefCell::new(BTreeMap::new()),
            line_transitions: RefCell::default(),
            presentation_tick: RefCell::default(),
            diagnostics: diagnostics::Trace::default(),
            lyrics_title,
            lyrics_artist,
            lyrics_status,
            lyrics_spinner,
            source,
            lyrics_retry,
            external,
            external_action,
            external_consent: RefCell::new(None),
            copy,
            #[cfg(test)]
            lyrics_actions,
            follow,
            lyrics_model,
            lyrics_list,
            lyrics_scroll,
            similar_status,
            similar_spinner,
            similar_retry,
            similar_rows,
            similar_more,
            related: RefCell::new(Vec::new()),
            shown: Cell::new(0),
            loader: RefCell::new(None),
        });
        factory.connect_setup(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            item.set_child(Some(&lyric_row::LyricRow::new()));
        });
        factory.connect_bind({
            let weak = Rc::downgrade(&inner);
            move |_, item| {
                let (Some(this), Some(item)) =
                    (weak.upgrade(), item.downcast_ref::<gtk::ListItem>())
                else {
                    return;
                };
                let (Some(value), Some(row)) = (
                    item.item().and_downcast::<gtk::StringObject>(),
                    item.child().and_downcast::<lyric_row::LyricRow>(),
                ) else {
                    return;
                };
                let position = item.position();
                row.set_expanded(this.expanded.get());
                let label = row.bind(
                    &value.string(),
                    this.synchronized.get(),
                    this.line_strength(position),
                );
                style_line(&label, position, this.active.get(), this.synchronized.get());
                this.visible_lines
                    .borrow_mut()
                    .insert(position, label.downgrade());
            }
        });
        factory.connect_unbind({
            let weak = Rc::downgrade(&inner);
            move |_, item| {
                let Some(row) = item
                    .downcast_ref::<gtk::ListItem>()
                    .and_then(|item| item.child())
                    .and_downcast::<lyric_row::LyricRow>()
                else {
                    return;
                };
                let label = row.unbind();
                if let Some(this) = weak.upgrade() {
                    this.visible_lines
                        .borrow_mut()
                        .retain(|_, old| old.upgrade().is_some_and(|old| old != label));
                }
            }
        });
        connect(&inner);
        Self {
            widget,
            lyrics_widget,
            inner,
        }
    }

    pub(super) fn set_external_preference(&self, enabled: bool) {
        if self.inner.auto_external.replace(enabled) != enabled && enabled {
            // Settings can arrive while a controller render owns its model.
            // Start the visible request only after that GTK dispatch returns.
            schedule_visible(&self.inner);
        }
    }

    pub(super) fn set_embedded(&self, expanded: bool) {
        let this = &self.inner;
        if this.expanded.replace(expanded) == expanded {
            return;
        }
        if expanded {
            this.lyrics_widget.add_css_class("karin-lyrics-expanded");
        } else {
            this.lyrics_widget.remove_css_class("karin-lyrics-expanded");
            self.set_lyrics_metadata_visible(true);
        }
        for label in [&this.lyrics_title, &this.lyrics_artist, &this.lyrics_status] {
            label.set_xalign(if expanded { 0.5 } else { 0.0 });
            label.set_justify(if expanded {
                gtk::Justification::Center
            } else {
                gtk::Justification::Left
            });
        }
        for label in this
            .visible_lines
            .borrow()
            .values()
            .filter_map(glib::WeakRef::upgrade)
        {
            if let Some(row) = label.parent().and_downcast::<lyric_row::LyricRow>() {
                row.set_expanded(expanded);
            }
        }
    }

    pub(super) fn set_lyrics_metadata_visible(&self, visible: bool) {
        self.inner.lyrics_title.set_visible(visible);
        self.inner.lyrics_artist.set_visible(visible);
    }

    pub(super) fn set_modes(&self, info_visible: bool, lyrics_visible: bool) {
        let info_changed = self.inner.info_active.replace(info_visible) != info_visible;
        let lyrics_changed = self.inner.lyrics_active.replace(lyrics_visible) != lyrics_visible;
        if !lyrics_visible {
            self.inner.stop_scroll_animation();
            self.inner.dismiss_external_consent();
            if lyrics_changed {
                self.inner.finish_line_transitions();
            }
        }
        if info_changed || lyrics_changed {
            schedule_visible(&self.inner);
        }
    }

    pub(super) fn set_track(&self, track: Option<&Track>, loader: Option<&ArtworkLoader>) {
        let this = &self.inner;
        if this.selected.borrow().as_ref() == track {
            return;
        }
        this.stop_scroll_animation();
        this.dismiss_external_consent();
        this.finish_line_transitions();
        this.epoch.set(this.epoch.get().wrapping_add(1));
        this.selected.replace(track.cloned());
        this.loader.replace(loader.cloned());
        this.lyrics_started.set(false);
        this.external_attempted.set(false);
        this.external_eligible.set(false);
        this.similar_started.set(false);
        this.lyrics_loading.set(false);
        this.similar_loading.set(false);
        this.lyrics.borrow_mut().take();
        this.synchronized.set(false);
        this.active.set(None);
        this.lyric_clock.set(None);
        this.following.set(true);
        this.follow.set_visible(false);
        this.copy.set_enabled(false);
        this.source.set_text("");
        this.source.set_visible(false);
        this.lyrics_model
            .splice(0, this.lyrics_model.n_items(), &[]);
        this.lyrics_scroll.set_visible(false);
        this.lyrics_retry.set_visible(false);
        this.similar_retry.set_visible(false);
        this.lyrics_spinner.stop();
        this.lyrics_spinner.set_visible(false);
        this.similar_spinner.stop();
        this.similar_spinner.set_visible(false);
        this.external.set_sensitive(track.is_some());
        this.external.set_visible(true);
        this.external_action.set_enabled(track.is_some());
        this.related.borrow_mut().clear();
        this.shown.set(0);
        super::clear_list(&this.similar_rows);
        this.similar_rows.set_visible(false);
        this.similar_more.set_visible(false);
        this.lyrics_title
            .set_text(track.map_or("", |track| track.title.as_str()));
        this.lyrics_title
            .set_tooltip_text(track.map(|track| track.title.as_str()));
        let artist = track
            .map(|track| track.artists.join(", "))
            .unwrap_or_default();
        this.lyrics_artist.set_text(&artist);
        this.lyrics_artist
            .set_tooltip_text((!artist.is_empty()).then_some(artist.as_str()));
        this.lyrics_status.set_text("");
        this.similar_status.set_text("");
        this.widget.set_visible(track.is_some());
        schedule_visible(this);
    }

    pub(super) fn lyrics_is_current(&self, ticket: Ticket) -> bool {
        self.inner.epoch.get() == ticket.selection
            && self.inner.lyrics_serial.get() == ticket.request
            && self.inner.selected.borrow().is_some()
    }
    pub(super) fn similar_is_current(&self, ticket: Ticket) -> bool {
        self.inner.epoch.get() == ticket.selection
            && self.inner.similar_serial.get() == ticket.request
            && self.inner.selected.borrow().is_some()
    }

    pub(super) fn show_lyrics(&self, ticket: Ticket, result: Result<Option<Lyrics>, MusicError>) {
        if !self.lyrics_is_current(ticket) {
            return;
        }
        let this = &self.inner;
        diagnostics::result(this.lyrics_request.get(), &result);
        let yandex_without_timing = this.lyrics_request.get() == LyricsRequest::Yandex
            && result.as_ref().is_ok_and(|value| {
                value
                    .as_ref()
                    .is_none_or(|lyrics| lyrics.synchronized.is_empty())
            });
        if this.lyrics_request.get() == LyricsRequest::Yandex {
            this.external_eligible.set(yandex_without_timing);
        }
        this.lyrics_loading.set(false);
        this.lyrics_spinner.stop();
        this.lyrics_spinner.set_visible(false);
        this.external.set_sensitive(true);
        this.external_action.set_enabled(true);
        this.lyrics_retry.set_visible(
            result
                .as_ref()
                .is_err_and(|error| *error != MusicError::LyricsNotPermitted),
        );
        match result {
            Ok(Some(lyrics)) => {
                let synchronized = !lyrics.synchronized.is_empty();
                if this.synchronized.get() && !synchronized {
                    // A later successful plain-only lookup must not replace an
                    // already matched timeline for this same track selection.
                    this.lyrics_status.set_text("");
                    return;
                }
                if this.lyrics_request.get() == LyricsRequest::External
                    && !synchronized
                    && this.lyrics.borrow().is_some()
                {
                    this.lyrics_status.set_text(tr!(
                        "Без синхронизации. Синхронизированный текст не найден.",
                        "Plain lyrics. Synced lyrics were unavailable."
                    ));
                    return;
                }
                let keep_manual = this.synchronized.get() && !this.following.get();
                this.lyrics_status.set_text(if synchronized {
                    ""
                } else {
                    tr!("Без синхронизации", "Plain lyrics")
                });
                this.source.set_text(match lyrics.source {
                    LyricsSource::YandexSupplement => tr!("Яндекс Музыка", "Yandex Music"),
                    LyricsSource::Lrclib => "LRCLIB",
                });
                this.source.set_tooltip_text(Some(tr!(
                    lyrics.source.label(),
                    match lyrics.source {
                        LyricsSource::YandexSupplement => "Yandex Music",
                        LyricsSource::Lrclib => "LRCLIB · external source",
                    }
                )));
                this.source.set_visible(true);
                this.stop_scroll_animation();
                this.finish_line_transitions();
                this.active.set(None);
                this.lyric_clock.set(None);
                this.synchronized.set(synchronized);
                this.external.set_visible(!synchronized);
                let lines = if synchronized {
                    lyrics
                        .synchronized
                        .iter()
                        .map(|line| line.text.as_str())
                        .collect::<Vec<_>>()
                } else {
                    lyrics
                        .plain
                        .split("\n\n")
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .collect::<Vec<_>>()
                };
                this.lyrics_model
                    .splice(0, this.lyrics_model.n_items(), &lines);
                this.lyrics_scroll.set_visible(true);
                this.lyrics.replace(Some(lyrics));
                this.copy.set_enabled(true);
                this.following.set(!keep_manual);
                this.follow.set_visible(synchronized && keep_manual);
                if !keep_manual {
                    this.lyrics_scroll.vadjustment().set_value(0.0);
                }
            }
            Ok(None) => {
                if this.lyrics_request.get() == LyricsRequest::Yandex {
                    this.lyrics.borrow_mut().take();
                    this.synchronized.set(false);
                    this.active.set(None);
                    this.lyrics_model
                        .splice(0, this.lyrics_model.n_items(), &[]);
                    this.lyrics_scroll.set_visible(false);
                    this.source.set_visible(false);
                    this.follow.set_visible(false);
                    this.copy.set_enabled(false);
                }
                this.lyrics_status
                    .set_text(if this.lyrics.borrow().is_some() {
                        tr!(
                            "Синхронизированный текст не найден.",
                            "Synced lyrics were unavailable."
                        )
                    } else {
                        tr!("Текст не найден.", "Lyrics were unavailable.")
                    });
            }
            Err(error) => this.lyrics_status.set_text(extras_error(error)),
        }
        if !this.synchronized.get()
            && this.lyrics.borrow().is_some()
            && this.lyrics_request.get() == LyricsRequest::External
        {
            let status = this.lyrics_status.text();
            if !status.starts_with(tr!("Без синхронизации", "Plain lyrics")) {
                this.lyrics_status.set_text(&tr_format!(
                    "Без синхронизации. {status}",
                    "Plain lyrics. {status}"
                ));
            }
        }
        if yandex_without_timing {
            this.maybe_request_external();
        }
    }

    pub(super) fn show_similar(&self, ticket: Ticket, result: Result<SimilarTracks, MusicError>) {
        if !self.similar_is_current(ticket) {
            return;
        }
        let this = &self.inner;
        this.similar_loading.set(false);
        this.similar_spinner.stop();
        this.similar_spinner.set_visible(false);
        this.similar_retry.set_visible(result.is_err());
        match result {
            Ok(similar) => {
                this.related.replace(similar.tracks);
                let count = this.related.borrow().len();
                this.similar_rows.set_visible(count > 0);
                this.similar_status.set_text(if count == 0 {
                    tr!("Похожих треков нет", "No similar tracks")
                } else if similar.omitted > 0 {
                    tr!("Часть треков недоступна.", "Some tracks are unavailable.")
                } else {
                    ""
                });
                this.shown.set(0);
                super::clear_list(&this.similar_rows);
                this.append_related();
            }
            Err(error) => this.similar_status.set_text(extras_error(error)),
        }
    }

    fn update_position(&self, snapshot: Option<&PlaybackSnapshot>, playback_intent: u64) {
        let this = &self.inner;
        let clock = snapshot.map(|snapshot| LyricClock {
            playback_intent,
            generation: snapshot.generation,
            source_revision: snapshot.source_revision,
            seek_serial: snapshot.seek_serial,
        });
        let same_clock = this.lyric_clock.replace(clock) == clock;
        let next = snapshot
            .and_then(|snapshot| snapshot.position)
            .map(|position| u64::try_from(position.as_millis()).unwrap_or(u64::MAX))
            .and_then(|position_ms| this.lyrics.borrow().as_ref()?.active_line(position_ms))
            .map(|line| line as u32);
        let old = this.active.get();
        this.diagnostics.update(
            snapshot,
            this.synchronized.get(),
            &this.lyrics_list,
            next.is_some(),
            old != next,
            same_clock,
        );
        if old == next && same_clock {
            return;
        }
        // Several timestamped lines may start within one 80 ms player poll.
        // Only the confirmed seek/occurrence/source revision denotes a jump.
        let animate_to = next.filter(|&next| {
            same_clock
                && snapshot.is_some_and(|snapshot| snapshot.state == PlaybackState::Playing)
                && old.is_none_or(|old| next > old)
                && this.lyrics_active.get()
                && this.lyrics_list.is_mapped()
                && this.lyrics_list.settings().is_gtk_enable_animations()
        });
        if let Some(index) = animate_to {
            // Sample before changing the active index. A third fast boundary
            // can retarget the growing line while the first one keeps shrinking.
            this.start_line_transitions(old, index);
        }
        this.active.set(next);
        let a = old.unwrap_or(0);
        let b = next.unwrap_or(0);
        for (position, label) in this.visible_lines.borrow().range(a.min(b)..=a.max(b)) {
            if let Some(label) = label.upgrade() {
                style_line(&label, *position, next, this.synchronized.get());
            }
        }
        if animate_to.is_none() {
            this.finish_line_transitions();
            if old != next {
                for index in old.into_iter().chain(next) {
                    this.paint_line(index, f64::from(next == Some(index)));
                }
            }
        }
        this.follow_active(animate_to.is_none());
    }

    fn defer_unmapped_request(&self, action: &ExtrasAction) {
        let this = &self.inner;
        match action {
            ExtrasAction::Lyrics { ticket, .. } if self.lyrics_is_current(*ticket) => {
                this.lyrics_started.set(false);
                this.lyrics_loading.set(false);
                this.lyrics_spinner.stop();
                this.lyrics_spinner.set_visible(false);
                this.external.set_sensitive(true);
                this.external_action.set_enabled(true);
            }
            ExtrasAction::Similar { ticket, .. } if self.similar_is_current(*ticket) => {
                this.similar_started.set(false);
                this.similar_loading.set(false);
                this.similar_spinner.stop();
                this.similar_spinner.set_visible(false);
            }
            _ => {}
        }
    }
}

impl Inner {
    fn line_strength(&self, position: u32) -> f64 {
        self.line_transitions.borrow().get(&position).map_or_else(
            || f64::from(self.active.get() == Some(position)),
            |motion| motion.value,
        )
    }

    fn paint_line(&self, index: u32, strength: f64) {
        let label = self
            .visible_lines
            .borrow()
            .get(&index)
            .and_then(glib::WeakRef::upgrade);
        if let Some(label) = label {
            lyric_row::emphasize(&label, strength);
        }
    }

    fn finish_line_transitions(&self) {
        for index in self.line_transitions.take().into_keys() {
            self.paint_line(index, f64::from(self.active.get() == Some(index)));
        }
        self.retire_idle_tick();
    }

    fn retire_idle_tick(&self) {
        if self.line_transitions.borrow().is_empty()
            && self.scroll_transition.get().is_none()
            && let Some(tick) = self.presentation_tick.take()
        {
            tick.remove();
            diagnostics::tick(diagnostics::Tick::Cancelled);
        }
    }

    fn start_line_transitions(self: &Rc<Self>, old: Option<u32>, next: u32) {
        let mut transitions = self.line_transitions.borrow_mut();
        for index in old.into_iter().chain([next]) {
            let from = transitions
                .get(&index)
                .map_or_else(|| f64::from(old == Some(index)), |motion| motion.value);
            let to = f64::from(index == next);
            if from == to {
                // A line can be superseded before GTK has ever painted it.
                transitions.remove(&index);
                continue;
            }
            transitions.insert(index, LineTransition::new(from, to));
        }
        drop(transitions);
        self.ensure_presentation_tick();
    }

    fn ensure_presentation_tick(self: &Rc<Self>) {
        if self.presentation_tick.borrow().is_some() {
            return;
        }
        diagnostics::tick(diagnostics::Tick::Started);
        let weak = Rc::downgrade(self);
        let tick = self.lyrics_list.add_tick_callback(move |_, clock| {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let frame = clock.frame_time();
            let mut transitions = this.line_transitions.borrow_mut();
            let mut paint = Vec::with_capacity(transitions.len());
            transitions.retain(|&index, motion| {
                let running = motion.advance(frame);
                paint.push((index, motion.value));
                running
            });
            drop(transitions);
            for (index, value) in paint {
                this.paint_line(index, value);
            }
            if let Some(mut movement) = this.scroll_transition.get() {
                let running = movement.advance(frame);
                this.scroll_transition.set(running.then_some(movement));
                this.lyrics_scroll.vadjustment().set_value(movement.value);
            }
            if this.line_transitions.borrow().is_empty() && this.scroll_transition.get().is_none() {
                this.presentation_tick.take();
                diagnostics::tick(diagnostics::Tick::Completed);
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        self.presentation_tick.replace(Some(tick));
    }

    fn maybe_request_external(self: &Rc<Self>) {
        if self.auto_external.get()
            && self.external_eligible.get()
            && !self.external_attempted.get()
            && self.lyrics_started.get()
            && !self.synchronized.get()
            && !self.lyrics_loading.get()
        {
            diagnostics::consent(true);
            self.request_lyrics(LyricsRequest::External, true);
        }
    }

    fn request_lyrics(self: &Rc<Self>, request: LyricsRequest, force: bool) {
        if !self.lyrics_active.get()
            || !self.lyrics_widget.is_mapped()
            || self.lyrics_loading.get()
            || (!force && self.lyrics_started.get())
        {
            return;
        }
        let Some(track) = self.selected.borrow().clone() else {
            return;
        };
        if request == LyricsRequest::External {
            self.external_attempted.set(true);
        }
        diagnostics::request(request);
        self.lyrics_started.set(true);
        self.lyrics_loading.set(true);
        self.lyrics_request.set(request);
        self.lyrics_serial
            .set(self.lyrics_serial.get().wrapping_add(1));
        self.lyrics_status.set_text(
            if self.lyrics.borrow().is_some() && !self.synchronized.get() {
                tr!("Без синхронизации", "Plain lyrics")
            } else {
                ""
            },
        );
        self.lyrics_retry.set_visible(false);
        self.lyrics_spinner.set_visible(true);
        self.lyrics_spinner.start();
        self.external.set_sensitive(false);
        self.external_action.set_enabled(false);
        (self.action)(ExtrasAction::Lyrics {
            track,
            ticket: Ticket {
                selection: self.epoch.get(),
                request: self.lyrics_serial.get(),
            },
            request,
        });
    }

    fn request_similar(self: &Rc<Self>, force: bool) {
        if !self.info_active.get()
            || !self.widget.is_mapped()
            || self.similar_loading.get()
            || (!force && self.similar_started.get())
        {
            return;
        }
        let Some(track) = self.selected.borrow().clone() else {
            return;
        };
        self.similar_started.set(true);
        self.similar_loading.set(true);
        self.similar_serial
            .set(self.similar_serial.get().wrapping_add(1));
        self.similar_status.set_text("");
        self.similar_retry.set_visible(false);
        self.similar_spinner.set_visible(true);
        self.similar_spinner.start();
        (self.action)(ExtrasAction::Similar {
            track,
            ticket: Ticket {
                selection: self.epoch.get(),
                request: self.similar_serial.get(),
            },
        });
    }

    fn dismiss_external_consent(&self) {
        let dialog = self.external_consent.borrow_mut().take();
        if let Some(dialog) = dialog {
            dialog.close();
        }
    }

    fn request_external_consent(self: &Rc<Self>) {
        if !self.lyrics_active.get()
            || self.lyrics_loading.get()
            || self.external_consent.borrow().is_some()
            || self.selected.borrow().is_none()
        {
            return;
        }
        if self.auto_external.get() {
            diagnostics::consent(true);
            self.request_lyrics(LyricsRequest::External, true);
            return;
        }
        let Some(root) = self.lyrics_widget.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let epoch = self.epoch.get();
        let dialog = adw::AlertDialog::new(
            Some(tr!(
                "Найти синхронизированный текст?",
                "Find synced lyrics?"
            )),
            Some(tr!(
                "Во внешний сервис LRCLIB будут переданы название композиции, исполнитель, альбом и длительность. Токены, cookies и данные аккаунта не передаются.",
                "LRCLIB receives the track title, artist, album and duration. Karin keeps your tokens, cookies and account data private."
            )),
        );
        let remember = gtk::CheckButton::with_label(tr!(
            "Автоматически искать синхронизированный текст для следующих композиций",
            "Automatically look up synced lyrics for subsequent tracks"
        ));
        remember.set_widget_name("music-lyrics-remember-external");
        if let Some(label) = remember.child().and_downcast::<gtk::Label>() {
            label.set_wrap(true);
            label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        }
        remember.set_active(false);
        dialog.set_extra_child(Some(&remember));
        dialog.add_responses(&[
            ("cancel", tr!("Отмена", "Cancel")),
            ("search", tr!("Искать", "Search")),
        ]);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("search", adw::ResponseAppearance::Suggested);
        dialog.connect_response(None, {
            let weak = Rc::downgrade(self);
            move |dialog, response| {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                if this.external_consent.borrow().as_ref() != Some(dialog) {
                    return;
                }
                this.external_consent.borrow_mut().take();
                if response == "search" && this.epoch.get() == epoch && this.lyrics_active.get() {
                    let automatic = remember.is_active();
                    diagnostics::consent(automatic);
                    if automatic {
                        this.auto_external.set(true);
                        (this.action)(ExtrasAction::RememberExternal(true));
                    }
                    this.request_lyrics(LyricsRequest::External, true);
                }
            }
        });
        self.external_consent.replace(Some(dialog.clone()));
        dialog.present(Some(&root));
    }

    fn stop_scroll_animation(&self) {
        self.follow_revision
            .set(self.follow_revision.get().wrapping_add(1));
        self.scroll_transition.set(None);
        self.retire_idle_tick();
    }

    fn follow_active(self: &Rc<Self>, immediate: bool) {
        self.stop_scroll_animation();
        if !self.following.get() || !self.lyrics_active.get() || !self.lyrics_list.is_mapped() {
            return;
        }
        let Some(position) = self.active.get() else {
            return;
        };
        let revision = self.follow_revision.get();
        // ListView prebinds rows outside the viewport. A bound Label may still
        // be unmapped with a 0×0 allocation; its CSS bounds are not a usable
        // row position. Materialize it before measuring the scroll target.
        if !self
            .visible_lines
            .borrow()
            .get(&position)
            .and_then(glib::WeakRef::upgrade)
            .is_some_and(|label| label.is_mapped() && label.width() > 0 && label.height() > 0)
        {
            self.lyrics_list
                .scroll_to(position, gtk::ListScrollFlags::NONE, None);
        }
        let weak = Rc::downgrade(self);
        let frames = Cell::new(0);
        self.lyrics_list.add_tick_callback(move |_, _| {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if this.follow_revision.get() != revision
                || !this.following.get()
                || !this.lyrics_active.get()
            {
                return glib::ControlFlow::Break;
            }
            frames.set(frames.get() + 1);
            let label = this
                .visible_lines
                .borrow()
                .get(&position)
                .and_then(glib::WeakRef::upgrade)
                .filter(|label| label.is_mapped() && label.width() > 0 && label.height() > 0);
            let bounds = label
                .and_then(|label| label.compute_bounds(&this.lyrics_scroll))
                .filter(|bounds| bounds.height() > 0.0);
            if let Some(bounds) = bounds.filter(|_| this.lyrics_scroll.height() > 0) {
                let adjustment = this.lyrics_scroll.vadjustment();
                let center = f64::from(bounds.y() + bounds.height() / 2.0);
                let target = (adjustment.value() + center - adjustment.page_size() / 2.0).clamp(
                    adjustment.lower(),
                    (adjustment.upper() - adjustment.page_size()).max(adjustment.lower()),
                );
                if (target - adjustment.value()).abs() > 1.0 {
                    if immediate || !this.lyrics_scroll.settings().is_gtk_enable_animations() {
                        adjustment.set_value(target);
                    } else {
                        this.scroll_transition
                            .set(Some(LineTransition::new(adjustment.value(), target)));
                        this.ensure_presentation_tick();
                    }
                }
                return glib::ControlFlow::Break;
            }
            if frames.get() >= 4 {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn suspend_following(&self) {
        if self.synchronized.get() {
            self.stop_scroll_animation();
            self.following.set(false);
            self.follow.set_visible(true);
        }
    }
    fn append_related(self: &Rc<Self>) {
        let start = self.shown.get();
        let selected = self.related.borrow();
        let end = selected.len().min(start + RELATED_PAGE);
        for track in &selected[start..end] {
            let (row, body) =
                super::catalog_layout::catalog_item(&track.title, &track.artists.join(", "));
            row.set_widget_name("music-similar-track");
            row.set_activatable(track.available);
            let art = super::cover_widget(self.loader.borrow().as_ref(), track.cover.as_ref(), 40);
            body.prepend(&art);
            let ticket = Ticket {
                selection: self.epoch.get(),
                request: self.similar_serial.get(),
            };
            let group = gio::SimpleActionGroup::new();
            let activate = gio::SimpleAction::new("activate", None);
            activate.connect_activate({
                let weak = Rc::downgrade(self);
                let track = track.clone();
                move |_, _| {
                    if let Some(this) = weak.upgrade() {
                        (this.action)(ExtrasAction::Related {
                            track: track.clone(),
                            ticket,
                            action: RelatedAction::Play,
                        });
                    }
                }
            });
            group.add_action(&activate);
            row.insert_action_group("catalog-row", Some(&group));
            let menu = gtk::MenuButton::builder()
                .icon_name("karin-dots-vertical-symbolic")
                .build();
            menu.set_widget_name("music-similar-actions");
            menu.set_tooltip_text(Some(tr!(
                "Действия с похожим треком",
                "Similar Track Actions"
            )));
            menu.update_property(&[gtk::accessible::Property::Label(tr!(
                "Действия с похожим треком",
                "Similar Track Actions"
            ))]);
            menu.add_css_class("flat");
            let popover = gtk::Popover::new();
            let actions = gtk::Box::new(gtk::Orientation::Vertical, 4);
            super::super::margins(&actions, 6);
            for (label, action) in [
                (tr!("Воспроизвести", "Play"), RelatedAction::Play),
                (super::radio::TRACK_WAVE_LABEL.get(), RelatedAction::Wave),
                (
                    tr!("Воспроизвести следующим", "Play Next"),
                    RelatedAction::Next,
                ),
                (
                    tr!("Добавить в очередь", "Add to Queue"),
                    RelatedAction::Enqueue,
                ),
                (tr!("Отметить: нравится", "Like"), RelatedAction::Like),
                (
                    tr!("Отметить: не нравится", "Dislike"),
                    RelatedAction::Dislike,
                ),
                (
                    tr!("Сведения о треке", "Track Info"),
                    RelatedAction::Details,
                ),
            ] {
                let button = gtk::Button::with_label(label);
                button.add_css_class("flat");
                if matches!(action, RelatedAction::Play | RelatedAction::Next) {
                    button.set_sensitive(track.available);
                }
                if matches!(action, RelatedAction::Next | RelatedAction::Enqueue) {
                    self.queue_available
                        .bind_property("visible", &button, "visible")
                        .sync_create()
                        .build();
                }
                if matches!(action, RelatedAction::Wave) {
                    button
                        .set_sensitive(crate::music::wave::WaveSource::from_track(track).is_some());
                }
                let weak = Rc::downgrade(self);
                let track = track.clone();
                let close = popover.downgrade();
                button.connect_clicked(move |_| {
                    if let Some(popover) = close.upgrade() {
                        popover.popdown();
                    }
                    if let Some(this) = weak.upgrade() {
                        (this.action)(ExtrasAction::Related {
                            track: track.clone(),
                            ticket,
                            action,
                        });
                    }
                });
                actions.append(&button);
            }
            popover.set_child(Some(&actions));
            menu.set_popover(Some(&popover));
            body.append(&menu);
            self.similar_rows.append(&row);
        }
        self.shown.set(end);
        self.similar_more.set_visible(end < selected.len());
    }
}

fn connect(this: &Rc<Inner>) {
    let manager = adw::StyleManager::default();
    let weak = Rc::downgrade(this);
    let handler = manager.connect_high_contrast_notify(move |_| {
        if let Some(this) = weak.upgrade()
            && this.synchronized.get()
        {
            for (position, label) in this.visible_lines.borrow().iter() {
                if let Some(label) = label.upgrade() {
                    lyric_row::update_contrast(&label, this.line_strength(*position));
                }
            }
        }
    });
    let settings = this.lyrics_list.settings();
    let weak = Rc::downgrade(this);
    let motion_handler = settings.connect_gtk_enable_animations_notify(move |settings| {
        if !settings.is_gtk_enable_animations()
            && let Some(this) = weak.upgrade()
        {
            this.finish_line_transitions();
            this.follow_active(true);
        }
    });
    let handlers = Cell::new(Some((handler, motion_handler)));
    this.lyrics_list.connect_destroy(move |_| {
        if let Some((contrast, motion)) = handlers.take() {
            manager.disconnect(contrast);
            settings.disconnect(motion);
        }
    });
    let weak = Rc::downgrade(this);
    this.lyrics_list.connect_unmap(move |_| {
        if let Some(this) = weak.upgrade() {
            this.finish_line_transitions();
            this.stop_scroll_animation();
        }
    });
    for widget in [&this.widget, &this.lyrics_widget] {
        let weak = Rc::downgrade(this);
        widget.connect_map(move |_| {
            if let Some(this) = weak.upgrade() {
                schedule_visible(&this);
            }
        });
    }
    this.lyrics_retry.connect_clicked({
        let weak = Rc::downgrade(this);
        move |_| {
            if let Some(this) = weak.upgrade() {
                this.request_lyrics(this.lyrics_request.get(), true);
            }
        }
    });
    this.external.connect_clicked({
        let weak = Rc::downgrade(this);
        move |_| {
            if let Some(this) = weak.upgrade() {
                this.request_external_consent();
            }
        }
    });
    this.external_action.connect_activate({
        let weak = Rc::downgrade(this);
        move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.request_external_consent();
            }
        }
    });
    this.copy.connect_activate({
        let weak = Rc::downgrade(this);
        move |_, _| {
            if let Some(this) = weak.upgrade()
                && let Some(lyrics) = this.lyrics.borrow().as_ref()
            {
                this.lyrics_widget.clipboard().set_text(&lyrics.plain);
            }
        }
    });
    this.similar_retry.connect_clicked({
        let weak = Rc::downgrade(this);
        move |_| {
            if let Some(this) = weak.upgrade() {
                this.request_similar(true);
            }
        }
    });
    this.similar_more.connect_clicked({
        let weak = Rc::downgrade(this);
        move |_| {
            if let Some(this) = weak.upgrade() {
                this.append_related();
            }
        }
    });
    this.follow.connect_clicked({
        let weak = Rc::downgrade(this);
        move |_| {
            if let Some(this) = weak.upgrade() {
                this.following.set(true);
                this.follow.set_visible(false);
                this.follow_active(false);
            }
        }
    });
    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
    scroll.connect_scroll({
        let weak = Rc::downgrade(this);
        move |_, x, y| {
            if (x != 0.0 || y != 0.0)
                && let Some(this) = weak.upgrade()
            {
                this.suspend_following();
            }
            glib::Propagation::Proceed
        }
    });
    this.lyrics_scroll.add_controller(scroll);
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let weak = Rc::downgrade(this);
        move |_, key, _, modifiers| {
            if matches!(
                key,
                gtk::gdk::Key::Up
                    | gtk::gdk::Key::Down
                    | gtk::gdk::Key::Page_Up
                    | gtk::gdk::Key::Page_Down
                    | gtk::gdk::Key::Home
                    | gtk::gdk::Key::End
                    | gtk::gdk::Key::space
            ) && !modifiers.contains(gtk::gdk::ModifierType::CONTROL_MASK)
                && let Some(this) = weak.upgrade()
            {
                this.suspend_following();
            }
            glib::Propagation::Proceed
        }
    });
    this.lyrics_scroll.add_controller(keys);
    let drag = gtk::GestureDrag::new();
    drag.set_propagation_phase(gtk::PropagationPhase::Capture);
    drag.connect_drag_update({
        let weak = Rc::downgrade(this);
        move |_, _, _| {
            if let Some(this) = weak.upgrade() {
                this.suspend_following();
            }
        }
    });
    this.lyrics_scroll.add_controller(drag);
    let scrollbar_click = gtk::GestureClick::new();
    scrollbar_click.set_button(1);
    scrollbar_click.set_propagation_phase(gtk::PropagationPhase::Capture);
    scrollbar_click.connect_pressed({
        let weak = Rc::downgrade(this);
        move |_, _, x, y| {
            let Some(this) = weak.upgrade() else { return };
            let scrollbar = this.lyrics_scroll.vscrollbar();
            let target = this.lyrics_scroll.pick(x, y, gtk::PickFlags::DEFAULT);
            if target.is_some_and(|target| target == scrollbar || target.is_ancestor(&scrollbar)) {
                this.suspend_following();
            }
        }
    });
    this.lyrics_scroll.add_controller(scrollbar_click);
    this.lyrics_scroll.vadjustment().connect_page_size_notify({
        let weak = Rc::downgrade(this);
        move |_| {
            if let Some(this) = weak.upgrade() {
                this.follow_active(true);
            }
        }
    });
}

fn schedule_visible(this: &Rc<Inner>) {
    if this.visible_scheduled.replace(true) {
        return;
    }
    let weak = Rc::downgrade(this);
    glib::idle_add_local_once(move || {
        let Some(this) = weak.upgrade() else { return };
        this.visible_scheduled.set(false);
        if this.lyrics_active.get() && this.lyrics_widget.is_mapped() {
            this.request_lyrics(LyricsRequest::Yandex, false);
            this.maybe_request_external();
            this.follow_active(true);
        }
        if this.info_active.get() && this.widget.is_mapped() {
            this.request_similar(false);
        }
    });
}

fn style_line(label: &gtk::Label, position: u32, active: Option<u32>, synchronized: bool) {
    let (class, description) = if !synchronized {
        ("lyrics-plain", tr!("Без синхронизации", "Plain lyrics"))
    } else if active == Some(position) {
        ("lyrics-active", tr!("Текущая строка", "Current Line"))
    } else if active.is_some_and(|active| position < active) {
        ("lyrics-past", tr!("Прошедшая строка", "Previous Line"))
    } else {
        ("lyrics-future", tr!("Следующая строка", "Next Line"))
    };
    if label.has_css_class(class) {
        return;
    }
    for class in [
        "lyrics-plain",
        "lyrics-active",
        "lyrics-past",
        "lyrics-future",
    ] {
        label.remove_css_class(class);
    }
    label.add_css_class(class);
    label.update_property(&[gtk::accessible::Property::Description(description)]);
}

fn feedback(
    parent: &gtk::Box,
    initial: &str,
    name: &str,
) -> (gtk::Label, gtk::Spinner, gtk::Button) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let spinner = gtk::Spinner::new();
    spinner.set_visible(false);
    row.append(&spinner);
    let label = wrap(initial, "caption");
    label.set_widget_name(&format!("{name}-status"));
    label.set_hexpand(true);
    label.set_visible(!initial.is_empty());
    row.set_visible(!initial.is_empty());
    row.append(&label);
    // Requested visibility wakes a hidden row; effective visibility would
    // stay false until this parent is shown.
    label.connect_label_notify({
        let row = row.downgrade();
        let spinner = spinner.downgrade();
        move |label| {
            label.set_visible(!label.text().is_empty());
            if let Some(row) = row.upgrade() {
                row.set_visible(
                    label.get_visible() || spinner.upgrade().is_some_and(|s| s.get_visible()),
                );
            }
        }
    });
    spinner.connect_visible_notify({
        let row = row.downgrade();
        let label = label.downgrade();
        move |spinner| {
            if let Some(row) = row.upgrade() {
                row.set_visible(
                    spinner.get_visible() || label.upgrade().is_some_and(|l| l.get_visible()),
                );
            }
        }
    });
    parent.append(&row);
    let retry = icon_button(
        "karin-refresh-symbolic",
        tr!("Повторить загрузку", "Retry Loading"),
    );
    retry.set_widget_name(&format!("{name}-retry"));
    retry.set_halign(gtk::Align::Start);
    retry.set_visible(false);
    parent.append(&retry);
    (label, spinner, retry)
}

fn wrap(value: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(value));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_width_chars(1);
    label.add_css_class(class);
    label
}

fn extras_error(error: MusicError) -> &'static str {
    match error {
        MusicError::AccessDenied | MusicError::Unauthenticated => {
            tr!(
                "Войдите снова, чтобы получить данные композиции.",
                "Sign in again to get track details."
            )
        }
        MusicError::LyricsNotPermitted => tr!(
            "Источник не предоставил разрешение показать текст.",
            "The provider has not granted permission to display these lyrics."
        ),
        MusicError::Forbidden
        | MusicError::Restricted
        | MusicError::MissingScopes
        | MusicError::Http(401 | 403 | 451) => tr!(
            "Сервис не предоставил доступ к этим данным.",
            "The service did not grant access to this data."
        ),
        MusicError::Network | MusicError::Timeout => {
            tr!(
                "Не удалось загрузить данные. Проверьте соединение и повторите.",
                "Could not load data. Check your connection and try again."
            )
        }
        MusicError::RateLimited => tr!(
            "Сервис просит подождать. Повторите загрузку позже.",
            "The service asked Karin to wait. Try again later."
        ),
        _ => tr!(
            "Не удалось обработать данные композиции. Можно повторить загрузку.",
            "Could not process track data. Try loading it again."
        ),
    }
}

impl Controller {
    pub(super) fn handle_track_extras_action(self: &Rc<Self>, action: ExtrasAction) {
        let ready = {
            let model = self.model.borrow();
            model.account_valid && !model.closed
        };
        let mode = self.effective_panel_mode();
        let appropriate = match &action {
            ExtrasAction::Lyrics { .. } | ExtrasAction::RememberExternal(_) => {
                mode == super::workspace::PanelMode::Lyrics
            }
            ExtrasAction::Similar { .. } | ExtrasAction::Related { .. } => {
                mode == super::workspace::PanelMode::TrackInfo
            }
        };
        if !ready || !appropriate {
            self.track_pane.extras.defer_unmapped_request(&action);
            return;
        }
        match action {
            ExtrasAction::RememberExternal(enabled) => {
                let mut values = self.persistence.borrow().values.clone();
                values.lyrics_external_auto = enabled;
                self.preferences_changed(values);
            }
            ExtrasAction::Lyrics {
                track,
                ticket,
                request,
            } => {
                if !self.track_pane.extras.lyrics_is_current(ticket) {
                    return;
                }
                self.run(
                    Operation::Lyrics,
                    move |service, token| service.lyrics(&token, &track, request),
                    move |this, result| {
                        if !this.track_pane.extras.lyrics_is_current(ticket) {
                            return;
                        }
                        if let Err(
                            error @ (MusicError::AccessDenied | MusicError::Unauthenticated),
                        ) = result
                        {
                            diagnostics::result(request, &Err(error));
                            this.show_error(error);
                        } else {
                            this.track_pane.extras.show_lyrics(ticket, result);
                            this.sync_track_extras_position();
                        }
                    },
                );
            }
            ExtrasAction::Similar { track, ticket } => {
                if !self.track_pane.extras.similar_is_current(ticket) {
                    return;
                }
                self.run(
                    Operation::Similar,
                    move |service, token| service.similar_tracks(&token, &track.id),
                    move |this, result| {
                        if !this.track_pane.extras.similar_is_current(ticket) {
                            return;
                        }
                        if let Err(
                            error @ (MusicError::AccessDenied | MusicError::Unauthenticated),
                        ) = result
                        {
                            this.show_error(error);
                        } else {
                            this.track_pane.extras.show_similar(ticket, result);
                        }
                    },
                );
            }
            ExtrasAction::Related {
                track,
                ticket,
                action,
            } => {
                if !self.track_pane.extras.similar_is_current(ticket) {
                    return;
                }
                match action {
                    RelatedAction::Play if track.available => self.play_music_track(track),
                    RelatedAction::Play => {}
                    RelatedAction::Wave => {
                        if let Some(source) = crate::music::wave::WaveSource::from_track(&track) {
                            self.start_wave_from(source);
                        }
                    }
                    RelatedAction::Next if track.available => self.enqueue_next(track),
                    RelatedAction::Next => {}
                    RelatedAction::Enqueue => self.enqueue(track),
                    RelatedAction::Details => self.open_loaded_track_info(track, None),
                    RelatedAction::Like => self.mark_related(track, ticket, TrackReaction::Like),
                    RelatedAction::Dislike => {
                        self.mark_related(track, ticket, TrackReaction::Dislike)
                    }
                }
            }
        }
    }

    fn mark_related(self: &Rc<Self>, track: Track, ticket: Ticket, kind: TrackReaction) {
        if self.mutation_busy.replace(true) {
            self.track_pane.extras.inner.similar_status.set_text(tr!(
                "Другая правка библиотеки ещё выполняется.",
                "Another library edit is in progress."
            ));
            return;
        }
        let id = track.id;
        let playback_target = self
            .model
            .borrow()
            .queue
            .current()
            .is_some_and(|track| track.id == id)
            .then(|| self.reaction_playback_target())
            .flatten();
        let views = self.retire_detail_likes(&id);
        self.track_pane.extras.inner.similar_status.set_text(tr!(
            "Сохраняем и проверяем отметку…",
            "Saving and checking your reaction…"
        ));
        self.begin_liked_membership_edit();
        let cache = self.persistent_cache();
        let changed_id = id.clone();
        self.run(Operation::Mutation, move |service, token| {
            let result = service.set_track_reaction(&token, &id, kind, true);
            if !token.is_expired() && service.cache_scope(&token).is_ok()
                && let Some(cache) = cache { let _ = cache.invalidate_metadata(); }
            Ok(result)
        }, move |this, result| {
            this.mutation_busy.set(false);
            let result = result.unwrap_or_else(|error| Err(InteractionError::Music(error)));
            if let Err(InteractionError::Music(error @ (MusicError::AccessDenied | MusicError::Unauthenticated))) = result {
                this.show_error(error);
                return;
            }
            let liked = result.map(|state| state.liked);
            this.finish_liked_membership_edit(&changed_id, liked, kind == TrackReaction::Like);
            views.finish(liked, true);
            this.refresh_current_reactions_after_like(&changed_id);
            if this.track_pane.extras.similar_is_current(ticket) {
                this.track_pane.extras.inner.similar_status.set_text(if result.is_ok() {
                    ""
                } else { tr!("Изменение не подтверждено. Обновите библиотеку перед новым действием; запись не повторяется.", "The change could not be verified. Refresh the library before trying again.") });
            }
            if super::reactions::confirmed_dislike_advances(
                kind,
                true,
                result.map(super::reactions::ReactionRead::Both),
                playback_target.as_ref(),
                this.reaction_playback_target().as_ref(),
            ) {
                this.skip_music(true, false);
            }
        });
    }

    /// Existing render/tick caller passes the sole native engine's position.
    /// Inspecting another track, Stop/EOS/logout never highlights a false line.
    pub(super) fn sync_track_extras_position(&self) {
        let selected = self.track_pane.selected();
        let current = self.model.borrow().queue.current().cloned();
        let same = self.information_follows_current_playback()
            && selected
                .as_ref()
                .zip(current.as_ref())
                .is_some_and(|(selected, current)| selected.id == current.id);
        let snapshot = same
            .then(|| self.music_snapshot())
            .flatten()
            .filter(|snapshot| {
                matches!(
                    snapshot.state,
                    PlaybackState::Playing | PlaybackState::Paused | PlaybackState::Ready
                )
            });
        self.track_pane
            .extras
            .update_position(snapshot.as_ref(), self.music_serial());
    }
}

// Exercise the presentation clock on the native test's initialized GTK thread.
#[cfg(test)]
fn check_line_transition_timing() {
    let transition = || LineTransition::new(0.0, 1.0);
    let mut steady = transition();
    for frame in 0..18 {
        assert!(steady.advance(frame * 1_000_000 / 60));
        if frame == 9 {
            assert!((steady.value - 0.5).abs() < 1e-6);
        }
    }
    assert!(!steady.advance(300_000));
    assert_eq!(steady.value, 1.0);

    let mut delayed = transition();
    assert!(delayed.advance(0));
    assert!(delayed.advance(1_000_000));
    assert_eq!(delayed.elapsed, MAX_LINE_FRAME_US);
    assert!((0.0..0.05).contains(&delayed.value) && delayed.value > 0.0);
    for frame in 1..17 {
        assert!(delayed.advance(1_000_000 + frame * 1_000_000 / 60));
    }
    assert!(!delayed.advance(1_000_000 + 17 * 1_000_000 / 60));
    assert_eq!(delayed.value, 1.0);
}

#[cfg(test)]
pub(in crate::ui::music) mod tests;
