// SPDX-License-Identifier: GPL-3.0-or-later
//! Account-bound Home shortcuts and on-demand service discovery.

use super::*;
use crate::i18n::{Text, tr, tr_format};
use crate::{
    cache::AccountScope,
    music::wave::{WaveScenario, WaveScenarioKind},
    settings::{
        SettingsStore,
        home::{CatalogWave, Entry, ItemId, MAX_PINS, Profile},
    },
};

const PREVIEW: usize = 4;
const SCENARIO_BATCH: usize = 8;
const CATEGORIES: [(WaveScenarioKind, &str, Text); 3] = [
    (
        WaveScenarioKind::Recommendation,
        "recommendation",
        Text::new("Рекомендации", "Recommendations"),
    ),
    (
        WaveScenarioKind::Genre,
        "genre",
        Text::new("Жанры", "Genres"),
    ),
    (
        WaveScenarioKind::Activity,
        "activity",
        Text::new("Занятия", "Activities"),
    ),
];

#[derive(Clone)]
struct Section {
    widget: gtk::Box,
    rows: gtk::ListBox,
}

impl Section {
    fn new(name: &str, title: &str) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.set_widget_name(name);
        widget.set_visible(false);
        widget.append(&text(title, "title-3"));
        let rows = list();
        widget.append(&rows);
        Self { widget, rows }
    }

    fn clear(&self) {
        clear_list(&self.rows);
        self.widget.set_visible(false);
    }
}

#[derive(Default)]
struct Local {
    generation: Option<u64>,
    scope: Option<AccountScope>,
    store: Option<SettingsStore>,
    profile: Profile,
    loading: bool,
    visit_intent: Option<ItemId>,
    save_failed: bool,
}

struct DetailPin {
    button: glib::WeakRef<gtk::Button>,
    entry: Entry,
}

#[derive(Default)]
enum Catalogue {
    #[default]
    Idle,
    Loading,
    Ready {
        scenarios: Vec<WaveScenario>,
        partial: bool,
    },
    Failed(MusicError),
}

#[derive(Clone)]
pub(in crate::ui::music) struct Library {
    local: Rc<RefCell<Local>>,
    catalogue: Rc<RefCell<Catalogue>>,
    pinned: Section,
    recent: Section,
    frequent: Section,
    discovery: gtk::Box,
    default_scenarios: gtk::ListBox,
    category: gtk::MenuButton,
    category_action: gio::SimpleAction,
    rows: gtk::ListBox,
    more: gtk::Button,
    fetch: gtk::Button,
    status: gtk::Label,
    spinner: gtk::Spinner,
    storage_status: gtk::Label,
    reveal: Rc<Cell<bool>>,
    limit: Rc<Cell<usize>>,
    detail_pins: Rc<RefCell<Vec<DetailPin>>>,
}

impl Library {
    pub(super) fn new(container: &gtk::Box) -> Self {
        let pinned = Section::new("music-home-pinned", tr!("Закреплённое", "Pinned"));
        let recent = Section::new(
            "music-home-recent",
            tr!("Недавно открывали", "Recently Opened"),
        );
        let frequent = Section::new(
            "music-home-frequent",
            tr!("Часто открываете", "Frequently Opened"),
        );
        for section in [&pinned, &recent, &frequent] {
            container.append(&section.widget);
        }

        let discovery = gtk::Box::new(gtk::Orientation::Vertical, 8);
        discovery.set_widget_name("music-home-wave-discovery");
        discovery.append(&text(tr!("Сценарии Волны", "Wave Modes"), "title-3"));
        let default_scenarios = list();
        discovery.append(&default_scenarios);
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let fetch =
            gtk::Button::with_label(tr!("Подборки Яндекс Музыки", "Yandex Music Selections"));
        fetch.set_widget_name("music-home-wave-discover");
        controls.append(&fetch);
        let spinner = gtk::Spinner::new();
        spinner.set_visible(false);
        controls.append(&spinner);
        discovery.append(&controls);

        let category = gtk::MenuButton::builder()
            .halign(gtk::Align::Start)
            .visible(false)
            .build();
        category.set_widget_name("music-home-wave-category");
        set_category_label(&category, CATEGORIES[0].2.get());
        let category_action = gio::SimpleAction::new_stateful(
            "select",
            Some(glib::VariantTy::STRING),
            &CATEGORIES[0].1.to_variant(),
        );
        let actions = gio::SimpleActionGroup::new();
        actions.add_action(&category_action);
        category.insert_action_group("home-wave-category", Some(&actions));
        let menu = gio::Menu::new();
        for (_, key, label) in CATEGORIES {
            let item = gio::MenuItem::new(Some(label.get()), None);
            item.set_action_and_target_value(
                Some("home-wave-category.select"),
                Some(&key.to_variant()),
            );
            menu.append_item(&item);
        }
        category.set_menu_model(Some(&menu));
        if let Some(popover) = category.popover() {
            popover.set_halign(gtk::Align::Start);
        }
        discovery.append(&category);
        let status = text("", "dim-label");
        status.set_visible(false);
        discovery.append(&status);
        let rows = list();
        discovery.append(&rows);

        let more = gtk::Button::with_label(tr!("Показать ещё", "Show More"));
        more.set_widget_name("music-home-wave-more");
        more.set_halign(gtk::Align::Start);
        more.set_visible(false);
        discovery.append(&more);
        container.append(&discovery);

        let storage_status = text("", "dim-label");
        storage_status.set_visible(false);
        container.append(&storage_status);

        Self {
            local: Rc::default(),
            catalogue: Rc::default(),
            pinned,
            recent,
            frequent,
            discovery,
            default_scenarios,
            category,
            category_action,
            rows,
            more,
            fetch,
            status,
            spinner,
            storage_status,
            reveal: Rc::default(),
            limit: Rc::new(Cell::new(SCENARIO_BATCH)),
            detail_pins: Rc::default(),
        }
    }

