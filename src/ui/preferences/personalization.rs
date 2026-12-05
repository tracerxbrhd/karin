// SPDX-License-Identifier: GPL-3.0-or-later

use crate::i18n::{Text, tr};
use std::{cell::Cell, rc::Rc};

use adw::prelude::*;

use crate::settings::{
    AccentColor, AccentMode, NavigationPresentation, NowPlayingLayout, NowPlayingVisualization,
    Personalization, Preferences,
};

use super::{Page, State};

mod preview;

use preview::Preview;

const PRESETS: [(Text, AccentColor); 6] = [
    (
        Text::new("Синий", "Blue"),
        AccentColor::new(0x35, 0x84, 0xe4),
    ),
    (
        Text::new("Бирюзовый", "Teal"),
        AccentColor::new(0x21, 0x9e, 0x9a),
    ),
    (
        Text::new("Зелёный", "Green"),
        AccentColor::new(0x2e, 0xa0, 0x62),
    ),
    (
        Text::new("Оранжевый", "Orange"),
        AccentColor::new(0xca, 0x62, 0x26),
    ),
    (
        Text::new("Розовый", "Pink"),
        AccentColor::new(0xc1, 0x4d, 0x79),
    ),
    (
        Text::new("Фиолетовый", "Purple"),
        AccentColor::new(0x82, 0x57, 0xc9),
    ),
];

pub(super) struct PersonalizationPage {
    pub(super) page: Page,
    pub(super) scheme: PreviewChoice,
    pub(super) accent: PreviewChoice,
    pub(super) color_row: gtk::Box,
    pub(super) color: gtk::ColorDialogButton,
    preset_buttons: Vec<gtk::ToggleButton>,
    pub(super) navigation: PreviewChoice,
    pub(super) labels: PreviewChoice,
    info: PreviewChoice,
    footer: PreviewChoice,
    density: PreviewChoice,
    visualization: TextChoice<NowPlayingVisualization, 3>,
    mini_visualization: adw::SwitchRow,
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

        let mut page = Page::new(
            "personalization",
            tr!("Персонализация", "Personalization"),
            "karin-sun-symbolic",
        );

        let preview_context = Rc::new(Cell::new(state.values.borrow().personalization));
        let appearance = group(&mut page, "appearance", tr!("Оформление", "Appearance"));
        let scheme = preview_choice(
            state,
            &preview_context,
            ("appearance", tr!("Цветовая схема", "Color Scheme")),
            &[
                (tr!("Системная", "System"), Appearance::System),
                (tr!("Светлая", "Light"), Appearance::Light),
                (tr!("Тёмная", "Dark"), Appearance::Dark),
            ],
            Preview::Scheme,
            |values, selected| values.appearance = selected,
        );
        let accent = preview_choice(
            state,
            &preview_context,
            ("accent-mode", tr!("Акцентный цвет", "Accent Color")),
            &[
                (tr!("Системный", "System"), AccentMode::System),
                (tr!("По обложке", "From Artwork"), AccentMode::Adaptive),
                (tr!("Свой цвет", "Custom Color"), AccentMode::Custom),
            ],
            Preview::Accent,
            |values, selected| values.personalization.accent_mode = selected,
        );
        appearance.add(&scheme.row);
        appearance.add(&accent.row);
        let color_row = gtk::Box::new(gtk::Orientation::Vertical, 6);
        color_row.add_css_class("karin-preference-choice");
        let custom_title = gtk::Label::builder()
            .label(tr!("Свой акцент", "Custom Accent"))
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        color_row.append(&custom_title);
        color_row.set_widget_name("preferences-custom-accent-row");
        let color = gtk::ColorDialogButton::new(Some(
            gtk::ColorDialog::builder()
                .title(tr!("Акцентный цвет", "Accent Color"))
                .with_alpha(false)
                .modal(true)
                .build(),
        ));
        color.set_widget_name("preferences-custom-accent");
        color.set_valign(gtk::Align::Center);
        color.update_property(&[gtk::accessible::Property::Label(tr!(
            "Выбрать акцентный цвет",
            "Choose Accent Color"
        ))]);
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
        let mut preset_buttons = Vec::new();
        for (index, (name, value)) in PRESETS.into_iter().enumerate() {
            let name = name.get();
            let button = accent_preset(state, index, name, value);
            button.set_group(preset_buttons.first());
            preset_buttons.push(button);
        }
        // A small fixed grid keeps every control inside its measured group
        // when the previously hidden palette is shown on GTK 4.14.
        const COLUMNS: i32 = 4;
        let colors = gtk::Grid::builder()
            .halign(gtk::Align::Start)
            .column_homogeneous(true)
            .column_spacing(4)
            .row_spacing(4)
            .build();
        for (index, button) in preset_buttons.iter().enumerate() {
            let index = index as i32;
            colors.attach(button, index % COLUMNS, index / COLUMNS, 1, 1);
        }
        let index = preset_buttons.len() as i32;
        colors.attach(&color, index % COLUMNS, index / COLUMNS, 1, 1);
        color_row.append(&colors);
        appearance.add(&color_row);
        page.add("interface-style", styles);

