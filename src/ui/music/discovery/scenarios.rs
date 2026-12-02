// SPDX-License-Identifier: GPL-3.0-or-later
use super::super::{Controller, radio::RadioPhase};
use crate::music::wave::{WaveDiscovery, WaveScenarioKind, WaveSource};
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

const CARD_BATCH: usize = 12;
const ACTIVE_CLASS: &str = "music-discovery-scenario-active";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Category {
    Recommendation,
    Genre,
    Mood,
    Activity,
}

impl Category {
    const ALL: [Self; 4] = [
        Self::Recommendation,
        Self::Genre,
        Self::Mood,
        Self::Activity,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Recommendation => "Рекомендации",
            Self::Genre => "Жанры",
            Self::Mood => "Настроение",
            Self::Activity => "Занятия",
        }
    }

    fn css_class(self) -> &'static str {
        match self {
            Self::Recommendation => "music-discovery-scenario-recommendation",
            Self::Genre => "music-discovery-scenario-genre",
            Self::Mood => "music-discovery-scenario-mood",
            Self::Activity => "music-discovery-scenario-activity",
        }
    }
}

struct Scenario {
    title: String,
    source: WaveSource,
    icon: &'static str,
}

#[derive(Default)]
struct Content {
    controller: Weak<Controller>,
    generation: u64,
    categories: Vec<Category>,
    entries: [Vec<Scenario>; Category::ALL.len()],
}

struct Card {
    button: gtk::Button,
    action: gtk::Image,
    source: WaveSource,
}

struct ScenarioWidgets {
    filter: gtk::MenuButton,
    filter_action: gio::SimpleAction,
    grid: gtk::FlowBox,
    more: gtk::Button,
    content: RefCell<Content>,
    mounted: RefCell<Vec<Card>>,
    selected: Cell<Option<Category>>,
}

pub(super) struct Scenarios {
    pub widget: gtk::Box,
    parts: Rc<ScenarioWidgets>,
}

