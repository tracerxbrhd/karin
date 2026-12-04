// SPDX-License-Identifier: GPL-3.0-or-later
//! Centers the details panel within the split body in expanded windows.

use std::cell::Cell;

use gtk::{glib, graphene, gsk, prelude::*, subclass::prelude::*};

use super::super::background::Backdrop;
use super::SectionMotion;

const WINDOWED_BOTTOM: i32 = 12;
const MAX_GUTTER_EXPANSION: i32 = 192;

pub(in crate::ui::music::now_playing) struct DetailPanel {
    pub(in crate::ui::music::now_playing) widget: gtk::Box,
    pub(super) host: gtk::Box,
    pub(super) motion: SectionMotion,
    layout: PanelLayout,
}

impl DetailPanel {
    pub(in crate::ui::music::now_playing) fn mount(
        host: &gtk::Box,
        clamp: &adw::Clamp,
        backdrop: &Backdrop,
    ) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        widget.set_widget_name("music-now-playing-panel-slot");
        let layout: PanelLayout = glib::Object::new();
        layout.imp().clamp.set(Some(clamp));
        widget.set_layout_manager(Some(layout.clone()));
        let motion = SectionMotion::new(host, "details");
        motion.track_backdrop(backdrop);
        backdrop.set_panel(host, motion.widget());
        widget.append(motion.widget());
        Self {
            widget,
            host: host.clone(),
            motion,
            layout,
        }
    }

    pub(super) fn set_split(&self, split: bool) {
        if self.layout.imp().split.replace(split) != split {
            self.layout.layout_changed();
        }
    }

    pub(super) fn sync_gutter(&self) -> bool {
        let layout = self.layout.imp();
        let gutter = layout.right_gutter(&self.widget, layout.balanced(&self.widget));
        if gutter == layout.allocated_gutter.get() {
            return false;
        }
        // A width-only window resize can leave the clamped slot's size intact.
        self.widget.queue_allocate();
        true
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct PanelLayout {
        pub(super) split: Cell<bool>,
        pub(super) clamp: glib::WeakRef<adw::Clamp>,
        pub(super) allocated_gutter: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PanelLayout {
        const NAME: &'static str = "KarinNowPlayingPanelLayout";
        type Type = super::PanelLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for PanelLayout {}

    impl LayoutManagerImpl for PanelLayout {
        fn request_mode(&self, widget: &gtk::Widget) -> gtk::SizeRequestMode {
            widget
                .first_child()
                .map_or(gtk::SizeRequestMode::ConstantSize, |host| {
                    host.request_mode()
                })
        }

        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let Some(host) = widget.first_child() else {
                return (0, 0, -1, -1);
            };
            let (minimum, natural, minimum_baseline, natural_baseline) =
                host.measure(orientation, for_size);
            let bottom = if orientation == gtk::Orientation::Vertical && !self.balanced(widget) {
                WINDOWED_BOTTOM
            } else {
                0
            };
            (
                minimum + bottom,
                natural + bottom,
                minimum_baseline,
                natural_baseline,
            )
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            let Some(host) = widget.first_child() else {
                return;
            };
            let balanced = self.balanced(widget);
            let (top, bottom) = if balanced {
                let minimum = host.measure(gtk::Orientation::Vertical, width).0;
                let inset = balanced_inset(height, minimum);
                (inset, inset)
            } else {
                (0, WINDOWED_BOTTOM)
            };
            let transform = (top > 0)
                .then(|| gsk::Transform::new().translate(&graphene::Point::new(0.0, top as f32)));
            let baseline = if baseline >= 0 {
                (baseline - top).max(-1)
            } else {
                -1
            };
            let gutter = self.right_gutter(widget, balanced);
            self.allocated_gutter.set(gutter);
            // Only the detail content takes the spare width; its measured
            // slot and the adjacent transport keep the original allocations.
            host.allocate(
                width + gutter,
                (height - top - bottom).max(0),
                baseline,
                transform,
            );
        }
    }

    impl PanelLayout {
        pub(super) fn balanced(&self, widget: &impl IsA<gtk::Widget>) -> bool {
            self.split.get()
                && widget
                    .root()
                    .and_downcast::<gtk::Window>()
                    .is_some_and(|window| window.is_maximized() || window.is_fullscreen())
        }

        pub(super) fn right_gutter(&self, widget: &impl IsA<gtk::Widget>, expanded: bool) -> i32 {
            if !expanded || widget.direction() == gtk::TextDirection::Rtl {
                return 0;
            }
            self.clamp
                .upgrade()
                .and_then(|clamp| {
                    clamp
                        .child()
                        .map(|body| right_expansion(clamp.width(), body.width()))
                })
                .unwrap_or(0)
        }
    }
}

glib::wrapper! {
    pub struct PanelLayout(ObjectSubclass<imp::PanelLayout>) @extends gtk::LayoutManager;
}

fn balanced_inset(height: i32, minimum: i32) -> i32 {
    // Let large windows breathe without squeezing a short pane or leaving
    // excessive blank space on a tall display.
    (height.saturating_mul(7) / 100)
        .min(64)
        .min((height - minimum).max(0) / 2)
}

fn right_expansion(viewport: i32, body: i32) -> i32 {
    // AdwClamp rounds the left half down for an odd gap.
    let spare = (viewport - body).max(0);
    (spare.saturating_add(1) / 2).min(MAX_GUTTER_EXPANSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expanded_panel_inset_scales_and_respects_the_panel_minimum() {
        assert_eq!(balanced_inset(460, 180), 32);
        assert_eq!(balanced_inset(800, 180), 56);
        assert_eq!(balanced_inset(1300, 180), 64);
        assert_eq!(balanced_inset(320, 300), 10);
        assert_eq!(balanced_inset(280, 300), 0);
    }

    #[test]
    fn expanded_panel_uses_only_spare_right_width_up_to_its_limit() {
        assert_eq!(right_expansion(735, 735), 0);
        assert_eq!(right_expansion(1000, 1002), 0);
        assert_eq!(right_expansion(1279, 1080), 100);
        assert_eq!(right_expansion(1920, 1080), 192);
        assert_eq!(right_expansion(3440, 1080), 192);
    }
}