        let layout = group(&mut page, "layout", tr!("Компоновка", "Layout"));
        let navigation = preview_choice(
            state,
            &preview_context,
            (
                "navigation-position",
                tr!("Где расположить навигацию", "Navigation Position"),
            ),
            &[
                (tr!("Сверху", "Top"), NavigationPosition::Top),
                (tr!("Слева", "Left"), NavigationPosition::Left),
                (tr!("Справа", "Right"), NavigationPosition::Right),
            ],
            Preview::Navigation,
            |values, selected| values.personalization.navigation_position = selected,
        );
        let labels = preview_choice(
            state,
            &preview_context,
            (
                "navigation-presentation",
                tr!("Отображение навигации", "Navigation Labels"),
            ),
            &[
                (
                    tr!("Автоматически", "Automatic"),
                    NavigationPresentation::Auto,
                ),
                (
                    tr!("Только значки", "Icons Only"),
                    NavigationPresentation::Icons,
                ),
                (
                    tr!("Значки и подписи", "Icons and Labels"),
                    NavigationPresentation::Labels,
                ),
            ],
            Preview::NavigationPresentation,
            |values, selected| values.personalization.navigation_presentation = selected,
        );
        let info = preview_choice(
            state,
            &preview_context,
            (
                "info-panel-position",
                tr!("Информационная панель", "Information Panel"),
            ),
            &[
                (tr!("Справа", "Right"), InfoPanelPosition::Right),
                (tr!("Слева", "Left"), InfoPanelPosition::Left),
            ],
            Preview::Info,
            |values, selected| values.personalization.info_panel_position = selected,
        );
        let footer = preview_choice(
            state,
            &preview_context,
            ("player-bar-layout", tr!("Нижний плеер", "Bottom Player")),
            &[
                (tr!("Стандартный", "Standard"), PlayerBarLayout::Standard),
                (tr!("Компактный", "Compact"), PlayerBarLayout::Compact),
            ],
            Preview::Footer,
            |values, selected| values.personalization.player_bar_layout = selected,
        );
        let density = preview_choice(
            state,
            &preview_context,
            (
                "interface-density",
                tr!("Плотность интерфейса", "Interface Density"),
            ),
            &[
                (tr!("Стандартная", "Standard"), InterfaceDensity::Standard),
                (tr!("Компактная", "Compact"), InterfaceDensity::Compact),
            ],
            Preview::Density,
            |values, selected| values.personalization.interface_density = selected,
        );

        for choice in [&navigation, &labels, &info, &footer, &density] {
            layout.add(&choice.row);
        }

