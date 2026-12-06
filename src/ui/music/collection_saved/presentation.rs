// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use crate::i18n::{tr, tr_format};

pub(super) fn decorate_heading(detail: &gtk::Box, icon: &str, section: &str) -> Option<gtk::Label> {
    let hero = detail
        .first_child()
        .and_then(|back| back.next_sibling())
        .and_downcast::<gtk::Box>()?;
    let labels = hero.last_child().and_downcast::<gtk::Box>()?;
    if let Some(title) = labels.first_child().and_downcast::<gtk::Label>() {
        title.set_accessible_role(gtk::AccessibleRole::Heading);
        title.update_property(&[gtk::accessible::Property::Level(1)]);
    }
    let emblem = gtk::Image::from_icon_name(icon);
    emblem.add_css_class("music-saved-emblem");
    emblem.add_css_class(section);
    emblem.set_pixel_size(36);
    emblem.set_size_request(80, 80);
    emblem.set_valign(gtk::Align::Center);
    emblem.update_state(&[gtk::accessible::State::Hidden(true)]);
    hero.add_css_class("music-saved-heading");
    hero.prepend(&emblem);
    labels.last_child().and_downcast::<gtk::Label>()
}

pub(super) fn set_facts(label: &gtk::Label, facts: &str) {
    label.set_text(facts);
    label.set_visible(!facts.is_empty());
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Availability {
    #[default]
    All,
    Offline,
    Online,
}

#[derive(Clone)]
pub(super) struct DownloadsControls {
    pub(super) widget: gtk::Box,
    search: gtk::SearchEntry,
    filters: [gtk::ToggleButton; 3],
    selection: Rc<Cell<Availability>>,
    facts: gtk::Label,
}

impl DownloadsControls {
    pub(super) fn new(facts: gtk::Label) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 12);
        widget.set_widget_name("music-downloads-controls");
        widget.set_margin_bottom(4);
        let filters = [
            section_choice(tr!("Все", "All"), "music-downloads-all"),
            section_choice(
                tr!("Доступно офлайн", "Available Offline"),
                "music-downloads-offline",
            ),
            section_choice(
                tr!("Нужна сеть", "Internet Required"),
                "music-downloads-online",
            ),
        ];
        filters[1].set_group(Some(&filters[0]));
        filters[2].set_group(Some(&filters[0]));
        filters[0].set_active(true);
        let group = choices();
        for item in &filters {
            group.append(item);
        }
        widget.append(&group);
        let search = search_toolbar::entry(
            tr!("Поиск по скачанному", "Filter Downloads"),
            "music-downloads-search",
            tr!("Поиск по скачанным трекам", "Search downloaded tracks"),
        );
        widget.append(&search);
        Self {
            widget,
            search,
            filters,
            selection: Rc::new(Cell::new(Availability::All)),
            facts,
        }
    }

    pub(super) fn connect_changed(&self, changed: impl Fn() + 'static) {
        let changed = Rc::new(changed);
        let notify = changed.clone();
        self.search.connect_search_changed(move |_| notify());
        for (choice, button) in [
            Availability::All,
            Availability::Offline,
            Availability::Online,
        ]
        .into_iter()
        .zip(&self.filters)
        {
            let changed = changed.clone();
            let selection = self.selection.clone();
            button.connect_toggled(move |button| {
                if button.is_active() && selection.replace(choice) != choice {
                    changed();
                }
            });
        }
    }

    pub(super) fn filter(&self) -> impl Fn(&LocalTrack) -> bool + use<> {
        let query = search_query(&self.search);
        let selection = self.selection.get();
        move |item| {
            let offline = item.can_play(true);
            let matches_availability = match selection {
                Availability::All => true,
                Availability::Offline => offline,
                Availability::Online => item.track.available && !offline,
            };
            matches_availability
                && (query.is_empty()
                    || matches_query(
                        &query,
                        &format!(
                            "{} {} {}",
                            item.track.title,
                            item.track.artists.join(" "),
                            item.track.album_title.as_deref().unwrap_or("")
                        ),
                    ))
        }
    }

    pub(super) fn set_total(&self, tracks: Option<&[LocalTrack]>) {
        let Some(tracks) = tracks else {
            set_facts(&self.facts, "");
            return;
        };
        let total = collection_hero::collection_facts(
            tracks.len(),
            tracks.iter().map(|item| &item.track),
            true,
        );
        let offline = tracks.iter().filter(|item| item.can_play(true)).count();
        let detail = tr_format!(
            "{total} · Доступно офлайн: {offline}",
            "{total} · Available offline: {offline}"
        );
        set_facts(&self.facts, &detail);
    }
}

pub(super) fn section_choice(label: &str, name: &str) -> gtk::ToggleButton {
    let button = gtk::ToggleButton::with_label(label);
    button.set_widget_name(name);
    button.add_css_class("music-saved-choice");
    button
}

pub(super) fn choices() -> gtk::Box {
    let choice = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    choice.set_layout_manager(Some(wrap_row::WrapRow::new(
        wrap_row::RowAlignment::Start,
        6,
        6,
    )));
    choice
}

pub(super) fn search_query(entry: &gtk::SearchEntry) -> String {
    let bounded: String = entry.text().chars().take(256).collect();
    collection_filter::folded(&bounded)
}

pub(super) fn matches_query(query: &str, haystack: &str) -> bool {
    let haystack = collection_filter::folded(haystack);
    query.split_whitespace().all(|term| haystack.contains(term))
}
