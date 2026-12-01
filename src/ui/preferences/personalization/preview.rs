// SPDX-License-Identifier: GPL-3.0-or-later

use std::{cell::Cell, f64::consts::TAU, rc::Rc};

use adw::prelude::*;
use gtk::cairo::{Context, LinearGradient, RadialGradient};

use crate::settings::{
    AccentColor, AccentMode, Appearance, InfoPanelPosition, InterfaceDensity, NavigationPosition,
    NavigationPresentation, NowPlayingBackground, NowPlayingLayout, Personalization,
    PlayerBarLayout,
};

type Color = [f64; 3];

const BLUE: Color = rgb(0x3584e4);
const PURPLE: Color = rgb(0x8957b0);
const CORAL: Color = rgb(0xd07f7d);
const TEAL: Color = rgb(0x349d93);
const WIDTH: f64 = 150.0;
const HEIGHT: f64 = 86.0;
const FRAME: Rect = Rect::new(1.0, 1.0, WIDTH - 2.0, HEIGHT - 2.0);

#[derive(Clone, Copy)]
pub(super) enum Preview {
    Scheme(Appearance),
    Accent(AccentMode),
    Navigation(NavigationPosition),
    NavigationPresentation(NavigationPresentation),
    Info(InfoPanelPosition),
    Footer(PlayerBarLayout),
    Density(InterfaceDensity),
    Background(NowPlayingBackground),
    NowPlaying(NowPlayingLayout),
}

pub(super) fn artwork(preview: Preview, context: Rc<Cell<Personalization>>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(112)
        .content_height(76)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .hexpand(true)
        .can_target(false)
        .build();
    area.add_css_class("karin-preference-preview");
    area.set_draw_func(move |area, cr, width, height| {
        let scale = (f64::from(width) / WIDTH).min(f64::from(height) / HEIGHT);
        cr.translate(
            (f64::from(width) - WIDTH * scale) / 2.0,
            (f64::from(height) - HEIGHT * scale) / 2.0,
        );
        cr.scale(scale, scale);

        let manager = adw::StyleManager::for_display(&area.display());
        let dark = manager.is_dark();
        let high_contrast = manager.is_high_contrast();
        let mut current = Palette::for_scheme(dark, high_contrast);
        if !high_contrast {
            current.base =
                named_color(area, "window_bg_color", current.base).unwrap_or(current.base);
            current.chrome =
                named_color(area, "headerbar_bg_color", current.base).unwrap_or(current.chrome);
            current.surface =
                named_color(area, "card_bg_color", current.base).unwrap_or(current.surface);
            current.ink = named_color(area, "window_fg_color", current.base).unwrap_or(current.ink);
        }
        // Use the computed foreground so a system accent change invalidates
        // the cached drawing on every visible card.
        current.system_accent = blend_rgba(current.base, area.color());
        let values = context.get();
        let scheme = |destination_dark| {
            let palette = if destination_dark == dark {
                current
            } else {
                Palette {
                    system_accent: current.system_accent,
                    ..Palette::for_scheme(destination_dark, high_contrast)
                }
            };
            palette.with_accent(accent_for(
                palette,
                values.accent_mode,
                values.custom_accent,
            ))
        };
        let workspace = Workspace::new(values);
        let accent = accent_for(current, values.accent_mode, values.custom_accent);
        let theme = current.with_accent(accent);
        let painter = Painter(cr);

        match preview {
            Preview::Scheme(Appearance::System) => painter.pair(|variant| {
                let palette = scheme(variant);
                painter.workspace(palette, workspace);
            }),
            Preview::Scheme(Appearance::Light) => painter.workspace(scheme(false), workspace),
            Preview::Scheme(Appearance::Dark) => painter.workspace(scheme(true), workspace),
            Preview::Accent(AccentMode::Adaptive) => painter.pair(|variant| {
                let color = if variant { CORAL } else { PURPLE };
                painter.workspace(
                    current.with_accent(color),
                    Workspace {
                        cover: color,
                        ..workspace
                    },
                );
            }),
            Preview::Accent(mode) => painter.workspace(
                current.with_accent(accent_for(current, mode, values.custom_accent)),
                workspace,
            ),
            Preview::Navigation(position) => painter.workspace(
                theme,
                Workspace {
                    navigation: position,
                    highlight: Region::Navigation,
                    ..workspace
                },
            ),
            Preview::NavigationPresentation(NavigationPresentation::Auto) => {
                painter.pair(|variant| {
                    painter.workspace(
                        theme,
                        Workspace {
                            labels: !variant,
                            highlight: Region::Navigation,
                            ..workspace
                        },
                    );
                })
            }
            Preview::NavigationPresentation(presentation) => painter.workspace(
                theme,
                Workspace {
                    labels: presentation == NavigationPresentation::Labels,
                    highlight: Region::Navigation,
                    ..workspace
                },
            ),
            Preview::Info(position) => painter.workspace(
                theme,
                Workspace {
                    info: position,
                    highlight: Region::Info,
                    ..workspace
                },
            ),
            Preview::Footer(footer) => painter.workspace(
                theme,
                Workspace {
                    footer,
                    highlight: Region::Player,
                    ..workspace
                },
            ),
            Preview::Density(density) => painter.workspace(
                theme,
                Workspace {
                    density,
                    highlight: Region::Tracks,
                    ..workspace
                },
            ),
            Preview::Background(mode) => painter.now_playing(
                theme,
                mode,
                values.now_playing_layout == NowPlayingLayout::Horizontal,
            ),
            Preview::NowPlaying(NowPlayingLayout::Auto) => painter.pair(|variant| {
                painter.now_playing(theme, values.now_playing_background, variant);
            }),
            Preview::NowPlaying(layout) => painter.now_playing(
                theme,
                values.now_playing_background,
                layout == NowPlayingLayout::Horizontal,
            ),
        }
    });
    area
}

