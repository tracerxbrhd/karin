// SPDX-License-Identifier: GPL-3.0-or-later
//! Native rails for Wave presets and account-scoped catalog cards.

use super::*;
use crate::i18n::tr;
use crate::music::{
    home_recommendations::HomeRecommendation,
    wave::{WaveSettingCategory, WaveSettingGroup, WaveTuning},
};

const GAP: i32 = 12;
const CARD_SIZE: i32 = 136;
const WAVE_CARD_SIDE: i32 = 144;
const WHEEL_STEP: f64 = 112.0;
const CURRENT_WAVE_CLASS: &str = "music-home-wave-current";

#[derive(Clone)]
pub(in crate::ui::music) struct Rail {
    viewport: gtk::ScrolledWindow,
    wave_clamp: Option<adw::Clamp>,
    copies: [gtk::Box; 3],
    pub(in crate::ui::music) backwards: gtk::Button,
    pub(in crate::ui::music) forwards: gtk::Button,
    period: Rc<Cell<f64>>,
    centered: Rc<Cell<bool>>,
    wrapping: Rc<Cell<bool>>,
    center_wave: Option<Rc<dyn Fn()>>,
    finite: Option<Rc<FiniteMotion>>,
}

#[derive(Default)]
struct FiniteMotion {
    animation: RefCell<Option<adw::TimedAnimation>>,
    destination: Cell<f64>,
}

impl FiniteMotion {
    fn stop(&self) {
        if let Some(animation) = self.animation.take()
            && animation.state() == adw::AnimationState::Playing
        {
            animation.pause();
        }
    }
}

enum RailMode {
    Wave,
    Collection,
    Discovery,
}

impl Rail {
    fn new(name: &str, previous: &str, next: &str, wave: bool) -> Self {
        let mode = if wave {
            RailMode::Wave
        } else {
            RailMode::Collection
        };
        Self::build(name, previous, next, mode)
    }

    pub(in crate::ui::music) fn discovery_shelf(name: &str, previous: &str, next: &str) -> Self {
        Self::build(name, previous, next, RailMode::Discovery)
    }

    fn build(name: &str, previous: &str, next: &str, mode: RailMode) -> Self {
        let wave = matches!(mode, RailMode::Wave);
        let discovery = matches!(mode, RailMode::Discovery);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(false)
            .hexpand(true)
            .build();
        scroller.set_widget_name(&format!("{name}-rail"));
        let track = gtk::Box::new(gtk::Orientation::Horizontal, GAP);
        track.set_halign(gtk::Align::Start);
        let copies = std::array::from_fn(|index| {
            let copy = gtk::Box::new(gtk::Orientation::Horizontal, GAP);
            copy.set_visible(index == 1);
            if index != 1 {
                // The seam mirrors remain available to the pointer while the
                // center strip owns the accessible cards and keyboard order.
                copy.update_state(&[gtk::accessible::State::Hidden(true)]);
            }
            track.append(&copy);
            copy
        });
        let viewport = gtk::Viewport::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
        viewport.set_widget_name(crate::ui::MUSIC_CAROUSEL_VIEWPORT);
        viewport.set_overflow(gtk::Overflow::Hidden);
        viewport.set_scroll_to_focus(true);
        viewport.set_hscroll_policy(gtk::ScrollablePolicy::Natural);
        viewport.set_child(Some(&track));
        scroller.set_child(Some(&viewport));

        let backwards = icon_button("karin-chevron-left-symbolic", previous);
        let forwards = icon_button("go-next-symbolic", next);
        for (button, suffix) in [(&backwards, "previous"), (&forwards, "next")] {
            button.set_widget_name(&format!("{name}-{suffix}"));
            button.add_css_class("flat");
            button.add_css_class("circular");
            button.set_visible(false);
        }
        let wave_clamp = wave.then(|| adw::Clamp::builder().hexpand(true).child(&scroller).build());
        let mut rail = Self {
            viewport: scroller,
            wave_clamp,
            copies,
            backwards,
            forwards,
            period: Rc::default(),
            centered: Rc::default(),
            wrapping: Rc::default(),
            center_wave: None,
            finite: discovery.then(Rc::default),
        };
        if discovery {
            rail.connect_finite_motion();
            rail.connect_drag();
        } else if wave {
            rail.center_wave = Some(rail.connect_wave_position());
            rail.connect_drag();
        } else {
            rail.connect_leading_position();
        }
        if !discovery {
            rail.connect_motion();
        }
        rail
    }

    pub(in crate::ui::music) fn widget(&self) -> &gtk::Widget {
        self.wave_clamp
            .as_ref()
            .map_or(self.viewport.upcast_ref(), |clamp| clamp.upcast_ref())
    }

