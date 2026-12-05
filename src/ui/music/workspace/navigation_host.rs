// SPDX-License-Identifier: GPL-3.0-or-later
//! Place the existing navigation and search without replacing their actions or state.

use super::*;
use crate::i18n::tr;
use crate::settings::{
    InterfaceDensity, NavigationPosition, NavigationPresentation, Personalization,
};

// The title slot shares space with back, refresh, account and native window controls.
use crate::ui::NAV_LABELS_MIN_WIDTH;

const SIDE_MIN_WIDTH: i32 = 640;
const SIDE_LABELS_MIN_WIDTH: i32 = 960;
const SIDE_EXPLICIT_LABELS_MIN_WIDTH: i32 = 880;
const SIDE_ICON_WIDTH: i32 = 56;
const SIDE_LABEL_WIDTH: i32 = 160;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct NavigationLayout {
    position: NavigationPosition,
    labels: bool,
    search_label: bool,
    narrow_toggle: bool,
    roomy_top: bool,
}

impl NavigationLayout {
    fn for_width(width: i32, preferences: Personalization) -> Self {
        let position = if width < SIDE_MIN_WIDTH {
            NavigationPosition::Top
        } else {
            preferences.navigation_position
        };
        let top = position == NavigationPosition::Top;
        let presentation = preferences.navigation_presentation;
        let threshold = if top {
            NAV_LABELS_MIN_WIDTH
        } else if presentation == NavigationPresentation::Labels {
            SIDE_EXPLICIT_LABELS_MIN_WIDTH
        } else {
            SIDE_LABELS_MIN_WIDTH
        };
        let labels = presentation != NavigationPresentation::Icons && width >= threshold;
        let search_label = labels
            && (!top
                || (presentation == NavigationPresentation::Labels
                    && width >= SIDE_LABELS_MIN_WIDTH));
        Self {
            position,
            labels,
            search_label,
            narrow_toggle: top && width < 720,
            roomy_top: top && width >= NAV_LABELS_MIN_WIDTH,
        }
    }
}

pub(in crate::ui::music) struct NavigationHost {
    title: glib::WeakRef<gtk::Box>,
    body: glib::WeakRef<gtk::Box>,
    rail: glib::WeakRef<gtk::Box>,
    column: glib::WeakRef<gtk::Box>,
    inline_search: glib::WeakRef<gtk::Box>,
    width: Cell<i32>,
    current: Cell<NavigationLayout>,
    scheduled: Cell<bool>,
}

impl MusicPane {
    pub(in crate::ui) fn attach_adaptive_navigation(
        &self,
        title: &gtk::Box,
        workspace: &gtk::Overlay,
    ) -> gtk::Box {
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        body.set_widget_name("music-workspace-layout");
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.set_hexpand(true);
        column.set_vexpand(true);
        workspace.set_vexpand(true);
        let inline_search = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        inline_search.set_widget_name("music-workspace-search");
        inline_search.add_css_class("music-workspace-search");
        inline_search.set_visible(false);
        column.append(&inline_search);
        column.append(workspace);
        let rail = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .accessible_role(gtk::AccessibleRole::Navigation)
            .build();
        rail.set_widget_name("music-navigation-rail");
        rail.add_css_class("music-side-navigation");
        rail.update_property(&[gtk::accessible::Property::Label(tr!(
            "Основная навигация",
            "Main Navigation"
        ))]);
        rail.set_visible(false);
        body.append(&rail);
        body.append(&column);

        let initial_width = self
            .controller
            .window
            .upgrade()
            .map_or(900, |window| window.default_width().max(420));
        self.controller
            .navigation_host
            .replace(Some(NavigationHost {
                title: title.downgrade(),
                body: body.downgrade(),
                rail: rail.downgrade(),
                column: column.downgrade(),
                inline_search: inline_search.downgrade(),
                width: Cell::new(initial_width),
                current: Cell::new(NavigationLayout {
                    position: NavigationPosition::Top,
                    labels: true,
                    search_label: false,
                    narrow_toggle: false,
                    roomy_top: false,
                }),
                scheduled: Cell::new(false),
            }));
        let rail = rail.downgrade();
        let search = self.controller.widgets.search_header.downgrade();
        self.controller
            .widgets
            .primary_navigation
            .connect_visible_notify(move |navigation| {
                if let Some(rail) = rail.upgrade() {
                    rail.set_visible(navigation.is_ancestor(&rail) && navigation.get_visible());
                }
                if let Some(search) = search.upgrade() {
                    search.sync_side_search_visibility();
                }
            });
        self.controller
            .sync_navigation(self.controller.persistence.borrow().values.personalization);
        body
    }

