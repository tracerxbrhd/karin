// SPDX-License-Identifier: GPL-3.0-or-later

use std::rc::Rc;

use adw::prelude::*;

use crate::settings::{AccentColor, AccentMode, Preferences};

use super::State;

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
    pub(super) scheme: adw::ComboRow,
    pub(super) accent: adw::ComboRow,
    pub(super) color_row: adw::ActionRow,
    pub(super) color: gtk::ColorDialogButton,
    pub(super) presets: adw::ComboRow,
    navigation: adw::ComboRow,
    labels: adw::ComboRow,
    info: adw::ComboRow,
    footer: adw::ComboRow,
    density: adw::ComboRow,
    background: adw::ComboRow,
    now_playing: adw::ComboRow,
    pub(super) reset: gtk::Button,
}

impl PersonalizationPage {
    pub(super) fn new(state: &Rc<State>) -> Self {
        use crate::settings::{
            Appearance, InfoPanelPosition, InterfaceDensity, NavigationPosition,
            NavigationPresentation, NowPlayingBackground, NowPlayingLayout, PlayerBarLayout,
        };

        let page = adw::PreferencesPage::builder()
            .name("personalization")
            .title("Персонализация")
            .icon_name("karin-sun-symbolic")
            .build();
        page.set_widget_name("preferences-personalization");
        page.add_css_class("karin-font-primary");

        let appearance = group(&page, "Оформление");
        let scheme = choice(
            state,
            &appearance,
            "appearance",
            "Цветовая схема",
            &["Системная", "Светлая", "Тёмная"],
            |values, selected| {
                values.appearance =
                    [Appearance::System, Appearance::Light, Appearance::Dark][selected]
            },
        );
        let accent = choice(
            state,
            &appearance,
            "accent-mode",
            "Акцентный цвет",
            &["Системный", "По обложке", "Свой цвет"],
            |values, selected| {
                values.personalization.accent_mode =
                    [AccentMode::System, AccentMode::Adaptive, AccentMode::Custom][selected]
            },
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

        let layout = group(&page, "Компоновка");
        let navigation = choice(
            state,
            &layout,
            "navigation-position",
            "Где расположить навигацию",
            &["Сверху", "Слева", "Справа"],
            |values, selected| {
                values.personalization.navigation_position = [
                    NavigationPosition::Top,
                    NavigationPosition::Left,
                    NavigationPosition::Right,
                ][selected]
            },
        );
        let labels = choice(
            state,
            &layout,
            "navigation-presentation",
            "Отображение навигации",
            &["Автоматически", "Только значки", "Значки и подписи"],
            |values, selected| {
                values.personalization.navigation_presentation = [
                    NavigationPresentation::Auto,
                    NavigationPresentation::Icons,
                    NavigationPresentation::Labels,
                ][selected]
            },
        );
        let info = choice(
            state,
            &layout,
            "info-panel-position",
            "Информационная панель",
            &["Справа", "Слева"],
            |values, selected| {
                values.personalization.info_panel_position =
                    [InfoPanelPosition::Right, InfoPanelPosition::Left][selected]
            },
        );
        let footer = choice(
            state,
            &layout,
            "player-bar-layout",
            "Нижний плеер",
            &["Стандартный", "Компактный"],
            |values, selected| {
                values.personalization.player_bar_layout =
                    [PlayerBarLayout::Standard, PlayerBarLayout::Compact][selected]
            },
        );
        let density = choice(
            state,
            &layout,
            "interface-density",
            "Плотность интерфейса",
            &["Стандартная", "Компактная"],
            |values, selected| {
                values.personalization.interface_density =
                    [InterfaceDensity::Standard, InterfaceDensity::Compact][selected]
            },
        );

        let player = group(&page, "Сейчас играет");
        let background = choice(
            state,
            &player,
            "now-playing-background",
            "Фон",
            &[
                "Системный",
                "Градиент по обложке",
                "Мягкое свечение",
                "Цвета обложки",
            ],
            |values, selected| {
                values.personalization.now_playing_background = [
                    NowPlayingBackground::System,
                    NowPlayingBackground::Gradient,
                    NowPlayingBackground::Glow,
                    NowPlayingBackground::Atmosphere,
                ][selected]
            },
        );
        let now_playing = choice(
            state,
            &player,
            "now-playing-layout",
            "Компоновка",
            &["Автоматически", "Вертикальная", "Горизонтальная"],
            |values, selected| {
                values.personalization.now_playing_layout = [
                    NowPlayingLayout::Auto,
                    NowPlayingLayout::Vertical,
                    NowPlayingLayout::Horizontal,
                ][selected]
            },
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
            reset,
        }
    }

    pub(super) fn render(&self, values: &Preferences, ready: bool) {
        let design = values.personalization;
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
            row.set_sensitive(ready);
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