        let player = group(
            &mut page,
            "now-playing",
            tr!("Сейчас играет", "Now Playing"),
        );
        let player_controls = gtk::Box::new(gtk::Orientation::Vertical, 12);
        player_controls.set_widget_name("preferences-now-playing-controls");
        // PreferencesGroup puts PreferencesRows in a separate list above
        // ordinary children. Keep this section in one ordered container.
        player.add(&player_controls);
        let background = preview_choice(
            state,
            &preview_context,
            ("now-playing-background", tr!("Фон", "Background")),
            &[
                (tr!("Системный", "System"), NowPlayingBackground::System),
                (
                    tr!("Градиент по обложке", "Artwork Gradient"),
                    NowPlayingBackground::Gradient,
                ),
                (
                    tr!("Мягкое свечение", "Soft Glow"),
                    NowPlayingBackground::Glow,
                ),
                (
                    tr!("Цвета обложки", "Artwork Colors"),
                    NowPlayingBackground::Atmosphere,
                ),
            ],
            Preview::Background,
            |values, selected| values.personalization.now_playing_background = selected,
        );
        player_controls.append(&background.row);
        let visualization = TextChoice::new(
            state,
            (
                "now-playing-visualization",
                "visualization",
                tr!("Визуализация звука", "Audio Visualization"),
            ),
            [
                ("off", tr!("Выключена", "Off"), NowPlayingVisualization::Off),
                (
                    "wave",
                    tr!("Световая волна", "Light Wave"),
                    NowPlayingVisualization::Wave,
                ),
                (
                    "spectrum",
                    tr!("Спектр", "Spectrum"),
                    NowPlayingVisualization::Spectrum,
                ),
            ],
            |values, selected| values.personalization.now_playing_visualization = selected,
        );
        player_controls.append(&visualization.row);
        let mini_visualization = adw::SwitchRow::builder()
            .title(tr!(
                "Показывать спектр в Karin Mini",
                "Show Spectrum in Karin Mini"
            ))
            .title_lines(0)
            .use_markup(false)
            .build();
        mini_visualization.set_widget_name("preferences-mini-visualization");
        mini_visualization.connect_active_notify({
            let state = Rc::clone(state);
            move |row| {
                state.change(|values| {
                    values.personalization.mini_player_visualization = row.is_active()
                });
            }
        });
        let mini_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        mini_list.append(&mini_visualization);
        player_controls.append(&mini_list);
        let now_playing = preview_choice(
            state,
            &preview_context,
            (
                "now-playing-layout",
                tr!("Размещение разделов", "Section Layout"),
            ),
            &[
                (tr!("Автоматически", "Automatic"), NowPlayingLayout::Auto),
                (
                    tr!("Один раздел", "One Section"),
                    NowPlayingLayout::Vertical,
                ),
            ],
            Preview::NowPlaying,
            |values, selected| values.personalization.now_playing_layout = selected,
        );

        player_controls.append(&now_playing.row);

        let restore = group(&mut page, "restore", tr!("Восстановление", "Reset"));
        let reset = gtk::Button::with_label(tr!(
            "Восстановить стандартное оформление",
            "Restore Default Appearance"
        ));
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
            preset_buttons,
            navigation,
            labels,
            info,
            footer,
            density,
            visualization,
            mini_visualization,
            background,
            now_playing,
            preview_context,
            reset,
        }
    }

    pub(super) fn render(&self, values: &Preferences, ready: bool) {
        let design = values.personalization;
        let preview_changed = self.preview_context.replace(design) != design;
        let mode = design.now_playing_visualization;
        self.visualization.render(mode, ready);
        self.mini_visualization
            .set_active(design.mini_player_visualization);
        self.mini_visualization
            .set_sensitive(ready && mode != NowPlayingVisualization::Off);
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
        for (button, (_, color)) in self.preset_buttons.iter().zip(PRESETS) {
            button.set_active(color == design.custom_accent);
        }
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
    #[cfg(test)]
    pub(super) fn preset(&self, index: usize) -> &gtk::ToggleButton {
        &self.preset_buttons[index]
    }
}

fn group(page: &mut Page, name: &'static str, title: &str) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(title).build();
    page.add(name, &group);
    group
}

struct TextChoice<T, const N: usize> {
    row: gtk::Box,
    options: [(gtk::ToggleButton, T); N],
}

impl<T: Copy + PartialEq + 'static, const N: usize> TextChoice<T, N> {
    fn new(
        state: &Rc<State>,
        (name, option_prefix, title): (&str, &str, &str),
        choices: [(&str, &str, T); N],
        changed: fn(&mut Preferences, T),
    ) -> Self {
        let row = gtk::Box::new(gtk::Orientation::Vertical, 6);
        row.set_widget_name(&format!("preferences-{name}"));
        row.add_css_class("karin-preference-choice");
        row.append(
            &gtk::Label::builder()
                .label(title)
                .xalign(0.0)
                .wrap(true)
                .css_classes(["heading"])
                .build(),
        );
        let buttons = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .max_children_per_line(N as u32)
            .column_spacing(6)
            .row_spacing(6)
            .build();
        let options = choices.map(|(name, label, value)| {
            let button = gtk::ToggleButton::with_label(label);
            button.set_widget_name(&format!("preferences-{option_prefix}-{name}"));
            button.add_css_class("karin-preference-option");
            let state = Rc::clone(state);
            button.connect_toggled(move |button| {
                if button.is_active() {
                    state.change(|values| changed(values, value));
                }
            });
            buttons.append(
                &gtk::FlowBoxChild::builder()
                    .focusable(false)
                    .child(&button)
                    .build(),
            );
            (button, value)
        });
        if let Some((first, rest)) = options.split_first() {
            for (button, _) in rest {
                button.set_group(Some(&first.0));
            }
        }
        row.append(&buttons);
        Self { row, options }
    }

    fn render(&self, selected: T, ready: bool) {
        self.row.set_sensitive(ready);
        self.button(selected).set_active(true);
    }

    fn button(&self, value: T) -> &gtk::ToggleButton {
        &self
            .options
            .iter()
            .find(|(_, option)| *option == value)
            .expect("every supported value has a settings choice")
            .0
    }
}

