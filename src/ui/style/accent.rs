// SPDX-License-Identifier: GPL-3.0-or-later
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::{
    artwork::ArtworkPalette,
    settings::{AccentColor, AccentMode},
};

const CSS: &str = include_str!("../../../resources/styles/accent.css");
const BLACK: AccentColor = AccentColor::new(0, 0, 0);
const WHITE: AccentColor = AccentColor::new(255, 255, 255);
const LIGHT_SURFACE: AccentColor = AccentColor::new(230, 230, 230);
const DARK_SURFACE: AccentColor = AccentColor::new(68, 68, 68);
// The backdrop tint bounds include the extremes of the normal player surface.
const LIGHT_BACKDROP: AccentColor = AccentColor::new(180, 180, 180);
const DARK_BACKDROP: AccentColor = AccentColor::new(110, 110, 110);

pub(in crate::ui) struct AccentPresentation(Rc<WindowAccent>);

struct WindowAccent {
    scope: String,
    manager: adw::StyleManager,
    displays: RefCell<Vec<gdk::Display>>,
    requested: Cell<Option<AccentColor>>,
    applied: Cell<Option<WindowColors>>,
    provider: RefCell<Option<gtk::CssProvider>>,
    handlers: RefCell<Vec<glib::SignalHandlerId>>,
}

impl AccentPresentation {
    pub(in crate::ui) fn new(window: &adw::ApplicationWindow) -> Self {
        static NEXT_SCOPE: AtomicU64 = AtomicU64::new(1);
        let display = gtk::prelude::WidgetExt::display(window);
        let scope = format!(
            "karin-accent-{}",
            NEXT_SCOPE.fetch_add(1, Ordering::Relaxed)
        );
        window.add_css_class(&scope);
        let state = Rc::new(WindowAccent {
            scope,
            manager: adw::StyleManager::for_display(&display),
            displays: RefCell::new(vec![display]),
            requested: Cell::new(None),
            applied: Cell::new(None),
            provider: RefCell::new(None),
            handlers: RefCell::new(Vec::new()),
        });
        let weak = Rc::downgrade(&state);
        let dark = state.manager.connect_dark_notify(move |_| {
            if let Some(state) = weak.upgrade() {
                state.render();
            }
        });
        let weak = Rc::downgrade(&state);
        let contrast = state.manager.connect_high_contrast_notify(move |_| {
            if let Some(state) = weak.upgrade() {
                state.render();
            }
        });
        state.handlers.replace(vec![dark, contrast]);
        Self(state)
    }

    pub(in crate::ui) fn attach_mini(&self, window: &adw::ApplicationWindow) {
        window.add_css_class(&self.0.scope);
        let display = gtk::prelude::WidgetExt::display(window);
        let mut displays = self.0.displays.borrow_mut();
        if displays.contains(&display) {
            return;
        }
        if let Some(provider) = self.0.provider.borrow().as_ref() {
            install(&display, provider);
        }
        displays.push(display);
    }

    pub(in crate::ui) fn apply(
        &self,
        mode: AccentMode,
        custom: AccentColor,
        palette: Option<ArtworkPalette>,
    ) {
        let requested = match mode {
            AccentMode::System => None,
            AccentMode::Adaptive => palette.and_then(ArtworkPalette::accent),
            AccentMode::Custom => Some(custom),
        };
        if self.0.requested.replace(requested) != requested {
            self.0.render();
        }
    }
}

impl WindowAccent {
    fn render(&self) {
        let accent = self
            .requested
            .get()
            .filter(|_| !self.manager.is_high_contrast())
            .map(|color| WindowColors::new(color, self.manager.is_dark()));
        if self.applied.replace(accent) == accent {
            return;
        }
        let mut provider = self.provider.borrow_mut();
        if let Some(accent) = accent {
            let css = accent.css(&self.scope);
            if let Some(provider) = provider.as_ref() {
                provider.load_from_string(&css);
            } else {
                let scoped = gtk::CssProvider::new();
                scoped.load_from_string(&css);
                for display in self.displays.borrow().iter() {
                    install(display, &scoped);
                }
                *provider = Some(scoped);
            }
        } else if let Some(provider) = provider.take() {
            for display in self.displays.borrow().iter() {
                gtk::style_context_remove_provider_for_display(display, &provider);
            }
        }
    }
}

impl Drop for WindowAccent {
    fn drop(&mut self) {
        if let Some(provider) = self.provider.get_mut().take() {
            for display in self.displays.get_mut().iter() {
                gtk::style_context_remove_provider_for_display(display, &provider);
            }
        }
        for handler in self.handlers.get_mut().drain(..) {
            self.manager.disconnect(handler);
        }
    }
}

