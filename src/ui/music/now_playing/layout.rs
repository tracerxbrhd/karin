// SPDX-License-Identifier: GPL-3.0-or-later
//! Resizes the existing cover, transport, and detail surface.

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;

use crate::settings::{NowPlayingLayout, NowPlayingVisualization};

use super::{Section, background::Backdrop};

pub(super) struct Layout {
    cover: gtk::AspectFrame,
    player: gtk::ScrolledWindow,
    panel: gtk::Box,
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
        if let Some(cover) = self.cover.child() {
            // Reserve room for the strokes inside the existing cover frame.
            // Playback changes then leave the metadata and controls in place.
            let padding = if visualization == NowPlayingVisualization::Wave {
                8
            } else {
                0
            };
            if cover.margin_top() != padding {
                crate::ui::margins(&cover, padding);
            }
        }
    }

    pub(super) fn set_preference(&self, preference: NowPlayingLayout) {
        if self.preference.replace(preference) != preference {
            self.update();
        }
    }

    pub(super) fn set_section(&self, section: Section) {
        self.section.set(section);
        self.tabs[section as usize].set_active(true);
        self.update();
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
            Some(self.panel.upcast_ref::<gtk::Widget>())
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
        self.panel.set_width_request(if compact { -1 } else { 350 });
        self.panel.set_hexpand(compact || lyrics);
        self.panel.set_visible(detail);
        self.player.set_visible(player_visible);
        self.backdrop.position_changed();
    }

    pub(super) fn new(
        cover: gtk::AspectFrame,
        player: gtk::ScrolledWindow,
        panel: gtk::Box,
        backdrop: Backdrop,
        tabs: [gtk::ToggleButton; 4],
    ) -> Self {
        Self {
            cover,
            player,
            panel,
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