    pub(in crate::ui::music) fn clear(&self) {
        self.local.replace(Local::default());
        self.catalogue.replace(Catalogue::Idle);
        self.reveal.set(false);
        self.limit.set(SCENARIO_BATCH);
        self.detail_pins.borrow_mut().clear();
        for section in [&self.pinned, &self.recent, &self.frequent] {
            section.clear();
        }
        clear_list(&self.default_scenarios);
        clear_list(&self.rows);
        self.category.popdown();
        self.category.set_visible(false);
        self.more.set_visible(false);
        self.status.set_visible(false);
        self.spinner.set_spinning(false);
        self.spinner.set_visible(false);
        self.storage_status.set_visible(false);
        self.discovery.set_visible(false);
    }
}

impl Controller {
    pub(in crate::ui::music) fn connect_home_library(self: &Rc<Self>) {
        let parts = &self.widgets.home_library;
        let weak = Rc::downgrade(self);
        parts.fetch.connect_clicked(move |_| {
            let Some(this) = weak.upgrade() else { return };
            let parts = &this.widgets.home_library;
            let already_revealed = parts.reveal.replace(true);
            parts.limit.set(SCENARIO_BATCH);
            if !already_revealed
                && matches!(
                    *parts.catalogue.borrow(),
                    Catalogue::Ready { partial: false, .. }
                )
            {
                this.render_home_library();
            } else {
                this.discover_home();
            }
        });
        let weak = Rc::downgrade(self);
        parts
            .category_action
            .connect_activate(move |action, target| {
                let Some(this) = weak.upgrade() else { return };
                let Some(target) = target else { return };
                let Some((_, _, label)) = CATEGORIES
                    .into_iter()
                    .find(|(_, key, _)| target.str() == Some(*key))
                else {
                    return;
                };
                if action.state().as_ref() == Some(target) {
                    return;
                }
                let parts = &this.widgets.home_library;
                action.set_state(target);
                set_category_label(&parts.category, label.get());
                parts.limit.set(SCENARIO_BATCH);
                this.render_home_library();
            });
        let weak = Rc::downgrade(self);
        parts.more.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let limit = &this.widgets.home_library.limit;
                limit.set(limit.get().saturating_add(SCENARIO_BATCH));
                this.render_home_library();
            }
        });
    }

    pub(in crate::ui::music) fn home_generation(&self) -> Option<u64> {
        let model = self.model.borrow();
        (model.account_valid
            && !model.closed
            && model
                .token
                .as_ref()
                .is_some_and(|token| !token.is_expired()))
        .then_some(model.generation)
    }

    pub(in crate::ui::music) fn bind_home_account(
        self: &Rc<Self>,
        scope: AccountScope,
        store: Option<SettingsStore>,
    ) {
        let Some(generation) = self.home_generation() else {
            return;
        };
        let parts = &self.widgets.home_library;
        parts.clear();
        parts.local.replace(Local {
            generation: Some(generation),
            scope: Some(scope.clone()),
            store: store.clone(),
            loading: store.is_some(),
            ..Local::default()
        });
        self.render_home_library();
        let Some(store) = store else { return };
        self.persistence_job(
            move || store.load_home(&scope),
            move |this, result| {
                if this.home_generation() != Some(generation) {
                    return;
                }
                let parts = &this.widgets.home_library;
                let mut local = parts.local.borrow_mut();
                let mut needs_save = false;
                match result {
                    Ok(Ok(mut saved)) => {
                        needs_save = local.profile.recent().next().is_some();
                        saved.merge_visits(std::mem::take(&mut local.profile));
                        local.profile = saved;
                    }
                    _ => {
                        local.save_failed = true;
                    }
                }
                local.loading = false;
                let needs_discovery = local
                    .profile
                    .pins()
                    .iter()
                    .any(|pin| matches!(pin.id, ItemId::AdvertisedWave { .. }));
                drop(local);
                this.render_home_library();
                this.sync_home_detail_pin();
                if needs_save {
                    this.save_home_library();
                }
                if needs_discovery && matches!(*parts.catalogue.borrow(), Catalogue::Idle) {
                    this.discover_home();
                }
            },
        );
    }

    fn save_home_library(self: &Rc<Self>) {
        let (write, scope, profile) = {
            let local = self.widgets.home_library.local.borrow();
            if local.loading {
                return;
            }
            let (Some(scope), Some(store)) = (&local.scope, &local.store) else {
                return;
            };
            let Ok(write) = store.reserve_home_write() else {
                return;
            };
            (write, scope.clone(), local.profile.clone())
        };
        let generation = self.home_generation();
        self.persistence_job(
            move || write.save(&scope, profile),
            move |this, result| {
                if this.home_generation() != generation {
                    return;
                }
                let parts = &this.widgets.home_library;
                match result {
                    Ok(Ok(true)) => parts.local.borrow_mut().save_failed = false,
                    Ok(Ok(false)) => return,
                    _ => parts.local.borrow_mut().save_failed = true,
                }
                this.render_home_storage_status();
            },
        );
    }

    pub(in crate::ui::music) fn home_visit_album(&self, id: &str) {
        self.widgets.home_library.local.borrow_mut().visit_intent =
            Some(ItemId::Album { id: id.to_owned() });
    }

    pub(in crate::ui::music) fn home_visit_playlist(&self, id: &PlaylistId) {
        self.widgets.home_library.local.borrow_mut().visit_intent = Some(playlist_key(id));
    }

    pub(in crate::ui::music) fn record_home_collection(self: &Rc<Self>, source: &FeedSource) {
        if self.widgets.stack.visible_child_name().as_deref() != Some("detail") {
            return;
        }
        let Some(generation) = self.home_generation() else {
            return;
        };
        let entry = match source {
            FeedSource::Playlist(item) => Entry::new(playlist_key(&item.id), &item.title),
            FeedSource::SearchPlaylist(item) => Entry::new(playlist_key(&item.id), &item.title),
            FeedSource::Album(item) => Entry::new(
                ItemId::Album {
                    id: item.id.clone(),
                },
                &item.title,
            ),
            _ => None,
        };
        let Some(entry) = entry else { return };
        let parts = &self.widgets.home_library;
        let mut local = parts.local.borrow_mut();
        if *local.generation.get_or_insert(generation) != generation {
            return;
        }
        let opened = local.visit_intent.as_ref() == Some(&entry.id);
        if opened {
            local.visit_intent.take();
            local.profile.record(entry.clone());
        }
        drop(local);
        self.mount_home_detail_pin(entry);
        if opened {
            self.render_home_library();
            self.save_home_library();
        }
    }

    fn mount_home_detail_pin(self: &Rc<Self>, entry: Entry) {
        let actions = self.detail_secondary_actions();
        let previous = std::iter::successors(actions.first_child(), WidgetExt::next_sibling)
            .filter_map(|child| child.downcast::<gtk::FlowBoxChild>().ok())
            .find(|child| {
                child
                    .child()
                    .is_some_and(|button| button.widget_name() == "music-home-detail-pin")
            });
        if let Some(previous) = previous {
            actions.remove(&previous);
        }
        self.insert_detail_pin(&actions, entry, "music-home-detail-pin");
    }

    fn insert_detail_pin(self: &Rc<Self>, actions: &gtk::FlowBox, entry: Entry, name: &str) {
        let button = self.home_pin_button(&entry, name, None);
        let parts = &self.widgets.home_library;
        let mut pins = parts.detail_pins.borrow_mut();
        pins.retain(|binding| {
            binding.button.upgrade().is_some_and(|button| {
                button.ancestor(gtk::FlowBox::static_type()).as_ref() == Some(actions.upcast_ref())
            })
        });
        pins.push(DetailPin {
            button: button.downgrade(),
            entry,
        });
        insert_detail_action(actions, &button);
    }

    fn home_pin_button(
        self: &Rc<Self>,
        entry: &Entry,
        name: &str,
        popover: Option<&gtk::Popover>,
    ) -> gtk::Button {
        let generation = self.home_generation();
        let button = gtk::Button::new();
        button.set_widget_name(name);
        button.set_valign(gtk::Align::Center);
        let weak = Rc::downgrade(self);
        let item = entry.clone();
        let close = popover.map(ObjectExt::downgrade);
        button.connect_clicked(move |button| {
            let Some(this) = weak
                .upgrade()
                .filter(|this| this.home_generation() == generation)
            else {
                return;
            };
            this.toggle_home_pin(item.clone());
            this.describe_home_pin(button, &item);
            if let Some(popover) = close.as_ref().and_then(glib::WeakRef::upgrade) {
                popover.popdown();
            }
        });
        self.describe_home_pin(&button, entry);
        button
    }

    fn sync_home_detail_pin(&self) {
        for pin in self.widgets.home_library.detail_pins.borrow().iter() {
            if let Some(button) = pin.button.upgrade() {
                self.describe_home_pin(&button, &pin.entry);
            }
        }
    }

    pub(in crate::ui::music) fn append_detail_wave(
        self: &Rc<Self>,
        source: Option<WaveSource>,
        title: &str,
        entity_title: &str,
    ) {
        if let Some(source) = source
            && let Some(button) = self.catalog_wave_button(source.clone(), title)
        {
            let actions = self.detail_secondary_actions();
            insert_detail_action(&actions, &button);
            if let Some(entry) = catalog_wave_entry(&source, entity_title) {
                self.insert_detail_pin(&actions, entry, "music-home-catalog-wave-pin");
            }
        }
    }

    pub(in crate::ui::music) fn track_wave_menu_row(
        self: &Rc<Self>,
        track: &Track,
        popover: &gtk::Popover,
    ) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        row.set_widget_name("music-track-wave-menu-row");
        let play = self.track_wave_menu_item(track, popover);
        play.set_hexpand(true);
        row.append(&play);
        if let Some(entry) = WaveSource::from_track(track)
            .and_then(|source| catalog_wave_entry(&source, &track.title))
        {
            let button = self.home_pin_button(&entry, "music-track-wave-pin", Some(popover));
            button.set_icon_name("view-pin-symbolic");
            button.add_css_class("flat");
            let weak = Rc::downgrade(self);
            button.connect_map(move |button| {
                if let Some(this) = weak.upgrade() {
                    this.describe_home_pin(button, &entry);
                }
            });
            row.append(&button);
        }
        row
    }

    fn detail_secondary_actions(&self) -> gtk::FlowBox {
        let hero = self
            .widgets
            .detail
            .first_child()
            .and_then(|back| back.next_sibling());
        if let Some(actions) = hero
            .as_ref()
            .and_then(|hero| hero.next_sibling())
            .filter(|child| child.widget_name() == "music-detail-secondary-actions")
            .and_downcast::<gtk::FlowBox>()
        {
            return actions;
        }
        let actions = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .min_children_per_line(1)
            .max_children_per_line(3)
            .column_spacing(8)
            .row_spacing(4)
            .focusable(false)
            .build();
        actions.set_widget_name("music-detail-secondary-actions");
        self.widgets
            .detail
            .insert_child_after(&actions, hero.as_ref());
        actions
    }

    fn describe_home_pin(&self, button: &gtk::Button, entry: &Entry) {
        let local = self.widgets.home_library.local.borrow();
        let pinned = local.profile.pinned(&entry.id);
        let name = button.widget_name();
        let icon_only = name == "music-track-wave-pin";
        let wave_only = icon_only || name == "music-home-catalog-wave-pin";
        let label = match (pinned, wave_only) {
            (true, true) => tr!("Открепить волну", "Unpin Wave"),
            (false, true) => tr!("Закрепить волну", "Pin Wave"),
            (true, false) => tr!("Открепить", "Unpin"),
            (false, false) => tr!("Закрепить", "Pin"),
        };
        if icon_only {
            if pinned {
                button.add_css_class("suggested-action");
            } else {
                button.remove_css_class("suggested-action");
            }
        } else {
            button.set_label(label);
        }
        button.set_sensitive(!local.loading && (pinned || local.profile.pins().len() < MAX_PINS));
        let accessible = format!("{label} «{}»", entry.title);
        button.update_property(&[gtk::accessible::Property::Label(&accessible)]);
        button.set_tooltip_text(Some(if !pinned && local.profile.pins().len() >= MAX_PINS {
            tr!(
                "Достигнут предел закреплённых сценариев и коллекций",
                "You reached the limit for pinned modes and collections."
            )
        } else {
            label
        }));
    }

    fn toggle_home_pin(self: &Rc<Self>, item: Entry) {
        if self.home_generation().is_none() {
            return;
        }
        let mut local = self.widgets.home_library.local.borrow_mut();
        if local.loading || !local.profile.toggle_pin(item) {
            return;
        }
        drop(local);
        self.render_home_library();
        self.sync_home_detail_pin();
        self.save_home_library();
    }

    fn discover_home(self: &Rc<Self>) {
        let parts = &self.widgets.home_library;
        if matches!(*parts.catalogue.borrow(), Catalogue::Loading) {
            return;
        }
        let (Some(generation), Some(service), Some(token)) = (
            self.home_generation(),
            self.service.clone(),
            self.model.borrow().token.clone(),
        ) else {
            return;
        };
        parts.catalogue.replace(Catalogue::Loading);
        self.render_home_library();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || service.personal_wave_discovery(&token))
                .await
                .unwrap_or(Err(MusicError::Configuration));
            let Some(this) = weak
                .upgrade()
                .filter(|this| this.home_generation() == Some(generation))
            else {
                return;
            };
            let parts = &this.widgets.home_library;
            parts.catalogue.replace(match result {
                Ok(result) => Catalogue::Ready {
                    scenarios: result.scenarios,
                    partial: result.catalogue_partial,
                },
                Err(error) => Catalogue::Failed(error),
            });
            this.render_home_library();
        });
    }

    fn render_home_storage_status(&self) {
        let parts = &self.widgets.home_library;
        let failed = parts.local.borrow().save_failed;
        parts.storage_status.set_text(if failed {
            tr!(
                "Не удалось сохранить главную. Изменения действуют в этом запуске.",
                "Could not save Home. Changes apply for this session."
            )
        } else {
            ""
        });
        parts.storage_status.set_visible(failed);
    }

    pub(in crate::ui::music) fn render_home_library(self: &Rc<Self>) {
        let Some(generation) = self.home_generation() else {
            return;
        };
        let parts = &self.widgets.home_library;
        let profile = {
            let local = parts.local.borrow();
            if local.generation.is_some_and(|owner| owner != generation) {
                return;
            }
            local.profile.clone()
        };
        let catalogue = parts.catalogue.borrow();
        let scenarios = match &*catalogue {
            Catalogue::Ready { scenarios, .. } => scenarios.as_slice(),
            _ => &[],
        };
        for (section, items, row_name) in [
            (
                &parts.pinned,
                profile.pins().iter().collect::<Vec<_>>(),
                "music-home-pinned-item",
            ),
            (
                &parts.recent,
                profile.recent().take(PREVIEW).collect(),
                "music-home-recent-collection",
            ),
            (
                &parts.frequent,
                profile.frequent().take(PREVIEW).collect(),
                "music-home-frequent-item",
            ),
        ] {
            clear_list(&section.rows);
            for item in &items {
                section
                    .rows
                    .append(&self.home_library_row(item, scenarios, generation, row_name, false));
            }
            section.widget.set_visible(!items.is_empty());
        }
        clear_list(&parts.default_scenarios);
        for (id, label) in [
            (ItemId::PersonalWave, tr!("Моя волна", "My Wave")),
            (
                ItemId::LikedWave,
                tr!("По «Мне нравится»", "From Liked Tracks"),
            ),
        ] {
            let item = Entry::new(id, label).expect("static Home actions are valid");
            parts.default_scenarios.append(&self.home_library_row(
                &item,
                scenarios,
                generation,
                "music-home-wave-scenario",
                false,
            ));
        }
        clear_list(&parts.rows);
        parts.discovery.set_visible(true);
        let loading = matches!(*catalogue, Catalogue::Loading);
        parts.spinner.set_visible(loading);
        parts.spinner.set_spinning(loading);
        parts.fetch.set_sensitive(!loading);
        let revealed = parts.reveal.get();
        parts
            .category
            .set_visible(revealed && !scenarios.is_empty());
        let selected = parts.category_action.state();
        let selected = selected.as_ref().and_then(glib::Variant::str);
        let visible_kind = CATEGORIES
            .into_iter()
            .find(|(_, key, _)| selected == Some(*key))
            .unwrap_or(CATEGORIES[0])
            .0;
        let limit = parts.limit.get();
        let mut count = 0;
        if revealed {
            for scenario in scenarios
                .iter()
                .filter(|scenario| scenario.kind() == visible_kind)
            {
                count += 1;
                if count <= limit
                    && let Some(item) = Entry::new(
                        ItemId::AdvertisedWave { id: scenario.id() },
                        scenario.title(),
                    )
                {
                    parts.rows.append(&self.home_library_row(
                        &item,
                        scenarios,
                        generation,
                        "music-home-wave-scenario",
                        true,
                    ));
                }
            }
        }
        parts.more.set_visible(count > limit);
        let status = match &*catalogue {
            Catalogue::Loading => tr!("Загружаем сценарии…", "Loading modes…"),
            Catalogue::Failed(error) => music_error_message(*error).1,
            Catalogue::Ready { partial: true, .. } => {
                tr!(
                    "Получена часть сценариев. Остальные можно запросить снова.",
                    "Some modes loaded. You can try requesting the rest again."
                )
            }
            Catalogue::Ready { .. } if revealed && count == 0 => {
                tr!(
                    "Сервис не предложил сценарии в этой категории.",
                    "The service offered no modes in this category."
                )
            }
            _ => "",
        };
        parts.status.set_text(status);
        parts.status.set_visible(!status.is_empty());
        parts.fetch.set_label(match &*catalogue {
            Catalogue::Failed(_) | Catalogue::Ready { partial: true, .. } => {
                tr!("Повторить загрузку", "Retry Loading")
            }
            Catalogue::Ready { .. } if revealed => tr!("Обновить сценарии", "Refresh Modes"),
            _ => tr!("Подборки Яндекс Музыки", "Yandex Music Selections"),
        });
        drop(catalogue);
        self.render_home_storage_status();
    }

    fn home_library_row(
        self: &Rc<Self>,
        item: &Entry,
        scenarios: &[WaveScenario],
        generation: u64,
        name: &str,
        advertised: bool,
    ) -> adw::ActionRow {
        let bound_scenario = match &item.id {
            ItemId::AdvertisedWave { id } => scenarios.iter().find(|scenario| scenario.id() == *id),
            _ => None,
        };
        let available =
            !matches!(item.id, ItemId::AdvertisedWave { .. }) || bound_scenario.is_some();
        let subtitle = match &item.id {
            ItemId::Album { .. } => tr!("Альбом", "Album"),
            ItemId::Playlist { .. } => tr!("Плейлист", "Playlist"),
            ItemId::PersonalWave | ItemId::LikedWave => tr!("Волна", "Wave"),
            ItemId::CatalogWave { selector } => catalog_wave_label(*selector),
            ItemId::AdvertisedWave { .. } if !available => {
                tr!("Сценарий пока недоступен", "Mode Unavailable")
            }
            ItemId::AdvertisedWave { .. } if advertised => "",
            ItemId::AdvertisedWave { .. } => tr!("Сценарий Волны", "Wave Mode"),
        };
        let row = adw::ActionRow::builder()
            .title(bound_scenario.map_or(item.title.as_str(), WaveScenario::title))
            .subtitle(subtitle)
            .title_lines(1)
            .use_markup(false)
            .activatable(available)
            .focusable(available)
            .build();
        row.set_widget_name(name);
        let pin = gtk::Button::new();
        pin.set_widget_name("music-home-pin");
        pin.set_valign(gtk::Align::Center);
        pin.add_css_class("flat");
        self.describe_home_pin(&pin, item);
        row.add_suffix(&pin);
        if available {
            let icon = if item.id.is_collection() {
                "go-next-symbolic"
            } else {
                "karin-player-play-symbolic"
            };
            row.add_suffix(&gtk::Image::from_icon_name(icon));
        }
        let weak = Rc::downgrade(self);
        let entry = item.clone();
        pin.connect_clicked(move |_| {
            if let Some(this) = weak
                .upgrade()
                .filter(|this| this.home_generation() == Some(generation))
            {
                this.toggle_home_pin(entry.clone());
            }
        });
        let weak = Rc::downgrade(self);
        let entry = item.clone();
        row.connect_activated(move |_| {
            if let Some(this) = weak
                .upgrade()
                .filter(|this| this.home_generation() == Some(generation))
            {
                this.activate_home_entry(&entry);
            }
        });
        row
    }

    fn activate_home_entry(self: &Rc<Self>, item: &Entry) {
        match &item.id {
            ItemId::Album { id } => self.open_album(id.clone()),
            ItemId::Playlist { owner, kind } => {
                let id = PlaylistId {
                    owner: owner.clone(),
                    kind: kind.clone(),
                };
                let playlist = {
                    let model = self.model.borrow();
                    [&model.playlists, &model.liked_playlists]
                        .into_iter()
                        .filter_map(|items| items.as_ref()?.as_ref().ok())
                        .flat_map(|page| &page.items)
                        .find(|playlist| playlist.id == id)
                        .cloned()
                };
                if let Some(playlist) = playlist {
                    self.open_playlist(playlist, 0);
                } else {
                    self.open_search_playlist(
                        SearchPlaylist {
                            id,
                            title: item.title.clone(),
                            track_count: None,
                            cover: None,
                        },
                        0,
                    );
                }
            }
            ItemId::PersonalWave => self.listen_to_configured_wave(WaveSource::Personal),
            ItemId::LikedWave => self.listen_to_configured_wave(WaveSource::LikedCollection),
            ItemId::CatalogWave { selector } => {
                self.listen_to_configured_wave(catalog_wave_source(*selector));
            }
            ItemId::AdvertisedWave { id } => {
                let source = match &*self.widgets.home_library.catalogue.borrow() {
                    Catalogue::Ready { scenarios, .. } => scenarios
                        .iter()
                        .find(|scenario| scenario.id() == *id)
                        .map(WaveScenario::source),
                    _ => None,
                };
                if let Some(source) = source {
                    self.listen_to_configured_wave(source);
                }
            }
        }
    }
}