fn accent_for(palette: Palette, mode: AccentMode, custom: AccentColor) -> Color {
    match mode {
        AccentMode::System => palette.system_accent,
        AccentMode::Adaptive => PURPLE,
        AccentMode::Custom => custom.channels().map(|channel| f64::from(channel) / 255.0),
    }
}

#[allow(deprecated)] // Required GTK 4.14 lacks a replacement for named color lookup.
fn named_color(area: &gtk::DrawingArea, name: &str, background: Color) -> Option<Color> {
    area.style_context()
        .lookup_color(name)
        .map(|rgba| blend_rgba(background, rgba))
}

fn blend_rgba(background: Color, rgba: gtk::gdk::RGBA) -> Color {
    let color = [rgba.red(), rgba.green(), rgba.blue()].map(f64::from);
    mix(background, color, f64::from(rgba.alpha()))
}

#[derive(Clone, Copy)]
struct Palette {
    base: Color,
    chrome: Color,
    surface: Color,
    ink: Color,
    system_accent: Color,
    accent: Color,
    high_contrast: bool,
}

impl Palette {
    fn for_scheme(dark: bool, high_contrast: bool) -> Self {
        let (base, chrome, surface, ink) = match (dark, high_contrast) {
            (false, false) => (rgb(0xfafafa), rgb(0xf0f0f0), rgb(0xe9e9eb), rgb(0x242429)),
            (true, false) => (rgb(0x1e1e21), rgb(0x252528), rgb(0x303036), rgb(0xf5f5f7)),
            (false, true) => (rgb(0xffffff), rgb(0xefeff1), rgb(0xe5e5e8), rgb(0x151517)),
            (true, true) => (rgb(0x111113), rgb(0x212123), rgb(0x303035), rgb(0xffffff)),
        };
        Self {
            base,
            chrome,
            surface,
            ink,
            system_accent: BLUE,
            accent: BLUE,
            high_contrast,
        }
    }

    fn with_accent(self, accent: Color) -> Self {
        Self {
            accent: if self.high_contrast {
                self.system_accent
            } else {
                accent
            },
            ..self
        }
    }

    fn subtle(self) -> Color {
        mix(
            self.surface,
            self.ink,
            if self.high_contrast { 0.62 } else { 0.43 },
        )
    }

    fn border(self) -> Color {
        mix(
            self.base,
            self.ink,
            if self.high_contrast { 0.68 } else { 0.24 },
        )
    }

