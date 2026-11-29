// SPDX-License-Identifier: GPL-3.0-or-later
//! Paint-only movement for the Home track, inside a stationary button.

use std::cell::{Cell, RefCell};

use adw::prelude::*;
use gtk::{gdk, glib, graphene, subclass::prelude::*};

#[derive(Clone, Copy)]
struct Pose {
    x: f32,
    opacity: f64,
}

impl Default for Pose {
    fn default() -> Self {
        Self {
            x: 0.0,
            opacity: 1.0,
        }
    }
}

struct LeavingTrack {
    picture: gdk::Paintable,
    bounds: graphene::Rect,
    pose: Pose,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct TrackMotion {
        pub(super) child: RefCell<Option<gtk::Widget>>,
        pub(super) pose: Cell<Pose>,
        pub(super) leaving: RefCell<Option<LeavingTrack>>,
        pub(super) animation: RefCell<Option<adw::TimedAnimation>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TrackMotion {
        const NAME: &'static str = "KarinHomeTrackMotion";
        type Type = super::TrackMotion;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for TrackMotion {
        fn dispose(&self) {
            if let Some(animation) = self.animation.take() {
                animation.pause();
            }
            if let Some(child) = self.child.take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for TrackMotion {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            snapshot.push_clip(&graphene::Rect::new(
                0.0,
                0.0,
                obj.width() as f32,
                obj.height() as f32,
            ));
            if let Some(leaving) = self.leaving.borrow().as_ref() {
                paint(snapshot, leaving.pose, |snapshot| {
                    snapshot.translate(&graphene::Point::new(
                        leaving.bounds.x(),
                        leaving.bounds.y(),
                    ));
                    leaving.picture.snapshot(
                        snapshot,
                        f64::from(leaving.bounds.width()),
                        f64::from(leaving.bounds.height()),
                    );
                });
            }
            if let Some(child) = self.child.borrow().as_ref() {
                paint(snapshot, self.pose.get(), |snapshot| {
                    obj.snapshot_child(child, snapshot)
                });
            }
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct TrackMotion(ObjectSubclass<imp::TrackMotion>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl TrackMotion {
    pub(super) fn new(child: &impl IsA<gtk::Widget>) -> Self {
        let surface: Self = glib::Object::new();
        surface.set_layout_manager(Some(gtk::BinLayout::new()));
        child.set_parent(&surface);
        surface.imp().child.replace(Some(child.as_ref().clone()));
        surface
    }

    pub(super) fn reset(&self) {
        self.stop_animation();
        self.clear_frame();
    }

    fn stop_animation(&self) {
        if let Some(animation) = self.imp().animation.take() {
            animation.pause();
        }
    }

    pub(super) fn drag(&self, dx: f64) {
        if self.settings().is_gtk_enable_animations() {
            // A long drag is resisted, so the track stays within the panel.
            let travel = (self.width() as f64 * 0.34).clamp(1.0, 220.0);
            let x = (dx / (1.0 + dx.abs() / travel)) as f32;
            self.set_pose(Pose {
                x,
                ..Pose::default()
            });
        }
    }

    pub(super) fn release(&self, forward: Option<bool>, skip: impl FnOnce(bool) -> bool) {
        let animate = self.is_mapped() && self.settings().is_gtk_enable_animations();
        let previous = self.imp().pose.get();
        let leaving = forward
            .filter(|_| animate)
            .and_then(|_| self.capture(previous));
        let changed = forward.is_some_and(skip);
        if !animate {
            self.reset();
            return;
        }
        if let (true, Some(forward), Some(leaving)) = (changed, forward, leaving) {
            self.begin_switch(forward, leaving);
        } else if previous.x != 0.0 {
            self.animate(155, move |surface, progress| {
                surface.set_pose(Pose {
                    x: previous.x * (1.0 - progress),
                    ..Pose::default()
                });
            });
        }
    }

    fn capture(&self, pose: Pose) -> Option<LeavingTrack> {
        let child = self.imp().child.borrow();
        let child = child.as_ref()?;
        let bounds = child.compute_bounds(self)?;
        let picture = gtk::WidgetPaintable::new(Some(child)).current_image();
        Some(LeavingTrack {
            picture,
            bounds,
            pose,
        })
    }

    fn begin_switch(&self, forward: bool, leaving: LeavingTrack) {
        let direction = if forward { -1.0 } else { 1.0 };
        let travel = (self.width() as f32 * 0.24).clamp(72.0, 170.0);
        let start = leaving.pose.x;
        self.imp().leaving.replace(Some(leaving));
        self.set_pose(Pose {
            x: -direction * travel,
            opacity: 0.0,
        });
        self.animate(215, move |surface, progress| {
            if let Some(leaving) = surface.imp().leaving.borrow_mut().as_mut() {
                leaving.pose = Pose {
                    x: start + direction * travel * progress,
                    opacity: f64::from((1.0 - progress * 1.5).max(0.0)),
                };
            }
            surface.set_pose(Pose {
                x: -direction * travel * (1.0 - progress),
                opacity: f64::from(progress),
            });
        });
    }

    fn animate(&self, duration: u32, frame: impl Fn(&Self, f32) + 'static) {
        self.stop_animation();
        let weak = self.downgrade();
        let target = adw::CallbackAnimationTarget::new(move |progress| {
            if let Some(surface) = weak.upgrade() {
                frame(&surface, progress as f32);
            }
        });
        let animation = adw::TimedAnimation::new(self, 0.0, 1.0, duration, target);
        animation.set_easing(adw::Easing::EaseOutCubic);
        let weak = self.downgrade();
        animation.connect_done(move |_| {
            if let Some(surface) = weak.upgrade() {
                surface.imp().animation.take();
                surface.clear_frame();
            }
        });
        self.imp().animation.replace(Some(animation.clone()));
        animation.play();
    }

    fn set_pose(&self, pose: Pose) {
        self.imp().pose.set(pose);
        self.queue_draw();
    }

    fn clear_frame(&self) {
        self.imp().leaving.take();
        self.set_pose(Pose::default());
    }

    #[cfg(test)]
    pub(super) fn offset(&self) -> f32 {
        self.imp().pose.get().x
    }
}

fn paint(snapshot: &gtk::Snapshot, pose: Pose, draw: impl FnOnce(&gtk::Snapshot)) {
    if pose.opacity <= 0.0 {
        return;
    }
    snapshot.save();
    snapshot.translate(&graphene::Point::new(pose.x, 0.0));
    snapshot.push_opacity(pose.opacity);
    draw(snapshot);
    snapshot.pop();
    snapshot.restore();
}
