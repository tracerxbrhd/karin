// SPDX-License-Identifier: GPL-3.0-or-later

use std::{cell::Cell, f64::consts::TAU, rc::Rc};

use adw::prelude::*;
use gtk::cairo::{Context, LinearGradient, RadialGradient};

use crate::settings::{
    AccentMode, Appearance, InfoPanelPosition, InterfaceDensity, NavigationPosition,
    NavigationPresentation, NowPlayingBackground, NowPlayingLayout, Personalization,
    PlayerBarLayout,
};

type Color = [f64; 3];
type Rect = [f64; 4];

const WIDTH: f64 = 104.0;
const HEIGHT: f64 = 60.0;
const SWATCH: Rect = [12.0, 9.0, 80.0, 42.0];
const LIGHT: Color = rgb(0xf8f8fa);
const DARK: Color = rgb(0x252529);
const PURPLE: Color = rgb(0x9463c7);
const CORAL: Color = rgb(0xd87671);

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
        .content_width(98)
        .content_height(58)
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

        let palette = Palette::from_widget(area);
        match preview {
            Preview::Scheme(scheme) => draw_scheme(cr, palette, scheme),
            Preview::Accent(mode) => {
                let custom = context
                    .get()
                    .custom_accent
                    .channels()
                    .map(|value| f64::from(value) / 255.0);
                draw_accent(cr, palette, mode, custom);
            }
            Preview::Navigation(position) => {
                draw_edge(cr, palette, position, 9.0);
            }
            Preview::Info(position) => {
                let side = match position {
                    InfoPanelPosition::Left => NavigationPosition::Left,
                    InfoPanelPosition::Right => NavigationPosition::Right,
                };
                draw_edge(cr, palette, side, 22.0);
            }
            Preview::NavigationPresentation(presentation) => {
                draw_navigation(cr, palette, presentation)
            }
            Preview::Footer(layout) => draw_footer(cr, palette, layout),
            Preview::Density(density) => draw_density(cr, palette, density),
            Preview::Background(mode) => draw_background(cr, palette, mode),
            Preview::NowPlaying(layout) => draw_player(cr, palette, layout),
        }
    });
    area
}

#[derive(Clone, Copy)]
struct Palette {
    base: Color,
    foreground: Color,
    accent: Color,
    high_contrast: bool,
}

impl Palette {
    #[allow(deprecated)] // Required GTK 4.14 lacks a replacement for named color lookup.
    fn from_widget(area: &gtk::DrawingArea) -> Self {
        let manager = adw::StyleManager::for_display(&area.display());
        let (base, foreground) = if manager.is_dark() {
            (DARK, LIGHT)
        } else {
            (LIGHT, DARK)
        };
        let style = area.style_context();
        let base = style
            .lookup_color("window_bg_color")
            .map_or(base, |color| blend_rgba(base, color));
        let foreground = style
            .lookup_color("window_fg_color")
            .map_or(foreground, |color| blend_rgba(base, color));
        // The computed CSS foreground changes with the native accent, so GTK
        // invalidates visible snapshots when the desktop palette changes.
        let accent = blend_rgba(base, area.color());
        let high_contrast = manager.is_high_contrast();
        Self {
            base,
            foreground,
            accent,
            high_contrast,
        }
    }

    fn outline(self) -> Color {
        if self.high_contrast {
            self.foreground
        } else {
            mix(self.base, self.foreground, 0.53)
        }
    }

    fn marks(self) -> Color {
        if self.high_contrast {
            self.foreground
        } else {
            mix(self.accent, self.foreground, 0.25)
        }
    }
}

fn draw_scheme(cr: &Context, palette: Palette, scheme: Appearance) {
    match scheme {
        Appearance::System => {
            fill(cr, SWATCH, 7.0, LIGHT);
            with_clip(cr, SWATCH, |cr| {
                fill(cr, [52.0, 9.0, 40.0, 42.0], 0.0, DARK);
            });
        }
        Appearance::Light => fill(cr, SWATCH, 7.0, LIGHT),
        Appearance::Dark => fill(cr, SWATCH, 7.0, DARK),
    }
    stroke(cr, SWATCH, 7.0, palette.outline());
}

