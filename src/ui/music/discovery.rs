// SPDX-License-Identifier: GPL-3.0-or-later
//! Account-scoped music discovery. Catalog and transport use the shared routes.

use super::{home::carousel::Rail, *};
use crate::{
    music::{
        SearchPlaylist,
        home_recommendations::{
            DiscoveryChart, DiscoveryChartProgress, DiscoveryRecommendations, HomeRecommendation,
        },
        wave::WaveDiscovery,
    },
    queue::PlaybackOrigin,
};

mod scenarios;

const CHART_PREVIEW: usize = 6;

#[derive(Clone, Copy)]
enum Source {
    Landing,
    Scenarios,
    Chart,
}

impl Source {
    fn error(self) -> &'static str {
        match self {
            Self::Landing => "Не удалось обновить подборки Яндекс Музыки.",
            Self::Scenarios => "Не удалось обновить сценарии «Моей волны».",
            Self::Chart => "Не удалось обновить чарт.",
        }
    }
}

enum Feed {
    Landing(DiscoveryRecommendations),
    Scenarios(WaveDiscovery),
    Chart(DiscoveryChart),
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Load {
    #[default]
    Idle,
    Loading(u64),
    Ready,
    Partial,
    Failed,
}

struct Shelf {
    widget: gtk::Box,
    rail: Rail,
}

impl Shelf {
    fn new(name: &str, title: &str) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 6);
        widget.set_widget_name(name);
        widget.set_visible(false);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 3);
        row.append(&heading(title, "title-3", 2));
        let rail = Rail::discovery_shelf(
            name,
            &format!("{title}: прокрутить влево"),
            &format!("{title}: прокрутить вправо"),
        );
        for arrow in [&rail.backwards, &rail.forwards] {
            row.append(arrow);
        }
        widget.append(&row);
        widget.append(rail.widget());
        Self { widget, rail }
    }

    fn render(&self, this: &Rc<Controller>, generation: u64, cards: &[HomeRecommendation]) {
        self.rail.set_cards(cards.len(), |index| {
            let item = cards[index].clone();
            let title = item.title();
            let (action, subtitle) = match &item {
                HomeRecommendation::Album { artists, .. } => (
                    "Открыть альбом",
                    if artists.is_empty() {
                        "Новый релиз".into()
                    } else {
                        artists.join(", ")
                    },
                ),
                HomeRecommendation::Playlist(playlist) => (
                    "Открыть плейлист",
                    playlist
                        .track_count
                        .map_or_else(|| "Плейлист".into(), track_count_text),
                ),
            };
            let tile = catalog_layout::catalog_tile(
                this.artwork.as_ref(),
                item.cover(),
                title,
                &subtitle,
                catalog_layout::CatalogTileStyle::Discovery,
            );
            tile.set_widget_name("music-discovery-cover-card");
            tile.add_css_class("music-discovery-cover-card");
            tile.update_property(&[gtk::accessible::Property::Label(&format!(
                "{action}: {title}"
            ))]);
            connect_card(this, generation, &tile, move |this| match &item {
                HomeRecommendation::Album { id, .. } => this.open_album(id.clone()),
                HomeRecommendation::Playlist(playlist) => {
                    this.open_search_playlist(playlist.clone(), 0)
                }
            });
            tile
        });
        self.widget.set_visible(!cards.is_empty());
    }

    fn clear(&self) {
        self.rail.set_cards(0, |_| unreachable!());
        self.widget.set_visible(false);
    }
}

struct Chart {
    widget: gtk::Box,
    open: gtk::Button,
    playlist: Rc<RefCell<Option<SearchPlaylist>>>,
    rows: gtk::ListBox,
}

