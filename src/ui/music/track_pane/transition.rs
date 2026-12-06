// SPDX-License-Identifier: GPL-3.0-or-later
//! A bounded, noninteractive image of the departing track information.

use crate::i18n::tr;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use gtk::{gdk, glib, graphene};

const MAX_HOLD: Duration = Duration::from_millis(360);
const FADE_MS: u32 = 160;

pub(super) struct Transition(Rc<Inner>);

struct Inner {
    viewport: gtk::ScrolledWindow,
    previous: gtk::Picture,
    spinner: gtk::Spinner,
    close: gtk::Button,
    style: adw::StyleManager,
    style_signal: RefCell<Option<glib::SignalHandlerId>>,
    settings_signal: RefCell<Option<glib::SignalHandlerId>>,
    generation: Cell<u64>,
    hold: RefCell<Option<glib::SourceId>>,
    fade: RefCell<Option<adw::TimedAnimation>>,
    pending_focus: RefCell<Option<glib::WeakRef<gtk::Widget>>>,
}

impl Transition {
    pub(super) fn mount(
        viewport: &gtk::ScrolledWindow,
        close: &gtk::Button,
    ) -> (gtk::Overlay, Self) {
        let surface = gtk::Overlay::new();
        surface.set_child(Some(viewport));
        let previous = gtk::Picture::new();
        previous.set_can_target(false);
        previous.set_accessible_role(gtk::AccessibleRole::Presentation);
        previous.set_content_fit(gtk::ContentFit::Fill);
        previous.set_visible(false);
        surface.add_overlay(&previous);
        surface.set_clip_overlay(&previous, true);

        let spinner = gtk::Spinner::new();
        spinner.set_halign(gtk::Align::Center);
        spinner.set_valign(gtk::Align::Center);
        spinner.set_size_request(24, 24);
        spinner.set_can_target(false);
        spinner.set_visible(false);
        spinner.update_property(&[gtk::accessible::Property::Label(tr!(
            "Загрузка обложки",
            "Loading Artwork"
        ))]);
        surface.add_overlay(&spinner);

        let style = adw::StyleManager::for_display(&gtk::prelude::WidgetExt::display(viewport));
        let state = Rc::new(Inner {
            viewport: viewport.clone(),
            previous,
            spinner,
            close: close.clone(),
            style,
            style_signal: RefCell::new(None),
            settings_signal: RefCell::new(None),
            generation: Cell::new(0),
            hold: RefCell::new(None),
            fade: RefCell::new(None),
            pending_focus: RefCell::new(None),
        });
        surface.connect_unmap({
            let weak = Rc::downgrade(&state);
            move |_| {
                if let Some(state) = weak.upgrade() {
                    state.finish(false);
                }
            }
        });
        let stop_if_disabled = {
            let weak = Rc::downgrade(&state);
            move || {
                if let Some(state) = weak.upgrade().filter(|state| !state.can_animate()) {
                    state.finish(true);
                }
            }
        };
        let on_style = stop_if_disabled.clone();
        state.style_signal.replace(Some(
            state
                .style
                .connect_high_contrast_notify(move |_| on_style()),
        ));
        state.settings_signal.replace(Some(
            viewport
                .settings()
                .connect_gtk_enable_animations_notify(move |_| stop_if_disabled()),
        ));
        (surface, Self(state))
    }

    pub(super) fn cancel(&self) {
        self.0.finish(false);
    }

    pub(super) fn begin(&self, awaiting_cover: bool) -> Option<Box<dyn FnOnce()>> {
        let state = &self.0;
        let still = awaiting_cover.then(|| state.capture()).flatten();
        state.finish(false);
        if !state.can_animate() {
            return None;
        }
        let Some(still) = still else {
            // Metadata and the fallback are already available. Reveal them
            // immediately with a short fade and leave their controls active.
            state.viewport.set_opacity(0.72);
            state.animate();
            return None;
        };

        let generation = state.generation.get();
        state.previous.set_paintable(Some(&still));
        state.previous.set_visible(true);
        if state
            .viewport
            .root()
            .and_then(|root| root.focus())
            .is_some_and(|focus| focus.is_ancestor(&state.viewport))
        {
            state.close.grab_focus();
        }
        state.viewport.set_opacity(0.0);
        state.block(true);
        state.spinner.set_visible(true);
        state.spinner.start();

        let weak = Rc::downgrade(state);
        state
            .hold
            .replace(Some(glib::timeout_add_local_once(MAX_HOLD, move || {
                if let Some(state) = weak.upgrade() {
                    state.reveal(generation, true);
                }
            })));
        let weak = Rc::downgrade(state);
        Some(Box::new(move || {
            if let Some(state) = weak.upgrade() {
                state.reveal(generation, false);
            }
        }))
    }