fn install(display: &gdk::Display, provider: &gtk::CssProvider) {
    gtk::style_context_add_provider_for_display(
        display,
        provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowColors {
    workspace: ResolvedAccent,
    player: ResolvedAccent,
}

impl WindowColors {
    fn new(color: AccentColor, dark: bool) -> Self {
        let (surface, backdrop, anchor) = if dark {
            (DARK_SURFACE, DARK_BACKDROP, WHITE)
        } else {
            (LIGHT_SURFACE, LIGHT_BACKDROP, BLACK)
        };
        Self {
            workspace: ResolvedAccent::new(color, anchor, surface, surface),
            player: ResolvedAccent::new(color, anchor, backdrop, surface),
        }
    }

    fn css(self, scope: &str) -> String {
        CSS.replace("KARIN_ACCENT_SCOPE", scope)
            .replace("KARIN_ACCENT_FILL", &hex(self.workspace.fill))
            .replace("KARIN_ACCENT_FOREGROUND", &hex(self.workspace.foreground))
            .replace("KARIN_ACCENT_INK", &hex(self.workspace.ink))
            .replace("KARIN_ACCENT_HOVER", &hex(self.workspace.hover))
            .replace("KARIN_PLAYER_FILL", &hex(self.player.fill))
            .replace("KARIN_PLAYER_FOREGROUND", &hex(self.player.foreground))
            .replace("KARIN_PLAYER_INK", &hex(self.player.ink))
            .replace("KARIN_PLAYER_HOVER", &hex(self.player.hover))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResolvedAccent {
    fill: AccentColor,
    foreground: AccentColor,
    ink: AccentColor,
    hover: AccentColor,
}

impl ResolvedAccent {
    fn new(
        color: AccentColor,
        anchor: AccentColor,
        surface: AccentColor,
        selected_base: AccentColor,
    ) -> Self {
        let fill = ensure_contrast(color, anchor, &[surface], 3.0);
        let foreground = if contrast(fill, BLACK) >= contrast(fill, WHITE) {
            BLACK
        } else {
            WHITE
        };
        let tinted = mix(selected_base, fill, 20);
        let ink = ensure_contrast(color, anchor, &[surface, tinted], 4.5);
        let hover_candidate = mix(fill, if foreground == BLACK { WHITE } else { BLACK }, 10);
        let hover = if contrast(hover_candidate, surface) >= 3.0 {
            hover_candidate
        } else {
            fill
        };
        Self {
            fill,
            foreground,
            ink,
            hover,
        }
    }
}

fn hex(color: AccentColor) -> String {
    let [red, green, blue] = color.channels();
    format!("#{red:02x}{green:02x}{blue:02x}")
}

fn ensure_contrast(
    color: AccentColor,
    anchor: AccentColor,
    surfaces: &[AccentColor],
    ratio: f64,
) -> AccentColor {
    (0..=100)
        .step_by(2)
        .map(|percent| mix(color, anchor, percent))
        .find(|color| {
            surfaces
                .iter()
                .all(|surface| contrast(*color, *surface) >= ratio)
        })
        .unwrap_or(anchor)
}

fn mix(color: AccentColor, target: AccentColor, percent: u16) -> AccentColor {
    let source = color.channels();
    let target = target.channels();
    let [red, green, blue] = std::array::from_fn(|i| {
        let amount = u16::from(source[i]) * (100 - percent) + u16::from(target[i]) * percent;
        ((amount + 50) / 100) as u8
    });
    AccentColor::new(red, green, blue)
}

fn contrast(first: AccentColor, second: AccentColor) -> f64 {
    fn luminance(color: AccentColor) -> f64 {
        let [red, green, blue] = color.channels().map(|channel| {
            let srgb = f64::from(channel) / 255.0;
            if srgb <= 0.04045 {
                srgb / 12.92
            } else {
                ((srgb + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * red + 0.7152 * green + 0.0722 * blue
    }
    let (a, b) = (luminance(first), luminance(second));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_and_adaptive_colors_preserve_text_and_control_contrast() {
        for dark in [true, false] {
            let (surface, backdrop) = if dark {
                (DARK_SURFACE, DARK_BACKDROP)
            } else {
                (LIGHT_SURFACE, LIGHT_BACKDROP)
            };
            for red in (0..=255).step_by(51) {
                for green in (0..=255).step_by(51) {
                    for blue in (0..=255).step_by(51) {
                        let accent = WindowColors::new(AccentColor::new(red, green, blue), dark);
                        for (accent, background) in
                            [(accent.workspace, surface), (accent.player, backdrop)]
                        {
                            assert!(contrast(accent.fill, background) >= 3.0);
                            assert!(contrast(accent.hover, background) >= 3.0);
                            assert!(contrast(accent.fill, accent.foreground) >= 4.5);
                            assert!(contrast(accent.hover, accent.foreground) >= 4.5);
                            assert!(contrast(accent.ink, background) >= 4.5);
                            assert!(contrast(accent.ink, mix(surface, accent.fill, 20)) >= 4.5);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn style_only_addresses_the_window_and_explicit_controls() {
        let css = WindowColors::new(AccentColor::new(192, 45, 74), false).css("karin-accent-42");
        assert!(!css.contains("KARIN_ACCENT"));
        assert!(!css.contains("KARIN_PLAYER"));
        assert!(css.contains(".karin-accent-42 #music-play:not(:disabled)"));
        assert!(!css.contains("@define-color"));
    }
}
