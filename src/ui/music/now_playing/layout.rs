// SPDX-License-Identifier: GPL-3.0-or-later
//! Resizes the existing cover, transport, and detail surface.

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;

use crate::settings::NowPlayingLayout;

use super::{Section, background::Backdrop};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Width {
    Tight,
    Narrow,
    Medium,
    #[default]
    Wide,
}

impl Width {
    fn compact(self) -> bool {
        matches!(self, Self::Tight | Self::Narrow)
    }
}

fn horizontal(preference: NowPlayingLayout, width: Width, short: bool, section: Section) -> bool {
    let room = match section {
        Section::Player => width != Width::Tight,
        Section::Info | Section::Lyrics | Section::Queue => width == Width::Wide,
    };
    room && match preference {
        NowPlayingLayout::Auto => width == Width::Wide && short && section == Section::Player,
        NowPlayingLayout::Vertical => false,
        NowPlayingLayout::Horizontal => true,
    }
}

pub(super) struct Layout {
    column: gtk::Box,
    clamp: adw::Clamp,
    cover: gtk::AspectFrame,
    player: gtk::ScrolledWindow,
    panel: gtk::Box,
    backdrop: Backdrop,
    tabs: [gtk::ToggleButton; 4],
    preference: Cell<NowPlayingLayout>,
    section: Cell<Section>,
    width: Cell<Width>,
    short: Cell<bool>,
}

impl Layout {
    pub(super) fn watch(
        self: &Rc<Self>,
        width_layout: &adw::BreakpointBin,
        height_layout: &adw::BreakpointBin,
    ) {
        // Only one breakpoint is active per bin. Install tighter rules last.
        let widths = [
            (1040.0, Width::Medium),
            (740.0, Width::Narrow),
            (620.0, Width::Tight),
        ]
        .map(|(size, width)| {
            let rule = breakpoint(adw::BreakpointConditionLengthType::MaxWidth, size);
            width_layout.add_breakpoint(rule.clone());
            (rule, width)
        });
        width_layout.connect_current_breakpoint_notify({
            let layout = Rc::downgrade(self);
            move |bin| {
                let Some(layout) = layout.upgrade() else {
                    return;
                };
                let current = bin.current_breakpoint();
                let width = widths
                    .iter()
                    .find(|(rule, _)| Some(rule) == current.as_ref())
                    .map_or(Width::Wide, |(_, width)| *width);
                if layout.width.replace(width) != width {
                    layout.update();
                }
            }
        });

        let heights = [(625.0, 272_i32), (525.0, 202), (460.0, 144)].map(|(size, artwork)| {
            let rule = breakpoint(adw::BreakpointConditionLengthType::MaxHeight, size);
            rule.add_setter(&self.cover, "height-request", Some(&artwork.to_value()));
            height_layout.add_breakpoint(rule.clone());
            rule
        });
        height_layout.connect_current_breakpoint_notify({
            let layout = Rc::downgrade(self);
            move |bin| {
                let Some(layout) = layout.upgrade() else {
                    return;
                };
                let current = bin.current_breakpoint();
                let short = current.is_some() && current.as_ref() != Some(&heights[0]);
                if layout.short.replace(short) != short {
                    layout.update();
                }
            }
        });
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
        self.width.get().compact()
    }

    fn update(&self) {
        let section = self.section.get();
        let sideways = horizontal(
            self.preference.get(),
            self.width.get(),
            self.short.get(),
            section,
        );
        let orientation = if sideways {
            gtk::Orientation::Horizontal
        } else {
            gtk::Orientation::Vertical
        };
        if self.column.orientation() != orientation {
            self.column.set_orientation(orientation);
            self.column.set_homogeneous(sideways);
            self.column.set_spacing(if sideways { 24 } else { 10 });
            self.clamp
                .set_maximum_size(if sideways { 846 } else { 456 });
            self.clamp
                .set_tightening_threshold(if sideways { 736 } else { 362 });
        }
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
        // A shared horizontal row needs enough width for all five controls.
        // The lyrics pane keeps its expanded width in the standard layout.
        let panel_width = if compact {
            -1
        } else if lyrics && sideways {
            390
        } else {
            350
        };
        self.panel.set_width_request(panel_width);
        self.panel.set_hexpand(compact || (lyrics && !sideways));
        self.panel.set_visible(detail);
        self.player.set_visible(player_visible);
        self.backdrop.position_changed();
    }
}

impl Layout {
    pub(super) fn new(
        column: gtk::Box,
        clamp: adw::Clamp,
        cover: gtk::AspectFrame,
        player: gtk::ScrolledWindow,
        panel: gtk::Box,
        backdrop: Backdrop,
        tabs: [gtk::ToggleButton; 4],
    ) -> Self {
        Self {
            column,
            clamp,
            cover,
            player,
            panel,
            backdrop,
            tabs,
            preference: Cell::new(NowPlayingLayout::Auto),
            section: Cell::new(Section::Player),
            width: Cell::new(Width::Wide),
            short: Cell::new(false),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_playing_orientation_falls_back_without_overwriting_preferences() {
        use NowPlayingLayout::{Auto, Horizontal, Vertical};
        use Section::{Info, Lyrics, Player, Queue};
        use Width::{Medium, Narrow, Tight, Wide};

        assert!(!horizontal(Auto, Medium, false, Player));
        assert!(!horizontal(Auto, Wide, false, Player));
        assert!(horizontal(Auto, Wide, true, Player));
        assert!(!horizontal(Auto, Wide, true, Info));
        assert!(!horizontal(Horizontal, Tight, true, Player));
        assert!(horizontal(Horizontal, Narrow, true, Player));
        assert!(!horizontal(Horizontal, Medium, true, Info));
        assert!(horizontal(Horizontal, Wide, false, Info));
        assert!(horizontal(Horizontal, Wide, false, Queue));
        assert!(horizontal(Horizontal, Wide, false, Lyrics));
        assert!(!horizontal(Horizontal, Medium, false, Lyrics));
        assert!(!horizontal(Vertical, Wide, false, Player));
    }
}
