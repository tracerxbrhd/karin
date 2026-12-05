// SPDX-License-Identifier: GPL-3.0-or-later
//! Selection presentation around the accepted player; no transport ownership.

use super::sliding_panel::SlidingPanel;
use super::*;
use crate::i18n::{tr, tr_format};
use crate::playback::PlaybackState;
use crate::settings::InfoPanelPosition;

mod navigation_host;
pub(super) use navigation_host::NavigationHost;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PanelMode {
    Closed,
    TrackInfo,
    Lyrics,
    Queue,
}

pub(super) struct InfoSelection {
    track: Track,
    context: Option<PlaybackContext>,
    target: InfoTarget,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InfoTarget {
    FollowingCurrent,
    ExplicitSelection,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CurrentOccurrence(crate::queue::OccurrenceId);

impl CurrentOccurrence {
    fn from_queue(queue: &MusicQueue) -> Option<Self> {
        queue.current_occurrence_id().cloned().map(Self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InfoPresentation {
    Wide,
    Medium,
    Compact,
}

/// The controller owns intent/target; these weak native references own no music
/// state. GTK Revealer has no backdrop or outside-click dismissal policy.
pub(super) struct InfoHost {
    overlay: glib::WeakRef<gtk::Overlay>,
    reveal: glib::WeakRef<SlidingPanel>,
    content: glib::WeakRef<gtk::Widget>,
}
impl InfoHost {
    pub(super) fn revealer(&self) -> Option<SlidingPanel> {
        self.reveal.upgrade()
    }
    pub(super) fn content(&self) -> Option<gtk::Widget> {
        self.content.upgrade()
    }
    pub(super) fn is_open(&self) -> bool {
        self.reveal
            .upgrade()
            .is_some_and(|view| view.reveals_child())
    }
    pub(super) fn presentation(&self) -> InfoPresentation {
        // Use actual available content width, including narrow native windows.
        if self.overlay.upgrade().is_some_and(|overlay| {
            let width = overlay.width();
            width > 0 && width < 620
        }) {
            return InfoPresentation::Compact;
        }
        match self.reveal.upgrade().map(|view| view.width_request()) {
            Some(-1) => InfoPresentation::Compact,
            Some(300) => InfoPresentation::Medium,
            _ => InfoPresentation::Wide,
        }
    }
}

impl MusicPane {
    pub(in crate::ui) fn track_info_widget(&self) -> gtk::Widget {
        self.controller.track_pane.widget.clone().upcast()
    }

    pub(in crate::ui) fn attach_track_info(
        &self,
        overlay: &gtk::Overlay,
        reveal: &SlidingPanel,
        content: &gtk::Widget,
    ) {
        self.controller.info_host.replace(Some(InfoHost {
            overlay: overlay.downgrade(),
            reveal: reveal.downgrade(),
            content: content.downgrade(),
        }));
        let weak = Rc::downgrade(&self.controller);
        reveal.connect_width_request_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.sync_info_visibility();
            }
        });
        let weak = Rc::downgrade(&self.controller);
        reveal.connect_notify_local(Some("progress"), move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.sync_info_visibility();
            }
        });
        let weak = Rc::downgrade(&self.controller);
        let last_extent = Cell::new(None);
        overlay.add_tick_callback(move |overlay, _| {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let presentation = this.info_host.borrow().as_ref().map(InfoHost::presentation);
            let extent = (overlay.width(), overlay.height(), presentation);
            if last_extent.replace(Some(extent)) != Some(extent) {
                this.sync_info_visibility();
            }
            glib::ControlFlow::Continue
        });
        self.controller.sync_info_visibility();
    }

    pub(in crate::ui) fn preferences_callback(&self) -> Rc<dyn Fn()> {
        let weak = Rc::downgrade(&self.controller);
        Rc::new(move || {
            if let Some(this) = weak.upgrade() {
                this.present_preferences();
            }
        })
    }

    pub(in crate::ui) fn visibility_callback(&self) -> Rc<dyn Fn(bool)> {
        let weak = Rc::downgrade(&self.controller);
        Rc::new(move |visible| {
            if let Some(this) = weak.upgrade() {
                this.music_surface_visible.set(visible);
                if !visible {
                    this.close_now_playing(false);
                }
                this.sync_search_debounce_route();
                this.sync_track_pane();
            }
        })
    }
}