    fn connect_wave_position(&self) -> Rc<dyn Fn()> {
        let viewport = self.viewport.downgrade();
        let center = self.copies[1].downgrade();
        let mirrors = self.copies[0].downgrade();
        let period = self.period.clone();
        let centered = self.centered.clone();
        let pending = Rc::new(Cell::new(false));
        let schedule: Rc<dyn Fn()> = Rc::new(move || {
            if pending.replace(true) {
                return;
            }
            let (viewport, center, mirrors) = (viewport.clone(), center.clone(), mirrors.clone());
            let (period, centered, pending) = (period.clone(), centered.clone(), pending.clone());
            // GtkViewport changes the adjustment during allocation. Position its
            // already-mounted strips after that pass, at the final page width.
            glib::idle_add_local_once(move || {
                pending.set(false);
                let (Some(viewport), Some(center), Some(mirrors)) =
                    (viewport.upgrade(), center.upgrade(), mirrors.upgrade())
                else {
                    return;
                };
                if !viewport.is_mapped() {
                    return;
                }
                let adjustment = viewport.hadjustment();
                if !mirrors.is_visible() {
                    adjustment.set_value(0.0);
                    return;
                }
                let span = f64::from(center.measure(gtk::Orientation::Horizontal, -1).1 + GAP);
                let page = adjustment.page_size();
                if page <= 0.0
                    || page > span
                    || adjustment.upper() + 2.0 < span * 3.0 - f64::from(GAP)
                {
                    return;
                }
                let mut cards =
                    std::iter::successors(center.first_child(), WidgetExt::next_sibling);
                let Some(card) = cards
                    .clone()
                    .find(|card| card.has_css_class(CURRENT_WAVE_CLASS))
                    .or_else(|| cards.find(|card| card.widget_name() == "music-home-wave-default"))
                else {
                    return;
                };
                let Some(bounds) = card.compute_bounds(&center) else {
                    return;
                };
                let card_center = f64::from(bounds.x() + bounds.width() * 0.5);
                period.set(span);
                centered.set(true);
                adjustment.set_value(loop_position(span + card_center - page * 0.5, span));
            });
        });
        let on_map = schedule.clone();
        self.viewport.connect_map(move |_| on_map());
        let on_change = schedule.clone();
        self.viewport
            .hadjustment()
            .connect_changed(move |_| on_change());
        schedule
    }

    fn connect_leading_position(&self) {
        // Avoid cycles between the widget/controller closures and the rail.
        let viewport = self.viewport.downgrade();
        let copies = self.copies.each_ref().map(|copy| copy.downgrade());
        let backwards = self.backwards.downgrade();
        let forwards = self.forwards.downgrade();
        let period = self.period.clone();
        let centered = self.centered.clone();
        let adjustment = self.viewport.hadjustment();
        adjustment.connect_changed(move |adjustment| {
            let (
                Some(viewport),
                [Some(left), Some(center), Some(right)],
                Some(back),
                Some(forward),
            ) = (
                viewport.upgrade(),
                copies.each_ref().map(glib::WeakRef::upgrade),
                backwards.upgrade(),
                forwards.upgrade(),
            )
            else {
                return;
            };
            let content_width = center.measure(gtk::Orientation::Horizontal, -1).1;
            let page = adjustment.page_size();
            if page <= 0.0 || !viewport.is_mapped() {
                return;
            }
            let looping = content_width > 0 && f64::from(content_width) > page + 1.0;
            let changed = left.is_visible() != looping;
            if changed {
                centered.set(false);
                left.set_visible(looping);
                right.set_visible(looping);
                back.set_sensitive(looping);
                forward.set_sensitive(looping);
                // This signal runs during viewport allocation. Reallocate the
                // strip after GTK finishes that pass so the mirrors get space.
                if let Some(track) = center.parent() {
                    let track = track.downgrade();
                    glib::idle_add_local_once(move || {
                        if let Some(track) = track.upgrade() {
                            track.queue_resize();
                        }
                    });
                }
            }
            if !looping {
                period.set(0.0);
                adjustment.set_value(0.0);
                return;
            }
            let span = f64::from(content_width + GAP);
            if adjustment.upper() + 2.0 < span * 3.0 - f64::from(GAP) {
                return; // The new mirror allocations are still pending.
            }
            period.set(span);
            if !centered.replace(true) {
                adjustment.set_value(span);
            }
        });
    }

    fn connect_motion(&self) {
        let period = self.period.clone();
        let centered = self.centered.clone();
        let wrapping = self.wrapping.clone();
        self.viewport
            .hadjustment()
            .connect_value_changed(move |adjustment| {
                let span = period.get();
                if span <= 0.0 || !centered.get() || wrapping.get() {
                    return;
                }
                let value = adjustment.value();
                if (value - loop_position(value, span)).abs() <= 0.1 {
                    return;
                }
                // Native focus scrolling can cross a seam. Coalesce its
                // correction so a clamped resize never writes during allocation.
                wrapping.set(true);
                let adjustment = adjustment.downgrade();
                let (period, wrapping) = (period.clone(), wrapping.clone());
                glib::idle_add_local_once(move || {
                    if let Some(adjustment) = adjustment.upgrade()
                        && period.get() > 0.0
                    {
                        adjustment.set_value(loop_position(adjustment.value(), period.get()));
                    }
                    wrapping.set(false);
                });
            });

        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
        let adjustment = self.viewport.hadjustment().downgrade();
        let period = self.period.clone();
        wheel.connect_scroll(move |controller, horizontal, vertical| {
            let span = period.get();
            let Some(adjustment) = adjustment.upgrade().filter(|_| span > 0.0) else {
                return glib::Propagation::Proceed;
            };
            let delta = if horizontal.abs() >= vertical.abs() {
                horizontal
            } else {
                vertical
            };
            if delta == 0.0 {
                return glib::Propagation::Proceed;
            }
            let step = if controller.unit() == gtk::gdk::ScrollUnit::Wheel {
                WHEEL_STEP
            } else {
                1.0
            };
            adjustment.set_value(loop_position(adjustment.value() + delta * step, span));
            glib::Propagation::Stop
        });
        self.viewport.add_controller(wheel);

        for (button, direction) in [(&self.backwards, -1.0), (&self.forwards, 1.0)] {
            let adjustment = self.viewport.hadjustment().downgrade();
            let period = self.period.clone();
            let center = self.copies[1].downgrade();
            button.connect_clicked(move |_| {
                let span = period.get();
                if let (Some(adjustment), Some(first)) = (
                    adjustment.upgrade().filter(|_| span > 0.0),
                    center.upgrade().and_then(|strip| strip.first_child()),
                ) {
                    let width = first.measure(gtk::Orientation::Horizontal, -1).1;
                    let step = f64::from(width + GAP) * direction;
                    adjustment.set_value(loop_position(adjustment.value() + step, span));
                }
            });
        }
    }

