// SPDX-License-Identifier: GPL-3.0-or-later

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;

use crate::settings::{
    AccentColor, AccentMode, NavigationPresentation, NowPlayingLayout, Personalization, Preferences,
};

use super::State;

mod preview;

use preview::Preview;

const PRESETS: [(&str, AccentColor); 6] = [
    ("Синий", AccentColor::new(0x35, 0x84, 0xe4)),
    ("Бирюзовый", AccentColor::new(0x21, 0x9e, 0x9a)),
    ("Зелёный", AccentColor::new(0x2e, 0xa0, 0x62)),
    ("Оранжевый", AccentColor::new(0xca, 0x62, 0x26)),
    ("Розовый", AccentColor::new(0xc1, 0x4d, 0x79)),
    ("Фиолетовый", AccentColor::new(0x82, 0x57, 0xc9)),
];

pub(super) struct PersonalizationPage {
    pub(super) page: adw::PreferencesPage,
    pub(super) scheme: PreviewChoice,
    pub(super) accent: PreviewChoice,
    pub(super) color_row: adw::ActionRow,
    pub(super) color: gtk::ColorDialogButton,
    pub(super) presets: adw::ComboRow,
    pub(super) navigation: PreviewChoice,
    pub(super) labels: PreviewChoice,
    info: PreviewChoice,
    footer: PreviewChoice,
    density: PreviewChoice,
    pub(super) background: PreviewChoice,
    now_playing: PreviewChoice,
    preview_context: Rc<Cell<Personalization>>,
    pub(super) reset: gtk::Button,
}

