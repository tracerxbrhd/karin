// SPDX-License-Identifier: GPL-3.0-or-later
//! The two navigation presentations occupy one naturally measured native stack.
use crate::i18n::tr;
use adw::prelude::*;
use gtk::{glib, subclass::prelude::*};
use std::cell::{Cell, OnceCell};

const TOP_SEARCH_GAP: i32 = 2;

#[derive(Debug)]
struct Children {
    slot: gtk::Stack,
    tabs: gtk::Box,
    entry: gtk::SearchEntry,
    toggle: gtk::Button,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct SearchHeader {
        pub(super) children: OnceCell<Children>,
        pub(super) open: Cell<bool>,
        pub(super) side_slot: glib::WeakRef<gtk::Box>,
        pub(super) search_label: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SearchHeader {
        const NAME: &'static str = "KarinSearchHeader";
        type Type = super::SearchHeader;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for SearchHeader {}
    impl WidgetImpl for SearchHeader {}
    impl BoxImpl for SearchHeader {}
}

glib::wrapper! {
    pub struct SearchHeader(ObjectSubclass<imp::SearchHeader>)
        @extends gtk::Widget, gtk::Box,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl SearchHeader {
    pub(super) fn new(tabs: &gtk::Box, entry: &gtk::SearchEntry, toggle: &gtk::Button) -> Self {
        let header: Self = glib::Object::new();
        header.set_orientation(gtk::Orientation::Horizontal);
        header.set_spacing(TOP_SEARCH_GAP);
        // GtkStack measures both pages, so the entry occupies the same title
        // slot as the tabs. The trailing toggle stays next to either page.
        // Leave room for a compact field at the window minimum, while the
        // natural width makes the field comfortable at larger sizes.
        entry.set_width_request(84);
        entry.set_width_chars(1);
        entry.set_max_width_chars(12);
        let slot = gtk::Stack::builder()
            .hhomogeneous(true)
            .vhomogeneous(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(220)
            .build();
        slot.set_widget_name("music-navigation-slot");
        slot.set_overflow(gtk::Overflow::Hidden);
        // Wide tab spacing belongs to the natural measure. During a resize,
        // the search entry and the compact header still define the minimum.
        let measured_tabs = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        super::player_bar::allow_child_to_shrink(&measured_tabs);
        measured_tabs.append(tabs);
        slot.add_named(&measured_tabs, Some("tabs"));
        slot.add_named(entry, Some("search"));
        slot.set_visible_child_name("tabs");
        entry.set_can_focus(false);
        entry.set_can_target(false);
        entry.update_state(&[gtk::accessible::State::Hidden(true)]);
        toggle.update_relation(&[gtk::accessible::Relation::Controls(&[entry.upcast_ref()])]);
        toggle.update_state(&[gtk::accessible::State::Expanded(Some(false))]);
        header.append(&slot);
        header.append(toggle);
        header
            .imp()
            .children
            .set(Children {
                slot,
                tabs: tabs.clone(),
                entry: entry.clone(),
                toggle: toggle.clone(),
            })
            .unwrap();
        header
    }

    pub(super) fn is_open(&self) -> bool {
        self.imp().open.get()
    }

    pub(super) fn set_open(&self, open: bool) {
        let imp = self.imp();
        if imp.open.replace(open) == open {
            return;
        }
        self.sync_slot();
        self.sync_toggle();
    }

    pub(super) fn place_search(&self, side_slot: Option<&gtk::Box>) {
        let imp = self.imp();
        let current = imp.side_slot.upgrade();
        if current.as_ref() == side_slot {
            return;
        }
        let c = imp.children.get().unwrap();
        // A layout change relocates the actual entry and its text selection.
        // Cancel the old stack transition before giving the entry a new parent.
        c.slot.set_transition_type(gtk::StackTransitionType::None);
        c.slot.set_visible_child_name("tabs");
        if let Some(current) = current {
            current.remove(&c.entry);
            current.set_visible(false);
        } else {
            c.slot.remove(&c.entry);
        }
        if let Some(side_slot) = side_slot {
            side_slot.append(&c.entry);
        } else {
            c.slot.add_named(&c.entry, Some("search"));
        }

        imp.side_slot.set(side_slot);
        let vertical = side_slot.is_some();
        let orientation = if vertical {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        };
        self.set_orientation(orientation);
        self.set_spacing(if vertical { 4 } else { TOP_SEARCH_GAP });
        c.tabs.set_orientation(orientation);
        c.tabs.set_spacing(if vertical { 4 } else { 2 });
        c.toggle.set_width_request(if vertical { 40 } else { 26 });
        self.sync_slot();
        c.slot
            .set_transition_type(gtk::StackTransitionType::Crossfade);
    }

    pub(super) fn set_search_label(&self, visible: bool) {
        if self.imp().search_label.replace(visible) != visible {
            self.sync_toggle();
        }
    }

    pub(super) fn sync_side_search_visibility(&self) {
        if let Some(slot) = self.imp().side_slot.upgrade() {
            let navigation_visible = self.parent().is_some_and(|nav| nav.get_visible());
            slot.set_visible(self.is_open() && navigation_visible);
        }
    }

    fn sync_slot(&self) {
        let imp = self.imp();
        let open = imp.open.get();
        let side = imp.side_slot.upgrade().is_some();
        let c = imp.children.get().unwrap();
        c.entry.set_can_focus(open);
        c.entry.set_can_target(open);
        c.entry
            .update_state(&[gtk::accessible::State::Hidden(!open)]);
        c.tabs.set_can_focus(side || !open);
        c.tabs.set_can_target(side || !open);
        c.tabs
            .update_state(&[gtk::accessible::State::Hidden(!side && open)]);
        // In the header, the two pages have the same size during the fade.
        // In a rail, keep the destinations available beside the workspace search.
        c.slot
            .set_visible_child_name(if !side && open { "search" } else { "tabs" });
        self.sync_side_search_visibility();
    }

    fn sync_toggle(&self) {
        let imp = self.imp();
        let open = imp.open.get();
        let c = imp.children.get().unwrap();
        let label = if open {
            tr!("Закрыть поиск", "Close Search")
        } else {
            tr!("Поиск музыки", "Search Music")
        };
        c.toggle.set_tooltip_text(Some(label));
        let icon = if open {
            "karin-x-symbolic"
        } else {
            "karin-search-symbolic"
        };
        if imp.search_label.get() {
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            content.set_halign(gtk::Align::Start);
            let icon = gtk::Image::from_icon_name(icon);
            icon.set_pixel_size(16);
            content.append(&icon);
            content.append(&gtk::Label::new(Some(if open {
                tr!("Закрыть", "Close")
            } else {
                tr!("Поиск", "Search")
            })));
            c.toggle.set_child(Some(&content));
        } else {
            c.toggle.set_icon_name(icon);
        }
        c.toggle
            .update_property(&[gtk::accessible::Property::Label(label)]);
        c.toggle
            .update_state(&[gtk::accessible::State::Expanded(Some(open))]);
    }
}

pub(super) fn section_button(
    name: &str,
    icon_name: &str,
    text: &str,
    action: &str,
) -> (gtk::ToggleButton, gtk::Label) {
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_pixel_size(16);
    let label = gtk::Label::new(Some(text));
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    content.set_halign(gtk::Align::Center);
    content.append(&icon);
    content.append(&optional_label(&label));
    let button = gtk::ToggleButton::builder()
        .child(&content)
        .action_name(action)
        .tooltip_text(text)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    button.set_widget_name(name);
    button.add_css_class("flat");
    button.add_css_class("music-header-tab");
    button.update_property(&[gtk::accessible::Property::Label(text)]);
    (button, label)
}

pub(in crate::ui) fn back_button_content() -> (gtk::Box, gtk::Label) {
    let icon = gtk::Image::from_icon_name("karin-chevron-left-symbolic");
    icon.set_pixel_size(18);
    let label = gtk::Label::new(Some(tr!("Назад", "Back")));
    label.set_widget_name("music-back-label");
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    content.set_halign(gtk::Align::Center);
    content.append(&icon);
    content.append(&optional_label(&label));
    (content, label)
}

fn optional_label(label: &gtk::Label) -> gtk::Box {
    // The parent supplies the icon gap. This wrapper can shrink to zero
    // before the compact breakpoint takes effect, so its label has no margin.
    let container = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    label
        .bind_property("visible", &container, "visible")
        .sync_create()
        .build();
    container.set_overflow(gtk::Overflow::Hidden);
    super::player_bar::allow_child_to_shrink(&container);
    container.append(label);
    container
}
