// SPDX-License-Identifier: GPL-3.0-or-later
//! Two shelves share the available width or stack in the page scroller.

use gtk::{glib, prelude::*, subclass::prelude::*};

const SPLIT_WIDTH: i32 = 1080;
const GAP: i32 = 22;

fn children(widget: &gtk::Widget) -> Vec<gtk::Widget> {
    std::iter::successors(widget.first_child(), WidgetExt::next_sibling)
        .filter(WidgetExt::should_layout)
        .collect()
}

fn column_widths(width: i32) -> (i32, i32) {
    let available = width - GAP;
    let first = available / 2;
    (first, available - first)
}

mod imp {
    use super::*;
    use gtk::Orientation::{Horizontal, Vertical};

    #[derive(Default)]
    pub struct FeaturedLayout;

    #[glib::object_subclass]
    impl ObjectSubclass for FeaturedLayout {
        const NAME: &'static str = "KarinDiscoveryFeaturedLayout";
        type Type = super::FeaturedLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for FeaturedLayout {}

    impl LayoutManagerImpl for FeaturedLayout {
        fn request_mode(&self, _: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            match children(widget).as_slice() {
                [] => (0, 0, -1, -1),
                [child] => child.measure(orientation, for_size),
                [first, second, ..] => {
                    let horizontal = orientation == Horizontal;
                    let split = !horizontal && for_size >= SPLIT_WIDTH;
                    let (left, right) = if split {
                        column_widths(for_size)
                    } else {
                        (for_size, for_size)
                    };
                    let (first_min, first_nat, ..) = first.measure(orientation, left);
                    let (second_min, second_nat, ..) = second.measure(orientation, right);
                    if horizontal || split {
                        (first_min.max(second_min), first_nat.max(second_nat), -1, -1)
                    } else {
                        (
                            first_min + second_min + GAP,
                            first_nat + second_nat + GAP,
                            -1,
                            -1,
                        )
                    }
                }
            }
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            let at = |x, y| {
                Some(
                    gtk::gsk::Transform::new()
                        .translate(&gtk::graphene::Point::new(x as f32, y as f32)),
                )
            };
            match children(widget).as_slice() {
                [] => {}
                [child] => child.allocate(width, height, baseline, None),
                [first, second, ..] if width >= SPLIT_WIDTH => {
                    let (first_width, second_width) = column_widths(width);
                    let rtl = widget.direction() == gtk::TextDirection::Rtl;
                    let first_x = if rtl { width - first_width } else { 0 };
                    let second_x = if rtl { 0 } else { width - second_width };
                    first.allocate(first_width, height, -1, at(first_x, 0));
                    second.allocate(second_width, height, -1, at(second_x, 0));
                }
                [first, second, ..] => {
                    let (first_min, first_nat, ..) = first.measure(Vertical, width);
                    let second_min = second.measure(Vertical, width).0;
                    let first_height = (height - GAP - second_min).max(first_min).min(first_nat);
                    first.allocate(width, first_height, -1, None);
                    let second_top = first_height + GAP;
                    second.allocate(
                        width,
                        (height - second_top).max(second_min),
                        -1,
                        at(0, second_top),
                    );
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct FeaturedLayout(ObjectSubclass<imp::FeaturedLayout>)
        @extends gtk::LayoutManager;
}