fn draw_accent(cr: &Context, palette: Palette, mode: AccentMode, custom: Color) {
    match mode {
        AccentMode::System => {
            fill(cr, [35.0, 13.0, 34.0, 34.0], 17.0, palette.accent);
            stroke(cr, [35.0, 13.0, 34.0, 34.0], 17.0, palette.outline());
        }
        AccentMode::Adaptive => {
            fill(cr, [24.0, 15.0, 30.0, 30.0], 15.0, PURPLE);
            stroke(cr, [24.0, 15.0, 30.0, 30.0], 15.0, palette.outline());
            fill(cr, [50.0, 15.0, 30.0, 30.0], 15.0, CORAL);
            stroke(cr, [50.0, 15.0, 30.0, 30.0], 15.0, palette.outline());
        }
        AccentMode::Custom => {
            fill(cr, [35.0, 13.0, 34.0, 34.0], 8.0, custom);
            stroke(cr, [35.0, 13.0, 34.0, 34.0], 8.0, palette.outline());
        }
    }
}

fn draw_edge(cr: &Context, palette: Palette, position: NavigationPosition, thickness: f64) {
    let edge = match position {
        NavigationPosition::Top => [16.0, 13.0, 72.0, thickness],
        NavigationPosition::Left => [16.0, 13.0, thickness, 34.0],
        NavigationPosition::Right => [88.0 - thickness, 13.0, thickness, 34.0],
    };
    fill(cr, edge, 2.0, palette.marks());
    stroke(cr, SWATCH, 7.0, palette.outline());
}

fn draw_navigation(cr: &Context, palette: Palette, presentation: NavigationPresentation) {
    stroke(cr, [10.0, 16.0, 84.0, 28.0], 7.0, palette.outline());
    let color = palette.marks();
    match presentation {
        NavigationPresentation::Auto => responsive_width(cr, color),
        NavigationPresentation::Icons => {
            for (index, x) in [30.0, 52.0, 74.0].into_iter().enumerate() {
                draw_symbol(cr, x, index, color);
            }
        }
        NavigationPresentation::Labels => {
            for (index, x) in [21.0, 47.0, 73.0].into_iter().enumerate() {
                draw_symbol(cr, x, index, color);
                fill(cr, [x + 7.0, 28.3, 10.0, 3.4], 1.7, color);
            }
        }
    }
}

fn draw_symbol(cr: &Context, x: f64, index: usize, color: Color) {
    match index {
        0 => fill(cr, [x - 4.5, 25.5, 9.0, 9.0], 4.5, color),
        1 => fill(cr, [x - 4.5, 25.5, 9.0, 9.0], 1.5, color),
        _ => {
            set_color(cr, color);
            cr.move_to(x, 24.7);
            cr.line_to(x + 5.3, 30.0);
            cr.line_to(x, 35.3);
            cr.line_to(x - 5.3, 30.0);
            cr.close_path();
            let _ = cr.fill();
        }
    }
}

fn draw_footer(cr: &Context, palette: Palette, layout: PlayerBarLayout) {
    let standard = layout == PlayerBarLayout::Standard;
    let (frame, track, control, progress) = if standard {
        (
            [9.0, 13.0, 86.0, 34.0],
            [17.0, 22.0, 14.0, 14.0],
            (54.0, 25.0),
            [37.0, 37.0, 34.0, 3.0],
        )
    } else {
        (
            [9.0, 20.0, 86.0, 20.0],
            [16.0, 25.0, 10.0, 10.0],
            (41.0, 30.0),
            [55.0, 28.5, 30.0, 3.0],
        )
    };
    stroke(cr, frame, 7.0, palette.outline());
    fill(cr, track, 3.0, palette.outline());
    play(cr, control.0, control.1, palette.marks());
    fill(cr, progress, 1.5, palette.outline());
}

fn draw_density(cr: &Context, palette: Palette, density: InterfaceDensity) {
    let rows: &[f64] = match density {
        InterfaceDensity::Standard => &[14.0, 27.0, 40.0],
        InterfaceDensity::Compact => &[13.0, 21.0, 29.0, 37.0, 45.0],
    };
    for &y in rows {
        fill(cr, [23.0, y, 58.0, 4.0], 2.0, palette.marks());
    }
}

