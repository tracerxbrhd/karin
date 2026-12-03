// SPDX-License-Identifier: GPL-3.0-or-later
//! Fits the square artwork inside the light wave without resizing the frame.

use std::{cell::Cell, f32::consts::FRAC_1_SQRT_2};

use gtk::{glib, graphene, gsk, prelude::*, subclass::prelude::*};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ArtworkLayout {
        pub(super) wave_clearance: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ArtworkLayout {
        const NAME: &'static str = "KarinNowPlayingArtworkLayout";
        type Type = super::ArtworkLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for ArtworkLayout {}

    impl LayoutManagerImpl for ArtworkLayout {
        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            widget.first_child().map_or((0, 0, -1, -1), |artwork| {
                artwork.measure(orientation, for_size)
            })
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            let Some(artwork) = widget.first_child() else {
                return;
            };
            if self.wave_clearance.get() {
                let side = inscribed_square(width.min(height));
                let offset =
                    graphene::Point::new((width - side) as f32 / 2.0, (height - side) as f32 / 2.0);
                let transform = gsk::Transform::new().translate(&offset);
                artwork.allocate(side, side, -1, Some(transform));
            } else {
                artwork.allocate(width, height, baseline, None);
            }
        }
    }
}

glib::wrapper! {
    pub struct ArtworkLayout(ObjectSubclass<imp::ArtworkLayout>) @extends gtk::LayoutManager;
}

impl ArtworkLayout {
    pub(in crate::ui::music::now_playing) fn mount(
        artwork: &impl IsA<gtk::Widget>,
    ) -> (gtk::Box, Self) {
        let frame = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let layout: Self = glib::Object::new();
        frame.set_layout_manager(Some(layout.clone()));
        frame.append(artwork);
        (frame, layout)
    }

    pub(super) fn set_wave_clearance(&self, enabled: bool) {
        if self.imp().wave_clearance.replace(enabled) != enabled {
            self.layout_changed();
        }
    }
}

fn inscribed_square(diameter: i32) -> i32 {
    // Leave a radial gap between the picture's corners and the outer edge
    // for the three contours, including their inward bends.
    let diameter = diameter as f32;
    let clearance = (diameter * 0.08 + 14.0).clamp(29.0, 52.0);
    ((diameter - clearance).max(0.0) * FRAC_1_SQRT_2).floor() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artwork_uses_the_largest_square_within_the_ring_clearance() {
        for diameter in [144, 244, 376, 432] {
            let side = inscribed_square(diameter) as f32;
            assert!((29.0..54.0).contains(&(diameter as f32 - side.hypot(side))));
            assert!(side > diameter as f32 * 0.55);
        }
    }
}
