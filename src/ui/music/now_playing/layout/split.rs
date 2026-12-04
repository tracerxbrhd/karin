// SPDX-License-Identifier: GPL-3.0-or-later
//! Interpolates the width shared by the live player and details.

use std::cell::{Cell, OnceCell};

use gtk::{glib, graphene, gsk, prelude::*, subclass::prelude::*};

use super::super::background::Backdrop;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Frame {
    pub(super) from: i32,
    pub(super) progress: f32,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct SplitLayout {
        pub(super) native: OnceCell<gtk::LayoutManager>,
        pub(super) frame: Cell<Option<Frame>>,
        pub(super) backdrop: glib::WeakRef<Backdrop>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SplitLayout {
        const NAME: &'static str = "KarinNowPlayingSplitLayout";
        type Type = super::SplitLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for SplitLayout {}

    impl LayoutManagerImpl for SplitLayout {
        fn measure(
            &self,
            widget: &gtk::Widget,
            direction: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            self.native
                .get()
                .unwrap()
                .measure(widget, direction, for_size)
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            let native = self.native.get().unwrap();
            let Some(player) = widget.first_child() else {
                return;
            };
            let previous_width = player.width();
            let animated = self.frame.get().and_then(|frame| {
                let panel = player.next_sibling()?;
                if !player.should_layout() || !panel.should_layout() {
                    return None;
                }

                let axis = gtk::Orientation::Horizontal;
                let [player_size, panel_size] = [&player, &panel].map(|child| {
                    let (minimum, natural, ..) = child.measure(axis, height);
                    gtk::ffi::GtkRequestedSize {
                        data: std::ptr::null_mut(),
                        minimum_size: minimum,
                        natural_size: natural,
                    }
                });
                let total_minimum = native.measure(widget, axis, height).0;
                let spacing = total_minimum - player_size.minimum_size - panel_size.minimum_size;
                let extra = width - total_minimum;
                if extra < 0 {
                    return None;
                }

                let mut requests = [player_size, panel_size];
                // SAFETY: GTK updates the two initialized entries in place.
                let remaining = unsafe {
                    gtk::ffi::gtk_distribute_natural_allocation(extra, 2, requests.as_mut_ptr())
                };
                let player_extra = if panel.compute_expand(axis) {
                    (remaining + 1) / 2
                } else {
                    remaining
                };
                let target = requests[0].minimum_size + player_extra;
                let from = frame.from.clamp(
                    player_size.minimum_size,
                    width - spacing - panel_size.minimum_size,
                );
                let player_width = from + (frame.progress * (target - from) as f32).round() as i32;
                let panel_width = width - spacing - player_width;
                let panel_x = player_width + spacing;
                let rtl = widget.direction() == gtk::TextDirection::Rtl;
                let allocate = |child: &gtk::Widget, origin, child_width| {
                    let x = if rtl {
                        width - origin - child_width
                    } else {
                        origin
                    };
                    let offset = (x != 0).then(|| {
                        gsk::Transform::new().translate(&graphene::Point::new(x as f32, 0.0))
                    });
                    child.allocate(child_width, height, baseline, offset);
                };
                allocate(&player, 0, player_width);
                allocate(&panel, panel_x, panel_width);
                Some(())
            });
            if animated.is_none() {
                native.allocate(widget, width, height, baseline);
            }
            if player.width() != previous_width
                && let Some(backdrop) = self.backdrop.upgrade()
            {
                backdrop.position_changed();
            }
        }
    }
}

glib::wrapper! {
    pub struct SplitLayout(ObjectSubclass<imp::SplitLayout>) @extends gtk::LayoutManager;
}

impl SplitLayout {
    pub(in crate::ui::music::now_playing) fn mount(body: &gtk::Box, backdrop: &Backdrop) -> Self {
        let layout: Self = glib::Object::new();
        let native = body.layout_manager().expect("GtkBox has a layout manager");
        layout.imp().native.set(native).unwrap();
        layout.imp().backdrop.set(Some(backdrop));
        body.set_layout_manager(Some(layout.clone()));
        layout
    }

    pub(super) fn is_moving(&self) -> bool {
        self.imp().frame.get().is_some()
    }

    pub(super) fn set_frame(&self, frame: Option<Frame>) {
        if self.imp().frame.replace(frame) != frame
            && let Some(body) = self.widget()
        {
            body.queue_allocate();
        }
    }
}