impl PersonalizationPage {
    pub(super) fn new(state: &Rc<State>, styles: &adw::PreferencesGroup) -> Self {
        use crate::settings::{
            Appearance, InfoPanelPosition, InterfaceDensity, NavigationPosition,
            NowPlayingBackground, PlayerBarLayout,
        };

        let page = adw::PreferencesPage::builder()
            .name("personalization")
            .title("Персонализация")
            .icon_name("karin-sun-symbolic")
            .build();
        page.set_widget_name("preferences-personalization");
        page.add_css_class("karin-font-primary");

        let preview_context = Rc::new(Cell::new(state.values.borrow().personalization));
        let appearance = group(&page, "Оформление");
        let scheme = preview_choice(
            state,
            &preview_context,
            &appearance,
            ("appearance", "Цветовая схема"),
            &[
                ("Системная", Appearance::System),
                ("Светлая", Appearance::Light),
                ("Тёмная", Appearance::Dark),
            ],
            Preview::Scheme,
            |values, selected| values.appearance = selected,
        );
        let accent = preview_choice(
            state,
            &preview_context,
            &appearance,
            ("accent-mode", "Акцентный цвет"),
            &[
                ("Системный", AccentMode::System),
                ("По обложке", AccentMode::Adaptive),
                ("Свой цвет", AccentMode::Custom),
            ],
            Preview::Accent,
            |values, selected| values.personalization.accent_mode = selected,
        );
        let color_row = adw::ActionRow::builder()
            .title("Свой акцент")
            .use_markup(false)
            .build();
        color_row.set_widget_name("preferences-custom-accent-row");
        let color = gtk::ColorDialogButton::new(Some(
            gtk::ColorDialog::builder()
                .title("Акцентный цвет")
                .with_alpha(false)
                .modal(true)
                .build(),
        ));
        color.set_widget_name("preferences-custom-accent");
        color.set_valign(gtk::Align::Center);
        color.update_property(&[gtk::accessible::Property::Label("Выбрать акцентный цвет")]);
        color.connect_rgba_notify({
            let state = Rc::clone(state);
            move |button| {
                let rgba = button.rgba();
                let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
                let value = AccentColor::new(
                    channel(rgba.red()),
                    channel(rgba.green()),
                    channel(rgba.blue()),
                );
                state.change(|values| values.personalization.custom_accent = value);
            }
        });
        color_row.add_suffix(&color);
        appearance.add(&color_row);
        let presets = choice(
            state,
            &appearance,
            "accent-preset",
            "Готовые цвета",
            &PRESETS.map(|(name, _)| name),
            |values, selected| values.personalization.custom_accent = PRESETS[selected].1,
        );
        presets.set_factory(Some(&accent_preset_factory()));
        page.add(styles);

        let layout = group(&page, "Компоновка");
        let navigation = preview_choice(
            state,
            &preview_context,
            &layout,
            ("navigation-position", "Где расположить навигацию"),
            &[
                ("Сверху", NavigationPosition::Top),
                ("Слева", NavigationPosition::Left),
                ("Справа", NavigationPosition::Right),
            ],
            Preview::Navigation,
            |values, selected| values.personalization.navigation_position = selected,
        );
        let labels = preview_choice(
            state,
            &preview_context,
            &layout,
            ("navigation-presentation", "Отображение навигации"),
            &[
                ("Автоматически", NavigationPresentation::Auto),
                ("Только значки", NavigationPresentation::Icons),
                ("Значки и подписи", NavigationPresentation::Labels),
            ],
            Preview::NavigationPresentation,
            |values, selected| values.personalization.navigation_presentation = selected,
        );
        let info = preview_choice(
            state,
            &preview_context,
            &layout,
            ("info-panel-position", "Информационная панель"),
            &[
                ("Справа", InfoPanelPosition::Right),
                ("Слева", InfoPanelPosition::Left),
            ],
            Preview::Info,
            |values, selected| values.personalization.info_panel_position = selected,
        );
        let footer = preview_choice(
            state,
            &preview_context,
            &layout,
            ("player-bar-layout", "Нижний плеер"),
            &[
                ("Стандартный", PlayerBarLayout::Standard),
                ("Компактный", PlayerBarLayout::Compact),
            ],
            Preview::Footer,
            |values, selected| values.personalization.player_bar_layout = selected,
        );
        let density = preview_choice(
            state,
            &preview_context,
            &layout,
            ("interface-density", "Плотность интерфейса"),
            &[
                ("Стандартная", InterfaceDensity::Standard),
                ("Компактная", InterfaceDensity::Compact),
            ],
            Preview::Density,
            |values, selected| values.personalization.interface_density = selected,
        );

        let player = group(&page, "Сейчас играет");
        let background = preview_choice(
            state,
            &preview_context,
            &player,
            ("now-playing-background", "Фон"),
            &[
                ("Системный", NowPlayingBackground::System),
                ("Градиент по обложке", NowPlayingBackground::Gradient),
                ("Мягкое свечение", NowPlayingBackground::Glow),
                ("Цвета обложки", NowPlayingBackground::Atmosphere),
            ],
            Preview::Background,
            |values, selected| values.personalization.now_playing_background = selected,
        );
        let now_playing = preview_choice(
            state,
            &preview_context,
            &player,
            ("now-playing-layout", "Компоновка"),
            &[
                ("Автоматически", NowPlayingLayout::Auto),
                ("Вертикальная", NowPlayingLayout::Vertical),
                ("Горизонтальная", NowPlayingLayout::Horizontal),
            ],
            Preview::NowPlaying,
            |values, selected| values.personalization.now_playing_layout = selected,
        );

        let restore = group(&page, "Восстановление");
        let reset = gtk::Button::with_label("Восстановить стандартное оформление");
        reset.set_widget_name("preferences-reset-appearance");
        reset.set_halign(gtk::Align::Start);
        reset.connect_clicked({
            let state = Rc::clone(state);
            move |_| state.change(Preferences::reset_appearance)
        });
        restore.add(&reset);

        let expanded_row = Rc::new(gtk::glib::WeakRef::<adw::ExpanderRow>::new());
        for choice in [
            &scheme,
            &accent,
            &navigation,
            &labels,
            &info,
            &footer,
            &density,
            &background,
            &now_playing,
        ] {
            let expanded_row = Rc::clone(&expanded_row);
            choice.row.connect_expanded_notify(move |row| {
                if row.is_expanded() {
                    let previous = expanded_row.upgrade();
                    expanded_row.set(Some(row));
                    if let Some(previous) = previous.filter(|previous| previous != row) {
                        previous.set_expanded(false);
                    }
                }
            });
        }

        Self {
            page,
            scheme,
            accent,
            color_row,
            color,
            presets,
            navigation,
            labels,
            info,
            footer,
            density,
            background,
            now_playing,
            preview_context,
            reset,
        }
    }