impl Chart {
    fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 6);
        widget.set_widget_name("music-discovery-chart");
        widget.set_visible(false);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        header.append(&heading("Чарт", "title-3", 2));
        let open = gtk::Button::builder()
            .label("Весь чарт")
            .valign(gtk::Align::Center)
            .build();
        open.add_css_class("flat");
        open.set_widget_name("music-discovery-chart-open");
        header.append(&open);
        widget.append(&header);
        let rows = list();
        widget.append(&rows);
        Self {
            widget,
            open,
            rows,
            playlist: Rc::default(),
        }
    }

    fn bind(&self, this: &Rc<Controller>) {
        let weak = Rc::downgrade(this);
        let playlist = self.playlist.clone();
        self.open.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade().filter(|this| active_account(this, None))
                && let Some(chart) = playlist.borrow().clone()
            {
                this.open_search_playlist(chart, 0);
            }
        });
    }

    fn clear(&self) {
        clear_list(&self.rows);
        self.playlist.replace(None);
        self.widget.set_visible(false);
    }

    fn render(&self, this: &Rc<Controller>, chart: DiscoveryChart) {
        self.clear();
        let playlist = chart.playlist;
        let id = &playlist.id;
        let tracks: Vec<_> = chart
            .tracks
            .iter()
            .map(|ranked| ranked.track.clone())
            .collect();
        let context = PlaybackContext::new(
            ContextKind::Playlist,
            Some(format!("{}:{}", id.owner, id.kind)),
            tracks,
            0,
            playlist
                .track_count
                .is_some_and(|count| count > chart.tracks.len() as u64),
        )
        .ok()
        .map(|context| {
            context
                .with_origin(PlaybackOrigin::Playlist {
                    owner: id.owner.clone(),
                    kind: id.kind.clone(),
                })
                .with_display_name(Some(Arc::from(playlist.title.as_str())))
        });
        if let Some(context) = context {
            for (index, ranked) in chart.tracks.into_iter().take(CHART_PREVIEW).enumerate() {
                let selected = context.with_current_index(index);
                let title = format!("{} место: {}", ranked.position, ranked.track.title);
                let row = this.track_row_source(
                    &self.rows,
                    ranked.track,
                    Rc::new(move || selected.clone()),
                );
                row.update_property(&[gtk::accessible::Property::Label(&title)]);
                if let Some(body) = row.child().and_downcast::<gtk::Box>() {
                    body.prepend(&rank_badge(ranked.position, ranked.progress));
                }
            }
        }
        self.playlist.replace(Some(playlist));
        self.widget.set_visible(true);
    }
}

fn rank_badge(position: usize, progress: Option<DiscoveryChartProgress>) -> gtk::Box {
    use DiscoveryChartProgress::{Down, New, Same, Up};
    let badge = gtk::Box::new(gtk::Orientation::Vertical, 1);
    badge.add_css_class("music-discovery-rank");
    badge.set_width_request(30);
    badge.set_valign(gtk::Align::Center);
    let label = gtk::Label::new(Some(&position.to_string()));
    label.add_css_class("heading");
    badge.append(&label);
    if let Some(progress) = progress {
        let (icon, description) = match progress {
            Up => ("go-up-symbolic", "Поднялся в чарте"),
            Down => ("go-down-symbolic", "Опустился в чарте"),
            Same => ("list-remove-symbolic", "Позиция не изменилась"),
            New => ("starred-symbolic", "Впервые в чарте"),
        };
        let marker = gtk::Image::from_icon_name(icon);
        marker.set_pixel_size(10);
        marker.add_css_class("dim-label");
        marker.set_tooltip_text(Some(description));
        marker.update_property(&[gtk::accessible::Property::Label(description)]);
        badge.append(&marker);
    }
    badge
}

pub(super) struct Discovery {
    pub widget: gtk::Box,
    personal_tab: gtk::ToggleButton,
    trends_tab: gtk::ToggleButton,
    sections: gtk::Stack,
    personal: Shelf,
    releases: Shelf,
    editorial: Shelf,
    scenarios: scenarios::Scenarios,
    chart: Chart,
    feedback: gtk::Box,
    status: gtk::Label,
    spinner: gtk::Spinner,
    retry: gtk::Button,
    loads: [Cell<Load>; 3],
    serial: Cell<u64>,
}

