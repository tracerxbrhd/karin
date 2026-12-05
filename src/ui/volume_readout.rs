// SPDX-License-Identifier: GPL-3.0-or-later

use crate::i18n::{tr, tr_format};
use std::{cell::RefCell, rc::Rc, time::Duration};

use gtk::{glib, prelude::*};

pub(super) struct VolumeControl {
    pub widget: gtk::Overlay,
    pub menu: gtk::MenuButton,
    pub scale: gtk::Scale,
}

pub(super) fn control(name: &str, initial_value: f64) -> VolumeControl {
    let menu = gtk::MenuButton::builder()
        .direction(gtk::ArrowType::Up)
        .width_request(44)
        .height_request(44)
        .css_classes(["flat"])
        .build();
    menu.set_widget_name(&format!("{name}-menu"));
    menu.update_property(&[gtk::accessible::Property::Label(tr!("Громкость", "Volume"))]);
    let popover = gtk::Popover::new();
    popover.set_position(gtk::PositionType::Top);
    menu.set_popover(Some(&popover));

    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.01);
    scale.set_widget_name(name);
    scale.set_draw_value(false);
    scale.set_width_request(140);
    scale.set_hexpand(true);
    scale.set_tooltip_text(Some(tr!("Громкость", "Volume")));
    scale.update_property(&[gtk::accessible::Property::Label(tr!(
        "Громкость воспроизведения",
        "Playback Volume"
    ))]);
    scale.set_value(initial_value);
    scale.set_sensitive(false);
    scale
        .bind_property("sensitive", &menu, "sensitive")
        .sync_create()
        .build();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    super::margins(&row, 12);
    row.append(&scale);
    row.append(&readout(&scale));
    popover.set_child(Some(&row));

    let widget = gtk::Overlay::new();
    widget.set_child(Some(&menu));
    let feedback = gtk::Label::builder()
        .halign(gtk::Align::Center)
        .valign(gtk::Align::End)
        .can_target(false)
        .visible(false)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    feedback.set_widget_name(&format!("{name}-wheel-percent"));
    feedback.add_css_class("karin-volume-wheel-percent");
    feedback.add_css_class("karin-font-secondary");
    feedback.add_css_class("numeric");
    widget.add_overlay(&feedback);
    widget.set_measure_overlay(&feedback, false);

    update_icon(&menu, &scale);
    let menu_ref = menu.downgrade();
    let feedback_ref = feedback.downgrade();
    scale.connect_value_changed(move |scale| {
        if let Some(menu) = menu_ref.upgrade() {
            update_icon(&menu, scale);
        }
        if let Some(feedback) = feedback_ref.upgrade().filter(gtk::Label::is_visible) {
            feedback.set_text(&percent(scale.value()));
        }
    });
    let timeout = Rc::new(RefCell::new(None::<glib::SourceId>));
    let feedback_ref = feedback.downgrade();
    let pending = Rc::clone(&timeout);
    widget.connect_unmap(move |_| {
        if let Some(source) = pending.take() {
            source.remove();
        }
        if let Some(feedback) = feedback_ref.upgrade() {
            feedback.set_visible(false);
        }
    });
    let feedback_ref = feedback.downgrade();
    super::music::volume_scroll::connect(&menu, &scale, move |volume| {
        let Some(feedback) = feedback_ref.upgrade() else {
            return;
        };
        if let Some(source) = timeout.take() {
            source.remove();
        }
        feedback.set_text(&percent(volume));
        feedback.set_visible(true);
        let pending = Rc::clone(&timeout);
        let feedback = feedback.downgrade();
        timeout.replace(Some(glib::timeout_add_local_once(
            Duration::from_millis(1000),
            move || {
                pending.take();
                if let Some(feedback) = feedback.upgrade() {
                    feedback.set_visible(false);
                }
            },
        )));
    });

    VolumeControl {
        widget,
        menu,
        scale,
    }
}

fn percent(volume: f64) -> String {
    format!("{:.0}%", (volume * 100.0).round())
}

fn update_icon(menu: &gtk::MenuButton, scale: &gtk::Scale) {
    let volume = scale.value();
    let icon = if volume == 0.0 {
        "karin-volume-mute-symbolic"
    } else if volume <= 1.0 / 3.0 {
        "karin-volume-low-symbolic"
    } else if volume <= 2.0 / 3.0 {
        "karin-volume-medium-symbolic"
    } else {
        "karin-volume-symbolic"
    };
    if menu.icon_name().as_deref() != Some(icon) {
        menu.set_icon_name(icon);
    }
    let value = tr_format!("Громкость: {}", "Volume: {}", percent(volume));
    if menu.tooltip_text().as_deref() != Some(&value) {
        menu.set_tooltip_text(Some(&value));
        menu.update_property(&[gtk::accessible::Property::Description(&value)]);
    }
}

fn readout(scale: &gtk::Scale) -> gtk::Label {
    let label = gtk::Label::builder()
        .width_chars(4)
        .xalign(1.0)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    label.set_widget_name(&format!("{}-percent", scale.widget_name()));
    label.add_css_class("caption");
    label.add_css_class("numeric");
    label.add_css_class("karin-font-secondary");
    let tooltip = scale.tooltip_text();
    let update = move |scale: &gtk::Scale, label: &gtk::Label| {
        let value = percent(scale.value());
        if label.text() != value {
            label.set_text(&value);
            scale.update_property(&[gtk::accessible::Property::ValueText(&value)]);
            if let Some(tooltip) = &tooltip {
                scale.set_tooltip_text(Some(&format!("{tooltip}: {value}")));
            }
        }
    };
    update(scale, &label);
    let readout = label.clone();
    // Value changes include renders from the shared player. Playback inputs
    // still use change-value, so updating the readout sends no audio command.
    scale.connect_value_changed(move |scale| update(scale, &readout));
    label
}