    pub(super) fn focus(&self, widget: &impl IsA<gtk::Widget>) {
        if self.0.viewport.is_sensitive() {
            widget.grab_focus();
        } else if self.0.close.grab_focus() {
            self.0
                .pending_focus
                .replace(Some(widget.as_ref().downgrade()));
        }
    }

    #[cfg(test)]
    pub(super) fn previous(&self) -> &gtk::Picture {
        &self.0.previous
    }
}

impl Inner {
    fn can_animate(&self) -> bool {
        self.viewport.is_mapped()
            && self.viewport.settings().is_gtk_enable_animations()
            && !self.style.is_high_contrast()
    }

    fn capture(&self) -> Option<gdk::Texture> {
        if !self.can_animate() || self.viewport.opacity() != 1.0 {
            return None;
        }
        let renderer = self.viewport.native()?.renderer()?;
        let (width, height) = (self.viewport.width(), self.viewport.height());
        if width <= 0 || height <= 0 {
            return None;
        }
        let (width, height) = (width as f32, height as f32);
        let scale = (560.0 / width).min(900.0 / height).min(1.0);
        let clip = graphene::Rect::new(0.0, 0.0, width, height);
        let view = graphene::Rect::new(0.0, 0.0, width * scale, height * scale);
        let source = gtk::WidgetPaintable::new(Some(&self.viewport)).current_image();
        let scene = gtk::Snapshot::new();
        scene.scale(scale, scale);
        scene.push_clip(&clip);
        scene.push_opacity(0.62);
        scene.push_blur(5.0);
        source.snapshot(&scene, f64::from(width), f64::from(height));
        scene.pop();
        scene.pop();
        scene.pop();
        let node = scene.to_node()?;
        Some(renderer.render_texture(&node, Some(&view)))
    }

    fn reveal(self: &Rc<Self>, generation: u64, elapsed: bool) {
        if generation != self.generation.get() {
            return;
        }
        let Some(source) = self.hold.borrow_mut().take() else {
            return;
        };
        if !elapsed {
            source.remove();
        }
        self.spinner.stop();
        self.spinner.set_visible(false);
        if self.can_animate() {
            self.animate();
        } else {
            self.finish(true);
        }
    }

    fn animate(self: &Rc<Self>) {
        let from = self.viewport.opacity();
        let target = adw::CallbackAnimationTarget::new({
            let weak = Rc::downgrade(self);
            move |progress| {
                if let Some(state) = weak.upgrade() {
                    state.viewport.set_opacity(from + (1.0 - from) * progress);
                    state.previous.set_opacity(1.0 - progress);
                }
            }
        });
        let fade = adw::TimedAnimation::new(&self.viewport, 0.0, 1.0, FADE_MS, target);
        fade.set_easing(adw::Easing::EaseOutCubic);
        fade.connect_done({
            let weak = Rc::downgrade(self);
            move |_| {
                if let Some(state) = weak.upgrade() {
                    state.finish(true);
                }
            }
        });
        self.fade.replace(Some(fade.clone()));
        fade.play();
    }

    fn block(&self, blocked: bool) {
        if self.viewport.get_sensitive() == blocked {
            self.viewport.set_sensitive(!blocked);
            if blocked {
                self.viewport
                    .update_state(&[gtk::accessible::State::Hidden(true)]);
            } else {
                self.viewport.reset_state(gtk::AccessibleState::Hidden);
            }
        }
    }

    fn finish(&self, restore_focus: bool) {
        self.generation.set(self.generation.get().wrapping_add(1));
        if let Some(source) = self.hold.borrow_mut().take() {
            source.remove();
        }
        let fade = self.fade.borrow_mut().take();
        if let Some(fade) = fade.filter(|fade| fade.state() == adw::AnimationState::Playing) {
            fade.pause();
        }
        self.viewport.set_opacity(1.0);
        self.block(false);
        self.previous.set_paintable(gdk::Paintable::NONE);
        self.previous.set_opacity(1.0);
        self.previous.set_visible(false);
        self.spinner.stop();
        self.spinner.set_visible(false);
        let pending = self.pending_focus.borrow_mut().take();
        if let Some(pending) = pending
            && restore_focus
            && self.close.has_focus()
            && let Some(pending) = pending.upgrade()
        {
            pending.grab_focus();
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.finish(false);
        if let Some(signal) = self.style_signal.get_mut().take() {
            self.style.disconnect(signal);
        }
        if let Some(signal) = self.settings_signal.get_mut().take() {
            self.viewport.settings().disconnect(signal);
        }
    }
}
