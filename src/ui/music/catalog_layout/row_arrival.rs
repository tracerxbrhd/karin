// SPDX-License-Identifier: GPL-3.0-or-later
//! A brief paint-only entrance for newly admitted catalog rows.

use std::{cell::RefCell, rc::Rc};

use gtk::{glib, prelude::*};

pub(in crate::ui::music) const ROW_ARRIVAL_LIMIT: usize = 10;
const START_OPACITY: f64 = 0.62;
const STEP_US: i64 = 11_000;
const FADE_US: i64 = 110_000;

#[derive(Default)]
pub(in crate::ui::music) struct RowArrival(Rc<RefCell<State>>);

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    tick: Option<gtk::TickCallbackId>,
}

struct Entry {
    row: glib::WeakRef<gtk::ListBoxRow>,
    start: Option<i64>,
    frames: u8,
}

impl RowArrival {
    pub(in crate::ui::music) fn show(
        &self,
        list: &gtk::ListBox,
        scroll: &gtk::ScrolledWindow,
        rows: Vec<gtk::ListBoxRow>,
    ) {
        if rows.is_empty() || !list.is_mapped() || !motion_enabled(list) {
            return;
        }
        let mut state = self.0.borrow_mut();
        let remaining = ROW_ARRIVAL_LIMIT.saturating_sub(state.entries.len());
        for row in rows.into_iter().take(remaining) {
            row.set_opacity(START_OPACITY);
            state.entries.push(Entry {
                row: row.downgrade(),
                start: None,
                frames: 0,
            });
        }
        if state.tick.is_some() {
            return;
        }
        let weak = Rc::downgrade(&self.0);
        let scroll = scroll.downgrade();
        state.tick = Some(list.add_tick_callback(move |list, clock| {
            let Some(state) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let mut state = state.borrow_mut();
            if let Some(scroll) = scroll.upgrade()
                && list.is_mapped()
                && motion_enabled(list)
            {
                state.advance(list, &scroll, clock.frame_time());
                if !state.entries.is_empty() {
                    return glib::ControlFlow::Continue;
                }
            }
            state.restore_opacity();
            state.tick.take();
            glib::ControlFlow::Break
        }));
    }

    pub(in crate::ui::music) fn cancel(&self) {
        let mut state = self.0.borrow_mut();
        state.restore_opacity();
        if let Some(tick) = state.tick.take() {
            tick.remove();
        }
    }
}

impl Drop for RowArrival {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl State {
    fn advance(&mut self, list: &gtk::ListBox, scroll: &gtk::ScrolledWindow, now: i64) {
        let mut stagger = 0;
        self.entries.retain_mut(|entry| {
            let Some(row) = entry.row.upgrade() else {
                return false;
            };
            let attached = row.is_mapped() && row.parent().as_ref() == Some(list.upcast_ref());
            if attached && row.height() == 0 && entry.frames < 2 {
                // Frame ticks precede allocation for work published this frame.
                entry.frames += 1;
                return true;
            }
            let visible = attached
                && row.compute_bounds(scroll).is_some_and(|bounds| {
                    bounds.height() > 0.0
                        && bounds.y() < scroll.height() as f32
                        && bounds.y() + bounds.height() > 0.0
                });
            if !visible {
                row.set_opacity(1.0);
                return false;
            }
            let start = *entry.start.get_or_insert_with(|| {
                let start = now + STEP_US * stagger;
                stagger += 1;
                start
            });
            let opacity = arrival_opacity(now.saturating_sub(start));
            row.set_opacity(opacity);
            opacity < 1.0
        });
    }

    fn restore_opacity(&mut self) {
        for row in self
            .entries
            .drain(..)
            .filter_map(|entry| entry.row.upgrade())
        {
            row.set_opacity(1.0);
        }
    }
}

fn motion_enabled(list: &gtk::ListBox) -> bool {
    list.settings().is_gtk_enable_animations()
        && !adw::StyleManager::for_display(&list.display()).is_high_contrast()
}

fn arrival_opacity(elapsed: i64) -> f64 {
    let remaining = 1.0 - elapsed.clamp(0, FADE_US) as f64 / FADE_US as f64;
    1.0 - (1.0 - START_OPACITY) * remaining.powi(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_arrival_is_quick_visible_from_the_start_and_settles_exactly() {
        assert_eq!(arrival_opacity(-STEP_US), START_OPACITY);
        assert!(arrival_opacity(STEP_US * 3) > arrival_opacity(STEP_US * 2));
        assert!(arrival_opacity(FADE_US / 2) > 0.94);
        assert_eq!(arrival_opacity(FADE_US), 1.0);
        assert_eq!(arrival_opacity(FADE_US * 2), 1.0);
    }
}