    fn highlight(self) -> Color {
        mix(
            self.chrome,
            self.accent,
            if self.high_contrast { 0.33 } else { 0.19 },
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Region {
    None,
    Navigation,
    Info,
    Player,
    Tracks,
}

#[derive(Clone, Copy)]
struct Workspace {
    navigation: NavigationPosition,
    labels: bool,
    info: InfoPanelPosition,
    footer: PlayerBarLayout,
    density: InterfaceDensity,
    cover: Color,
    highlight: Region,
}

impl Workspace {
    fn new(values: Personalization) -> Self {
        Self {
            navigation: values.navigation_position,
            labels: values.navigation_presentation != NavigationPresentation::Icons,
            info: values.info_panel_position,
            footer: values.player_bar_layout,
            density: values.interface_density,
            cover: PURPLE,
            highlight: Region::None,
        }
    }
}

struct Painter<'a>(&'a Context);

impl Painter<'_> {
    fn pair(&self, mut draw: impl FnMut(bool)) {
        const SCALE: f64 = 0.47;
        let y = (HEIGHT - HEIGHT * SCALE) / 2.0;
        for (index, right) in [false, true].into_iter().enumerate() {
            let _ = self.0.save();
            self.0.translate(2.0 + index as f64 * 75.0, y);
            self.0.scale(SCALE, SCALE);
            draw(right);
            let _ = self.0.restore();
        }
    }

    fn frame(&self, palette: Palette, paint: impl FnOnce()) {
        let _ = self.0.save();
        path(self.0, FRAME, 6.0);
        self.0.clip();
        self.fill(FRAME, 0.0, palette.base);
        paint();
        let _ = self.0.restore();
        self.outline(FRAME, 6.0, palette.border(), 1.0);
    }

    fn workspace(&self, palette: Palette, layout: Workspace) {
        self.frame(palette, || {
            let header = Rect::new(1.0, 1.0, 148.0, 14.0);
            let footer_height = match layout.footer {
                PlayerBarLayout::Standard => 16.0,
                PlayerBarLayout::Compact => 10.0,
            };
            let footer = Rect::new(1.0, FRAME.bottom() - footer_height, 148.0, footer_height);
            let mut content = Rect::new(1.0, header.bottom(), 148.0, footer.y - header.bottom());
            self.header(header, palette);
            let rail = match layout.navigation {
                NavigationPosition::Top => Rect::new(40.0, 3.0, 70.0, 10.0),
                NavigationPosition::Left => {
                    content.take_left(if layout.labels { 29.0 } else { 15.0 })
                }
                NavigationPosition::Right => {
                    content.take_right(if layout.labels { 29.0 } else { 15.0 })
                }
            };
            self.navigation(rail, palette, layout);
            let pane = match layout.info {
                InfoPanelPosition::Left => content.take_left(30.0),
                InfoPanelPosition::Right => content.take_right(30.0),
            };
            self.info_panel(pane, palette, layout);
            let work = content.inset(4.0);
            if layout.highlight == Region::Tracks {
                self.tracks(work, palette, layout.density);
            } else {
                self.home(work, palette, layout.cover);
            }
            self.player_bar(footer, palette, layout);
        });
    }

    fn header(&self, area: Rect, palette: Palette) {
        self.fill(area, 0.0, palette.chrome);
        for (index, height) in [3.0, 6.0, 8.0, 5.0, 3.0].into_iter().enumerate() {
            self.fill(
                Rect::new(
                    6.0 + index as f64 * 1.45,
                    area.center_y() - height / 2.0,
                    0.95,
                    height,
                ),
                0.45,
                PURPLE,
            );
        }
        self.line(20.0, area.center_y() - 0.7, 8.0, 1.4, palette.subtle());
        for index in 0..3 {
            self.dot(
                area.right() - 6.0 - f64::from(index) * 5.1,
                area.center_y(),
                1.5,
                palette.subtle(),
            );
        }
    }

    fn navigation(&self, area: Rect, palette: Palette, layout: Workspace) {
        let top = layout.navigation == NavigationPosition::Top;
        let highlighted = layout.highlight == Region::Navigation;
        if highlighted {
            let bounds = area.inset(if top { 0.2 } else { 1.0 });
            self.fill(bounds, 2.0, palette.highlight());
            self.outline(bounds, 2.0, palette.accent, 0.9);
        } else if !top {
            self.fill(area, 0.0, palette.chrome);
        }
        for index in 0..4 {
            let index_f = f64::from(index);
            let label_width = if layout.labels {
                8.0 + f64::from(index % 3) * 2.0
            } else {
                0.0
            };
            let x = if top {
                let stride = if layout.labels { 16.0 } else { 10.5 };
                area.center_x() - stride * 1.85 + index_f * stride
            } else if layout.labels {
                area.x + 5.5
            } else {
                area.center_x()
            };
            let y = if top {
                area.center_y()
            } else {
                area.y + 7.0 + index_f * 8.0
            };
            let color = if index == 0 {
                palette.ink
            } else {
                palette.subtle()
            };
            if index == 0 {
                self.fill(
                    Rect::new(x - 3.1, y - 2.7, if top { 14.0 } else { area.w - 6.0 }, 5.4),
                    1.6,
                    mix(palette.chrome, palette.accent, 0.32),
                );
            }
            self.nav_icon(index, x, y, color);
            if layout.labels {
                self.line(x + 3.2, y - 0.6, label_width, 1.1, color);
            }
        }
    }

    fn nav_icon(&self, index: i32, x: f64, y: f64, color: Color) {
        let cr = self.0;
        source(cr, color);
        cr.set_line_width(0.65);
        match index {
            0 => {
                cr.move_to(x - 1.65, y);
                cr.line_to(x, y - 1.4);
                cr.line_to(x + 1.65, y);
                cr.line_to(x + 1.3, y + 1.3);
                cr.line_to(x - 1.3, y + 1.3);
                cr.close_path();
            }
            1 => {
                cr.move_to(x, y + 1.4);
                cr.curve_to(x - 3.0, y - 0.5, x - 0.9, y - 2.4, x, y - 0.9);
                cr.curve_to(x + 0.9, y - 2.4, x + 3.0, y - 0.5, x, y + 1.4);
            }
            2 => {
                for offset in [-1.0, 0.0, 1.0] {
                    cr.move_to(x - 1.5, y + offset);
                    cr.line_to(x + 1.5 - offset * 0.4, y + offset);
                }
            }
            _ => {
                cr.arc(x - 0.35, y - 0.35, 1.0, 0.0, TAU);
                cr.move_to(x + 0.5, y + 0.5);
                cr.line_to(x + 1.45, y + 1.45);
            }
        }
        let _ = cr.stroke();
    }

    fn info_panel(&self, area: Rect, palette: Palette, layout: Workspace) {
        let area = area.inset(2.0);
        let highlighted = layout.highlight == Region::Info;
        self.fill(
            area,
            3.0,
            if highlighted {
                palette.highlight()
            } else {
                palette.chrome
            },
        );
        if highlighted {
            self.outline(area, 3.0, palette.accent, 0.9);
        }
        let mid = area.center_x();
        self.line(mid - 5.5, area.y + 4.0, 11.0, 1.3, palette.ink);
        self.cover(Rect::new(mid - 8.0, area.y + 8.0, 16.0, 16.0), layout.cover);
        self.line(mid - 7.0, area.y + 27.0, 14.0, 1.4, palette.ink);
        self.line(mid - 4.5, area.y + 30.0, 9.0, 1.0, palette.subtle());
        self.play(mid, area.y + 36.0, 2.2, palette);
        self.line(
            area.x + 3.0,
            area.y + 42.0,
            area.w - 6.0,
            0.6,
            palette.border(),
        );
        self.line(area.x + 3.0, area.y + 45.0, 13.0, 1.1, palette.subtle());
    }

    fn home(&self, area: Rect, palette: Palette, cover: Color) {
        let hero = Rect::new(area.x, area.y, area.w, area.h * 0.67);
        self.fill(hero, 3.8, mix(palette.chrome, palette.accent, 0.16));
        let cover_side = hero.h * 0.52;
        let mid = hero.center_x();
        self.cover(
            Rect::new(mid - cover_side / 2.0, hero.y + 3.5, cover_side, cover_side),
            cover,
        );
        self.line(mid - 10.0, hero.bottom() - 9.2, 20.0, 1.6, palette.ink);
        self.line(mid - 6.0, hero.bottom() - 5.9, 12.0, 1.0, palette.subtle());

        let rail_y = hero.bottom() + 4.0;
        self.line(area.x, rail_y, 28.0, 1.3, palette.ink);
        for index in 0..2 {
            self.dot(
                area.right() - 2.0 - f64::from(index) * 3.8,
                rail_y + 0.6,
                0.65,
                palette.subtle(),
            );
        }
        let width = (area.w - 9.0) / 4.0;
        for (index, color) in [palette.accent, PURPLE, TEAL, CORAL]
            .into_iter()
            .enumerate()
        {
            let x = area.x + index as f64 * (width + 3.0);
            self.fill(
                Rect::new(x, rail_y + 3.4, width, area.bottom() - rail_y - 3.4),
                2.2,
                mix(palette.surface, color, 0.17),
            );
            self.dot(x + 3.8, rail_y + 7.0, 1.3, color);
        }
    }

    fn tracks(&self, area: Rect, palette: Palette, density: InterfaceDensity) {
        self.line(area.x + 2.0, area.y + 1.0, 27.0, 1.6, palette.ink);
        let list = Rect::new(area.x, area.y + 6.0, area.w, area.h - 6.0);
        self.fill(list, 3.0, palette.highlight());
        self.outline(list, 3.0, palette.accent, 0.85);
        let compact = density == InterfaceDensity::Compact;
        let step = if compact { 7.6 } else { 11.4 };
        let cover = if compact { 4.8 } else { 6.6 };
        for index in 0..if compact { 5 } else { 3 } {
            let row = list.y + 2.6 + f64::from(index) * step;
            self.cover(
                Rect::new(list.x + 3.0, row, cover, cover),
                [PURPLE, TEAL, CORAL][index as usize % 3],
            );
            self.line(
                list.x + cover + 5.2,
                row + 0.9,
                list.w * 0.36,
                1.15,
                palette.ink,
            );
            self.line(
                list.x + cover + 5.2,
                row + 3.0,
                list.w * 0.24,
                0.8,
                palette.subtle(),
            );
            self.dot(list.right() - 5.0, row + 2.2, 0.85, palette.subtle());
        }
    }

    fn player_bar(&self, area: Rect, palette: Palette, layout: Workspace) {
        let highlighted = layout.highlight == Region::Player;
        self.fill(
            area,
            0.0,
            if highlighted {
                palette.highlight()
            } else {
                palette.chrome
            },
        );
        if highlighted {
            self.outline(area.inset(0.7), 2.0, palette.accent, 0.85);
        }
        let standard = layout.footer == PlayerBarLayout::Standard;
        let mid = area.center_x();
        let row = if standard {
            area.y + 5.7
        } else {
            area.center_y()
        };
        let cover_side = if standard { 7.5 } else { 5.4 };
        self.cover(
            Rect::new(
                5.0,
                area.center_y() - cover_side / 2.0,
                cover_side,
                cover_side,
            ),
            layout.cover,
        );
        self.line(
            6.8 + cover_side,
            area.center_y() - 1.5,
            15.0,
            1.2,
            palette.ink,
        );
        self.line(
            6.8 + cover_side,
            area.center_y() + 1.1,
            10.0,
            0.8,
            palette.subtle(),
        );
        self.transport(mid, row, if standard { 2.8 } else { 2.2 }, palette);
        if standard {
            self.progress(mid - 21.0, area.bottom() - 3.7, 42.0, palette);
        } else {
            self.progress(mid + 14.0, row - 0.45, 28.0, palette);
        }
        for index in 0..3 {
            self.dot(
                area.right() - 6.0 - f64::from(index) * 4.9,
                area.center_y(),
                0.9,
                palette.subtle(),
            );
        }
    }

    fn now_playing(&self, palette: Palette, mode: NowPlayingBackground, horizontal: bool) {
        self.frame(palette, || {
            let size = if horizontal { 39.0 } else { 37.0 };
            let cover = Rect::new(
                if horizontal {
                    24.0
                } else {
                    (WIDTH - size) / 2.0
                },
                if horizontal { 29.0 } else { 21.0 },
                size,
                size,
            );
            self.backdrop(palette, mode, cover);
            let mid = FRAME.center_x();
            self.nav_icon(3, 8.5, 7.0, palette.subtle());
            self.line(mid - 12.0, 5.2, 24.0, 1.7, palette.ink);
            self.line(mid - 7.0, 8.4, 14.0, 1.0, palette.subtle());
            self.fill(
                Rect::new(mid - 19.0, 12.0, 38.0, 5.8),
                2.9,
                mix(palette.chrome, palette.ink, 0.12),
            );
            self.fill(
                Rect::new(mid - 18.5, 12.5, 9.0, 4.8),
                2.4,
                mix(palette.chrome, palette.ink, 0.20),
            );
            for index in 0..4 {
                self.line(
                    mid - 16.0 + f64::from(index) * 9.0,
                    14.5,
                    4.5,
                    0.8,
                    palette.ink,
                );
            }
            for index in 0..3 {
                self.dot(
                    FRAME.right() - 6.0 - f64::from(index) * 5.1,
                    7.5,
                    1.35,
                    palette.subtle(),
                );
            }

            self.cover(cover, PURPLE);
            let (details_x, details_y, progress_width) = if horizontal {
                (99.5, 39.0, 39.0)
            } else {
                (cover.center_x(), cover.bottom() + 4.5, 40.0)
            };
            self.line(details_x - 12.0, details_y, 24.0, 2.1, palette.ink);
            self.line(
                details_x - 7.0,
                details_y + 4.0,
                14.0,
                1.1,
                palette.subtle(),
            );
            self.progress(
                details_x - progress_width / 2.0,
                details_y + 7.6,
                progress_width,
                palette,
            );
            self.transport(details_x, details_y + 14.0, 3.3, palette);
        });
    }

    fn backdrop(&self, palette: Palette, mode: NowPlayingBackground, cover: Rect) {
        if palette.high_contrast {
            return;
        }
        let base = palette.base;
        let wash = match mode {
            NowPlayingBackground::System | NowPlayingBackground::Glow => {
                mix(base, palette.system_accent, 0.14)
            }
            NowPlayingBackground::Gradient => mix(base, PURPLE, 0.54),
            NowPlayingBackground::Atmosphere => mix(base, PURPLE, 0.27),
        };
        let gradient = LinearGradient::new(0.0, 0.0, 25.0, 66.0);
        gradient.add_color_stop_rgb(0.0, wash[0], wash[1], wash[2]);
        gradient.add_color_stop_rgb(1.0, base[0], base[1], base[2]);
        self.pattern_fill(gradient);
        match mode {
            NowPlayingBackground::Glow => {
                self.glow(cover.center_x(), cover.center_y(), 48.0, PURPLE, 0.52)
            }
            NowPlayingBackground::Atmosphere => {
                self.glow(cover.center_x(), cover.center_y(), 50.0, PURPLE, 0.41);
                self.glow(
                    FRAME.right() - cover.center_x() + 15.0,
                    25.0,
                    50.0,
                    CORAL,
                    0.42,
                );
                self.glow(105.0, 83.0, 49.0, TEAL, 0.36);
            }
            NowPlayingBackground::System | NowPlayingBackground::Gradient => {}
        }
    }

    fn glow(&self, x: f64, y: f64, radius: f64, color: Color, strength: f64) {
        let [red, green, blue] = color;
        let gradient = RadialGradient::new(x, y, 0.0, x, y, radius);
        gradient.add_color_stop_rgba(0.0, red, green, blue, strength);
        gradient.add_color_stop_rgba(1.0, red, green, blue, 0.0);
        self.pattern_fill(gradient);
    }

    fn pattern_fill(&self, pattern: impl AsRef<gtk::cairo::Pattern>) {
        let cr = self.0;
        let _ = cr.set_source(pattern);
        let _ = cr.paint();
    }

    fn cover(&self, area: Rect, color: Color) {
        let cr = self.0;
        let _ = cr.save();
        path(cr, area, area.w * 0.095);
        cr.clip();
        self.fill(area, 0.0, mix(color, rgb(0x232335), 0.20));
        self.dot(
            area.x + area.w * 0.72,
            area.y + area.h * 0.28,
            area.w * 0.12,
            mix(color, rgb(0xffead5), 0.60),
        );
        for (height, lightness) in [(0.48, 0.18), (0.66, 0.38)] {
            source(cr, mix(color, rgb(0x19172c), lightness));
            cr.move_to(area.x, area.y + area.h * (height + 0.20));
            cr.curve_to(
                area.x + area.w * 0.28,
                area.y + area.h * height,
                area.x + area.w * 0.58,
                area.y + area.h * (height + 0.40),
                area.right(),
                area.y + area.h * height,
            );
            cr.line_to(area.right(), area.bottom());
            cr.line_to(area.x, area.bottom());
            cr.close_path();
            let _ = cr.fill();
        }
        let _ = cr.restore();
    }

    fn transport(&self, x: f64, y: f64, radius: f64, palette: Palette) {
        for direction in [-1.0, 1.0] {
            self.line(
                x + direction * radius * 2.4 - 1.1,
                y - 0.5,
                2.2,
                1.0,
                palette.subtle(),
            );
        }
        self.play(x, y, radius, palette);
    }

    fn play(&self, x: f64, y: f64, radius: f64, palette: Palette) {
        let accent = palette.accent;
        self.dot(x, y, radius, accent);
        let ink = if contrast(accent, rgb(0xffffff)) >= contrast(accent, rgb(0x101014)) {
            rgb(0xffffff)
        } else {
            rgb(0x101014)
        };
        source(self.0, ink);
        self.0.move_to(x - radius * 0.23, y - radius * 0.40);
        self.0.line_to(x + radius * 0.38, y);
        self.0.line_to(x - radius * 0.23, y + radius * 0.40);
        self.0.close_path();
        let _ = self.0.fill();
    }

    fn progress(&self, x: f64, y: f64, width: f64, palette: Palette) {
        self.line(x, y, width, 0.9, palette.border());
        self.line(x, y, width * 0.42, 0.9, palette.accent);
        self.dot(x + width * 0.42, y + 0.45, 1.0, palette.ink);
    }

    fn dot(&self, x: f64, y: f64, radius: f64, color: Color) {
        self.0.arc(x, y, radius, 0.0, TAU);
        source(self.0, color);
        let _ = self.0.fill();
    }

    fn line(&self, x: f64, y: f64, width: f64, height: f64, color: Color) {
        self.fill(Rect::new(x, y, width, height), height / 2.0, color);
    }

    fn fill(&self, rect: Rect, radius: f64, color: Color) {
        path(self.0, rect, radius);
        source(self.0, color);
        let _ = self.0.fill();
    }

    fn outline(&self, rect: Rect, radius: f64, color: Color, width: f64) {
        path(self.0, rect, radius);
        source(self.0, color);
        self.0.set_line_width(width);
        let _ = self.0.stroke();
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    fn right(self) -> f64 {
        self.x + self.w
    }

    fn bottom(self) -> f64 {
        self.y + self.h
    }

    fn center_x(self) -> f64 {
        self.x + self.w / 2.0
    }

    fn center_y(self) -> f64 {
        self.y + self.h / 2.0
    }

    fn inset(self, margin: f64) -> Self {
        Self::new(
            self.x + margin,
            self.y + margin,
            self.w - 2.0 * margin,
            self.h - 2.0 * margin,
        )
    }

    fn take_left(&mut self, width: f64) -> Self {
        let side = Self::new(self.x, self.y, width, self.h);
        self.x += width;
        self.w -= width;
        side
    }

    fn take_right(&mut self, width: f64) -> Self {
        self.w -= width;
        Self::new(self.right(), self.y, width, self.h)
    }
}

fn path(cr: &Context, area: Rect, radius: f64) {
    cr.new_path();
    if radius == 0.0 {
        cr.rectangle(area.x, area.y, area.w, area.h);
        return;
    }
    let quarter = TAU / 4.0;
    for (index, (x, y)) in [
        (area.right() - radius, area.y + radius),
        (area.right() - radius, area.bottom() - radius),
        (area.x + radius, area.bottom() - radius),
        (area.x + radius, area.y + radius),
    ]
    .into_iter()
    .enumerate()
    {
        let angle = index as f64 * quarter;
        cr.arc(x, y, radius, angle - quarter, angle);
    }
    cr.close_path();
}

fn source(cr: &Context, [red, green, blue]: Color) {
    cr.set_source_rgb(red, green, blue);
}

const fn rgb(value: u32) -> Color {
    [
        ((value >> 16) & 0xff) as f64 / 255.0,
        ((value >> 8) & 0xff) as f64 / 255.0,
        (value & 0xff) as f64 / 255.0,
    ]
}

fn mix(first: Color, second: Color, amount: f64) -> Color {
    std::array::from_fn(|index| first[index] * (1.0 - amount) + second[index] * amount)
}

fn contrast(first: Color, second: Color) -> f64 {
    fn luminance(color: Color) -> f64 {
        let [red, green, blue] = color.map(|channel| {
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * red + 0.7152 * green + 0.0722 * blue
    }

    let first = luminance(first);
    let second = luminance(second);
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}