fn set_category_label(button: &gtk::MenuButton, label: &str) {
    button.set_label(label);
    button.update_property(&[gtk::accessible::Property::Label(&tr_format!(
        "Категория сценариев Волны: {label}",
        "Wave Mode Category: {label}"
    ))]);
}

fn playlist_key(id: &PlaylistId) -> ItemId {
    ItemId::Playlist {
        owner: id.owner.clone(),
        kind: id.kind.clone(),
    }
}

fn insert_detail_action(actions: &gtk::FlowBox, child: &gtk::Button) {
    actions.insert(child, -1);
    if let Some(wrapper) = child.parent() {
        wrapper.set_focusable(false);
    }
}

fn catalog_wave_entry(source: &WaveSource, title: &str) -> Option<Entry> {
    let selector = match *source {
        WaveSource::Track(id) => CatalogWave::Track { id },
        WaveSource::Album(id) => CatalogWave::Album { id },
        WaveSource::Artist(id) => CatalogWave::Artist { id },
        WaveSource::Playlist { owner, kind } => CatalogWave::Playlist { owner, kind },
        _ => return None,
    };
    Entry::new(ItemId::CatalogWave { selector }, title)
}

fn catalog_wave_source(selector: CatalogWave) -> WaveSource {
    match selector {
        CatalogWave::Track { id } => WaveSource::Track(id),
        CatalogWave::Album { id } => WaveSource::Album(id),
        CatalogWave::Artist { id } => WaveSource::Artist(id),
        CatalogWave::Playlist { owner, kind } => WaveSource::Playlist { owner, kind },
    }
}

fn catalog_wave_label(selector: CatalogWave) -> &'static str {
    match selector {
        CatalogWave::Track { .. } => tr!("Волна по треку", "Wave from Track"),
        CatalogWave::Album { .. } => tr!("Волна по альбому", "Wave from Album"),
        CatalogWave::Artist { .. } => tr!("Волна по исполнителю", "Wave from Artist"),
        CatalogWave::Playlist { .. } => tr!("Волна по плейлисту", "Wave from Playlist"),
    }
}