    pub(super) fn render(&self, values: &Preferences, ready: bool) {
        let design = values.personalization;
        let preview_changed = self.preview_context.replace(design) != design;
        for (row, selected) in [
            (&self.scheme, values.appearance as u32),
            (&self.accent, design.accent_mode as u32),
            (&self.navigation, design.navigation_position as u32),
            (&self.labels, design.navigation_presentation as u32),
            (&self.info, design.info_panel_position as u32),
            (&self.footer, design.player_bar_layout as u32),
            (&self.density, design.interface_density as u32),
            (&self.background, design.now_playing_background as u32),
            (&self.now_playing, design.now_playing_layout as u32),
        ] {
            row.set_selected(selected);
            row.row.set_sensitive(ready);
            if preview_changed {
                for option in &row.options {
                    option.artwork.queue_draw();
                }
            }
        }
        let custom = design.accent_mode == AccentMode::Custom;
        self.color_row.set_visible(custom);
        self.color_row.set_sensitive(ready);
        self.presets.set_visible(custom);
        self.presets.set_sensitive(ready);
        self.presets.set_selected(
            PRESETS
                .iter()
                .position(|&(_, color)| color == design.custom_accent)
                .map_or(gtk::INVALID_LIST_POSITION, |index| index as u32),
        );
        let [red, green, blue] = design
            .custom_accent
            .channels()
            .map(|channel| f32::from(channel) / 255.0);
        self.color
            .set_rgba(&gtk::gdk::RGBA::new(red, green, blue, 1.0));
        let mut reset = values.clone();
        reset.reset_appearance();
        self.reset.set_sensitive(ready && reset != *values);
    }
}

fn group(page: &adw::PreferencesPage, title: &str) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(title).build();
    page.add(&group);
    group
}

pub(super) struct PreviewChoice {
    pub(super) row: adw::ExpanderRow,
    options: Vec<PreviewOption>,
}

struct PreviewOption {
    button: gtk::ToggleButton,
    artwork: gtk::DrawingArea,
    label: &'static str,
}

impl PreviewChoice {
    pub(super) fn set_selected(&self, selected: u32) {
        let option = &self.options[selected as usize];
        option.button.set_active(true);
        self.row.set_subtitle(option.label);
    }

    #[cfg(test)]
    pub(super) fn selected(&self) -> u32 {
        self.options
            .iter()
            .position(|option| option.button.is_active())
            .expect("one preview is selected") as u32
    }

    #[cfg(test)]
    pub(super) fn button(&self, index: usize) -> &gtk::ToggleButton {
        &self.options[index].button
    }
}

