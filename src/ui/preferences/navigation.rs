// SPDX-License-Identifier: GPL-3.0-or-later
//! The settings dialog's left-hand table of contents.

use crate::i18n::{tr, tr_format};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use gtk::glib;

use crate::ui::disclosure;
const JUMP_DURATION_MS: u32 = 260;
const HIGHLIGHT_DURATION: Duration = Duration::from_millis(720);
const HIGHLIGHT: &str = "karin-preferences-jump-highlight";
const HIGHLIGHT_MOTION: &str = "karin-preferences-jump-motion";

struct Category {
    name: &'static str,
    group: adw::PreferencesGroup,
}

pub(super) struct Page {
    name: &'static str,
    title: &'static str,
    icon: &'static str,
    pub(super) widget: gtk::ScrolledWindow,
    jump: Rc<CategoryJump>,
    content: gtk::Box,
    description: gtk::Label,
    categories: Vec<Category>,
}

impl Page {
    pub(super) fn new(name: &'static str, title: &'static str, icon: &'static str) -> Self {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 24);
        content.add_css_class("karin-font-primary");
        content.add_css_class("karin-preferences-content");
        let description = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .visible(false)
            .css_classes(["dim-label"])
            .build();
        content.append(&description);
        let clamp = adw::Clamp::builder()
            .maximum_size(640)
            .tightening_threshold(500)
            .child(&content)
            .build();
        let viewport = gtk::Viewport::builder()
            .child(&clamp)
            .scroll_to_focus(true)
            .build();
        let widget = gtk::ScrolledWindow::builder()
            .child(&viewport)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .vexpand(true)
            .accessible_role(gtk::AccessibleRole::TabPanel)
            .build();
        widget.set_widget_name(&format!("preferences-{name}"));
        widget.update_property(&[gtk::accessible::Property::Label(title)]);
        let jump = CategoryJump::new(&widget, &viewport);
        Self {
            name,
            title,
            icon,
            widget,
            jump,
            content,
            description,
            categories: Vec::new(),
        }
    }

    pub(super) fn add(&mut self, name: &'static str, group: &adw::PreferencesGroup) {
        group.set_widget_name(&format!("preferences-group-{name}"));
        self.content.append(group);
        self.categories.push(Category {
            name,
            group: group.clone(),
        });
    }

    pub(super) fn set_description(&self, description: &str) {
        self.description.set_label(description);
        self.description.set_visible(!description.is_empty());
    }
}

pub(super) fn mount(dialog: &adw::Dialog, pages: [&Page; 3]) {
    let sections = gtk::Stack::builder()
        .hhomogeneous(false)
        .vhomogeneous(false)
        .hexpand(true)
        .vexpand(true)
        .build();
    let nav_content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    nav_content.add_css_class("karin-font-primary");
    nav_content.add_css_class("karin-preferences-navigation-content");
    let sidebar = gtk::ScrolledWindow::builder()
        .child(&nav_content)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .width_request(212)
        .vexpand(true)
        .accessible_role(gtk::AccessibleRole::Navigation)
        .build();
    sidebar.set_widget_name("preferences-navigation");
    sidebar.add_css_class("karin-preferences-navigation");
    sidebar.update_property(&[gtk::accessible::Property::Label(tr!(
        "Разделы настроек",
        "Preferences Sections"
    ))]);

    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        695.0,
        adw::LengthUnit::Px,
    ));
    narrow.add_setter(&sidebar, "width-request", Some(&52_i32.to_value()));

    let mut first: Option<gtk::ToggleButton> = None;
    for page in pages {
        sections.add_named(&page.widget, Some(page.name));
        let button = gtk::ToggleButton::new();
        button.set_widget_name(&format!("preferences-section-{}", page.name));
        button.set_accessible_role(gtk::AccessibleRole::Tab);
        button.add_css_class("flat");
        button.add_css_class("karin-preferences-section");
        button.set_group(first.as_ref());
        button.set_tooltip_text(Some(page.title));
        button.update_property(&[gtk::accessible::Property::Label(page.title)]);
        let face = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        face.set_halign(gtk::Align::Start);
        let label = gtk::Label::new(Some(page.title));
        face.append(&gtk::Image::from_icon_name(page.icon));
        face.append(&label);
        button.set_child(Some(&face));
        narrow.add_setter(&label, "visible", Some(&false.to_value()));
        narrow.add_setter(&face, "halign", Some(&gtk::Align::Center.to_value()));

        let categories = gtk::Box::new(gtk::Orientation::Vertical, 0);
        categories.set_margin_top(3);
        let list = category_list(page, None);
        categories.append(&list);

        let popup = gtk::Popover::new();
        popup.set_child(Some(&category_list(page, Some(&popup))));
        let quick = gtk::MenuButton::builder()
            .direction(gtk::ArrowType::Right)
            .icon_name("view-list-symbolic")
            .popover(&popup)
            .tooltip_text(tr!("Категории", "Categories"))
            .visible(false)
            .css_classes(["flat", "karin-preferences-quick"])
            .build();
        quick.set_widget_name(&format!("preferences-categories-{}", page.name));
        quick.update_property(&[gtk::accessible::Property::Label(&tr_format!(
            "Категории раздела «{}»",
            "Categories in {}",
            page.title,
        ))]);
        categories.append(&quick);
        bind_category_width(&narrow, &button, &list, &quick);

        let branch = disclosure::reveal_below(&categories);
        branch.set_widget_name(&format!("preferences-branch-{}", page.name));
        let item = gtk::Box::new(gtk::Orientation::Vertical, 0);
        item.append(&button);
        item.append(&branch);
        nav_content.append(&item);
        button.update_state(&[
            gtk::accessible::State::Selected(Some(false)),
            gtk::accessible::State::Expanded(Some(false)),
        ]);
        button.update_relation(&[gtk::accessible::Relation::Controls(&[
            page.widget.upcast_ref::<gtk::Accessible>(),
            branch.upcast_ref::<gtk::Accessible>(),
        ])]);
        button.connect_toggled({
            let sections = sections.downgrade();
            let name = page.name;
            move |button| {
                let active = button.is_active();
                if !active {
                    let return_focus = disclosure::contains_focus(branch.upcast_ref());
                    quick.popdown();
                    if return_focus {
                        button.grab_focus();
                    }
                }
                disclosure::show(&branch, active);
                button.update_state(&[
                    gtk::accessible::State::Selected(Some(active)),
                    gtk::accessible::State::Expanded(Some(active)),
                ]);
                if active && let Some(sections) = sections.upgrade() {
                    sections.set_visible_child_name(name);
                }
            }
        });
        first.get_or_insert(button);
    }
    if let Some(first) = first {
        first.set_active(true);
    }

    let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    body.append(&sidebar);
    body.append(&sections);
    let frame = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&adw::WindowTitle::new(
        tr!("Настройки", "Preferences"),
        "",
    )));
    frame.add_top_bar(&header);
    frame.set_content(Some(&body));
    dialog.set_child(Some(&frame));
    dialog.add_breakpoint(narrow);
}