    fn connect_finite_motion(&self) {
        let motion = self.finite.as_ref().unwrap();
        let adjustment = self.viewport.hadjustment();
        let (before, after) = (self.backwards.downgrade(), self.forwards.downgrade());
        let update = move |adjustment: &gtk::Adjustment| {
            let (Some(before), Some(after)) = (before.upgrade(), after.upgrade()) else {
                return;
            };
            let visible = finite_edge(adjustment) - adjustment.lower() > 1.0;
            before.set_visible(visible);
            after.set_visible(visible);
            before.set_sensitive(adjustment.value() - adjustment.lower() > 1.0);
            after.set_sensitive(finite_edge(adjustment) - adjustment.value() > 1.0);
        };
        adjustment.connect_changed(update.clone());
        adjustment.connect_value_changed(update.clone());
        self.viewport
            .connect_map(move |scroll| update(&scroll.hadjustment()));
        let state = motion.clone();
        self.viewport.connect_unmap(move |_| state.stop());

        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
        let scroll = adjustment.downgrade();
        let state = motion.clone();
        wheel.connect_scroll(move |controller, dx, dy| {
            let delta = if dx.abs() >= dy.abs() {
                dx
            } else if controller
                .current_event_state()
                .contains(gtk::gdk::ModifierType::SHIFT_MASK)
            {
                dy
            } else {
                return glib::Propagation::Proceed;
            };
            let Some(adjustment) = scroll
                .upgrade()
                .filter(|a| finite_edge(a) - a.lower() > 1.0)
            else {
                return glib::Propagation::Proceed;
            };
            if delta == 0.0 {
                return glib::Propagation::Proceed;
            }
            state.stop();
            let step = if controller.unit() == gtk::gdk::ScrollUnit::Wheel {
                WHEEL_STEP
            } else {
                1.0
            };
            adjustment.set_value(adjustment.value() + delta * step);
            glib::Propagation::Stop
        });
        self.viewport.add_controller(wheel);

        for (button, direction) in [(&self.backwards, -1.0), (&self.forwards, 1.0)] {
            let viewport = self.viewport.downgrade();
            let state = motion.clone();
            button.connect_clicked(move |_| {
                let Some(viewport) = viewport.upgrade() else {
                    return;
                };
                let adjustment = viewport.hadjustment();
                let pending = state
                    .animation
                    .borrow()
                    .as_ref()
                    .is_some_and(|animation| animation.state() == adw::AnimationState::Playing);
                let from = adjustment.value();
                let start = if pending {
                    state.destination.get()
                } else {
                    from
                };
                let to = (start + adjustment.page_size() * 0.82 * direction)
                    .clamp(adjustment.lower(), finite_edge(&adjustment));
                state.stop();
                state.destination.set(to);
                let adjustment = adjustment.downgrade();
                let target = adw::CallbackAnimationTarget::new(move |position| {
                    if let Some(adjustment) = adjustment.upgrade() {
                        adjustment.set_value(position);
                    }
                });
                let animation = adw::TimedAnimation::new(&viewport, from, to, 210, target);
                animation.set_easing(adw::Easing::EaseOutCubic);
                let cleanup = Rc::downgrade(&state);
                animation.connect_done(move |_| {
                    if let Some(state) = cleanup.upgrade() {
                        state.animation.take();
                    }
                });
                state.animation.replace(Some(animation.clone()));
                animation.play();
            });
        }
    }