impl Scenarios {
    pub(super) fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 12);
        widget.add_css_class("music-discovery-scenarios");
        widget.set_visible(false);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let title = gtk::Label::new(Some("Больше открытий"));
        title.add_css_class("title-3");
        title.set_halign(gtk::Align::Start);
        title.set_hexpand(true);
        title.set_xalign(0.0);
        title.set_wrap(true);
        title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        title.set_accessible_role(gtk::AccessibleRole::Heading);
        title.update_property(&[gtk::accessible::Property::Level(2)]);
        header.append(&title);

        let filter = gtk::MenuButton::new();
        filter.set_widget_name("music-discovery-scenario-filter");
        filter.add_css_class("music-discovery-scenario-filter");
        filter.set_valign(gtk::Align::Center);
        let filter_action = gio::SimpleAction::new_stateful(
            "select",
            Some(glib::VariantTy::UINT32),
            &0u32.to_variant(),
        );
        let actions = gio::SimpleActionGroup::new();
        actions.add_action(&filter_action);
        filter.insert_action_group("discovery-wave-category", Some(&actions));
        header.append(&filter);
        widget.append(&header);

        let grid = gtk::FlowBox::new();
        grid.add_css_class("music-discovery-scenario-grid");
        grid.set_selection_mode(gtk::SelectionMode::None);
        grid.set_homogeneous(true);
        grid.set_min_children_per_line(1);
        grid.set_max_children_per_line(6);
        grid.set_column_spacing(12);
        grid.set_row_spacing(12);
        grid.set_halign(gtk::Align::Start);
        grid.set_focusable(false);
        widget.append(&grid);

        let more = gtk::Button::with_label("Ещё сценарии");
        more.add_css_class("flat");
        more.set_halign(gtk::Align::Start);
        widget.append(&more);

        let parts = Rc::new(ScenarioWidgets {
            filter,
            filter_action,
            grid,
            more,
            content: RefCell::default(),
            mounted: RefCell::default(),
            selected: Cell::new(None),
        });
        let weak = Rc::downgrade(&parts);
        parts.filter_action.connect_activate(move |_, target| {
            let category = target
                .and_then(glib::Variant::get::<u32>)
                .and_then(|index| Category::ALL.get(index as usize))
                .copied();
            if let (Some(parts), Some(category)) = (weak.upgrade(), category)
                && parts.selected.get() != Some(category)
                && parts.content.borrow().categories.contains(&category)
            {
                parts.set_category(Some(category));
                parts.reset_cards(CARD_BATCH);
            }
        });
        let weak = Rc::downgrade(&parts);
        parts.more.connect_clicked(move |button| {
            if let Some(parts) = weak.upgrade() {
                let had_focus = button.is_focus();
                let added = parts.append_cards(CARD_BATCH);
                if had_focus && let Some(card) = added {
                    card.grab_focus();
                }
            }
        });
        Self { widget, parts }
    }

    pub(super) fn render(&self, this: &Rc<Controller>, discovery: &WaveDiscovery) {
        let generation = this.model.borrow().generation;
        let mut content = Content {
            controller: Rc::downgrade(this),
            generation,
            ..Content::default()
        };
        for scenario in &discovery.scenarios {
            let (category, icon) = match scenario.kind() {
                WaveScenarioKind::Recommendation => {
                    (Category::Recommendation, "karin-discover-symbolic")
                }
                WaveScenarioKind::Genre => (Category::Genre, "karin-music-symbolic"),
                WaveScenarioKind::Activity => (Category::Activity, "karin-energy-symbolic"),
            };
            content.entries[category as usize].push(Scenario {
                title: scenario.title().to_owned(),
                source: scenario.source(),
                icon,
            });
        }
        for mood in &discovery.moods {
            content.entries[Category::Mood as usize].push(Scenario {
                title: mood.title.clone(),
                source: mood.source.clone(),
                icon: mood_icon(&mood.tag),
            });
        }
        if self.set_content(content) {
            this.widgets.discovery.personal_tab.grab_focus();
        }
    }

    fn set_content(&self, mut content: Content) -> bool {
        content.categories = Category::ALL
            .into_iter()
            .filter(|category| !content.entries[*category as usize].is_empty())
            .collect();
        let same_account = self.parts.content.borrow().generation == content.generation;
        let old_category = self.parts.selected.get();
        let selected = old_category
            .filter(|category| same_account && content.categories.contains(category))
            .or_else(|| content.categories.first().copied());
        let mounted = self.parts.mounted.borrow();
        let focused_source = same_account
            .then(|| mounted.iter().find(|card| card.button.is_focus()))
            .flatten()
            .map(|card| &card.source);
        let had_card_focus = focused_source.is_some();
        let focus_index = selected.zip(focused_source).and_then(|(category, source)| {
            content.entries[category as usize]
                .iter()
                .position(|entry| &entry.source == source)
        });
        let mut limit = if same_account && selected == old_category {
            mounted.len().max(CARD_BATCH)
        } else {
            CARD_BATCH
        };
        if let Some(index) = focus_index {
            limit = limit.max(index + 1);
        }
        drop(mounted);
        let categories_changed = self.parts.content.borrow().categories != content.categories;
        if categories_changed {
            let menu = gio::Menu::new();
            for category in &content.categories {
                let item = gio::MenuItem::new(Some(category.label()), None);
                item.set_action_and_target_value(
                    Some("discovery-wave-category.select"),
                    Some(&(*category as u32).to_variant()),
                );
                menu.append_item(&item);
            }
            self.parts.filter.set_menu_model(Some(&menu));
            if let Some(popover) = self.parts.filter.popover() {
                popover.set_halign(gtk::Align::End);
            }
        }
        let count = content.categories.len();
        self.parts.content.replace(content);
        self.parts.set_category(selected);
        self.parts.filter.set_visible(count > 1);
        self.widget.set_visible(count > 0);
        self.parts.reset_cards(limit);
        had_card_focus && !self.parts.restore_card_focus(focus_index)
    }

    pub(super) fn clear(&self) {
        self.parts.filter.popdown();
        self.set_content(Content::default());
    }

    pub(super) fn update_active(&self, this: &Controller) {
        self.parts.update_active(this);
    }
}

impl ScenarioWidgets {
    fn set_category(&self, category: Option<Category>) {
        self.selected.set(category);
        if let Some(category) = category {
            let label = category.label();
            self.filter.set_label(label);
            self.filter
                .update_property(&[gtk::accessible::Property::Label(&format!(
                    "Категория сценариев Волны: {label}"
                ))]);
            self.filter_action
                .set_state(&(category as u32).to_variant());
        }
    }

