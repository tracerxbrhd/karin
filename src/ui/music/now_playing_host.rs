// SPDX-License-Identifier: GPL-3.0-or-later
//! Moves the existing information surface between two presentations.

use super::{
    Controller, MusicPane,
    mini::{MiniPlayback, VisualizationPlayback},
    now_playing::{Action, NowPlaying, Section},
    workspace::{InfoHost, PanelMode},
};
use crate::i18n::tr;
use crate::{
    artwork::ArtworkPalette,
    queue::{ContextKind, PlaybackContext, PlaybackOrigin},
    settings::Preferences,
};
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::Cell;
use std::rc::Rc;

const TRANSITION_MS: u32 = 230;

pub(super) struct Host {
    view: NowPlaying,
    shell: glib::WeakRef<gtk::Stack>,
    trigger: glib::WeakRef<gtk::Button>,
    section: Cell<Option<Section>>,
    closing: Cell<bool>,
    inspected_current: Cell<bool>,
}

impl Host {
    pub(super) fn new(action: impl Fn(Action) + 'static) -> Self {
        Self {
            view: NowPlaying::new(action),
            shell: glib::WeakRef::new(),
            trigger: glib::WeakRef::new(),
            section: Cell::new(None),
            closing: Cell::new(false),
            inspected_current: Cell::new(false),
        }
    }

    pub(super) fn is_active(&self) -> bool {
        self.section.get().is_some()
    }

    pub(super) fn needs_artwork_palette(&self) -> bool {
        self.is_active() && self.view.needs_artwork_palette()
    }

    pub(super) fn reactions_host(&self) -> &super::ReactionSlots {
        &self.view.reactions_slot
    }

    pub(super) fn inspects_current(&self) -> bool {
        self.is_active() && self.inspected_current.get()
    }

    pub(super) fn panel_mode(&self) -> Option<PanelMode> {
        self.section.get().map(|section| match section {
            Section::Player => PanelMode::Closed,
            Section::Info => PanelMode::TrackInfo,
            Section::Lyrics => PanelMode::Lyrics,
            Section::Queue => PanelMode::Queue,
        })
    }
}

