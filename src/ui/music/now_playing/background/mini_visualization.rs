// SPDX-License-Identifier: GPL-3.0-or-later
//! Paints the spectrum inside Karin Mini's existing content area.

use gtk::{gdk, graphene, prelude::*};

use super::{motion::Motion, visualization::with_alpha};

impl Motion {
    pub(super) fn snapshot_compact_spectrum(
        self,
        snapshot: &gtk::Snapshot,
        bounds: &graphene::Rect,
        artwork: &graphene::Rect,
        colors: [gdk::RGBA; 3],
    ) {
        let right = bounds.x() + bounds.width() - 12.0;
        let left = (right - bounds.width() * 0.38).max(artwork.x() + artwork.width() + 8.0);
        let region = graphene::Rect::new(
            left,
            bounds.y() + bounds.height() * 0.20,
            (right - left).max(0.0),
            bounds.height() * 0.60,
        );
        snapshot.push_clip(bounds);
        self.bars(
            snapshot,
            &region,
            colors.map(|color| with_alpha(color, 0.60)),
            false,
        );
        snapshot.pop();
    }
}