    fn reset_cards(&self, limit: usize) {
        while let Some(child) = self.grid.first_child() {
            self.grid.remove(&child);
        }
        self.mounted.borrow_mut().clear();
        self.append_cards(limit);
    }

    fn append_cards(&self, count: usize) -> Option<gtk::Button> {
        let content = self.content.borrow();
        let mut mounted = self.mounted.borrow_mut();
        let Some(category) = self.selected.get() else {
            self.more.set_visible(false);
            return None;
        };
        let entries = &content.entries[category as usize];
        let first = mounted.len();
        let after = (first + count).min(entries.len());
        let mut first_added = None;
        for entry in &entries[first..after] {
            let card = scenario_card(
                entry,
                category,
                content.controller.clone(),
                content.generation,
            );
            self.grid.insert(&card.button, -1);
            if let Some(container) = card.button.parent() {
                container.set_focusable(false);
            }
            first_added.get_or_insert_with(|| card.button.clone());
            mounted.push(card);
        }
        self.more.set_visible(after < entries.len());
        drop(mounted);
        if let Some(this) = content.controller.upgrade() {
            self.update_active(&this);
        }
        first_added
    }

    fn restore_card_focus(&self, index: Option<usize>) -> bool {
        let cards = self.mounted.borrow();
        if let Some(card) = index.and_then(|index| cards.get(index))
            && card.button.grab_focus()
        {
            return true;
        }
        if self.filter.is_mapped() && self.filter.grab_focus() {
            return true;
        }
        cards.first().is_some_and(|card| card.button.grab_focus())
    }

    fn update_active(&self, this: &Controller) {
        let status = this.radio_status();
        for card in self.mounted.borrow().iter() {
            // GTK drops focus when a widget becomes insensitive. Keep the
            // chosen tile in the keyboard order while the request settles.
            if card.button.get_sensitive() != status.authenticated {
                card.button.set_sensitive(status.authenticated);
            }
            let active = status.authenticated
                && !matches!(
                    status.phase,
                    RadioPhase::Failed { .. } | RadioPhase::Finishing
                )
                && this.wave_source_in_use(&card.source);
            if card.button.has_css_class(ACTIVE_CLASS) == active {
                continue;
            }
            if active {
                card.button.add_css_class(ACTIVE_CLASS);
                card.action.set_icon_name(Some("karin-waveform-symbolic"));
                card.button
                    .update_property(&[gtk::accessible::Property::Description("Текущая волна")]);
            } else {
                card.button.remove_css_class(ACTIVE_CLASS);
                card.action
                    .set_icon_name(Some("karin-player-play-symbolic"));
                card.button
                    .reset_property(gtk::AccessibleProperty::Description);
            }
        }
    }
}

fn scenario_card(
    entry: &Scenario,
    category: Category,
    controller: Weak<Controller>,
    generation: u64,
) -> Card {
    let button = gtk::Button::new();
    button.add_css_class("flat");
    button.add_css_class("music-discovery-scenario-card");
    button.add_css_class(category.css_class());
    button.set_widget_name("music-discovery-wave-scenario");
    button.set_size_request(134, -1);
    button.set_cursor_from_name(Some("pointer"));
    button.set_tooltip_text(Some(&entry.title));
    button.update_property(&[gtk::accessible::Property::Label(&format!(
        "Слушать «{}»",
        entry.title
    ))]);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let art = gtk::Overlay::new();
    art.add_css_class("music-discovery-scenario-art");
    art.set_size_request(-1, 72);
    let motif = gtk::Image::from_icon_name(entry.icon);
    motif.set_pixel_size(36);
    motif.set_halign(gtk::Align::Center);
    motif.set_valign(gtk::Align::Center);
    motif.update_state(&[gtk::accessible::State::Hidden(true)]);
    art.set_child(Some(&motif));

    let action = gtk::Image::from_icon_name("karin-player-play-symbolic");
    action.add_css_class("music-discovery-scenario-play");
    action.set_pixel_size(14);
    action.set_halign(gtk::Align::End);
    action.set_valign(gtk::Align::End);
    action.set_margin_end(8);
    action.set_margin_bottom(8);
    action.update_state(&[gtk::accessible::State::Hidden(true)]);
    art.add_overlay(&action);
    content.append(&art);

    let name = gtk::Label::new(Some(&entry.title));
    name.add_css_class("music-discovery-scenario-name");
    name.set_size_request(-1, 34);
    name.set_xalign(0.0);
    name.set_yalign(0.0);
    name.set_wrap(true);
    name.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    name.set_lines(2);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.set_width_chars(1);
    name.set_max_width_chars(1);
    content.append(&name);
    button.set_child(Some(&content));

    let source = entry.source.clone();
    button.connect_clicked(move |_| {
        if let Some(this) = controller.upgrade().filter(|this| {
            let model = this.model.borrow();
            model.generation == generation && !model.closed && model.account_valid
        }) {
            let status = this.radio_status();
            if status.authenticated
                && !matches!(status.phase, RadioPhase::Starting | RadioPhase::Finishing)
            {
                this.listen_to_configured_wave(source.clone());
            }
        }
    });
    Card {
        button,
        source: entry.source.clone(),
        action,
    }
}