fn bind_category_width(
    narrow: &adw::Breakpoint,
    section: &gtk::ToggleButton,
    list: &gtk::Box,
    quick: &gtk::MenuButton,
) {
    let section = section.downgrade();
    let list = list.downgrade();
    let quick = quick.downgrade();
    let update = move |compact: bool| {
        let (Some(section), Some(list), Some(quick)) =
            (section.upgrade(), list.upgrade(), quick.upgrade())
        else {
            return;
        };
        let hiding = if compact {
            list.upcast_ref::<gtk::Widget>()
        } else {
            quick.upcast_ref::<gtk::Widget>()
        };
        let return_focus = disclosure::contains_focus(hiding);
        if !compact {
            quick.popdown();
        }
        if return_focus {
            section.grab_focus();
        }
        list.set_visible(!compact);
        quick.set_visible(compact);
    };
    narrow.connect_apply({
        let update = update.clone();
        move |_| update(true)
    });
    narrow.connect_unapply(move |_| update(false));
}

fn category_list(page: &Page, popup: Option<&gtk::Popover>) -> gtk::Box {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
    list.add_css_class("karin-font-primary");
    list.add_css_class(if popup.is_some() {
        "karin-preferences-popup"
    } else {
        "karin-preferences-categories"
    });
    let prefix = if popup.is_some() {
        "preferences-compact-category"
    } else {
        "preferences-category"
    };
    for category in &page.categories {
        let title = category.group.title();
        let jump = gtk::Button::builder()
            .css_classes(["flat", "karin-preferences-category"])
            .child(
                &gtk::Label::builder()
                    .label(title.as_str())
                    .xalign(0.0)
                    .build(),
            )
            .build();
        jump.set_widget_name(&format!("{prefix}-{}", category.name));
        jump.connect_clicked({
            let group = category.group.downgrade();
            let jump = page.jump.clone();
            let popup = popup.map(gtk::Popover::downgrade);
            move |_| {
                if let Some(popup) = popup.as_ref().and_then(glib::WeakRef::upgrade) {
                    popup.popdown();
                }
                jump.request(group.clone());
            }
        });
        list.append(&jump);
    }
    list
}

#[derive(Default)]
struct CategoryJump {
    viewport: glib::WeakRef<gtk::Viewport>,
    generation: Cell<u64>,
    setting_position: Cell<bool>,
    animation: RefCell<Option<adw::TimedAnimation>>,
    highlight: RefCell<Option<(glib::WeakRef<adw::PreferencesGroup>, glib::SourceId)>>,
}

impl CategoryJump {
    fn new(scroller: &gtk::ScrolledWindow, viewport: &gtk::Viewport) -> Rc<Self> {
        let jump = Rc::new(Self {
            viewport: viewport.downgrade(),
            ..Self::default()
        });
        scroller.vadjustment().connect_value_changed({
            let jump = Rc::downgrade(&jump);
            move |_| {
                let Some(jump) = jump.upgrade() else {
                    return;
                };
                let active = jump.animation.borrow().is_some() || jump.highlight.borrow().is_some();
                if active && !jump.setting_position.get() {
                    jump.cancel();
                }
            }
        });
        scroller.connect_unmap({
            let jump = Rc::downgrade(&jump);
            move |_| {
                if let Some(jump) = jump.upgrade() {
                    jump.cancel();
                }
            }
        });
        jump
    }