impl Controller {
    pub(super) fn connect_workspace(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.widgets
            .stack
            .connect_visible_child_name_notify(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.refresh_catalog_notice();
                    this.render_catalog_refresh();
                }
            });
        let weak = Rc::downgrade(self);
        self.widgets.cache_notice.connect_button_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.refresh_catalog();
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets.current_art_button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.open_now_playing();
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets.current_info.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.show_current_track_info();
            }
        });
        if let Some(window) = self.window.upgrade() {
            let refresh =
                gio::SimpleAction::new_stateful("music-refresh", None, &false.to_variant());
            let weak = Rc::downgrade(self);
            refresh.connect_activate(move |_, _| {
                if let Some(this) = weak
                    .upgrade()
                    .filter(|this| this.model.borrow().account_valid)
                {
                    this.refresh_catalog();
                }
            });
            window.add_action(&refresh);
            let action = gio::SimpleAction::new("music-info", None);
            action.set_enabled(false);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    this.toggle_track_info();
                }
            });
            window.add_action(&action);
            if let Some(app) = self.app.upgrade() {
                app.set_accels_for_action("win.music-info", &["<Primary>i"]);
                app.set_accels_for_action("win.music-refresh", &["<Primary>r"]);
            }
        }
    }

    pub(super) fn select_track_info(
        &self,
        track: Track,
        context: Option<PlaybackContext>,
        following_current: bool,
    ) {
        self.info_observed
            .replace(CurrentOccurrence::from_queue(&self.model.borrow().queue));
        self.info_selection.replace(Some(InfoSelection {
            track,
            context,
            target: if following_current {
                InfoTarget::FollowingCurrent
            } else {
                InfoTarget::ExplicitSelection
            },
        }));
        self.sync_track_pane();
    }

    #[cfg(test)]
    pub(super) fn info_target_epoch(&self) -> u64 {
        self.info_target_epoch.get()
    }

    pub(super) fn information_follows_current_playback(&self) -> bool {
        let current = CurrentOccurrence::from_queue(&self.model.borrow().queue);
        if let Some(mode) = self.now_playing.panel_mode() {
            return current.is_some() && matches!(mode, PanelMode::TrackInfo | PanelMode::Lyrics);
        }
        current.is_some()
            && self
                .info_selection
                .borrow()
                .as_ref()
                .is_some_and(|selection| selection.target == InfoTarget::FollowingCurrent)
            && *self.info_observed.borrow() == current
    }

    #[cfg(test)]
    pub(super) fn select_track_info_if_current(
        &self,
        epoch: u64,
        track: Track,
        context: Option<PlaybackContext>,
    ) -> bool {
        if epoch != self.info_target_epoch.get()
            || !self.model.borrow().account_valid
            || self.model.borrow().closed
        {
            return false;
        }
        self.select_track_info(track, context, false);
        true
    }

    /// Called by existing playback selection paths, never by pause/seek/volume.
    /// A replacement/selection can identify a new occurrence even at the same ID.
    pub(super) fn follow_current_occurrence(&self) {
        let (track, context, occurrence) = {
            let model = self.model.borrow();
            (
                model.queue.current().cloned(),
                model.queue.context().cloned(),
                CurrentOccurrence::from_queue(&model.queue),
            )
        };
        self.info_target_epoch
            .set(self.info_target_epoch.get().wrapping_add(1));
        self.info_observed.replace(occurrence);
        self.info_selection
            .replace(track.map(|track| InfoSelection {
                track,
                context,
                target: InfoTarget::FollowingCurrent,
            }));
    }

    /// Removing another queue row can reindex the same playing occurrence.
    /// A structural queue edit is not a new playback selection.
    pub(super) fn observe_current_occurrence(&self) {
        self.info_observed
            .replace(CurrentOccurrence::from_queue(&self.model.borrow().queue));
    }

    pub(super) fn sync_track_pane(&self) {
        let (ready, current, context, queue_full, observed) = {
            let model = self.model.borrow();
            (
                model.account_valid && !model.closed,
                model.queue.current().cloned(),
                model.queue.context().cloned(),
                model.queue.items().len() >= crate::queue::MAX_QUEUE,
                CurrentOccurrence::from_queue(&model.queue),
            )
        };
        if !ready {
            self.info_selection.borrow_mut().take();
            self.info_observed.borrow_mut().take();
        } else {
            if *self.info_observed.borrow() != observed {
                self.follow_current_occurrence();
            }
            let follows = self
                .info_selection
                .borrow()
                .as_ref()
                .is_none_or(|selection| selection.target == InfoTarget::FollowingCurrent);
            if follows {
                self.info_selection
                    .replace(current.clone().map(|track| InfoSelection {
                        track,
                        context: context.clone(),
                        target: InfoTarget::FollowingCurrent,
                    }));
            }
        }
        let now_playing_selection = if self.now_playing.inspects_current() {
            current.as_ref().map(|track| InfoSelection {
                track: track.clone(),
                context,
                target: InfoTarget::FollowingCurrent,
            })
        } else {
            None
        };
        let regular_selection = self.info_selection.borrow();
        let selected = now_playing_selection
            .as_ref()
            .or(regular_selection.as_ref());
        let track = selected.map(|selection| &selection.track);
        self.track_pane.set_track(track, self.artwork.as_ref());
        self.track_pane.set_navigation_enabled(ready);
        self.track_pane
            .set_delivery_enabled(ready && self.model.borrow().delivery_diagnostic);
        let is_current = selected.is_some_and(|selection| {
            selection.target == InfoTarget::FollowingCurrent
                && current
                    .as_ref()
                    .is_some_and(|current| current.id == selection.track.id)
        });
        let playback = is_current.then(|| self.music_snapshot()).flatten();
        let status = if !is_current {
            tr!("Выбранный трек", "Selected Track")
        } else {
            match playback.as_ref().map(|snapshot| snapshot.state) {
                Some(PlaybackState::Playing) => tr!("Сейчас играет", "Now Playing"),
                Some(PlaybackState::Paused | PlaybackState::Ready) => tr!("Пауза", "Pause"),
                Some(PlaybackState::Loading) => {
                    tr!("Подготовка воспроизведения…", "Preparing playback…")
                }
                Some(PlaybackState::Error) => {
                    tr!("Не удалось воспроизвести", "Could not play track")
                }
                Some(PlaybackState::Ended) => tr!("Воспроизведение завершено", "Playback ended"),
                _ => tr!("Остановлено", "Stopped"),
            }
        };
        self.track_pane.set_playback(
            status,
            ready && track.is_some_and(|track| track.available),
            ready && track.is_some() && !queue_full && !self.is_wave_queue(),
        );
        let format = playback
            .filter(|snapshot| {
                matches!(
                    snapshot.state,
                    PlaybackState::Playing | PlaybackState::Paused | PlaybackState::Ready
                )
            })
            .filter(|_| {
                observed
                    .as_ref()
                    .is_some_and(|CurrentOccurrence(id)| self.music_matches_occurrence(Some(id)))
            })
            .and_then(|snapshot| snapshot.format);
        self.track_pane.set_playback_format(format);
        let context_label = selected
            .and_then(|selection| selection.context.as_ref())
            .map(|context| {
                let source = match context.source_kind() {
                    ContextKind::LikedTracks => tr!("Понравившиеся треки", "Liked Tracks"),
                    ContextKind::Album => tr!("Альбом", "Album"),
                    ContextKind::Playlist => tr!("Плейлист", "Playlist"),
                    ContextKind::Search => tr!("Результаты поиска", "Search Results"),
                    ContextKind::Artist => tr!("Исполнитель", "Artist"),
                    ContextKind::Queue => tr!("Очередь", "Queue"),
                    ContextKind::SingleTrack => tr!("Выбранный трек", "Selected Track"),
                    ContextKind::Wave => tr!("Моя волна", "My Wave"),
                };
                tr_format!(
                    "{source} · {} из {}{}",
                    "{source} · {} of {}{}",
                    context.current_index() + 1,
                    context.items().len(),
                    if context.is_partial() {
                        tr!(" · загруженная часть", " · loaded portion")
                    } else {
                        ""
                    }
                )
            });
        self.track_pane.set_context(context_label.as_deref());
        let available = ready && track.is_some() && self.music_surface_visible.get();
        self.widgets
            .current_art_button
            .set_sensitive(ready && current.is_some());
        self.widgets
            .current_info
            .set_sensitive(ready && current.is_some());
        if let Some(action) = self
            .window
            .upgrade()
            .and_then(|window| window.lookup_action("music-info"))
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_enabled(available);
        }
        drop(regular_selection);
        self.sync_info_visibility();
    }

    pub(super) fn sync_queue_availability(&self) {
        let available = !self.is_wave_queue();
        self.widgets.queue.set_visible(available);
        self.track_pane.set_queue_available(available);
        let ready = {
            let model = self.model.borrow();
            model.account_valid && !model.closed
        };
        if let Some(action) = self
            .window
            .upgrade()
            .and_then(|window| window.lookup_action("music-queue"))
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_enabled(available && ready);
        }
    }

    pub(super) fn sync_info_visibility(&self) {
        self.sync_queue_availability();
        let wave = self.is_wave_queue();
        if wave && self.panel_mode.get() == PanelMode::Queue {
            self.panel_mode.set(PanelMode::Closed);
        }
        if self.now_playing.is_active() {
            self.sync_now_playing_panel();
            return;
        }
        let host = self.info_host.borrow();
        let Some(host) = host.as_ref() else {
            return;
        };
        let (Some(reveal), Some(content), Some(overlay)) =
            (host.revealer(), host.content(), host.overlay.upgrade())
        else {
            return;
        };
        let ready = {
            let model = self.model.borrow();
            model.account_valid && !model.closed
        };
        if ready
            && !wave
            && self.panel_mode.get() == PanelMode::Closed
            && self.track_info_preference()
        {
            self.panel_mode.set(PanelMode::TrackInfo);
        }
        let selected_mode = self.panel_mode.get();
        let available = ready
            && self.music_surface_visible.get()
            && (selected_mode == PanelMode::Queue
                || self.info_selection.borrow().is_some()
                || reveal.progress() > 0.0
                || reveal.reveals_child());
        let open = available && selected_mode != PanelMode::Closed;
        let queue_active = open && selected_mode == PanelMode::Queue;
        let lyrics_active = open && selected_mode == PanelMode::Lyrics;
        if self.widgets.lyrics.is_active() != lyrics_active {
            self.widgets.lyrics.set_active(lyrics_active);
        }
        if lyrics_active {
            self.widgets.lyrics.add_css_class("accent");
        } else {
            self.widgets.lyrics.remove_css_class("accent");
        }
        self.widgets
            .lyrics
            .set_sensitive(ready && self.model.borrow().queue.current().is_some());
        self.widgets
            .lyrics
            .set_tooltip_text(Some(tr!("Текст песни", "Lyrics")));
        self.widgets
            .lyrics
            .update_property(&[gtk::accessible::Property::Label(tr!(
                "Текст песни",
                "Lyrics"
            ))]);
        if queue_active {
            self.widgets.queue.add_css_class("accent");
        } else {
            self.widgets.queue.remove_css_class("accent");
        }
        let queue_label = if queue_active {
            tr!("Закрыть очередь", "Close Queue")
        } else {
            tr!("Открыть очередь", "Open Queue")
        };
        self.widgets.queue.set_tooltip_text(Some(queue_label));
        self.widgets
            .queue
            .update_property(&[gtk::accessible::Property::Label(queue_label)]);
        self.widgets
            .queue
            .update_state(&[gtk::accessible::State::Pressed(if queue_active {
                gtk::AccessibleTristate::True
            } else {
                gtk::AccessibleTristate::False
            })]);
        let mode = host.presentation();
        let requested_left = self
            .persistence
            .borrow()
            .values
            .personalization
            .info_panel_position
            == InfoPanelPosition::Left;
        let desktop_left = requested_left && mode != InfoPresentation::Compact;
        let rtl = overlay.direction() == gtk::TextDirection::Rtl;
        let at_start = desktop_left != rtl;
        // Keep the translated surface inside the native workspace, rather
        // than rounding a pane flush against the window edge. Compact uses
        // small symmetric margins; desktop preserves the pane's useful width.
        let (leading_gap, trailing_gap, content_gap) = match mode {
            InfoPresentation::Compact => (6, 6, 0),
            InfoPresentation::Medium => (0, 12, 16),
            InfoPresentation::Wide => (0, 12, 20),
        };
        let (start_margin, end_margin) = if at_start {
            (trailing_gap, leading_gap)
        } else {
            (leading_gap, trailing_gap)
        };
        reveal.set_margin_start(start_margin);
        reveal.set_margin_end(end_margin);
        reveal.set_slide_left(desktop_left);
        if desktop_left {
            reveal.add_css_class("music-information-left");
        } else {
            reveal.remove_css_class("music-information-left");
        }
        reveal.set_compact_presentation(mode == InfoPresentation::Compact);
        let hide_content = open && mode == InfoPresentation::Compact;
        // Clear focus before hiding its native subtree. Besides leaving a
        // usable keyboard destination, this avoids GTK4.14 retaining an old
        // pending focus-move reference over repeated compact/Diagnostics
        // transitions. The outer ToolbarView unmap guard cannot see these
        // independently hidden children.
        let entering_compact = content.is_visible() && hide_content;
        let footer_had_focus = entering_compact
            && self
                .window
                .upgrade()
                .and_then(|window| gtk::prelude::GtkWindowExt::focus(&window))
                .zip(self.widgets.player_main.parent())
                .is_some_and(|(focus, footer)| {
                    focus.is_mapped() && (focus == footer || focus.is_ancestor(&footer))
                });
        if entering_compact {
            #[cfg(test)]
            if let Some(window) = self.window.upgrade() {
                let focus = gtk::prelude::GtkWindowExt::focus(&window);
                eprintln!(
                    "Karin synthetic information focus: phase=before-compact footer={footer_had_focus} kind={} name={} in-content={}",
                    focus.as_ref().map_or("none", |focus| focus.type_().name()),
                    focus
                        .as_ref()
                        .map(|focus| focus.widget_name())
                        .as_deref()
                        .unwrap_or("none"),
                    focus.is_some_and(|focus| focus == content || focus.is_ancestor(&content))
                );
            }
            self.clear_info_focus_within(&content);
        }
        let focus_compact = entering_compact && !footer_had_focus;
        if (self.track_pane.widget.is_visible() && !available) || (reveal.reveals_child() && !open)
        {
            self.clear_info_focus_within(self.track_pane.widget.upcast_ref());
        }
        self.track_pane.widget.set_visible(available);
        // Closing translates the outgoing whole surface. Keep its actual
        // mode/header/page mounted until hidden, just as Queue already did;
        // changing Lyrics to Info here would remove Back during the motion.
        if selected_mode != PanelMode::Closed {
            self.track_pane.set_mode(selected_mode);
        }
        self.track_pane
            .set_compact(mode == InfoPresentation::Compact);
        // The overlay supplies the real viewport left by HeaderBar/navigation
        // and the animated footer. Budget artwork before the panel reveal,
        // without using the panel's transient offscreen allocation/progress.
        let available_width = (overlay.width() - leading_gap - trailing_gap).max(1);
        let panel_width = if mode == InfoPresentation::Compact {
            available_width
        } else {
            reveal.width_request().min(available_width)
        };
        self.track_pane
            .set_available_size(panel_width, overlay.height());
        reveal.set_halign(if mode == InfoPresentation::Compact {
            gtk::Align::Fill
        } else if at_start {
            gtk::Align::Start
        } else {
            gtk::Align::End
        });
        reveal.set_hexpand(mode == InfoPresentation::Compact);
        // An explicit close keeps the surface mounted through its final frame;
        // unavailable/session-retired content is removed synchronously instead.
        if !available {
            reveal.hide_immediately();
        }
        reveal.set_visible(available);
        reveal.set_can_target(open);
        // Reserve room for every persistent desktop pane. A medium overlay
        // without a reservation covered row menus and transport-side actions.
        // Compact is an explicit subview with the same retained pane.
        let reserved = if mode == InfoPresentation::Compact {
            0.0
        } else {
            f64::from(panel_width + trailing_gap + content_gap)
        };
        let reservation = (reserved * reveal.progress()).ceil() as i32;
        content.set_margin_start(if at_start { reservation } else { 0 });
        content.set_margin_end(if at_start { 0 } else { reservation });
        content.set_visible(!hide_content);
        if host.is_open() != open {
            reveal.set_reveal_child(open);
        }
        self.track_pane.extras.set_modes(
            open && selected_mode == PanelMode::TrackInfo,
            open && selected_mode == PanelMode::Lyrics,
        );
        if focus_compact {
            self.focus_compact_information(&reveal, &content);
        }
        self.sync_music_back();
    }

    fn focus_compact_information(&self, reveal: &SlidingPanel, content: &gtk::Widget) {
        let window = self.window.clone();
        let reveal = reveal.downgrade();
        let content = content.downgrade();
        let close = self.track_pane.close.downgrade();
        let footer = self.widgets.player_revealer.downgrade();
        glib::spawn_future_local(async move {
            // A breakpoint can hide the old tree before the subview has a
            // native allocation. Keep only weak references during this bounded
            // request; a later close, resize, dialog or user focus wins.
            for _ in 0..20 {
                glib::timeout_future(std::time::Duration::from_millis(25)).await;
                let (Some(window), Some(reveal), Some(content), Some(close), Some(footer)) = (
                    window.upgrade(),
                    reveal.upgrade(),
                    content.upgrade(),
                    close.upgrade(),
                    footer.upgrade(),
                ) else {
                    return;
                };
                if !window.is_mapped()
                    || window.visible_dialog().is_some()
                    || !reveal.is_visible()
                    || !reveal.reveals_child()
                    || reveal.halign() != gtk::Align::Fill
                    || content.is_visible()
                {
                    return;
                }
                let focus = gtk::prelude::GtkWindowExt::focus(&window);
                #[cfg(test)]
                eprintln!(
                    "Karin synthetic information focus: phase=wait-compact kind={} name={} mapped={} in-pane={} revealed={}",
                    focus.as_ref().map_or("none", |focus| focus.type_().name()),
                    focus
                        .as_ref()
                        .map(|focus| focus.widget_name())
                        .as_deref()
                        .unwrap_or("none"),
                    focus.as_ref().is_some_and(|focus| focus.is_mapped()),
                    focus
                        .as_ref()
                        .is_some_and(|focus| focus == reveal.upcast_ref::<gtk::Widget>()
                            || focus.is_ancestor(&reveal)),
                    reveal.is_child_revealed()
                );
                // GTK can automatically assign HeaderBar focus while the old
                // content disappears. That is not deliberate input and must
                // not cancel this one transition request. An already focused
                // pane control remains valid. Responsive reparenting can also
                // restore footer focus after this request was scheduled: that
                // actual current input wins over a delayed automatic transfer.
                if focus.is_some_and(|focus| {
                    focus.is_mapped()
                        && focus.is_sensitive()
                        && (focus == *reveal.upcast_ref::<gtk::Widget>()
                            || focus.is_ancestor(&reveal)
                            || focus == *footer.upcast_ref::<gtk::Widget>()
                            || focus.is_ancestor(&footer))
                }) {
                    return;
                }
                if reveal.is_child_revealed()
                    && close.is_mapped()
                    && close.is_sensitive()
                    && close.grab_focus()
                {
                    return;
                }
            }
        });
    }

    fn clear_info_focus_within(&self, subtree: &gtk::Widget) -> bool {
        let Some(window) = self.window.upgrade() else {
            return false;
        };
        let inside = gtk::prelude::GtkWindowExt::focus(&window)
            .is_some_and(|focus| focus == *subtree || focus.is_ancestor(subtree));
        if inside {
            gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
        }
        inside
    }

    pub(super) fn set_info_open(self: &Rc<Self>, open: bool) {
        self.set_panel_mode(if open {
            PanelMode::TrackInfo
        } else {
            PanelMode::Closed
        });
    }

    pub(super) fn set_panel_mode(self: &Rc<Self>, mode: PanelMode) {
        if mode == PanelMode::Queue && self.is_wave_queue() {
            return;
        }
        self.panel_mode.set(mode);
        let open = mode != PanelMode::Closed;
        if self.track_info_preference() != open {
            self.set_track_info_preference(open);
        }
        self.sync_info_visibility();
    }

    pub(super) fn toggle_queue_panel(self: &Rc<Self>) {
        if !self.model.borrow().account_valid || self.is_wave_queue() {
            return;
        }
        if let Some(mode) = self.now_playing.panel_mode() {
            self.show_now_playing_section(if mode == PanelMode::Queue {
                super::now_playing::Section::Player
            } else {
                super::now_playing::Section::Queue
            });
            return;
        }
        let mode = if self.panel_mode.get() == PanelMode::Queue {
            PanelMode::Closed
        } else {
            PanelMode::Queue
        };
        self.set_panel_mode(mode);
        if mode == PanelMode::Closed {
            self.return_information_focus();
        } else {
            self.track_pane.close.grab_focus();
        }
    }

    /// A canonical track already held by a catalog row needs no new detail
    /// route or extra metadata request just to inspect it.
    pub(super) fn open_loaded_track_info(
        self: &Rc<Self>,
        track: Track,
        context: Option<PlaybackContext>,
    ) {
        let model = self.model.borrow();
        if !model.account_valid || model.closed {
            return;
        }
        drop(model);
        self.close_now_playing(false);
        self.info_target_epoch
            .set(self.info_target_epoch.get().wrapping_add(1));
        self.select_track_info(track, context, false);
        self.set_panel_mode(PanelMode::TrackInfo);
        self.track_pane.focus_menu();
    }

    pub(super) fn show_track_lyrics(
        self: &Rc<Self>,
        track: Track,
        context: Option<PlaybackContext>,
    ) {
        if !self.model.borrow().account_valid || self.model.borrow().closed {
            return;
        }
        let already_selected = self
            .info_selection
            .borrow()
            .as_ref()
            .is_some_and(|selection| selection.track == track);
        // The information menu retains its existing occurrence intent. Merely
        // sharing a service Track ID with the player is not a current binding.
        if !already_selected {
            self.open_loaded_track_info(track, context);
        }
        // Opening Info explicitly must not detach a *proven* current row
        // from its clock when the user subsequently chooses Lyrics. Bind to
        // the queue occurrence only with its exact snapshot/position, never
        // solely because the inspected and playing tracks have equal IDs.
        let verified_current = self
            .info_selection
            .borrow()
            .as_ref()
            .is_some_and(|selection| {
                let model = self.model.borrow();
                selection
                    .context
                    .as_ref()
                    .zip(model.queue.context())
                    .is_some_and(|(row, current)| {
                        current.items()[current.current_index()].id == selection.track.id
                            && (row.same_presentation_snapshot(current)
                                || continuous_loading::same_loaded_occurrence(row, current))
                    })
            });
        if verified_current && !self.information_follows_current_playback() {
            self.follow_current_occurrence();
            self.sync_track_pane();
        }
        self.set_panel_mode(PanelMode::Lyrics);
        self.track_pane.back_info.grab_focus();
    }

    pub(super) fn toggle_current_lyrics(self: &Rc<Self>) {
        if !self.music_surface_visible.get()
            || !self.model.borrow().account_valid
            || self.model.borrow().queue.current().is_none()
        {
            return;
        }
        if self.panel_mode.get() == PanelMode::Lyrics && self.information_follows_current_playback()
        {
            self.set_panel_mode(PanelMode::TrackInfo);
            self.widgets.lyrics.grab_focus();
            return;
        }
        // The footer always names the real current occurrence, even after
        // explicit inspection of another track or an equal-ID duplicate.
        self.follow_current_occurrence();
        self.sync_track_pane();
        self.set_panel_mode(PanelMode::Lyrics);
        self.track_pane.back_info.grab_focus();
    }

    #[cfg(test)]
    pub(super) fn info_is_open(&self) -> bool {
        self.info_host
            .borrow()
            .as_ref()
            .is_some_and(InfoHost::is_open)
    }

    /// The footer's Info action opens the regular panel for the current track.
    fn show_current_track_info(self: &Rc<Self>) {
        if !self.music_surface_visible.get() || self.model.borrow().queue.current().is_none() {
            return;
        }
        self.follow_current_occurrence();
        self.sync_track_pane();
        if self.info_selection.borrow().is_none() {
            return;
        }
        self.set_info_open(true);
        self.track_pane.close.grab_focus();
    }

    fn toggle_track_info(self: &Rc<Self>) {
        if !self.music_surface_visible.get() {
            return;
        }
        if let Some(mode) = self.now_playing.panel_mode() {
            self.show_now_playing_section(if mode == PanelMode::TrackInfo {
                super::now_playing::Section::Player
            } else {
                super::now_playing::Section::Info
            });
            return;
        }
        self.sync_track_pane();
        if self.info_selection.borrow().is_none() {
            return;
        }
        let show = self.panel_mode.get() != PanelMode::TrackInfo;
        if show && self.model.borrow().queue.current().is_some() {
            self.follow_current_occurrence();
            self.sync_track_pane();
        }
        self.set_info_open(show);
        if show {
            self.track_pane.close.grab_focus();
        } else {
            self.return_information_focus();
        }
    }

    pub(super) fn return_information_focus(&self) {
        if self.widgets.current_art_button.is_mapped()
            && self.widgets.current_art_button.grab_focus()
        {
            return;
        }
        // Explicit metadata or an idle queue can exist while the player is
        // hidden. Return to a real page control, never an inactive footer.
        if !self
            .widgets
            .stack
            .child_focus(gtk::DirectionType::TabForward)
            && self.widgets.account_menu.is_mapped()
        {
            // Empty product destinations may have no focusable content.
            self.widgets.account_menu.grab_focus();
        }
    }

    pub(super) fn handle_track_pane_action(self: &Rc<Self>, action: track_pane::PaneAction) {
        use track_pane::PaneAction;
        if matches!(action, PaneAction::Close) {
            let lyrics = self.panel_mode.get() == PanelMode::Lyrics;
            self.info_target_epoch
                .set(self.info_target_epoch.get().wrapping_add(1));
            self.clear_text_focus();
            self.set_info_open(false);
            if !lyrics || !self.widgets.lyrics.is_mapped() || !self.widgets.lyrics.grab_focus() {
                self.return_information_focus();
            }
            return;
        }
        if !self.model.borrow().account_valid
            || self.model.borrow().closed
            || self.effective_panel_mode() == PanelMode::Closed
        {
            return;
        }
        let action_track = match &action {
            PaneAction::Play(track)
            | PaneAction::Wave(track)
            | PaneAction::Enqueue(track)
            | PaneAction::EnqueueNext(track)
            | PaneAction::AddToPlaylist(track)
            | PaneAction::CopyLink(track)
            | PaneAction::Lyrics(track)
            | PaneAction::OpenMenu(track)
            | PaneAction::DeliveryProbe(track) => Some(track),
            _ => None,
        };
        if action_track.is_some_and(|track| self.track_pane.selected().as_ref() != Some(track)) {
            return;
        }
        let context = if self.now_playing.is_active() {
            self.model.borrow().queue.context().cloned()
        } else {
            self.info_selection
                .borrow()
                .as_ref()
                .and_then(|selection| selection.context.clone())
        };
        match action {
            PaneAction::Close => {}
            PaneAction::BackInfo if self.now_playing.is_active() => {
                self.show_now_playing_section(super::now_playing::Section::Info);
            }
            PaneAction::BackInfo => {
                self.set_panel_mode(PanelMode::TrackInfo);
                self.track_pane.menu.grab_focus();
            }
            PaneAction::Play(track) if track.available => {
                // Current metadata controls the existing player, including
                // bounded source renewal after Pause. Replacing a snapshot
                // here would reset ordinary occurrence identity/history and
                // could recreate a retired radio queue.
                if self.information_follows_current_playback() {
                    self.play_music();
                    return;
                }
                if let Some(selection) = self.info_selection.borrow_mut().as_mut() {
                    selection.target = InfoTarget::FollowingCurrent;
                }
                let context = context.or_else(|| {
                    PlaybackContext::new(ContextKind::SingleTrack, None, vec![track], 0, false).ok()
                });
                if let Some(context) = context {
                    self.play_music_context(context);
                }
            }
            PaneAction::Play(_) => {}
            PaneAction::Wave(track) => {
                if let Some(source) = crate::music::wave::WaveSource::from_track(&track) {
                    self.start_wave_from(source);
                }
            }
            PaneAction::Enqueue(track) => self.enqueue(track),
            PaneAction::EnqueueNext(track) => self.enqueue_next(track),
            PaneAction::AddToPlaylist(track) => self.present_add_to_playlist(track),
            PaneAction::CopyLink(track) => {
                if let Some(link) = sharing::track_link(&track) {
                    sharing::copy_link(&self.track_pane.widget, &link);
                }
            }
            PaneAction::Lyrics(_) if self.now_playing.is_active() => {
                self.show_now_playing_section(super::now_playing::Section::Lyrics);
            }
            PaneAction::Lyrics(track) => self.show_track_lyrics(track, context),
            PaneAction::OpenMenu(track) => {
                let controls = self.selected_like_controls(track.id);
                self.track_pane.set_reaction_controls(&controls);
            }
            PaneAction::DeliveryProbe(track) if self.model.borrow().delivery_diagnostic => {
                self.present_delivery_probe(track.id);
            }
            PaneAction::DeliveryProbe(_) => {}
            PaneAction::Album(id) => {
                self.close_now_playing(false);
                self.open_album(id);
            }
            PaneAction::Artist(artist) => {
                self.close_now_playing(false);
                self.open_artist(artist, 0);
            }
            PaneAction::Extras(action) => self.handle_track_extras_action(action),
        }
    }

    pub(super) fn handle_playlist_action(self: &Rc<Self>, action: playlist_grid::PlaylistAction) {
        if !self.model.borrow().account_valid || self.model.borrow().closed {
            return;
        }
        match action {
            playlist_grid::PlaylistAction::Open(playlist) => self.open_playlist(playlist, 0),
            playlist_grid::PlaylistAction::Create
                if self.can_create_playlist.get() && self.widgets.library_mode.selected() == 1 =>
            {
                self.present_create_playlist()
            }
            playlist_grid::PlaylistAction::Create => {}
            playlist_grid::PlaylistAction::Retry => {
                let page = self.model.borrow().library_page;
                self.load_library_refresh(page);
            }
        }
    }

    pub(super) fn clear_workspace(&self) {
        self.close_now_playing(false);
        self.retire_navigation_history();
        self.retire_wave_settings();
        self.widgets.home_library.clear();
        self.widgets.home_player.render(None, self.artwork.as_ref());
        self.widgets.home_wave_presets.clear();
        self.widgets.home_recommendations.clear();
        self.widgets.discovery.clear();
        self.retire_catalog_rows();
        self.retire_playlist_management();
        let dialog = self.playlist_dialog.borrow_mut().take();
        if let Some(dialog) = dialog {
            dialog.close();
        }
        self.panel_mode.set(PanelMode::Closed);
        self.info_selection.borrow_mut().take();
        self.info_observed.borrow_mut().take();
        self.info_target_epoch
            .set(self.info_target_epoch.get().wrapping_add(1));
        self.track_pane.set_track(None, self.artwork.as_ref());
        self.widgets.queue_reorder.clear_rows();
        clear_list(&self.widgets.queue_rows);
        self.widgets.queue_paging.set_visible(false);
        self.widgets
            .queue_count
            .set_text(tr!("Очередь пуста", "Queue is empty"));
        self.playlist_grid.clear();
        self.liked_playlist_grid.clear();
        self.widgets.cache_notice.set_revealed(false);
        self.widgets.cache_hint.set_visible(false);
        self.detail_cache.set(None);
        self.detail_refresh.borrow_mut().take();
        self.catalog.borrow_mut().take();
        self.sync_info_visibility();
    }
}

#[cfg(test)]
mod tests;