fn mood_icon(tag: &str) -> &'static str {
    match tag {
        "active" => "karin-energy-symbolic",
        "fun" => "karin-sun-symbolic",
        "calm" => "karin-calm-symbolic",
        "sad" => "karin-rain-symbolic",
        _ => "karin-waveform-symbolic",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::music::tests::pump_until;

    #[test]
    #[ignore = "requires a native GTK display for focus"]
    fn native_discovery_filter_and_more_keep_keyboard_focus() {
        fn entry(id: u64, title: String) -> Scenario {
            Scenario {
                title,
                source: WaveSource::Track(id.try_into().unwrap()),
                icon: "karin-discover-symbolic",
            }
        }

        gtk::init().unwrap();
        let scenarios = Scenarios::new();
        let content = || {
            let mut content = Content {
                generation: 1,
                ..Content::default()
            };
            content.entries[Category::Recommendation as usize] = (1..=CARD_BATCH + 1)
                .map(|index| entry(index as u64, format!("Рекомендация {index}")))
                .collect();
            content.entries[Category::Genre as usize].push(entry(100, "Джаз".into()));
            content
        };
        scenarios.set_content(content());
        let parts = &scenarios.parts;
        let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let outside = gtk::Button::with_label("Снаружи");
        container.append(&outside);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_vexpand(true);
        scroller.set_child(Some(&scenarios.widget));
        container.append(&scroller);
        let window = gtk::Window::builder()
            .child(&container)
            .default_width(740)
            .default_height(610)
            .build();
        window.present();
        pump_until(|| parts.filter.is_mapped());
        assert_eq!(parts.filter.menu_model().unwrap().n_items(), 2);
        assert!(parts.more.grab_focus());
        assert_eq!(parts.mounted.borrow().len(), CARD_BATCH);
        parts.more.emit_clicked();
        assert_eq!(parts.mounted.borrow().len(), CARD_BATCH + 1);
        assert!(!parts.more.is_visible());
        assert!(parts.mounted.borrow()[CARD_BATCH].button.is_focus());

        // The same source can move in the latest provider result.
        let mut latest = content();
        latest.entries[Category::Recommendation as usize].rotate_right(1);
        assert!(!scenarios.set_content(latest));
        assert!(parts.mounted.borrow()[0].button.is_focus());

        // If the focused source disappears entirely, keep focus in the
        // section at its category selector.
        let mut latest = content();
        latest.entries[Category::Recommendation as usize].pop();
        assert!(!scenarios.set_content(latest));
        let before = gtk::prelude::GtkWindowExt::focus(&window).unwrap();
        assert!(before.is_ancestor(&parts.filter));
        parts
            .filter
            .activate_action(
                "discovery-wave-category.select",
                Some(&(Category::Genre as u32).to_variant()),
            )
            .unwrap();
        assert_eq!(parts.filter.label().as_deref(), Some("Жанры"));
        assert_eq!(parts.mounted.borrow().len(), 1);
        assert_eq!(gtk::prelude::GtkWindowExt::focus(&window), Some(before));
        scenarios.set_content(content());
        assert_eq!(parts.filter.label().as_deref(), Some("Жанры"));
        assert_eq!(parts.mounted.borrow().len(), 1);

        assert!(outside.grab_focus());
        assert!(!scenarios.set_content(content()));
        assert!(outside.is_focus());

        scenarios.clear();
        assert!(!scenarios.widget.is_visible());
        assert!(parts.grid.first_child().is_none());
        window.close();
    }
}