impl MusicPane {
    pub(in crate::ui) fn attach_now_playing(&self, shell: &gtk::Stack) {
        let host = &self.controller.now_playing;
        host.shell.set(Some(shell));
        shell.add_named(&host.view.widget, Some("now-playing"));
        host.view.widget.set_visible(false);
        let weak = Rc::downgrade(&self.controller);
        host.view.on_backdrop_mapped(move || {
            if let Some(controller) = weak.upgrade() {
                controller.refresh_artwork_appearance();
            }
        });
        let manager = adw::StyleManager::for_display(&gtk::prelude::WidgetExt::display(shell));
        let weak = Rc::downgrade(&self.controller);
        let contrast = manager.connect_high_contrast_notify(move |manager| {
            if let Some(controller) = weak.upgrade() {
                if manager.is_high_contrast() {
                    controller.now_playing.view.cancel_section_motion();
                }
                controller.refresh_artwork_appearance();
            }
        });
        let contrast = Cell::new(Some(contrast));
        let settings = shell.settings();
        let weak = Rc::downgrade(&self.controller);
        let reduced_motion = settings.connect_gtk_enable_animations_notify(move |settings| {
            if !settings.is_gtk_enable_animations()
                && let Some(controller) = weak.upgrade()
            {
                controller.now_playing.view.cancel_section_motion();
            }
        });
        let reduced_motion = Cell::new(Some(reduced_motion));
        host.view.widget.connect_destroy(move |_| {
            if let Some(contrast) = contrast.take() {
                manager.disconnect(contrast);
            }
            if let Some(reduced_motion) = reduced_motion.take() {
                settings.disconnect(reduced_motion);
            }
        });
        shell.set_transition_duration(TRANSITION_MS);
        let weak = Rc::downgrade(&self.controller);
        shell.connect_transition_running_notify(move |shell| {
            if !shell.is_transition_running()
                && let Some(controller) = weak.upgrade()
                && controller.now_playing.closing.get()
            {
                controller.finish_now_playing_close(true);
            }
        });
        let weak = Rc::downgrade(&self.controller);
        let extent = Cell::new(None);
        host.view.panel_host.add_tick_callback(move |widget, _| {
            let Some(controller) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            controller.now_playing.view.sync_panel_gutter();
            let measured = (widget.width(), widget.height());
            if extent.replace(Some(measured)) != Some(measured) {
                controller.sync_now_playing_panel();
            }
            glib::ControlFlow::Continue
        });
        if let Some(window) = self.controller.window.upgrade() {
            host.view.watch_window(&window);
            let keys = gtk::EventControllerKey::new();
            let weak = Rc::downgrade(&self.controller);
            keys.connect_key_pressed(move |_, key, _, modifiers| {
                if key == gdk::Key::Escape
                    && (modifiers & gtk::accelerator_get_default_mod_mask()).is_empty()
                    && let Some(controller) = weak.upgrade()
                    && controller
                        .window
                        .upgrade()
                        .is_some_and(|window| window.visible_dialog().is_none())
                    && controller.close_now_playing(true)
                {
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            window.add_controller(keys);
        }
    }
}

impl Controller {
    pub(super) fn apply_now_playing_preferences(&self, values: &Preferences) {
        self.now_playing.view.apply_preferences(
            values.personalization.now_playing_background,
            values.personalization.now_playing_visualization,
            values.personalization.now_playing_layout,
        );
        self.sync_now_playing_panel();
    }

    pub(super) fn set_now_playing_palette(&self, palette: Option<ArtworkPalette>) {
        self.now_playing.view.set_palette(palette);
    }

    pub(super) fn effective_panel_mode(&self) -> PanelMode {
        self.now_playing
            .panel_mode()
            .unwrap_or_else(|| self.panel_mode.get())
    }

    pub(super) fn open_now_playing(&self) {
        self.open_now_playing_from(&self.widgets.current_art_button);
    }

    pub(super) fn open_now_playing_from(&self, trigger: &gtk::Button) {
        let host = &self.now_playing;
        if host.is_active() || !self.music_surface_visible.get() {
            return;
        }
        let Some(snapshot) = self.mini_snapshot().filter(|state| state.title.is_some()) else {
            return;
        };
        let Some(shell) = host.shell.upgrade() else {
            return;
        };
        let Some(side) = self
            .info_host
            .borrow()
            .as_ref()
            .and_then(InfoHost::revealer)
        else {
            return;
        };
        if let Some(window) = self.window.upgrade() {
            gtk::prelude::GtkWindowExt::set_focus(&window, gtk::Widget::NONE);
        }
        host.inspected_current.set(false);
        host.trigger.set(Some(trigger));
        host.section.set(Some(Section::Player));
        self.track_pane.menu.popdown();
        side.set_surface(None);
        self.track_pane.set_embedded(true);
        host.view.panel_host.append(&self.track_pane.widget);
        host.view.set_section(Section::Player);
        host.view.set_queue_available(!self.is_wave_queue());
        self.render_now_playing_snapshot(&snapshot);
        self.sync_now_playing_panel();
        host.view.widget.set_visible(true);
        shell.set_visible_child_full("now-playing", gtk::StackTransitionType::OverUp);
        self.refresh_artwork_appearance();
        self.sync_music_back();
        host.view.focus_back();
    }

    pub(super) fn close_now_playing(&self, return_focus: bool) -> bool {
        let host = &self.now_playing;
        if !host.is_active() {
            return false;
        }
        if return_focus && host.closing.get() {
            return true;
        }
        if let Some(window) = self.window.upgrade() {
            gtk::prelude::GtkWindowExt::set_focus(&window, gtk::Widget::NONE);
        }
        self.track_pane.menu.popdown();
        host.view.cancel_section_motion();
        host.closing.set(return_focus);
        if let Some(shell) = host.shell.upgrade() {
            let transition = if return_focus {
                gtk::StackTransitionType::UnderDown
            } else {
                gtk::StackTransitionType::None
            };
            shell.set_visible_child_full("workspace", transition);
            if return_focus && shell.is_transition_running() {
                return true;
            }
        }
        self.finish_now_playing_close(return_focus);
        true
    }

    fn finish_now_playing_close(&self, return_focus: bool) {
        let host = &self.now_playing;
        host.closing.set(false);
        if host.section.take().is_none() {
            return;
        }
        // Keep the shared pane and the track in the outgoing page until GTK
        // finishes sliding it over the restored workspace.
        host.view.panel_host.remove(&self.track_pane.widget);
        self.track_pane.set_embedded(false);
        if let Some(side) = self
            .info_host
            .borrow()
            .as_ref()
            .and_then(InfoHost::revealer)
        {
            side.set_surface(Some(self.track_pane.widget.upcast_ref()));
        }
        host.view.widget.set_visible(false);
        host.view.sync_audio(None, VisualizationPlayback::Inactive);
        host.view.render(&Default::default(), None, None);
        self.refresh_artwork_appearance();
        self.sync_track_pane();
        self.sync_music_back();
        let trigger = host.trigger.upgrade();
        host.trigger.set(None);
        if return_focus {
            let button = trigger
                .filter(|button| button.is_mapped() && button.is_sensitive())
                .unwrap_or_else(|| self.widgets.current_art_button.clone());
            if button.is_mapped() && button.is_sensitive() {
                button.grab_focus();
            }
        }
    }

    pub(super) fn render_now_playing(&self) {
        if self.now_playing.is_active() {
            let queue_available = !self.is_wave_queue();
            if !queue_available && self.now_playing.section.get() == Some(Section::Queue) {
                self.show_now_playing_section(Section::Player);
            }
            self.now_playing.view.set_queue_available(queue_available);
            if let Some(snapshot) = self.mini_snapshot().filter(|state| state.title.is_some()) {
                self.render_now_playing_snapshot(&snapshot);
            } else {
                self.close_now_playing(false);
            }
        }
    }

    fn render_now_playing_snapshot(&self, snapshot: &super::mini::MiniSnapshot) {
        self.now_playing.view.render(
            snapshot,
            self.now_playing_source().as_deref(),
            self.now_playing_status().as_deref(),
        );
        self.now_playing.view.sync_audio(
            self.music_audio_visualization(),
            snapshot.visualization_playback(),
        );
    }

    fn now_playing_source(&self) -> Option<String> {
        let model = self.model.borrow();
        let context = model.queue.context()?;
        let playlist_name = || match context.origin() {
            PlaybackOrigin::Playlist { owner, kind } => [&model.playlists, &model.liked_playlists]
                .into_iter()
                .filter_map(|page| page.as_ref()?.as_ref().ok())
                .flat_map(|page| &page.items)
                .find(|playlist| playlist.id.owner == *owner && playlist.id.kind == *kind)
                .map(|playlist| playlist.title.as_str()),
            _ => None,
        };
        Some(source_label(context, playlist_name))
    }

    fn now_playing_status(&self) -> Option<glib::GString> {
        let status = self.widgets.player_status.text();
        (self.widgets.player_status.is_visible() && !status.is_empty()).then_some(status)
    }

    pub(super) fn show_now_playing_section(&self, section: Section) {
        if !self.now_playing.is_active()
            || self.now_playing.section.get() == Some(section)
            || (section == Section::Queue && self.is_wave_queue())
        {
            return;
        }
        self.track_pane.menu.popdown();
        if matches!(section, Section::Info | Section::Lyrics) {
            // Keep this target while its details are hidden so switching
            // tabs doesn't discard already-loaded lyrics and similar tracks.
            self.now_playing.inspected_current.set(true);
        }
        self.now_playing.section.set(Some(section));
        self.now_playing.view.switch_section(section, || {
            self.sync_track_pane();
            self.sync_track_extras_position();
        });
    }

    pub(super) fn sync_now_playing_panel(&self) {
        let Some(mode) = self.now_playing.panel_mode() else {
            return;
        };
        self.track_pane
            .widget
            .set_visible(mode != PanelMode::Closed);
        if mode != PanelMode::Closed {
            self.track_pane.set_mode_immediately(mode);
            let panel = &self.now_playing.view.panel_host;
            self.track_pane.set_split_details_width(
                (mode == PanelMode::TrackInfo
                    && !self.now_playing.view.is_compact()
                    && panel.width() > 0)
                    .then_some(panel.width()),
            );
            if panel.width() > 0 && panel.height() > 0 {
                self.track_pane
                    .set_available_size(panel.width(), panel.height());
            }
        }
        self.track_pane
            .extras
            .set_modes(mode == PanelMode::TrackInfo, mode == PanelMode::Lyrics);
        self.track_pane
            .extras
            .set_lyrics_metadata_visible(self.now_playing.view.is_compact());
    }

    pub(super) fn handle_now_playing_action(self: &Rc<Self>, action: Action) {
        if self.now_playing.is_active() && !self.now_playing.closing.get() {
            match action {
                Action::Back => {
                    self.close_now_playing(true);
                }
                Action::Section(section) => self.show_now_playing_section(section),
                Action::Playback(command) => MiniPlayback::new(self).command(command),
            }
        }
    }
}

fn source_label<'a>(
    context: &PlaybackContext,
    playlist_name: impl FnOnce() -> Option<&'a str>,
) -> String {
    // A manually added occurrence retains no position in the containing feed.
    if context.source_position(context.current_index()).is_none() {
        return tr!("Ваша очередь", "Your Queue").into();
    }
    let kind = context.source_kind();
    let label = match kind {
        ContextKind::LikedTracks => tr!("Понравившиеся треки", "Liked Tracks"),
        ContextKind::Playlist => tr!("Плейлист", "Playlist"),
        ContextKind::Album => tr!("Альбом", "Album"),
        ContextKind::Artist => tr!("Исполнитель", "Artist"),
        ContextKind::Search => tr!("Результаты поиска", "Search Results"),
        ContextKind::Wave => tr!("Моя волна", "My Wave"),
        ContextKind::Queue => tr!("Ваша очередь", "Your Queue"),
        ContextKind::SingleTrack => tr!("Выбранный трек", "Selected Track"),
    };
    let name = context
        .display_name()
        .or_else(|| {
            (kind == ContextKind::Playlist)
                .then(playlist_name)
                .flatten()
        })
        .filter(|name| !name.is_empty());
    name.map_or_else(|| label.into(), |name| format!("{label} · {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{music::Track, playback_session::PlaybackSnapshot, queue::MusicQueue};
    use std::time::Duration;

    fn track(id: &str) -> Track {
        Track {
            id: id.into(),
            title: "Synthetic track".into(),
            artists: Vec::new(),
            artist_links: Vec::new(),
            album_id: None,
            album_title: None,
            duration_ms: None,
            cover: None,
            explicit: false,
            available: true,
        }
    }

    #[test]
    fn named_playback_source_stays_with_the_original_occurrences_and_restores_its_type() {
        let first = track("1");
        let second = track("2");
        let extra = track("3");
        let mut queue = MusicQueue::new();
        let context = PlaybackContext::new(
            ContextKind::Playlist,
            Some("9:7".into()),
            vec![first.clone(), second.clone()],
            0,
            false,
        )
        .unwrap()
        .with_display_name(Some("Original fixture playlist".into()));
        assert_eq!(
            source_label(&context, || Some("Unrelated title")),
            "Плейлист · Original fixture playlist"
        );
        queue.replace_context(context);
        queue.append(extra.clone()).unwrap();
        let context = queue.context().unwrap();
        assert_eq!(
            source_label(&context.with_current_index(1).unwrap(), || None),
            "Плейлист · Original fixture playlist"
        );
        assert_eq!(
            source_label(&context.with_current_index(2).unwrap(), || None),
            "Ваша очередь"
        );

        let saved = PlaybackSnapshot::capture(&queue, Duration::ZERO)
            .unwrap()
            .unwrap();
        let restored = saved.restore(&[first, second, extra]).unwrap().queue;
        let context = restored.context().unwrap();
        assert_eq!(source_label(context, || None), "Плейлист");
        assert_eq!(
            source_label(context, || Some("Restored member playlist")),
            "Плейлист · Restored member playlist"
        );
    }
}
