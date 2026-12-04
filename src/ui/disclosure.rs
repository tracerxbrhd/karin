// SPDX-License-Identifier: GPL-3.0-or-later
//! Native triggers and animated bodies for inline disclosures.

use gtk::prelude::*;

pub(super) fn reveal_below(child: &impl IsA<gtk::Widget>) -> gtk::Revealer {
    let revealer = gtk::Revealer::builder()
        .child(child)
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .transition_duration(200)
        .build();
    show(&revealer, false);
    revealer
}

pub(super) fn show(revealer: &gtk::Revealer, shown: bool) {
    revealer.set_sensitive(shown);
    revealer.update_state(&[gtk::accessible::State::Hidden(!shown)]);
    revealer.set_reveal_child(shown);
}

pub(super) fn contains_focus(widget: &gtk::Widget) -> bool {
    widget
        .root()
        .and_then(|root| root.focus())
        .is_some_and(|focus| focus == *widget || focus.is_ancestor(widget))
}

pub(super) fn with_native_expander(
    expander: &gtk::Expander,
    content: &impl IsA<gtk::Widget>,
) -> gtk::Box {
    // GtkExpander removes its child from the layout when it closes. Keep
    // the native header and let a sibling revealer finish drawing the content.
    let revealer = reveal_below(content);
    show(&revealer, expander.is_expanded());
    expander.update_relation(&[gtk::accessible::Relation::Controls(
        &[revealer.upcast_ref()],
    )]);
    expander.connect_expanded_notify({
        let revealer = revealer.clone();
        move |expander| {
            let expanded = expander.is_expanded();
            if !expanded && contains_focus(revealer.upcast_ref()) {
                expander.grab_focus();
            }
            show(&revealer, expanded);
        }
    });
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    container.append(expander);
    container.append(&revealer);
    container
}