fn draw_background(cr: &Context, palette: Palette, mode: NowPlayingBackground) {
    fill(cr, SWATCH, 7.0, palette.base);
    if !palette.high_contrast && mode != NowPlayingBackground::System {
        with_clip(cr, SWATCH, |cr| {
            if mode == NowPlayingBackground::Glow {
                let gradient = RadialGradient::new(52.0, 30.0, 0.0, 52.0, 30.0, 34.0);
                let [r, g, b] = PURPLE;
                gradient.add_color_stop_rgba(0.0, r, g, b, 0.77);
                gradient.add_color_stop_rgba(1.0, r, g, b, 0.0);
                let _ = cr.set_source(gradient);
            } else {
                let gradient = LinearGradient::new(13.0, 13.0, 89.0, 48.0);
                let [r, g, b] = mix(palette.base, PURPLE, 0.78);
                gradient.add_color_stop_rgb(0.0, r, g, b);
                let [r, g, b] = if mode == NowPlayingBackground::Atmosphere {
                    mix(palette.base, CORAL, 0.74)
                } else {
                    palette.base
                };
                gradient.add_color_stop_rgb(1.0, r, g, b);
                let _ = cr.set_source(gradient);
            }
            let _ = cr.paint();
        });
    }
    stroke(cr, SWATCH, 7.0, palette.outline());
    stroke(cr, [43.0, 21.0, 18.0, 18.0], 4.0, palette.foreground);
}

fn draw_player(cr: &Context, palette: Palette, layout: NowPlayingLayout) {
    stroke(cr, SWATCH, 7.0, palette.outline());
    let color = palette.marks();
    match layout {
        NowPlayingLayout::Auto => responsive_width(cr, color),
        NowPlayingLayout::Vertical => {
            fill(cr, [42.0, 13.0, 20.0, 20.0], 4.0, palette.outline());
            play(cr, 52.0, 42.0, color);
        }
        NowPlayingLayout::Horizontal => {
            fill(cr, [24.0, 17.0, 26.0, 26.0], 4.0, palette.outline());
            play(cr, 69.0, 30.0, color);
        }
    }
}

fn responsive_width(cr: &Context, color: Color) {
    set_color(cr, color);
    cr.move_to(27.0, 30.0);
    cr.line_to(77.0, 30.0);
    cr.move_to(34.0, 23.0);
    cr.line_to(27.0, 30.0);
    cr.line_to(34.0, 37.0);
    cr.move_to(70.0, 23.0);
    cr.line_to(77.0, 30.0);
    cr.line_to(70.0, 37.0);
    cr.set_line_width(2.6);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    let _ = cr.stroke();
}

fn play(cr: &Context, x: f64, y: f64, color: Color) {
    set_color(cr, color);
    cr.move_to(x - 3.1, y - 4.4);
    cr.line_to(x + 4.5, y);
    cr.line_to(x - 3.1, y + 4.4);
    cr.close_path();
    let _ = cr.fill();
}

fn with_clip(cr: &Context, rect: Rect, draw: impl FnOnce(&Context)) {
    let _ = cr.save();
    rounded_rect(cr, rect, 7.0);
    cr.clip();
    draw(cr);
    let _ = cr.restore();
}

fn fill(cr: &Context, rect: Rect, radius: f64, color: Color) {
    rounded_rect(cr, rect, radius);
    set_color(cr, color);
    let _ = cr.fill();
}

fn stroke(cr: &Context, rect: Rect, radius: f64, color: Color) {
    rounded_rect(cr, rect, radius);
    set_color(cr, color);
    cr.set_line_width(1.6);
    let _ = cr.stroke();
}

fn rounded_rect(cr: &Context, [x, y, width, height]: Rect, radius: f64) {
    if radius == 0.0 {
        cr.rectangle(x, y, width, height);
        return;
    }
    let quarter = TAU / 4.0;
    for (index, (cx, cy)) in [
        (x + width - radius, y + radius),
        (x + width - radius, y + height - radius),
        (x + radius, y + height - radius),
        (x + radius, y + radius),
    ]
    .into_iter()
    .enumerate()
    {
        let end = index as f64 * quarter;
        cr.arc(cx, cy, radius, end - quarter, end);
    }
    cr.close_path();
}

fn set_color(cr: &Context, [red, green, blue]: Color) {
    cr.set_source_rgb(red, green, blue);
}

const fn rgb(value: u32) -> Color {
    [
        ((value >> 16) & 0xff) as f64 / 255.0,
        ((value >> 8) & 0xff) as f64 / 255.0,
        (value & 0xff) as f64 / 255.0,
    ]
}

fn blend_rgba(background: Color, color: gtk::gdk::RGBA) -> Color {
    let foreground = [color.red(), color.green(), color.blue()].map(f64::from);
    mix(background, foreground, f64::from(color.alpha()))
}

fn mix(first: Color, second: Color, amount: f64) -> Color {
    std::array::from_fn(|index| first[index] * (1.0 - amount) + second[index] * amount)
}