pub(super) struct PreviewChoice {
    pub(super) row: gtk::Box,
    options: Vec<PreviewOption>,
}

struct PreviewOption {
    button: gtk::ToggleButton,
    artwork: gtk::DrawingArea,
}

impl PreviewChoice {
    pub(super) fn set_selected(&self, selected: u32) {
        self.options[selected as usize].button.set_active(true);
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
    (name, title): (&str, &str),
    choices: &[(&'static str, T)],
    preview: fn(T) -> Preview,
    changed: fn(&mut Preferences, T),
) -> PreviewChoice {
    let row = gtk::Box::new(gtk::Orientation::Vertical, 6);
    row.add_css_class("karin-preference-choice");
    let title_label = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["heading"])
        .build();
    row.append(&title_label);
    let name = format!("preferences-{name}");
    row.set_widget_name(&name);
    let cards = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .max_children_per_line(choices.len() as u32)
        .column_spacing(6)
        .row_spacing(6)
        .build();
    row.append(&cards);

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
            .max_width_chars(if choices.len() == 4 { 11 } else { 14 })
            .height_request(if choices.len() == 4 { 32 } else { -1 })
            .justify(gtk::Justification::Center)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 3);
        content.append(&artwork);
        content.append(&caption);
        let hint = match example {
            Preview::NavigationPresentation(NavigationPresentation::Auto) => {
                Some(tr!("По ширине окна", "Fit to Window"))
            }
            Preview::NowPlaying(NowPlayingLayout::Auto) => Some(tr!(
                "Боковая панель в широком окне",
                "Side Panel in Wide Windows"
            )),
            Preview::NowPlaying(NowPlayingLayout::Vertical) => Some(tr!(
                "Текущий раздел на всю ширину",
                "Full-Width Active Section"
            )),
            _ => None,
        };
        if let Some(hint) = hint {
            button.set_tooltip_text(Some(hint));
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
            move |button| {
                let active = button.is_active();
                mark.set_visible(active);
                if active {
                    state.change(|values| changed(values, value));
                }
            }
        });
        let card = gtk::FlowBoxChild::builder()
            .focusable(false)
            .child(&button)
            .build();
        cards.append(&card);
        options.push(PreviewOption { button, artwork });
    }
    PreviewChoice { row, options }
}

fn accent_preset(
    state: &Rc<State>,
    index: usize,
    name: &'static str,
    color: AccentColor,
) -> gtk::ToggleButton {
    let button = gtk::ToggleButton::new();
    button.set_widget_name(&format!("preferences-accent-preset-{index}"));
    button.add_css_class("karin-preference-swatch");
    button.set_tooltip_text(Some(name));
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    let [red, green, blue] = color.channels().map(|channel| f64::from(channel) / 255.0);
    let swatch = gtk::DrawingArea::builder()
        .content_width(18)
        .content_height(18)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .can_target(false)
        .build();
    swatch.set_draw_func(move |_, cr, width, height| {
        cr.set_source_rgb(red, green, blue);
        cr.arc(
            f64::from(width) / 2.0,
            f64::from(height) / 2.0,
            7.5,
            0.0,
            std::f64::consts::TAU,
        );
        let _ = cr.fill();
    });
    button.set_child(Some(&swatch));
    button.connect_toggled({
        let state = Rc::clone(state);
        move |button| {
            if button.is_active() {
                state.change(|values| values.personalization.custom_accent = color);
            }
        }
    });
    button
}
