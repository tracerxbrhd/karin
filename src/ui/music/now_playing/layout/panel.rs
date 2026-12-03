// SPDX-License-Identifier: GPL-3.0-or-later
//! Centers the details panel within the split body in expanded windows.

use std::cell::Cell;

use gtk::{glib, graphene, gsk, prelude::*, subclass::prelude::*};

const WINDOWED_BOTTOM: i32 = 12;

pub(in crate::ui::music::now_playing) struct DetailPanel {
    pub(in crate::ui::music::now_playing) widget: gtk::Box,
    pub(super) host: gtk::Box,
    layout: PanelLayout,
}

impl DetailPanel {
    pub(in crate::ui::music::now_playing) fn mount(host: &gtk::Box) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let layout: PanelLayout = glib::Object::new();
        widget.set_layout_manager(Some(layout.clone()));
        widget.append(host);
        Self {
            widget,
            host: host.clone(),
            layout,
        }
    }

    pub(super) fn set_split(&self, split: bool) {
        if self.layout.imp().split.replace(split) != split {
            self.layout.layout_changed();
        }
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct PanelLayout {
        pub(super) split: Cell<bool>,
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
            let (top, bottom) = if self.balanced(widget) {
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
            host.allocate(width, (height - top - bottom).max(0), baseline, transform);
        }
    }

    impl PanelLayout {
        fn balanced(&self, widget: &gtk::Widget) -> bool {
            self.split.get()
                && widget
                    .root()
                    .and_downcast::<gtk::Window>()
                    .is_some_and(|window| window.is_maximized() || window.is_fullscreen())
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
}
