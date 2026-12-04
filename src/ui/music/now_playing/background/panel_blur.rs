// SPDX-License-Identifier: GPL-3.0-or-later
//! A clipped, cached blur of the static backdrop behind the details pane.

use std::cell::RefCell;

use gtk::{gdk, graphene, gsk, prelude::*};

use super::gradient::Field;

const RADIUS: f64 = 8.0;
const BLEED: f32 = 20.0;

#[derive(Clone, PartialEq)]
struct Key {
    bounds: graphene::Rect,
    panel: graphene::Rect,
    field: Option<(Field, bool)>,
    base: [f32; 3],
    accent: [f32; 3],
}

#[derive(Default)]
pub(super) struct PanelBlur(RefCell<Option<(Key, gsk::RenderNode)>>);

impl PanelBlur {
    pub(super) fn clear(&self) {
        self.0.take();
    }

    pub(super) fn bounds(&self) -> Option<graphene::Rect> {
        self.0.borrow().as_ref().map(|(key, _)| key.panel)
    }

    #[cfg(test)]
    pub(super) fn node(&self) -> Option<gsk::RenderNode> {
        self.0.borrow().as_ref().map(|(_, node)| node.clone())
    }

    pub(super) fn snapshot(
        &self,
        snapshot: &gtk::Snapshot,
        bounds: &graphene::Rect,
        panel: graphene::Rect,
        source: Option<(&(Field, bool), &gsk::RenderNode)>,
        (base, accent): ([f32; 3], [f32; 3]),
    ) {
        let Some(panel) = panel.intersection(bounds) else {
            self.clear();
            return;
        };
        let key = Key {
            bounds: *bounds,
            panel,
            field: source.map(|(field, _)| *field),
            base,
            accent,
        };
        if let Some((_, node)) = self.0.borrow().as_ref().filter(|(old, _)| *old == key) {
            snapshot.append_node(node);
            return;
        }

        let sample = graphene::Rect::new(
            panel.x() - BLEED,
            panel.y() - BLEED,
            panel.width() + 2.0 * BLEED,
            panel.height() + 2.0 * BLEED,
        );
        let [red, green, blue] = base;
        let [ar, ag, ab] = accent;
        let frost = gtk::Snapshot::new();
        frost.push_rounded_clip(&gsk::RoundedRect::from_rect(panel, 12.0));
        frost.push_blur(RADIUS);
        frost.push_clip(&sample);
        // Pad the crop at window edges so the blur never samples transparency.
        frost.append_color(&gdk::RGBA::new(red, green, blue, 1.0), &sample);
        if let Some((_, node)) = source {
            frost.append_node(node);
        } else {
            frost.append_linear_gradient(
                bounds,
                &graphene::Point::zero(),
                &graphene::Point::new(0.0, bounds.height() * 0.72),
                &[
                    gsk::ColorStop::new(0.0, gdk::RGBA::new(ar, ag, ab, 0.14)),
                    gsk::ColorStop::new(1.0, gdk::RGBA::new(ar, ag, ab, 0.0)),
                ],
            );
        }
        frost.pop();
        frost.pop();
        frost.append_color(&gdk::RGBA::new(1.0, 1.0, 1.0, 0.035), &panel);
        frost.pop();
        if let Some(node) = frost.to_node() {
            snapshot.append_node(&node);
            self.0.replace(Some((key, node)));
        }
    }
}
