// SPDX-License-Identifier: GPL-3.0-or-later
//! Moves the live section with its input geometry and clips the outgoing image.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use adw::prelude::*;
use gtk::{gdk, glib, graphene, gsk, subclass::prelude::*};

use super::super::background::Backdrop;
use super::split::SplitLayout;

const DURATION_MS: u32 = 240;

pub(in crate::ui::music::now_playing) struct SectionMotion(Rc<Inner>);

pub(super) struct Departure {
    image: gdk::Paintable,
    bounds: graphene::Rect,
}

struct Inner {
    surface: gtk::Box,
    content: gtk::Widget,
    previous: gtk::Picture,
    layers: Layers,
    animation: RefCell<Option<adw::TimedAnimation>>,
    split: RefCell<Option<(SplitLayout, i32)>>,
    start_frame: Cell<Option<i64>>,
}

#[derive(Clone, Copy, Default)]
struct Pose {
    incoming: f32,
    outgoing: Option<(graphene::Rect, f32)>,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Layers {
        pub(super) pose: Cell<Pose>,
        pub(super) backdrop: glib::WeakRef<Backdrop>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Layers {
        const NAME: &'static str = "KarinNowPlayingSectionLayers";
        type Type = super::Layers;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for Layers {}

    impl LayoutManagerImpl for Layers {
        fn request_mode(&self, widget: &gtk::Widget) -> gtk::SizeRequestMode {
            widget
                .first_child()
                .map_or(gtk::SizeRequestMode::ConstantSize, |child| {
                    child.request_mode()
                })
        }

        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            widget
                .first_child()
                .map_or((0, 0, -1, -1), |child| child.measure(orientation, for_size))
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            let Some(content) = widget.first_child() else {
                return;
            };
            let pose = self.pose.get();
            // Allocate at the translated position, as the ordinary sliding
            // panel does. GTK moves pointer and focus geometry with the view.
            let translate = |x: f32, y: f32| {
                (x != 0.0 || y != 0.0)
                    .then(|| gsk::Transform::new().translate(&graphene::Point::new(x, y)))
            };
            content.allocate(
                width,
                height,
                baseline,
                translate(pose.incoming * width as f32, 0.0),
            );
            if let Some((before, offset)) = pose.outgoing
                && let Some(previous) = content.next_sibling()
            {
                previous.allocate(
                    before.width().round() as i32,
                    before.height().round() as i32,
                    -1,
                    translate(before.x() + offset, before.y()),
                );
            }
            if let Some(backdrop) = self.backdrop.upgrade() {
                backdrop.panel_allocation_changed();
            }
        }
    }
}

// The GObject wrapper needs public visibility for ObjectSubclass::Type.
glib::wrapper! {
    pub struct Layers(ObjectSubclass<imp::Layers>) @extends gtk::LayoutManager;
}

impl SectionMotion {
    pub(in crate::ui::music::now_playing) fn new(
        content: &impl IsA<gtk::Widget>,
        name: &str,
    ) -> Self {
        let surface = gtk::Box::new(gtk::Orientation::Vertical, 0);
        surface.set_widget_name(&format!("music-now-playing-{name}-transition"));
        surface.set_overflow(gtk::Overflow::Hidden);
        let layers: Layers = glib::Object::new();
        surface.set_layout_manager(Some(layers.clone()));
        surface.append(content);
        let previous = gtk::Picture::new();
        previous.set_widget_name(&format!("music-now-playing-{name}-departing"));
        previous.set_visible(false);
        previous.set_can_target(false);
        previous.set_accessible_role(gtk::AccessibleRole::Presentation);
        surface.append(&previous);
        let state = Rc::new(Inner {
            surface,
            content: content.as_ref().clone(),
            previous,
            layers,
            animation: RefCell::new(None),
            split: RefCell::new(None),
            start_frame: Cell::new(None),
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

    pub(in crate::ui::music::now_playing) fn widget(&self) -> &gtk::Box {
        &self.0.surface
    }

    pub(super) fn track_backdrop(&self, backdrop: &Backdrop) {
        self.0.layers.imp().backdrop.set(Some(backdrop));
    }

    pub(super) fn can_animate(&self) -> bool {
        let surface = &self.0.surface;
        let display = gtk::prelude::WidgetExt::display(surface);
        surface.is_mapped()
            && surface.settings().is_gtk_enable_animations()
            && !adw::StyleManager::for_display(&display).is_high_contrast()
    }

    pub(super) fn capture(&self, relative_to: &Self) -> Option<Departure> {
        let content = &self.0.content;
        if !content.is_mapped() {
            return None;
        }
        if self
            .0
            .start_frame
            .get()
            .zip(content.frame_clock())
            .is_some_and(|(start, clock)| clock.frame_counter() <= start)
        {
            // A second section could be chosen before the first one painted.
            // Don't capture that unrendered state or reuse its older image.
            return None;
        }
        let bounds = content.compute_bounds(relative_to.widget())?;
        let image = gtk::WidgetPaintable::new(Some(content)).current_image();
        (image.intrinsic_width() > 0 && image.intrinsic_height() > 0)
            .then_some(Departure { image, bounds })
    }

    pub(super) fn play(
        &self,
        enter: f32,
        previous: Option<Departure>,
        leave: f32,
        split: Option<(SplitLayout, i32)>,
    ) {
        let state = &self.0;
        state.start_frame.set(
            state
                .surface
                .frame_clock()
                .map(|clock| clock.frame_counter()),
        );
        let outgoing = previous.as_ref().map(|previous| (previous.bounds, 0.0));
        if let Some(previous) = previous {
            state.previous.set_paintable(Some(&previous.image));
            state.previous.set_visible(true);
        }
        state.split.replace(split);
        state.set_split_progress(0.0);
        state.set_pose(Pose {
            incoming: enter,
            outgoing,
        });
        let weak = Rc::downgrade(state);
        let target = adw::CallbackAnimationTarget::new(move |progress| {
            if let Some(state) = weak.upgrade() {
                let progress = progress as f32;
                state.set_split_progress(progress);
                state.set_pose(Pose {
                    incoming: enter * (1.0 - progress),
                    outgoing: outgoing
                        .map(|(bounds, _)| (bounds, leave * progress * bounds.width())),
                });
                // The old region can still straddle a resized slot after its
                // horizontal travel. Ease its final edge out in that case too.
                state
                    .previous
                    .set_opacity(f64::from(((1.0 - progress) * 4.0).min(1.0)));
            }
        });
        let animation = adw::TimedAnimation::new(&state.surface, 0.0, 1.0, DURATION_MS, target);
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
    fn set_split_progress(&self, progress: f32) {
        if let Some((layout, width)) = self.split.borrow().as_ref() {
            layout.set_frame(Some(super::split::Frame {
                from: *width,
                progress,
            }));
        }
    }

    fn set_pose(&self, pose: Pose) {
        self.layers.imp().pose.set(pose);
        self.surface.queue_allocate();
    }

    fn finish(&self) {
        self.start_frame.set(None);
        let animation = self.animation.borrow_mut().take();
        if let Some(animation) =
            animation.filter(|animation| animation.state() == adw::AnimationState::Playing)
        {
            animation.pause();
        }
        if let Some((layout, _)) = self.split.take() {
            layout.set_frame(None);
        }
        self.previous.set_paintable(gdk::Paintable::NONE);
        self.previous.set_visible(false);
        self.previous.set_opacity(1.0);
        self.set_pose(Pose::default());
    }
}