    fn request(self: &Rc<Self>, group: glib::WeakRef<adw::PreferencesGroup>) {
        self.cancel();
        let generation = self.generation.get();
        let jump = Rc::downgrade(self);
        // Let the compact popover return focus before recording the focus owner.
        glib::idle_add_local_once(move || {
            if let Some(jump) = jump.upgrade()
                && jump.generation.get() == generation
                && let Some(group) = group.upgrade().filter(|group| group.is_mapped())
            {
                jump.start(&group);
            }
        });
    }

    fn start(self: &Rc<Self>, group: &adw::PreferencesGroup) {
        let Some(viewport) = self.viewport.upgrade() else {
            return;
        };
        let Some(adjustment) = viewport.vadjustment() else {
            return;
        };
        let Some(bounds) = viewport
            .child()
            .and_then(|content| group.compute_bounds(&content))
        else {
            return;
        };
        let focus = focused_widget(&viewport)
            .as_ref()
            .map(gtk::Widget::downgrade);
        let from = adjustment.value();
        let lower = adjustment.lower();
        let upper = (adjustment.upper() - adjustment.page_size()).max(lower);
        let to = (f64::from(bounds.y()) - 12.0).clamp(lower, upper);
        if !viewport.settings().is_gtk_enable_animations() || (from - to).abs() < 1.0 {
            self.set_position(&adjustment, to);
            self.finish(&viewport, group, focus);
            return;
        }

        let target = adw::CallbackAnimationTarget::new({
            let adjustment = adjustment.downgrade();
            let jump = Rc::downgrade(self);
            move |position| {
                if let (Some(adjustment), Some(jump)) = (adjustment.upgrade(), jump.upgrade()) {
                    jump.set_position(&adjustment, position);
                }
            }
        });
        let animation = adw::TimedAnimation::new(&viewport, from, to, JUMP_DURATION_MS, target);
        animation.set_easing(adw::Easing::EaseInOutCubic);
        animation.connect_done({
            let jump = Rc::downgrade(self);
            let group = group.downgrade();
            let generation = self.generation.get();
            move |_| {
                if let Some(jump) = jump.upgrade()
                    && jump.generation.get() == generation
                {
                    jump.animation.take();
                    if let (Some(viewport), Some(group)) =
                        (jump.viewport.upgrade(), group.upgrade())
                        && group.is_mapped()
                    {
                        jump.finish(&viewport, &group, focus.clone());
                    }
                }
            }
        });
        self.animation.replace(Some(animation.clone()));
        animation.play();
    }

    fn finish(
        self: &Rc<Self>,
        viewport: &gtk::Viewport,
        group: &adw::PreferencesGroup,
        focus: Option<glib::WeakRef<gtk::Widget>>,
    ) {
        let prior_focus = focus.as_ref().and_then(glib::WeakRef::upgrade);
        if focused_widget(viewport) == prior_focus {
            // Moving focus into the group must not let GTK issue a competing
            // scroll to an inner control after the category jump lands.
            let scroll_to_focus = viewport.is_scroll_to_focus();
            viewport.set_scroll_to_focus(false);
            group.child_focus(gtk::DirectionType::TabForward);
            viewport.set_scroll_to_focus(scroll_to_focus);
        }
        group.add_css_class(HIGHLIGHT);
        if viewport.settings().is_gtk_enable_animations()
            && !adw::StyleManager::for_display(&viewport.display()).is_high_contrast()
        {
            group.add_css_class(HIGHLIGHT_MOTION);
        }
        let source = glib::timeout_add_local_once(HIGHLIGHT_DURATION, {
            let jump = Rc::downgrade(self);
            move || {
                if let Some(jump) = jump.upgrade()
                    && let Some((group, _)) = jump.highlight.take()
                    && let Some(group) = group.upgrade()
                {
                    clear_highlight(&group);
                }
            }
        });
        self.highlight.replace(Some((group.downgrade(), source)));
    }

    fn set_position(&self, adjustment: &gtk::Adjustment, position: f64) {
        self.setting_position.set(true);
        adjustment.set_value(position);
        self.setting_position.set(false);
    }

    fn cancel(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        if let Some(animation) = self.animation.take() {
            animation.pause();
        }
        if let Some((group, source)) = self.highlight.take() {
            source.remove();
            if let Some(group) = group.upgrade() {
                clear_highlight(&group);
            }
        }
    }
}

fn focused_widget(viewport: &gtk::Viewport) -> Option<gtk::Widget> {
    viewport.root().and_then(|root| root.focus())
}

fn clear_highlight(group: &adw::PreferencesGroup) {
    group.remove_css_class(HIGHLIGHT);
    group.remove_css_class(HIGHLIGHT_MOTION);
}