impl Discovery {
    pub(super) fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 16);
        widget.set_widget_name("music-discovery");
        let heading = heading("Что послушать", "title-1", 1);
        heading.add_css_class("music-discovery-title");
        widget.append(&heading);

        let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        tabs.set_halign(gtk::Align::Start);
        let personal_tab = section_switch("Для вас", "music-discovery-for-you");
        let trends_tab = section_switch("Тренды", "music-discovery-trends");
        trends_tab.set_group(Some(&personal_tab));
        personal_tab.set_active(true);
        tabs.append(&personal_tab);
        tabs.append(&trends_tab);
        widget.append(&tabs);

        let sections = gtk::Stack::builder()
            .vhomogeneous(false)
            .hhomogeneous(false)
            .build();
        let personal_page = gtk::Box::new(gtk::Orientation::Vertical, 23);
        let trends_page = gtk::Box::new(gtk::Orientation::Vertical, 23);
        let personal = Shelf::new("music-discovery-personal", "Подборки для вас");
        let releases = Shelf::new("music-discovery-releases", "Новые релизы");
        let editorial = Shelf::new("music-discovery-editorial", "Подборки Яндекс Музыки");
        let scenarios = scenarios::Scenarios::new();
        let chart = Chart::new();
        personal_page.append(&personal.widget);
        personal_page.append(&scenarios.widget);
        trends_page.append(&releases.widget);
        trends_page.append(&chart.widget);
        trends_page.append(&editorial.widget);
        sections.add_named(&personal_page, Some("for-you"));
        sections.add_named(&trends_page, Some("trends"));

        let feedback = gtk::Box::new(gtk::Orientation::Horizontal, 9);
        feedback.set_visible(false);
        let spinner = gtk::Spinner::new();
        spinner.set_valign(gtk::Align::Center);
        let status = text("", "dim-label");
        status.set_widget_name("music-discovery-status");
        let retry = gtk::Button::with_label("Повторить");
        retry.set_widget_name("music-discovery-retry");
        retry.set_valign(gtk::Align::Center);
        feedback.append(&spinner);
        feedback.append(&status);
        feedback.append(&retry);
        widget.append(&feedback);
        widget.append(&sections);

        Self {
            widget,
            personal_tab,
            trends_tab,
            sections,
            personal,
            releases,
            editorial,
            scenarios,
            chart,
            feedback,
            status,
            spinner,
            retry,
            loads: Default::default(),
            serial: Cell::new(0),
        }
    }

    pub(super) fn bind(&self, this: &Rc<Controller>) {
        for tab in [&self.personal_tab, &self.trends_tab] {
            let weak = Rc::downgrade(this);
            tab.connect_toggled(move |button| {
                if button.is_active()
                    && let Some(this) = weak.upgrade()
                {
                    let discovery = &this.widgets.discovery;
                    let trends = discovery.trends_tab.is_active();
                    discovery.sections.set_visible_child_name(if trends {
                        "trends"
                    } else {
                        "for-you"
                    });
                    discovery.load(&this, false);
                }
            });
        }
        let weak = Rc::downgrade(this);
        self.widget.connect_map(move |_| {
            if let Some(this) = weak.upgrade() {
                this.widgets.discovery.load(&this, false);
            }
        });
        let weak = Rc::downgrade(this);
        self.retry.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.widgets.discovery.load(&this, true);
            }
        });
        self.chart.bind(this);
    }

    pub(super) fn clear(&self) {
        for load in &self.loads {
            load.set(Load::Idle);
        }
        for shelf in [&self.personal, &self.releases, &self.editorial] {
            shelf.clear();
        }
        self.scenarios.clear();
        self.chart.clear();
        self.feedback.set_visible(false);
        self.spinner.stop();
        self.personal_tab.set_active(true);
    }

    pub(super) fn update_wave(&self, this: &Controller) {
        self.scenarios.update_active(this);
    }

    fn visible_sources(&self) -> [Source; 2] {
        let extra = if self.trends_tab.is_active() {
            Source::Chart
        } else {
            Source::Scenarios
        };
        [Source::Landing, extra]
    }

    fn state(&self, source: Source) -> &Cell<Load> {
        &self.loads[source as usize]
    }

    pub(super) fn loading(&self) -> bool {
        self.visible_sources()
            .into_iter()
            .any(|source| matches!(self.state(source).get(), Load::Loading(_)))
    }

    pub(super) fn load(&self, this: &Rc<Controller>, refresh: bool) {
        if !self.widget.is_mapped() {
            return;
        }
        let (generation, token) = {
            let model = this.model.borrow();
            if model.closed || !model.account_valid {
                return;
            }
            let Some(token) = model.token.clone() else {
                return;
            };
            (model.generation, token)
        };
        let Some(service) = this.service.clone() else {
            return;
        };
        for source in self.visible_sources() {
            let state = self.state(source);
            if matches!(state.get(), Load::Loading(_)) || (!refresh && state.get() != Load::Idle) {
                continue;
            }
            let serial = self.serial.get().wrapping_add(1);
            self.serial.set(serial);
            state.set(Load::Loading(serial));
            let (service, token) = (service.clone(), token.clone());
            let weak = Rc::downgrade(this);
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || match source {
                    Source::Landing => service.discovery_recommendations(&token).map(Feed::Landing),
                    Source::Scenarios => {
                        service.personal_wave_discovery(&token).map(Feed::Scenarios)
                    }
                    Source::Chart => service.discovery_chart(&token).map(Feed::Chart),
                })
                .await;
                let Some(this) = weak
                    .upgrade()
                    .filter(|this| active_account(this, Some(generation)))
                else {
                    return;
                };
                let discovery = &this.widgets.discovery;
                let state = discovery.state(source);
                if state.get() != Load::Loading(serial) {
                    return;
                }
                state.set(match &result {
                    Ok(Ok(Feed::Scenarios(data))) if data.catalogue_partial => Load::Partial,
                    Ok(Ok(_)) => Load::Ready,
                    _ => Load::Failed,
                });
                match result {
                    Ok(Ok(Feed::Landing(data))) => {
                        discovery.personal.render(&this, generation, &data.personal);
                        discovery.releases.render(&this, generation, &data.releases);
                        discovery
                            .editorial
                            .render(&this, generation, &data.editorial);
                    }
                    Ok(Ok(Feed::Scenarios(data))) => discovery.scenarios.render(&this, &data),
                    Ok(Ok(Feed::Chart(chart))) => discovery.chart.render(&this, chart),
                    _ => {}
                }
                discovery.render_feedback();
                this.render_catalog_refresh();
            });
        }
        self.render_feedback();
        this.render_catalog_refresh();
    }

    fn render_feedback(&self) {
        let loading = self.loading();
        let errors: Vec<_> = self
            .visible_sources()
            .into_iter()
            .filter_map(|source| match self.state(source).get() {
                Load::Failed => Some(source.error()),
                Load::Partial => Some("Часть сценариев «Моей волны» недоступна."),
                _ => None,
            })
            .collect();
        let empty = !self
            .sections
            .visible_child()
            .and_downcast::<gtk::Box>()
            .is_some_and(|page| {
                std::iter::successors(page.first_child(), WidgetExt::next_sibling)
                    .any(|child| child.is_visible())
            });
        let status = if !errors.is_empty() {
            errors.join(" ")
        } else if loading {
            "Загружаем музыку…".into()
        } else if empty {
            "Здесь пока нет подборок.".into()
        } else {
            String::new()
        };
        self.status.set_text(&status);
        self.spinner.set_spinning(loading);
        self.spinner.set_visible(loading);
        self.retry.set_visible(!loading && !errors.is_empty());
        self.feedback.set_visible(!status.is_empty());
    }
}

fn section_switch(label: &str, name: &str) -> gtk::ToggleButton {
    let toggle = gtk::ToggleButton::with_label(label);
    toggle.set_widget_name(name);
    toggle.add_css_class("flat");
    toggle.add_css_class("music-discovery-switch");
    toggle
}

fn heading(title: &str, class: &str, level: i32) -> gtk::Label {
    let label = text(title, class);
    label.set_accessible_role(gtk::AccessibleRole::Heading);
    label.update_property(&[gtk::accessible::Property::Level(level)]);
    label
}

fn active_account(this: &Controller, generation: Option<u64>) -> bool {
    let model = this.model.borrow();
    !model.closed && model.account_valid && generation.is_none_or(|value| value == model.generation)
}

fn connect_card(
    this: &Rc<Controller>,
    generation: u64,
    card: &gtk::Button,
    run: impl Fn(&Rc<Controller>) + 'static,
) {
    let weak = Rc::downgrade(this);
    card.connect_clicked(move |_| {
        if let Some(this) = weak
            .upgrade()
            .filter(|this| active_account(this, Some(generation)))
        {
            run(&this);
        }
    });
}
