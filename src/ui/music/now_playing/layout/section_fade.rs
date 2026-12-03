// SPDX-License-Identifier: GPL-3.0-or-later
//! Crossfades a shared Now Playing surface without cloning its live widgets.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use gtk::gdk;

pub(in crate::ui::music::now_playing) struct SectionFade(Rc<Inner>);

struct Inner {
    surface: gtk::Overlay,
    content: gtk::Widget,
    previous: gtk::Picture,
    animation: RefCell<Option<adw::TimedAnimation>>,
}

impl SectionFade {
    pub(in crate::ui::music::now_playing) fn new(
        content: &impl IsA<gtk::Widget>,
        previous_name: &str,
    ) -> Self {
        let surface = gtk::Overlay::new();
        surface.set_child(Some(content));
        let previous = gtk::Picture::new();
        previous.set_widget_name(previous_name);
        previous.set_content_fit(gtk::ContentFit::Contain);
        previous.set_visible(false);
        previous.set_can_target(false);
        previous.set_accessible_role(gtk::AccessibleRole::Presentation);
        surface.add_overlay(&previous);
        surface.set_clip_overlay(&previous, true);
        let state = Rc::new(Inner {
            surface,
            content: content.as_ref().clone(),
            previous,
            animation: RefCell::new(None),
        });
        state.surface.connect_unmap({
            let weak = Rc::downgrade(&state);
            move |_| {
                if let Some(state) = weak.upgrade() {
                    state.finish();
                }
            }
        });
        Self(state)
    }

    pub(in crate::ui::music::now_playing) fn widget(&self) -> &gtk::Overlay {
        &self.0.surface
    }

    pub(super) fn is_running(&self) -> bool {
        self.0.animation.borrow().is_some()
    }

    pub(super) fn capture(&self) -> Option<gdk::Paintable> {
        let state = &self.0;
        let display = gtk::prelude::WidgetExt::display(&state.surface);
        if !state.surface.is_mapped()
            || !state.surface.settings().is_gtk_enable_animations()
            || adw::StyleManager::for_display(&display).is_high_contrast()
            || state.content.width() <= 0
            || state.content.height() <= 0
        {
            return None;
        }
        let before = gtk::WidgetPaintable::new(Some(&state.content)).current_image();
        (before.intrinsic_width() > 0 && before.intrinsic_height() > 0).then_some(before)
    }

    pub(super) fn play(&self, before: &gdk::Paintable) {
        let state = &self.0;
        state.previous.set_paintable(Some(before));
        state.previous.set_visible(true);
        state.content.set_opacity(0.20);
        let target = adw::CallbackAnimationTarget::new({
            let weak = Rc::downgrade(state);
            move |value| {
                if let Some(state) = weak.upgrade() {
                    state.previous.set_opacity(1.0 - value);
                    state.content.set_opacity(0.20 + 0.80 * value);
                }
            }
        });
        let animation = adw::TimedAnimation::new(&state.surface, 0.0, 1.0, 190, target);
        animation.set_easing(adw::Easing::EaseOutCubic);
        animation.connect_done({
            let weak = Rc::downgrade(state);
            move |_| {
                if let Some(state) = weak.upgrade() {
                    state.finish();
                }
            }
        });
        state.animation.replace(Some(animation.clone()));
        animation.play();
    }

    pub(super) fn cancel(&self) {
        self.0.finish();
    }
}

impl Inner {
    fn finish(&self) {
        let previous = self.animation.borrow_mut().take();
        if let Some(animation) =
            previous.filter(|animation| animation.state() == adw::AnimationState::Playing)
        {
            animation.pause();
        }
        self.previous.set_paintable(gdk::Paintable::NONE);
        self.previous.set_visible(false);
        self.previous.set_opacity(1.0);
        self.content.set_opacity(1.0);
    }
}