fn preview_choice<T: Copy + 'static>(
    state: &Rc<State>,
    context: &Rc<Cell<Personalization>>,
    group: &adw::PreferencesGroup,
    (name, title): (&str, &str),
    choices: &[(&'static str, T)],
    preview: fn(T) -> Preview,
    changed: fn(&mut Preferences, T),
) -> PreviewChoice {
    let row = adw::ExpanderRow::builder()
        .title(title)
        .use_markup(false)
        .build();
    let name = format!("preferences-{name}");
    row.set_widget_name(&name);
    let columns = if choices.len() == 4 {
        2
    } else {
        choices.len() as u32
    };
    let cards = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .max_children_per_line(columns)
        .column_spacing(8)
        .row_spacing(8)
        .margin_top(8)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    let container = gtk::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .focusable(false)
        .child(&cards)
        .build();
    row.add_row(&container);

    let mut options = Vec::<PreviewOption>::with_capacity(choices.len());
    for (index, &(label, value)) in choices.iter().enumerate() {
        let button = gtk::ToggleButton::new();
        button.set_widget_name(&format!("{name}-option-{index}"));
        button.add_css_class("karin-preference-option");
        button.update_property(&[gtk::accessible::Property::Label(label)]);
        if let Some(first) = options.first() {
            button.set_group(Some(&first.button));
        }

        let example = preview(value);
        let artwork = preview::artwork(example, Rc::clone(context));
        let caption = gtk::Label::builder()
            .label(label)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(14)
            .justify(gtk::Justification::Center)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
        content.append(&artwork);
        content.append(&caption);
        let hint = match example {
            Preview::NavigationPresentation(NavigationPresentation::Auto) => Some("По ширине окна"),
            Preview::NowPlaying(NowPlayingLayout::Auto) => Some("По размеру окна"),
            _ => None,
        };
        if let Some(hint) = hint {
            let detail = gtk::Label::builder()
                .label(hint)
                .wrap(true)
                .max_width_chars(16)
                .justify(gtk::Justification::Center)
                .css_classes(["karin-preference-hint"])
                .build();
            content.append(&detail);
            button.update_property(&[gtk::accessible::Property::Description(hint)]);
        }
        let mark = gtk::Image::builder()
            .icon_name("object-select-symbolic")
            .pixel_size(16)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .visible(false)
            .can_target(false)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .css_classes(["karin-preference-selection"])
            .build();
        let content = gtk::Overlay::builder().child(&content).build();
        content.add_overlay(&mark);
        button.set_child(Some(&content));
        button.connect_toggled({
            let state = Rc::clone(state);
            let row = row.downgrade();
            move |button| {
                let active = button.is_active();
                mark.set_visible(active);
                if active {
                    if let Some(row) = row.upgrade() {
                        row.set_subtitle(label);
                    }
                    state.change(|values| changed(values, value));
                }
            }
        });
        let card = gtk::FlowBoxChild::builder()
            .focusable(false)
            .child(&button)
            .build();
        cards.append(&card);
        options.push(PreviewOption {
            button,
            artwork,
            label,
        });
    }
    group.add(&row);
    PreviewChoice { row, options }
}

fn choice(
    state: &Rc<State>,
    group: &adw::PreferencesGroup,
    name: &str,
    title: &str,
    labels: &[&str],
    changed: fn(&mut Preferences, usize),
) -> adw::ComboRow {
    let row = adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(labels))
        .use_markup(false)
        .build();
    row.set_widget_name(&format!("preferences-{name}"));
    let state = Rc::clone(state);
    let count = labels.len();
    row.connect_selected_notify(move |row| {
        let selected = row.selected() as usize;
        if selected < count {
            state.change(|values| changed(values, selected));
        }
    });
    group.add(&row);
    row
}

fn accent_preset_factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_bind(|_, object| {
        let item = object.downcast_ref::<gtk::ListItem>().unwrap();
        let Some((name, color)) = PRESETS.get(item.position() as usize).copied() else {
            item.set_child(None::<&gtk::Widget>);
            return;
        };
        let [red, green, blue] = color.channels().map(|channel| f64::from(channel) / 255.0);
        let swatch = gtk::DrawingArea::builder()
            .content_width(14)
            .content_height(14)
            .valign(gtk::Align::Center)
            .build();
        swatch.set_draw_func(move |_, cr, width, height| {
            cr.set_source_rgb(red, green, blue);
            cr.arc(
                f64::from(width) / 2.0,
                f64::from(height) / 2.0,
                6.5,
                0.0,
                std::f64::consts::TAU,
            );
            let _ = cr.fill();
        });
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        content.append(&swatch);
        content.append(&gtk::Label::new(Some(name)));
        item.set_child(Some(&content));
    });
    factory
}
