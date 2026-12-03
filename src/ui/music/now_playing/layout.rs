// SPDX-License-Identifier: GPL-3.0-or-later
//! Resizes the existing cover, transport, and detail surface.

use std::{cell::Cell, rc::Rc};

use adw::{glib, prelude::*};

use crate::settings::{NowPlayingLayout, NowPlayingVisualization};

use super::{Section, background::Backdrop};

mod artwork;
mod panel;
mod section_fade;
pub(super) use artwork::ArtworkLayout;
pub(super) use panel::DetailPanel;
pub(super) use section_fade::SectionFade;

pub(super) struct Layout {
    cover: gtk::AspectFrame,
    artwork: ArtworkLayout,
    player: gtk::ScrolledWindow,
    panel: DetailPanel,
    body_fade: SectionFade,
    backdrop: Backdrop,
    tabs: [gtk::ToggleButton; 4],
    preference: Cell<NowPlayingLayout>,
    section: Cell<Section>,
    narrow: Cell<bool>,
}

impl Layout {
    pub(super) fn watch(
        self: &Rc<Self>,
        width_layout: &adw::BreakpointBin,
        height_layout: &adw::BreakpointBin,
    ) {
        let narrow = breakpoint(adw::BreakpointConditionLengthType::MaxWidth, 740.0);
        width_layout.add_breakpoint(narrow);
        width_layout.connect_current_breakpoint_notify({
            let layout = Rc::downgrade(self);
            move |bin| {
                let narrow = bin.current_breakpoint().is_some();
                if let Some(layout) = layout.upgrade()
                    && layout.narrow.replace(narrow) != narrow
                {
                    layout.cancel_section_fade();
                    layout.update();
                }
            }
        });

        // Only one breakpoint is active per bin. Install tighter rules last.
        for (size, artwork) in [(625.0, 272_i32), (525.0, 202), (460.0, 144)] {
            let rule = breakpoint(adw::BreakpointConditionLengthType::MaxHeight, size);
            rule.add_setter(&self.cover, "height-request", Some(&artwork.to_value()));
            height_layout.add_breakpoint(rule);
        }
    }

    pub(super) fn set_visualization(&self, visualization: NowPlayingVisualization) {
        self.artwork
            .set_wave_clearance(visualization == NowPlayingVisualization::Wave);
    }

    pub(super) fn watch_window(&self, window: &impl IsA<gtk::Window>) {
        for signal in ["notify::maximized", "notify::fullscreened"] {
            let widget = self.panel.widget.clone();
            let backdrop = self.backdrop.clone();
            window.connect_closure(
                signal,
                false,
                glib::closure_local!(
                    #[watch]
                    widget,
                    #[weak]
                    backdrop,
                    move |_: gtk::Window, _: glib::ParamSpec| {
                        widget.queue_resize();
                        backdrop.position_changed();
                    }
                ),
            );
        }
    }

    pub(super) fn sync_panel_gutter(&self) {
        if self.panel.sync_gutter() {
            self.backdrop.position_changed();
        }
    }

    pub(super) fn set_preference(&self, preference: NowPlayingLayout) {
        if self.preference.replace(preference) != preference {
            self.cancel_section_fade();
            self.update();
        }
    }

    pub(super) fn set_section(&self, section: Section) {
        self.section.set(section);
        self.tabs[section as usize].set_active(true);
        self.update();
    }

    pub(super) fn switch_section(&self, section: Section, update_content: impl FnOnce()) {
        let previous = self.section.get();
        // Keep the live transport in place when only the pane's contents
        // change. Lyrics can change the split layout's available width.
        let panel_only = previous != Section::Player
            && section != Section::Player
            && (self.is_compact() || (previous != Section::Lyrics && section != Section::Lyrics));
        let fade = if panel_only {
            &self.panel.fade
        } else {
            &self.body_fade
        };
        let before = (!self.body_fade.is_running() && !self.panel.fade.is_running())
            .then(|| fade.capture())
            .flatten();
        self.cancel_section_fade();
        self.set_section(section);
        update_content();
        if let Some(before) = before {
            fade.play(&before);
        }
    }

    pub(super) fn cancel_section_fade(&self) {
        self.body_fade.cancel();
        self.panel.fade.cancel();
    }

    pub(super) fn is_compact(&self) -> bool {
        self.narrow.get() || self.preference.get() == NowPlayingLayout::Vertical
    }

    fn update(&self) {
        let section = self.section.get();
        let compact = self.is_compact();
        let detail = section != Section::Player;
        let player_visible = !detail || !compact;
        let tab = &self.tabs[section as usize];
        let hidden = if !detail {
            Some(self.panel.host.upcast_ref::<gtk::Widget>())
        } else if !player_visible {
            Some(self.player.upcast_ref())
        } else {
            None
        };
        if let Some(hidden) = hidden
            && hidden
                .root()
                .and_then(|root| root.focus())
                .is_some_and(|focus| focus == *hidden || focus.is_ancestor(hidden))
        {
            tab.grab_focus();
        }
        let lyrics = section == Section::Lyrics;
        self.panel
            .host
            .set_width_request(if compact { -1 } else { 350 });
        self.panel.widget.set_hexpand(compact || lyrics);
        self.panel.set_split(!compact);
        self.panel.widget.set_visible(detail);
        self.player.set_visible(player_visible);
        self.backdrop.position_changed();
    }

    pub(super) fn new(
        cover: gtk::AspectFrame,
        artwork: ArtworkLayout,
        player: gtk::ScrolledWindow,
        panel: DetailPanel,
        body_fade: SectionFade,
        backdrop: Backdrop,
        tabs: [gtk::ToggleButton; 4],
    ) -> Self {
        Self {
            cover,
            artwork,
            player,
            panel,
            body_fade,
            backdrop,
            tabs,
            preference: Cell::new(NowPlayingLayout::Auto),
            section: Cell::new(Section::Player),
            narrow: Cell::new(false),
        }
    }
}

fn breakpoint(kind: adw::BreakpointConditionLengthType, size: f64) -> adw::Breakpoint {
    adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        kind,
        size,
        adw::LengthUnit::Px,
    ))
}
