// SPDX-License-Identifier: GPL-3.0-or-later
//! The settings dialog's right-hand table of contents.

use adw::prelude::*;
use gtk::glib;

struct Category {
    name: &'static str,
    group: adw::PreferencesGroup,
}

pub(super) struct Page {
    name: &'static str,
    title: &'static str,
    icon: &'static str,
    pub(super) widget: gtk::ScrolledWindow,
    viewport: gtk::Viewport,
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
        Self {
            name,
            title,
            icon,
            widget,
            viewport,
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
    sidebar.update_property(&[gtk::accessible::Property::Label("Разделы настроек")]);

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

        let branch = gtk::Box::new(gtk::Orientation::Vertical, 2);
        branch.set_visible(false);
        let list = category_list(page, None);
        narrow.add_setter(&list, "visible", Some(&false.to_value()));
        branch.append(&list);

        let popup = gtk::Popover::new();
        popup.set_child(Some(&category_list(page, Some(&popup))));
        let quick = gtk::MenuButton::builder()
            .direction(gtk::ArrowType::Left)
            .icon_name("view-list-symbolic")
            .popover(&popup)
            .tooltip_text("Категории")
            .visible(false)
            .css_classes(["flat", "karin-preferences-quick"])
            .build();
        quick.set_widget_name(&format!("preferences-categories-{}", page.name));
        quick.update_property(&[gtk::accessible::Property::Label(&format!(
            "Категории раздела «{}»",
            page.title,
        ))]);
        narrow.add_setter(&quick, "visible", Some(&true.to_value()));
        branch.append(&quick);

        let item = gtk::Box::new(gtk::Orientation::Vertical, 3);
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
                branch.set_visible(active);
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
    body.append(&sections);
    body.append(&sidebar);
    let frame = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&adw::WindowTitle::new("Настройки", "")));
    frame.add_top_bar(&header);
    frame.set_content(Some(&body));
    dialog.set_child(Some(&frame));
    dialog.add_breakpoint(narrow);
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
            let viewport = page.viewport.downgrade();
            let popup = popup.map(gtk::Popover::downgrade);
            move |_| {
                if let Some(popup) = popup.as_ref().and_then(glib::WeakRef::upgrade) {
                    popup.popdown();
                }
                let group = group.clone();
                let viewport = viewport.clone();
                glib::idle_add_local_once(move || {
                    let (Some(group), Some(viewport)) = (group.upgrade(), viewport.upgrade())
                    else {
                        return;
                    };
                    if !group.is_mapped() {
                        return;
                    }
                    if let Some(content) = viewport.child()
                        && let Some(bounds) = group.compute_bounds(&content)
                        && let Some(adjustment) = viewport.vadjustment()
                    {
                        adjustment.set_value(f64::from(bounds.y()) - 12.0);
                    }
                    group.child_focus(gtk::DirectionType::TabForward);
                });
            }
        });
        list.append(&jump);
    }
    list
}