    pub(in crate::ui) fn personalized_toolbar_frame(&self, toolbar: &adw::ToolbarView) -> gtk::Box {
        let footer = self.arrange_player_for_width.clone();
        let controller = Rc::downgrade(&self.controller);
        player_bar::toolbar_frame(
            toolbar,
            Rc::new(move |width| {
                footer(width);
                if let Some(controller) = controller.upgrade() {
                    controller.navigation_allocated(width);
                }
            }),
        )
    }
}

impl Controller {
    pub(in crate::ui::music) fn apply_workspace_layout_preferences(
        &self,
        preferences: Personalization,
    ) {
        self.sync_navigation(preferences);
        player_bar::apply_layout_preference(
            &self.widgets.player_main,
            preferences.player_bar_layout,
        );
        if let Some(window) = self.window.upgrade() {
            if preferences.interface_density == InterfaceDensity::Compact {
                window.add_css_class("music-interface-compact");
            } else {
                window.remove_css_class("music-interface-compact");
            }
        }
        self.sync_info_visibility();
    }

    fn navigation_allocated(self: &Rc<Self>, width: i32) {
        let preferences = self.persistence.borrow().values.personalization;
        let synchronous = {
            let hosts = self.navigation_host.borrow();
            let Some(host) = hosts.as_ref() else {
                return;
            };
            if width <= 0 || host.width.replace(width) == width {
                return;
            }
            let requested = NavigationLayout::for_width(width, preferences);
            let current = host.current.get();
            if requested == current {
                return;
            }
            if requested.position == NavigationPosition::Top
                && current.position == requested.position
            {
                true
            } else if host.scheduled.replace(true) {
                return;
            } else {
                false
            }
        };
        if synchronous {
            // The HeaderBar has yet to measure its children for this
            // allocation. Update its labels before it can paint a clipped frame.
            self.sync_navigation(preferences);
            return;
        }
        // Reparenting a child can invalidate measurement. Leave the native
        // allocation first, then converge to the latest width and preferences.
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(controller) = weak.upgrade() {
                if let Some(host) = controller.navigation_host.borrow().as_ref() {
                    host.scheduled.set(false);
                }
                let preferences = controller.persistence.borrow().values.personalization;
                controller.sync_navigation(preferences);
            }
        });
    }

    fn sync_navigation(&self, preferences: Personalization) {
        let host = self.navigation_host.borrow();
        let Some(host) = host.as_ref() else {
            return;
        };
        let requested = NavigationLayout::for_width(host.width.get(), preferences);
        let previous = host.current.get();
        if requested == previous {
            return;
        }
        let (Some(title), Some(body), Some(rail), Some(column), Some(inline_search)) = (
            host.title.upgrade(),
            host.body.upgrade(),
            host.rail.upgrade(),
            host.column.upgrade(),
            host.inline_search.upgrade(),
        ) else {
            return;
        };
        host.current.set(requested);
        let navigation = &self.widgets.primary_navigation;
        let top = requested.position == NavigationPosition::Top;
        let was_top = previous.position == NavigationPosition::Top;
        let window = self.window.upgrade();
        let focus = if top != was_top {
            window.as_ref().and_then(|window| {
                gtk::prelude::GtkWindowExt::focus(window).filter(|focus| {
                    focus.is_ancestor(navigation)
                        || focus == self.widgets.search.upcast_ref::<gtk::Widget>()
                        || focus.is_ancestor(&self.widgets.search)
                })
            })
        } else {
            None
        };
        if focus.is_some()
            && let Some(window) = window.as_ref()
        {
            gtk::prelude::GtkWindowExt::set_focus(window, None::<&gtk::Widget>);
        }
        if top != was_top {
            let (old_parent, new_parent) = if top {
                (&rail, &title)
            } else {
                (&title, &rail)
            };
            old_parent.remove(navigation);
            new_parent.prepend(navigation);
            navigation.set_orientation(if top {
                gtk::Orientation::Horizontal
            } else {
                gtk::Orientation::Vertical
            });
            self.widgets
                .search_header
                .place_search((!top).then_some(&inline_search));
        }
        if !top {
            let left = requested.position == NavigationPosition::Left;
            let rtl = body.direction() == gtk::TextDirection::Rtl;
            body.reorder_child_after(&rail, (left == rtl).then_some(&column));
            rail.set_width_request(if requested.labels {
                SIDE_LABEL_WIDTH
            } else {
                SIDE_ICON_WIDTH
            });
            if left {
                rail.add_css_class("music-side-navigation-left");
            } else {
                rail.remove_css_class("music-side-navigation-left");
            }
        }
        rail.set_visible(!top && navigation.get_visible());
        self.widgets.search_header.sync_side_search_visibility();
        let segment_spacing = if !top {
            4
        } else if requested.roomy_top {
            8
        } else {
            2
        };
        self.widgets.primary_segments.set_spacing(segment_spacing);
        if requested.roomy_top {
            navigation.add_css_class("music-top-navigation-roomy");
        } else {
            navigation.remove_css_class("music-top-navigation-roomy");
        }
        for label in &self.widgets.nav_labels {
            label.set_visible(requested.labels);
        }
        let align = if !top && requested.labels {
            gtk::Align::Start
        } else {
            gtk::Align::Center
        };
        for button in [
            &self.widgets.nav_wave,
            &self.widgets.nav_liked,
            &self.widgets.nav_playlists,
            &self.widgets.nav_discovery,
        ] {
            if let Some(content) = button.child() {
                content.set_halign(align);
            }
        }
        self.widgets.nav_search.set_width_request(if !top {
            40
        } else if requested.narrow_toggle {
            20
        } else {
            26
        });
        self.widgets
            .search_header
            .set_search_label(requested.search_label);
        if let Some(focus) = focus {
            focus.grab_focus();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_navigation_positions_fall_back_at_narrow_widths() {
        for position in [NavigationPosition::Left, NavigationPosition::Right] {
            let options = Personalization {
                navigation_position: position,
                ..Personalization::default()
            };
            let narrow = NavigationLayout::for_width(560, options);
            assert_eq!(narrow.position, NavigationPosition::Top);
            assert!(!narrow.labels);
            let medium = NavigationLayout::for_width(750, options);
            assert_eq!(medium.position, position);
            assert!(!medium.labels);
            let wide = NavigationLayout::for_width(1100, options);
            assert_eq!(wide.position, position);
            assert!(wide.labels && wide.search_label);
            assert!(!NavigationLayout::for_width(900, options).labels);
            let explicit_labels = Personalization {
                navigation_presentation: NavigationPresentation::Labels,
                ..options
            };
            let medium = NavigationLayout::for_width(900, explicit_labels);
            assert!(medium.labels && medium.search_label);
        }
    }

    #[test]
    fn presentation_preferences_respect_the_native_header_capacity() {
        let options = Personalization::default();
        assert!(!NavigationLayout::for_width(NAV_LABELS_MIN_WIDTH - 1, options).labels);
        let normal = NavigationLayout::for_width(NAV_LABELS_MIN_WIDTH, options);
        assert_eq!(normal.position, NavigationPosition::Top);
        assert!(normal.labels && !normal.search_label);
        assert!(normal.roomy_top);
        assert!(!NavigationLayout::for_width(NAV_LABELS_MIN_WIDTH - 1, options).roomy_top);
        let icons = Personalization {
            navigation_presentation: NavigationPresentation::Icons,
            ..options
        };
        assert!(!NavigationLayout::for_width(1600, icons).labels);
        let labels = Personalization {
            navigation_presentation: NavigationPresentation::Labels,
            ..options
        };
        assert!(!NavigationLayout::for_width(700, labels).labels);
        assert!(NavigationLayout::for_width(1024, labels).search_label);
    }
}