    fn connect_drag(&self) {
        let gesture = gtk::GestureDrag::new();
        gesture.set_button(gtk::gdk::BUTTON_PRIMARY);
        gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
        let origin = Rc::new(Cell::new(None));
        let period = self.period.clone();
        let start_origin = origin.clone();
        let finite = self.finite.is_some();
        gesture.connect_drag_begin(move |gesture, _, _| {
            start_origin.set(None);
            if !finite && period.get() <= 0.0 {
                gesture.set_state(gtk::EventSequenceState::Denied);
            }
        });

        let drag_origin = origin.clone();
        let period = self.period.clone();
        let motion = self.finite.clone();
        gesture.connect_drag_update(move |gesture, dx, dy| {
            let Some(viewport) = gesture.widget().and_downcast::<gtk::ScrolledWindow>() else {
                return;
            };
            let span = period.get();
            let adjustment = viewport.hadjustment();
            if (!finite && span <= 0.0)
                || (finite && finite_edge(&adjustment) - adjustment.lower() <= 1.0)
            {
                gesture.set_state(gtk::EventSequenceState::Denied);
                return;
            }
            let start = if let Some(start) = drag_origin.get() {
                start
            } else {
                let threshold = f64::from(
                    viewport
                        .settings()
                        .property::<i32>("gtk-dnd-drag-threshold"),
                );
                if dy.abs() > threshold && dy.abs() > dx.abs() {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                if dx.abs() <= threshold || !gesture.set_state(gtk::EventSequenceState::Claimed) {
                    return;
                }
                if let Some(motion) = &motion {
                    motion.stop();
                }
                let start = adjustment.value();
                drag_origin.set(Some(start));
                viewport.set_cursor_from_name(Some("grabbing"));
                start
            };
            adjustment.set_value(if finite {
                start - dx
            } else {
                loop_position(start - dx, span)
            });
        });

        let reset_origin = origin.clone();
        let reset = move |gesture: &gtk::GestureDrag| {
            if reset_origin.take().is_some()
                && let Some(widget) = gesture.widget()
            {
                widget.set_cursor_from_name((!finite).then_some("grab"));
            }
        };
        let reset_cancel = reset.clone();
        gesture.connect_drag_end(move |gesture, _, _| reset(gesture));
        gesture.connect_cancel(move |gesture, _| reset_cancel(gesture));
        let unmap_gesture = gesture.downgrade();
        self.viewport.connect_unmap(move |_| {
            if let Some(gesture) = unmap_gesture.upgrade() {
                gesture.reset();
            }
        });
        self.viewport.add_controller(gesture);
    }

    pub(in crate::ui::music) fn set_cards(
        &self,
        count: usize,
        render: impl Fn(usize) -> gtk::Button,
    ) {
        if let Some(clamp) = &self.wave_clamp {
            // Keep the mirrors mounted across allocation changes, and the
            // viewport narrower than a complete lap of the carousel.
            clamp.set_visible(false);
            let width = count as i32 * (WAVE_CARD_SIDE + GAP) - GAP;
            clamp.set_maximum_size(width.max(0));
            clamp.set_tightening_threshold(width.max(0));
            self.viewport
                .set_cursor_from_name((count > 1).then_some("grab"));
        }
        self.clear();
        let wave = self.wave_clamp.is_some();
        for (copy_index, copy) in self.copies.iter().enumerate() {
            if self.finite.is_some() && copy_index != 1 {
                continue;
            }
            for index in 0..count {
                let index = if wave {
                    wave_source_index(index, count)
                } else {
                    index
                };
                let button = render(index);
                button.set_focusable(copy_index == 1);
                copy.append(&button);
            }
            if wave && count > 1 {
                copy.set_visible(true);
            }
        }
        self.widget().set_visible(count > 0);
        if self.finite.is_none() {
            self.backwards.set_visible(count > 1);
            self.forwards.set_visible(count > 1);
        }
        if wave {
            self.backwards.set_sensitive(count > 1);
            self.forwards.set_sensitive(count > 1);
        }
    }

    fn clear(&self) {
        if let Some(motion) = &self.finite {
            motion.stop();
        } else {
            self.backwards.set_sensitive(false);
            self.forwards.set_sensitive(false);
        }
        self.period.set(0.0);
        self.centered.set(false);
        for (index, copy) in self.copies.iter().enumerate() {
            clear_box(copy);
            copy.set_visible(index == 1);
        }
    }
}

fn finite_edge(adjustment: &gtk::Adjustment) -> f64 {
    (adjustment.upper() - adjustment.page_size()).max(adjustment.lower())
}

fn wave_source_index(position: usize, count: usize) -> usize {
    (position + count.div_ceil(2)) % count
}

fn loop_position(value: f64, span: f64) -> f64 {
    span + (value - span).rem_euclid(span)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Request {
    #[default]
    Idle,
    Loading(u64),
    Finished,
}

#[derive(Clone, Copy)]
pub(in crate::ui::music) enum Shelf {
    WavePresets,
    Collections,
}

impl Shelf {
    pub(in crate::ui::music) fn parts(self, this: &Controller) -> &Carousel {
        match self {
            Self::WavePresets => &this.widgets.home_wave_presets,
            Self::Collections => &this.widgets.home_recommendations,
        }
    }
}

enum Items {
    Presets(Vec<WaveSettingGroup>),
    Collections(Vec<HomeRecommendation>),
}

#[derive(Default)]
struct WavePresets {
    sources: Vec<WaveSource>,
    current: Option<usize>,
}

#[derive(Clone)]
pub(in crate::ui::music) struct Carousel {
    pub widget: gtk::Box,
    rail: Rail,
    feedback: gtk::Box,
    status: gtk::Label,
    spinner: gtk::Spinner,
    retry: gtk::Button,
    request: Rc<Cell<Request>>,
    serial: Rc<Cell<u64>>,
    wave_presets: Rc<RefCell<WavePresets>>,
}

impl Carousel {
    pub(super) fn new(shelf: Shelf) -> Self {
        let (name, title, previous, next) = match shelf {
            Shelf::WavePresets => (
                "music-home-wave-presets",
                tr!("Варианты «Моей волны»", "My Wave Modes"),
                tr!("Предыдущие варианты волны", "Previous Wave Modes"),
                tr!("Следующие варианты волны", "Next Wave Modes"),
            ),
            Shelf::Collections => (
                "music-home-recommendations",
                tr!("Подборки", "Selections"),
                tr!("Предыдущие подборки", "Previous Selections"),
                tr!("Следующие подборки", "Next Selections"),
            ),
        };
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.set_widget_name(name);
        widget.set_margin_bottom(8);
        if matches!(shelf, Shelf::WavePresets) {
            widget.set_vexpand(false);
            widget.set_valign(gtk::Align::Start);
        }

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let heading = text(title, "title-3");
        heading.set_hexpand(true);
        header.append(&heading);
        let rail = Rail::new(name, previous, next, matches!(shelf, Shelf::WavePresets));
        header.append(&rail.backwards);
        header.append(&rail.forwards);
        widget.append(&header);
        rail.widget().set_visible(false);
        widget.append(rail.widget());

        let feedback = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let spinner = gtk::Spinner::new();
        spinner.set_visible(false);
        feedback.append(&spinner);
        let status = text("", "dim-label");
        status.set_visible(false);
        feedback.append(&status);
        feedback.set_visible(false);
        widget.append(&feedback);

        let retry = gtk::Button::with_label(tr!("Повторить", "Retry"));
        retry.set_halign(gtk::Align::Start);
        retry.set_visible(false);
        widget.append(&retry);
        Self {
            widget,
            rail,
            feedback,
            status,
            spinner,
            retry,
            request: Rc::default(),
            serial: Rc::default(),
            wave_presets: Rc::default(),
        }
    }

    pub(in crate::ui::music) fn clear(&self) {
        if self.request.replace(Request::Idle) != Request::Idle {
            self.wave_presets.replace(WavePresets::default());
            self.rail.set_cards(0, |_| unreachable!());
            self.feedback("", false, false);
        }
    }

    pub(in crate::ui::music) fn loading(&self) -> bool {
        matches!(self.request.get(), Request::Loading(_))
    }

    pub(super) fn sync_wave_state(&self, status: RadioStatus, source: Option<&WaveSource>) {
        for copy in &self.rail.copies {
            copy.set_sensitive(can_start_wave(status));
        }
        let source = source.filter(|_| status.authenticated);
        let (previous, current, count) = {
            let mut presets = self.wave_presets.borrow_mut();
            let current =
                source.and_then(|source| presets.sources.iter().position(|s| s == source));
            let previous = std::mem::replace(&mut presets.current, current);
            (previous, current, presets.sources.len())
        };
        if previous == current {
            return;
        }
        for copy in &self.rail.copies {
            let cards = std::iter::successors(copy.first_child(), WidgetExt::next_sibling);
            for (position, card) in cards.enumerate() {
                let index = wave_source_index(position, count);
                if current == Some(index) {
                    card.add_css_class(CURRENT_WAVE_CLASS);
                    card.update_property(&[gtk::accessible::Property::Description(tr!(
                        "Текущий режим",
                        "Current Mode"
                    ))]);
                } else if previous == Some(index) {
                    card.remove_css_class(CURRENT_WAVE_CLASS);
                    card.reset_property(gtk::AccessibleProperty::Description);
                }
            }
        }
        if current.is_some()
            && let Some(center_wave) = &self.rail.center_wave
        {
            center_wave();
        }
    }

    fn feedback(&self, message: &str, loading: bool, retry: bool) {
        self.feedback.set_visible(!message.is_empty() || loading);
        self.status.set_text(message);
        self.status.set_visible(!message.is_empty());
        self.spinner.set_visible(loading);
        self.spinner.set_spinning(loading);
        self.retry.set_visible(retry);
    }

    fn show_presets(
        &self,
        this: &Rc<Controller>,
        generation: u64,
        serial: u64,
        groups: Vec<WaveSettingGroup>,
    ) {
        let mut cards = vec![(
            tr!("Моя волна", "My Wave").to_owned(),
            None,
            WaveSource::Personal,
            ("karin-waveform-symbolic", "wave-preset-accent"),
        )];
        for group in groups {
            for (index, (label, tag)) in group.choices().enumerate() {
                let mut tuning = WaveTuning::default();
                tuning.choose(&group, index + 1);
                cards.push((
                    label.to_owned(),
                    Some(super::super::wave_settings::setting_group_title(&group)),
                    tuning.into_source(),
                    preset_icon(group.category(), tag),
                ));
            }
        }

        self.wave_presets.take();
        self.rail.set_cards(cards.len(), |index| {
            let (title, category, source, icon) = &cards[index];
            let button = wave_card(title, *category, *icon);
            let weak = Rc::downgrade(this);
            let source = source.clone();
            button.connect_clicked(move |button| {
                let Some(this) = weak.upgrade() else { return };
                let model = this.model.borrow();
                if !button.is_mapped()
                    || model.generation != generation
                    || model.closed
                    || !model.account_valid
                {
                    return;
                }
                drop(model);
                let shelf = &this.widgets.home_wave_presets;
                if !shelf.widget.is_mapped()
                    || (index != 0 && (shelf.serial.get() != serial || shelf.loading()))
                    || !can_start_wave(this.radio_status())
                {
                    return;
                }
                this.listen_to_configured_wave(source.clone());
            });
            button
        });
        self.wave_presets.replace(WavePresets {
            sources: cards.into_iter().map(|(_, _, source, _)| source).collect(),
            current: None,
        });
        let source = this.admitted_wave_source();
        self.sync_wave_state(this.radio_status(), source.as_deref());
    }

    fn show_collections(
        &self,
        this: &Rc<Controller>,
        generation: u64,
        recommendations: Vec<HomeRecommendation>,
    ) {
        self.rail.set_cards(recommendations.len(), |index| {
            let recommendation = recommendations[index].clone();
            let button = recommendation_card(this.artwork.as_ref(), &recommendation);
            let weak = Rc::downgrade(this);
            button.connect_clicked(move |_| {
                let Some(this) = weak.upgrade() else { return };
                let model = this.model.borrow();
                if model.closed || !model.account_valid || model.generation != generation {
                    return;
                }
                drop(model);
                match &recommendation {
                    HomeRecommendation::Album { id, .. } => this.open_album(id.clone()),
                    HomeRecommendation::Playlist(playlist) => {
                        this.open_search_playlist(playlist.clone(), 0)
                    }
                }
            });
            button
        });
        self.feedback(
            if recommendations.is_empty() {
                tr!("Подборок пока нет.", "There are no selections yet.")
            } else {
                ""
            },
            false,
            false,
        );
    }
}

fn can_start_wave(status: RadioStatus) -> bool {
    status.authenticated && !matches!(status.phase, RadioPhase::Starting | RadioPhase::Finishing)
}

fn preset_icon(category: WaveSettingCategory, tag: &str) -> (&'static str, &'static str) {
    use WaveSettingCategory::{Diversity, Language, Mood};
    match (category, tag) {
        (Diversity, "discover") => ("karin-discover-symbolic", "wave-preset-amber"),
        (Diversity, "favorite") => ("karin-heart-symbolic", "wave-preset-rose"),
        (Diversity, "popular") => ("karin-trend-symbolic", "wave-preset-green"),
        (Diversity, _) => ("karin-arrows-shuffle-symbolic", "wave-preset-accent"),
        (Mood, "active") => ("karin-energy-symbolic", "wave-preset-rose"),
        (Mood, "fun") => ("karin-sun-symbolic", "wave-preset-amber"),
        (Mood, "calm") => ("karin-calm-symbolic", "wave-preset-green"),
        (Mood, "sad") => ("karin-rain-symbolic", "wave-preset-accent"),
        (Mood, _) => ("karin-waveform-symbolic", "wave-preset-accent"),
        (Language, "russian") => ("karin-speech-symbolic", "wave-preset-accent"),
        (Language, "without-words") => ("karin-music-symbolic", "wave-preset-green"),
        (Language, _) => ("karin-language-symbolic", "wave-preset-accent"),
    }
}

fn wave_card(title: &str, category: Option<&str>, icon: (&str, &str)) -> gtk::Button {
    let button = gtk::Button::new();
    button.set_size_request(WAVE_CARD_SIDE, WAVE_CARD_SIDE);
    button.set_vexpand(false);
    button.set_valign(gtk::Align::Start);
    button.set_widget_name(if category.is_some() {
        "music-home-wave-preset"
    } else {
        "music-home-wave-default"
    });
    button.add_css_class("flat");
    button.add_css_class("music-home-wave-preset");
    button.set_tooltip_text(Some(title));
    button.update_property(&[gtk::accessible::Property::Label(title)]);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let (glyph, color) = icon;
    let icon = gtk::Image::from_icon_name(glyph);
    icon.add_css_class("music-home-wave-preset-icon");
    icon.add_css_class(color);
    icon.set_pixel_size(34);
    icon.set_halign(gtk::Align::Start);
    icon.update_state(&[gtk::accessible::State::Hidden(true)]);
    content.append(&icon);
    let labels = gtk::Box::new(gtk::Orientation::Vertical, 2);
    labels.set_valign(gtk::Align::End);
    labels.set_vexpand(true);
    let name = text(title, "heading");
    name.set_wrap(false);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.set_width_chars(1);
    // Measure the tile from its side, then paint as much text as fits.
    name.set_max_width_chars(1);
    labels.append(&name);
    if let Some(category) = category {
        let category = text(category, "caption");
        category.set_wrap(false);
        category.set_ellipsize(gtk::pango::EllipsizeMode::End);
        category.set_width_chars(1);
        category.set_max_width_chars(1);
        category.add_css_class("dim-label");
        labels.append(&category);
    }
    content.append(&labels);
    button.set_child(Some(&content));
    button
}

fn recommendation_card(
    artwork: Option<&ArtworkLoader>,
    recommendation: &HomeRecommendation,
) -> gtk::Button {
    let title = recommendation.title();
    let button = gtk::Button::new();
    button.set_width_request(CARD_SIZE + 16);
    button.set_widget_name("music-home-recommendation-card");
    button.add_css_class("flat");
    button.add_css_class("music-home-recommendation-card");
    button.set_tooltip_text(Some(title));
    button.update_property(&[gtk::accessible::Property::Label(title)]);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 7);
    let art = cover_widget(artwork, recommendation.cover(), CARD_SIZE);
    art.add_css_class("music-home-recommendation-art");
    art.set_halign(gtk::Align::Center);
    body.append(&art);
    let caption = text(title, "heading");
    caption.set_wrap(false);
    caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
    caption.set_width_chars(1);
    caption.set_max_width_chars(14);
    body.append(&caption);
    button.set_child(Some(&body));
    button
}

impl Controller {
    pub(in crate::ui::music) fn connect_home_carousels(self: &Rc<Self>) {
        for shelf in [Shelf::WavePresets, Shelf::Collections] {
            let parts = shelf.parts(self);
            let weak = Rc::downgrade(self);
            parts.widget.connect_map(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.load_home_carousel(shelf, false);
                }
            });
            let weak = Rc::downgrade(self);
            parts.retry.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.load_home_carousel(shelf, true);
                }
            });
        }
    }

    pub(in crate::ui::music) fn load_home_carousel(self: &Rc<Self>, shelf: Shelf, refresh: bool) {
        let parts = shelf.parts(self);
        let request = parts.request.get();
        if parts.loading() || (!refresh && request != Request::Idle) {
            return;
        }
        let (generation, token) = {
            let model = self.model.borrow();
            if !model.account_valid || model.offline || model.closed {
                return;
            }
            let Some(token) = model.token.clone() else {
                return;
            };
            (model.generation, token)
        };
        let serial = parts.serial.get().wrapping_add(1);
        parts.serial.set(serial);
        if matches!(shelf, Shelf::WavePresets) {
            // This entry uses the ordinary personal seed and is available
            // while the service settings load or when they are unavailable.
            parts.show_presets(self, generation, serial, Vec::new());
        }
        let Some(service) = self.service.clone() else {
            parts.request.set(Request::Finished);
            return;
        };
        parts.request.set(Request::Loading(serial));
        let (loading, failure) = match shelf {
            Shelf::WavePresets => (
                tr!("Загружаем варианты…", "Loading modes…"),
                tr!(
                    "Не удалось загрузить варианты волны.",
                    "Could not load Wave modes."
                ),
            ),
            Shelf::Collections => (
                tr!("Загружаем подборки…", "Loading selections…"),
                tr!(
                    "Не удалось загрузить подборки.",
                    "Could not load selections."
                ),
            ),
        };
        parts.feedback(loading, true, false);
        self.render_catalog_refresh();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || match shelf {
                Shelf::WavePresets => service.personal_wave_settings(&token).map(Items::Presets),
                Shelf::Collections => service.home_recommendations(&token).map(Items::Collections),
            })
            .await;
            let Some(this) = weak.upgrade() else { return };
            let model = this.model.borrow();
            let parts = shelf.parts(&this);
            if model.closed
                || !model.account_valid
                || model.generation != generation
                || parts.request.get() != Request::Loading(serial)
            {
                return;
            }
            drop(model);
            parts.request.set(Request::Finished);
            match result {
                Ok(Ok(Items::Presets(groups))) => {
                    parts.show_presets(&this, generation, serial, groups);
                    parts.feedback("", false, false);
                }
                Ok(Ok(Items::Collections(recommendations))) => {
                    parts.show_collections(&this, generation, recommendations);
                }
                Ok(Err(_)) | Err(_) => parts.feedback(failure, false, true),
            }
            this.render_catalog_refresh();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_wave_presets_use_distinct_icons_for_their_normalized_tags() {
        use WaveSettingCategory::{Diversity, Language, Mood};

        let cases = [
            (Diversity, "discover", "karin-discover-symbolic"),
            (Diversity, "favorite", "karin-heart-symbolic"),
            (Diversity, "popular", "karin-trend-symbolic"),
            (Mood, "active", "karin-energy-symbolic"),
            (Mood, "fun", "karin-sun-symbolic"),
            (Mood, "calm", "karin-calm-symbolic"),
            (Mood, "sad", "karin-rain-symbolic"),
            (Language, "russian", "karin-speech-symbolic"),
            (Language, "not-russian", "karin-language-symbolic"),
            (Language, "without-words", "karin-music-symbolic"),
        ];
        for (category, tag, icon) in cases {
            assert_eq!(preset_icon(category, tag).0, icon);
        }
        assert_eq!(
            preset_icon(Diversity, "new-character").0,
            "karin-arrows-shuffle-symbolic"
        );
        assert_eq!(preset_icon(Mood, "new-mood").0, "karin-waveform-symbolic");
        assert_eq!(
            preset_icon(Language, "new-language").0,
            "karin-language-symbolic"
        );
    }

    #[test]
    fn loop_position_preserves_offset_and_wraps_both_directions() {
        assert_eq!(loop_position(500.0, 500.0), 500.0);
        assert_eq!(loop_position(475.0, 500.0), 975.0);
        assert_eq!(loop_position(1000.0, 500.0), 500.0);
        assert_eq!(loop_position(1030.0, 500.0), 530.0);
    }

    #[test]
    #[ignore = "requires Xvfb with native pointer input"]
    fn native_home_wave_center_is_visible_after_resize_and_drag() {
        use crate::ui::music::tests::pump_until;
        use std::process::Command;

        const TITLE: &str = "Karin synthetic Wave center and drag";
        gtk::init().unwrap();
        adw::init().unwrap();
        let window = gtk::Window::builder()
            .title(TITLE)
            .default_width(340)
            .default_height(360)
            .build();
        let rail = Rail::new("music-home-wave-presets", "Назад", "Далее", true);
        let clicks = Rc::new(Cell::new(0));
        rail.set_cards(5, |index| {
            let button = wave_card(
                if index == 0 {
                    "Моя волна"
                } else {
                    "Вариант"
                },
                (index != 0).then_some("Настроение"),
                ("karin-waveform-symbolic", "wave-preset-accent"),
            );
            let clicks = clicks.clone();
            button.connect_clicked(move |_| clicks.set(clicks.get() + 1));
            button
        });
        window.set_child(Some(rail.widget()));
        window.present();
        let card = std::iter::successors(rail.copies[1].first_child(), WidgetExt::next_sibling)
            .find(|card| card.widget_name() == "music-home-wave-default")
            .unwrap();
        let centered = || {
            rail.period.get() > 0.0
                && card.compute_bounds(&rail.viewport).is_some_and(|bounds| {
                    (bounds.x() + bounds.width() / 2.0 - rail.viewport.width() as f32 / 2.0).abs()
                        <= 1.0
                })
        };
        pump_until(centered);
        window.set_default_size(1300, 360);
        pump_until(|| window.width() == 1300 && centered());
        assert!(rail.copies.iter().all(WidgetExt::is_mapped));
        assert_eq!(rail.viewport.width(), 5 * WAVE_CARD_SIDE + 4 * GAP);
        window.set_default_size(340, 360);
        pump_until(|| window.width() == 340 && centered());
        let viewport = rail.viewport.child().unwrap();
        let offscreen = rail.copies[0].first_child().unwrap();
        let bounds = offscreen.compute_bounds(&window).unwrap();
        assert!(offscreen.is_mapped() && bounds.x() + bounds.width() < 0.0);
        crate::ui::check_widget_geometry(window.upcast_ref(), window.upcast_ref())
            .expect("the native viewport clips the mapped carousel cards");
        viewport.set_widget_name("synthetic-unmarked-viewport");
        assert!(
            crate::ui::check_widget_geometry(window.upcast_ref(), window.upcast_ref())
                .unwrap_err()
                .contains("Widget exceeds window width")
        );
        viewport.set_widget_name(crate::ui::MUSIC_CAROUSEL_VIEWPORT);

        let search = Command::new("xdotool")
            .args(["search", "--onlyvisible", "--name", &format!("^{TITLE}$")])
            .output()
            .unwrap();
        assert!(search.status.success());
        let ids = String::from_utf8(search.stdout).unwrap();
        let id = ids.lines().next().unwrap();
        let bounds = card.compute_bounds(&window).unwrap();
        let scale = f64::from(window.scale_factor());
        let (dx, dy) = window.surface_transform();
        let x = ((f64::from(bounds.x() + bounds.width() / 2.0) + dx) * scale).round() as i32;
        let y = ((f64::from(bounds.y() + bounds.height() / 2.0) + dy) * scale).round() as i32;
        let moved = x + 54 * window.scale_factor();
        assert!(
            Command::new("xdotool")
                .args([
                    "mousemove",
                    "--window",
                    id,
                    &x.to_string(),
                    &y.to_string(),
                    "mousedown",
                    "1",
                    "mousemove",
                    "--window",
                    id,
                    &moved.to_string(),
                    &y.to_string(),
                    "sleep",
                    "0.05",
                    "mouseup",
                    "1",
                ])
                .status()
                .unwrap()
                .success()
        );
        pump_until(|| !centered());
        assert_eq!(clicks.get(), 0);
        rail.widget().set_visible(false);
        rail.widget().set_visible(true);
        pump_until(centered);
        assert!(
            Command::new("xdotool")
                .args([
                    "mousemove",
                    "--window",
                    id,
                    &x.to_string(),
                    &y.to_string(),
                    "click",
                    "1"
                ])
                .status()
                .unwrap()
                .success()
        );
        pump_until(|| clicks.get() == 1);
        window.close();
    }

    #[test]
    #[ignore = "requires Xvfb with native wheel input"]
    fn native_home_recommendation_rail_wheel_and_resize() {
        use crate::ui::music::tests::pump_until;
        use std::process::Command;

        gtk::init().unwrap();
        adw::init().unwrap();
        let window = gtk::Window::builder()
            .title("Karin synthetic Home recommendation rail")
            .default_width(340)
            .default_height(720)
            .build();
        let rail = Rail::new("music-home-wave-presets", "Назад", "Далее", false);
        let surface = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        for button in [&rail.backwards, &rail.forwards] {
            button.set_visible(true);
            button.set_sensitive(false);
            controls.append(button);
        }
        surface.append(&controls);
        surface.append(&rail.viewport);
        window.set_child(Some(&surface));
        for (index, copy) in rail.copies.iter().enumerate() {
            for card in 0..4 {
                let tag = ["active", "fun", "calm", "sad"][card];
                let button = wave_card(
                    &format!("Длинное название варианта {card}"),
                    Some("Настроение"),
                    preset_icon(WaveSettingCategory::Mood, tag),
                );
                button.set_focusable(index == 1);
                copy.append(&button);
            }
        }
        window.present();
        pump_until(|| rail.viewport.is_mapped() && rail.period.get() > 0.0);
        let assert_square_card = || {
            let first_card = rail.copies[1].first_child().unwrap();
            let bounds = first_card.compute_bounds(&rail.copies[1]).unwrap();
            let side = WAVE_CARD_SIDE as f32;
            assert_eq!((bounds.width(), bounds.height()), (side, side));
        };
        assert_square_card();
        let span = rail.period.get();
        let adjustment = rail.viewport.hadjustment();
        assert_eq!(adjustment.value(), span);
        assert!(rail.backwards.is_sensitive() && rail.forwards.is_sensitive());

        let search = Command::new("xdotool")
            .args([
                "search",
                "--onlyvisible",
                "--name",
                "^Karin synthetic Home recommendation rail$",
            ])
            .output()
            .unwrap();
        assert!(search.status.success());
        let ids = String::from_utf8(search.stdout).unwrap();
        let id = ids.lines().next().unwrap();
        let target = rail.viewport.compute_bounds(&window).unwrap();
        let scale = f64::from(window.scale_factor());
        let (dx, dy) = window.surface_transform();
        let x = ((f64::from(target.x() + target.width() / 2.0) + dx) * scale).round() as i32;
        let y = ((f64::from(target.y() + target.height() / 2.0) + dy) * scale).round() as i32;
        let wheel = |button: &str| {
            assert!(
                Command::new("xdotool")
                    .args([
                        "mousemove",
                        "--window",
                        id,
                        &x.to_string(),
                        &y.to_string(),
                        "click",
                        button
                    ])
                    .status()
                    .unwrap()
                    .success()
            );
        };
        wheel("4");
        pump_until(|| (adjustment.value() - (span * 2.0 - WHEEL_STEP)).abs() < 1.0);
        wheel("5");
        pump_until(|| (adjustment.value() - span).abs() < 1.0);
        wheel("5");
        pump_until(|| (adjustment.value() - (span + WHEEL_STEP)).abs() < 1.0);

        window.set_default_size(1100, 720);
        pump_until(|| {
            rail.period.get() == 0.0 && !rail.copies[0].is_mapped() && !rail.copies[2].is_mapped()
        });
        assert!(!rail.backwards.is_sensitive() && !rail.forwards.is_sensitive());
        assert_eq!(adjustment.value(), 0.0);
        assert_square_card();
        window.set_default_size(340, 720);
        pump_until(|| rail.period.get() == span && adjustment.value() == span);
        assert!(rail.backwards.is_sensitive() && rail.forwards.is_sensitive());
        let finite = Rail::discovery_shelf("test-finite", "Назад", "Далее");
        surface.remove(&rail.viewport);
        for (old, new) in [
            (&rail.backwards, &finite.backwards),
            (&rail.forwards, &finite.forwards),
        ] {
            controls.remove(old);
            controls.append(new);
        }
        surface.append(&finite.viewport);
        let cards = |index| {
            let button = gtk::Button::with_label(&format!("Карточка {index}"));
            button.set_size_request(146, 44);
            button
        };
        finite.set_cards(5, cards);
        let adjustment = finite.viewport.hadjustment();
        pump_until(|| finite.forwards.is_visible() && finite.forwards.is_sensitive());
        assert!(!finite.backwards.is_sensitive());
        assert!(
            finite.copies[0].first_child().is_none() && finite.copies[2].first_child().is_none()
        );
        assert_eq!(adjustment.value(), 0.0);

        finite.forwards.emit_clicked();
        pump_until(|| (adjustment.value() - adjustment.page_size() * 0.82).abs() < 1.0);
        finite.forwards.emit_clicked();
        finite.forwards.emit_clicked();
        pump_until(|| {
            (adjustment.value() - finite_edge(&adjustment)).abs() < 0.001
                && !finite.forwards.is_sensitive()
        });
        assert!(finite.backwards.is_sensitive());
        finite.set_cards(5, cards);
        pump_until(|| finite.backwards.is_sensitive());

        window.set_default_size(1100, 720);
        pump_until(|| !finite.forwards.is_visible() && !finite.backwards.is_visible());
        assert_eq!(adjustment.value(), 0.0);
        window.close();
    }
}
