// SPDX-License-Identifier: GPL-3.0-or-later
//! Account-scoped music discovery. Catalog and transport use the shared routes.

use super::{home::carousel::Rail, *};
use crate::i18n::{Text, tr, tr_format};
use crate::{
    music::{
        SearchPlaylist,
        home_recommendations::{
            DiscoveryChart, DiscoveryChartProgress, DiscoveryMix, DiscoveryMixDestination,
            DiscoveryRecommendations, HomeRecommendation,
        },
        wave::WaveDiscovery,
    },
    queue::PlaybackOrigin,
};

mod featured_layout;
mod scenarios;

const CHART_PREVIEW: usize = 6;
const TRACK_PREVIEW: usize = 4;

#[derive(Clone, Copy)]
enum Source {
    Landing,
    Scenarios,
    Chart,
    Mixes,
    Tracks,
    PersonalReleases,
}

impl Source {
    fn error(self) -> &'static str {
        match self {
            Self::Landing => tr!(
                "Не удалось обновить подборки Яндекс Музыки.",
                "Could not refresh Yandex Music selections."
            ),
            Self::Scenarios => tr!(
                "Не удалось обновить сценарии «Моей волны».",
                "Could not refresh My Wave modes."
            ),
            Self::Chart => tr!("Не удалось обновить чарт.", "Could not refresh the chart."),
            Self::Mixes => tr!("Не удалось обновить миксы.", "Could not refresh mixes."),
            Self::Tracks => tr!(
                "Не удалось получить треки из ваших подборок.",
                "Could not load tracks from your selections."
            ),
            Self::PersonalReleases => tr!(
                "Не удалось обновить ваши новые релизы.",
                "Could not refresh your new releases."
            ),
        }
    }
}

enum Feed {
    Landing(DiscoveryRecommendations),
    Scenarios(WaveDiscovery),
    Chart(DiscoveryChart),
    Mixes(Vec<DiscoveryMix>),
    PersonalReleases(Vec<HomeRecommendation>),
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
            &tr_format!("{title}: прокрутить влево", "{title}: Scroll Left"),
            &tr_format!("{title}: прокрутить вправо", "{title}: Scroll Right"),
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
                    tr!("Открыть альбом", "Open Album"),
                    if artists.is_empty() {
                        tr!("Новый релиз", "New Release").into()
                    } else {
                        artists.join(", ")
                    },
                ),
                HomeRecommendation::Playlist(playlist) => (
                    tr!("Открыть плейлист", "Open Playlist"),
                    playlist
                        .track_count
                        .map_or_else(|| tr!("Плейлист", "Playlist").into(), track_count_text),
                ),
            };
            let tile = discovery_tile(this, item.cover(), title, &subtitle, action);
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

    fn render_mixes(&self, this: &Rc<Controller>, generation: u64, mixes: &[DiscoveryMix]) {
        self.rail.set_cards(mixes.len(), |index| {
            let mix = &mixes[index];
            let tile = discovery_tile(
                this,
                Some(&mix.cover),
                &mix.title,
                "",
                tr!("Открыть миксы", "Open Mixes"),
            );
            let title = mix.title.clone();
            let destination = mix.destination.clone();
            connect_card(this, generation, &tile, move |this| {
                this.remember_detail();
                this.open_discovery_mix(title.clone(), destination.clone());
            });
            tile
        });
        self.widget.set_visible(!mixes.is_empty());
    }

    fn clear(&self) {
        self.rail.set_cards(0, |_| unreachable!());
        self.widget.set_visible(false);
    }
}

fn discovery_tile(
    this: &Controller,
    cover: Option<&CoverArt>,
    title: &str,
    subtitle: &str,
    action: &str,
) -> gtk::Button {
    let tile = catalog_layout::catalog_tile(
        this.artwork.as_ref(),
        cover,
        title,
        subtitle,
        catalog_layout::CatalogTileStyle::Discovery,
    );
    tile.set_widget_name("music-discovery-cover-card");
    tile.add_css_class("music-discovery-cover-card");
    tile.update_property(&[gtk::accessible::Property::Label(&format!(
        "{action}: {title}"
    ))]);
    tile
}

struct TrackShelf {
    widget: gtk::Box,
    rows: gtk::ListBox,
}

impl TrackShelf {
    const TITLE: Text = Text::new("Треки из ваших подборок", "Tracks from Your Selections");

    fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 6);
        widget.set_widget_name("music-discovery-tracks");
        widget.set_visible(false);
        widget.set_hexpand(true);
        let rows = list();
        widget.append(&heading(Self::TITLE.get(), "title-3", 2));
        widget.append(&rows);
        Self { widget, rows }
    }

    fn clear(&self) {
        clear_list(&self.rows);
        self.widget.set_visible(false);
    }

    fn render(&self, this: &Rc<Controller>, tracks: Vec<Track>) {
        self.clear();
        let Ok(context) = PlaybackContext::new(ContextKind::Queue, None, tracks.clone(), 0, false)
        else {
            return;
        };
        let context = context.with_display_name(Some(Arc::from(Self::TITLE.get())));
        for (index, track) in tracks.into_iter().take(TRACK_PREVIEW).enumerate() {
            let selected = context.with_current_index(index);
            this.track_row_source(&self.rows, track, Rc::new(move || selected.clone()));
        }
        self.widget.set_visible(true);
    }
}

fn featured_shelves(personal: &Shelf, tracks: &TrackShelf) -> gtk::Box {
    let shelves = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    shelves.set_layout_manager(Some(glib::Object::new::<featured_layout::FeaturedLayout>()));
    shelves.set_visible(false);
    shelves.append(&personal.widget);
    shelves.append(&tracks.widget);
    for child in [&personal.widget, &tracks.widget] {
        let shelves = shelves.downgrade();
        child.connect_visible_notify(move |_| {
            if let Some(shelves) = shelves.upgrade() {
                shelves.set_visible(
                    std::iter::successors(shelves.first_child(), WidgetExt::next_sibling)
                        .any(|child| child.get_visible()),
                );
            }
        });
    }
    shelves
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
        header.append(&heading(tr!("Чарт", "Chart"), "title-3", 2));
        let open = gtk::Button::builder()
            .label(tr!("Весь чарт", "Full Chart"))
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
                let title = tr_format!(
                    "{} место: {}",
                    "Rank {}: {}",
                    ranked.position,
                    ranked.track.title
                );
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
            Up => (
                "go-up-symbolic",
                tr!("Поднялся в чарте", "Moved Up in Chart"),
            ),
            Down => (
                "go-down-symbolic",
                tr!("Опустился в чарте", "Moved Down in Chart"),
            ),
            Same => (
                "list-remove-symbolic",
                tr!("Позиция не изменилась", "Chart Position Unchanged"),
            ),
            New => ("starred-symbolic", tr!("Впервые в чарте", "New to Chart")),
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
    tracks: TrackShelf,
    mixes: Shelf,
    detail_scenarios: RefCell<Option<scenarios::Scenarios>>,
    releases: Shelf,
    personal_releases: Shelf,
    editorial: Shelf,
    scenarios: scenarios::Scenarios,
    chart: Chart,
    feedback: gtk::Box,
    status: gtk::Label,
    spinner: gtk::Spinner,
    retry: gtk::Button,
    loads: [Cell<Load>; 6],
    serial: Cell<u64>,
}

impl Discovery {
    pub(super) fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 16);
        widget.set_widget_name("music-discovery");
        let heading = heading(tr!("Что послушать", "Discover"), "title-1", 1);
        heading.add_css_class("music-discovery-title");
        widget.append(&heading);

        let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        tabs.set_halign(gtk::Align::Start);
        let personal_tab = section_switch(tr!("Для вас", "For You"), "music-discovery-for-you");
        let trends_tab = section_switch(tr!("Тренды", "Trends"), "music-discovery-trends");
        trends_tab.set_group(Some(&personal_tab));
        personal_tab.set_active(true);
        tabs.append(&personal_tab);
        tabs.append(&trends_tab);
        widget.append(&tabs);

        let sections = gtk::Stack::builder()
            .vhomogeneous(false)
            .hhomogeneous(false)
            .transition_duration(navigation::SECTION_FADE_MS)
            .build();
        let personal_page = gtk::Box::new(gtk::Orientation::Vertical, 23);
        let trends_page = gtk::Box::new(gtk::Orientation::Vertical, 23);
        let personal = Shelf::new(
            "music-discovery-personal",
            tr!("Подборки для вас", "Selections for You"),
        );
        let tracks = TrackShelf::new();
        let mixes = Shelf::new("music-discovery-mixes", tr!("Миксы", "Mixes"));
        let releases = Shelf::new(
            "music-discovery-releases",
            tr!("Новые релизы", "New Releases"),
        );
        let personal_releases = Shelf::new(
            "music-discovery-personal-releases",
            tr!("Новые релизы для вас", "New Releases for You"),
        );
        let editorial = Shelf::new(
            "music-discovery-editorial",
            tr!("Подборки Яндекс Музыки", "Yandex Music Selections"),
        );
        let scenarios = scenarios::Scenarios::new();
        let chart = Chart::new();
        personal_page.append(&featured_shelves(&personal, &tracks));
        personal_page.append(&scenarios.widget);
        personal_page.append(&personal_releases.widget);
        trends_page.append(&mixes.widget);
        trends_page.append(&releases.widget);
        trends_page.append(&chart.widget);
        trends_page.append(&editorial.widget);
        sections.add_named(&personal_page, Some("for-you"));
        sections.add_named(&trends_page, Some("trends"));
        navigation::keep_input_on_selected_page(&sections);

        let feedback = gtk::Box::new(gtk::Orientation::Horizontal, 9);
        feedback.set_visible(false);
        let spinner = gtk::Spinner::new();
        spinner.set_valign(gtk::Align::Center);
        let status = text("", "dim-label");
        status.set_widget_name("music-discovery-status");
        let retry = gtk::Button::with_label(tr!("Повторить", "Retry"));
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
            tracks,
            mixes,
            detail_scenarios: RefCell::default(),
            releases,
            personal_releases,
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
                    navigation::select_stack_page(
                        &discovery.sections,
                        if trends { "trends" } else { "for-you" },
                    );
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
        self.reset_catalog();
        self.personal_tab.set_active(true);
    }

    pub(super) fn reset_catalog(&self) {
        for load in &self.loads {
            load.set(Load::Idle);
        }
        for shelf in [
            &self.personal,
            &self.personal_releases,
            &self.mixes,
            &self.releases,
            &self.editorial,
        ] {
            shelf.clear();
        }
        self.detail_scenarios.take();
        self.scenarios.clear();
        self.tracks.clear();
        self.chart.clear();
        self.feedback.set_visible(false);
        self.spinner.stop();
    }

    pub(super) fn update_wave(&self, this: &Controller) {
        self.scenarios.update_active(this);
        if let Some(detail) = self.detail_scenarios.borrow().as_ref()
            && detail.widget.is_mapped()
        {
            detail.update_active(this);
        }
    }

    pub(super) fn clear_detail(&self) {
        self.detail_scenarios.take();
    }

    fn visible_sources(&self) -> &'static [Source] {
        if self.trends_tab.is_active() {
            &[Source::Landing, Source::Mixes, Source::Chart]
        } else {
            &[
                Source::Landing,
                Source::Tracks,
                Source::Scenarios,
                Source::PersonalReleases,
            ]
        }
    }

    fn state(&self, source: Source) -> &Cell<Load> {
        &self.loads[source as usize]
    }

    pub(super) fn loading(&self) -> bool {
        self.visible_sources()
            .iter()
            .copied()
            .any(|source| matches!(self.state(source).get(), Load::Loading(_)))
    }

    pub(super) fn load(&self, this: &Rc<Controller>, refresh: bool) {
        if !self.widget.is_mapped() {
            return;
        }
        let (generation, token) = {
            let model = this.model.borrow();
            if model.closed || model.offline || !model.account_valid {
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
        for &source in self.visible_sources() {
            if matches!(source, Source::Tracks) {
                continue; // Track samples depend on the personal landing result.
            }
            let state = self.state(source);
            if matches!(state.get(), Load::Loading(_)) || (!refresh && state.get() != Load::Idle) {
                continue;
            }
            let serial = self.serial.get().wrapping_add(1);
            self.serial.set(serial);
            state.set(Load::Loading(serial));
            let request = (service.clone(), token.clone());
            let (service, token) = request.clone();
            let weak = Rc::downgrade(this);
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || match source {
                    Source::Landing => service.discovery_recommendations(&token).map(Feed::Landing),
                    Source::Scenarios => {
                        service.personal_wave_discovery(&token).map(Feed::Scenarios)
                    }
                    Source::Chart => service.discovery_chart(&token).map(Feed::Chart),
                    Source::Mixes => service.discovery_mixes(&token).map(Feed::Mixes),
                    Source::PersonalReleases => service
                        .discovery_personal_releases(&token)
                        .map(Feed::PersonalReleases),
                    Source::Tracks => unreachable!("tracks are loaded from landing"),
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
                        if data.tracks.is_empty() && !data.personal.is_empty() {
                            discovery.load_tracks(
                                &this,
                                generation,
                                serial,
                                request,
                                data.personal,
                            );
                        } else {
                            discovery.state(Source::Tracks).set(Load::Ready);
                            discovery.tracks.render(&this, data.tracks);
                        }
                    }
                    Ok(Ok(Feed::Scenarios(data))) => discovery.scenarios.render(&this, &data),
                    Ok(Ok(Feed::Chart(chart))) => discovery.chart.render(&this, chart),
                    Ok(Ok(Feed::PersonalReleases(releases))) => discovery
                        .personal_releases
                        .render(&this, generation, &releases),
                    Ok(Ok(Feed::Mixes(mixes))) => {
                        discovery.mixes.render_mixes(&this, generation, &mixes)
                    }
                    _ => {}
                }
                discovery.render_feedback();
                this.render_catalog_refresh();
            });
        }
        self.render_feedback();
        this.render_catalog_refresh();
    }

    fn load_tracks(
        &self,
        this: &Rc<Controller>,
        generation: u64,
        serial: u64,
        (service, token): (MusicService, AccessToken),
        playlists: Vec<HomeRecommendation>,
    ) {
        self.state(Source::Tracks).set(Load::Loading(serial));
        let weak = Rc::downgrade(this);
        glib::spawn_future_local(async move {
            let result =
                gio::spawn_blocking(move || service.discovery_tracks(&token, &playlists)).await;
            let Some(this) = weak
                .upgrade()
                .filter(|this| active_account(this, Some(generation)))
            else {
                return;
            };
            let discovery = &this.widgets.discovery;
            let state = discovery.state(Source::Tracks);
            if state.get() != Load::Loading(serial) {
                return;
            }
            if let Ok(Ok(tracks)) = result {
                state.set(Load::Ready);
                discovery.tracks.render(&this, tracks);
            } else {
                state.set(Load::Failed);
            }
            discovery.render_feedback();
            this.render_catalog_refresh();
        });
    }

    fn render_feedback(&self) {
        let loading = self.loading();
        let errors: Vec<_> = self
            .visible_sources()
            .iter()
            .copied()
            .filter_map(|source| match self.state(source).get() {
                Load::Failed => Some(source.error()),
                Load::Partial => Some(tr!(
                    "Часть сценариев «Моей волны» недоступна.",
                    "Some My Wave modes are unavailable."
                )),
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
            tr!("Загружаем музыку…", "Loading music…").into()
        } else if empty {
            tr!(
                "Здесь пока нет подборок.",
                "There are no selections here yet."
            )
            .into()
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

enum MixContent {
    Playlists(Vec<HomeRecommendation>),
    Scenarios(scenarios::Category, WaveDiscovery),
}

impl Controller {
    fn open_discovery_mix(self: &Rc<Self>, title: String, destination: DiscoveryMixDestination) {
        self.detail_loading(&title, "");
        let (refresh_title, refresh_destination) = (title.clone(), destination.clone());
        self.detail_refresh.replace(Some(Rc::new(move |this, _| {
            this.open_discovery_mix(refresh_title.clone(), refresh_destination.clone());
        })));
        let retry = destination.clone();
        self.run_catalog(
            Operation::Detail,
            None,
            true,
            move |service, token, _, _| {
                use DiscoveryMixDestination::*;
                use scenarios::Category;
                let content = match &destination {
                    Tag(tag) => {
                        MixContent::Playlists(service.discovery_mix_playlists(&token, tag)?)
                    }
                    Genre | Mood | Activity | Epoch => {
                        let category = match destination {
                            Genre => Category::Genre,
                            Mood => Category::Mood,
                            Activity => Category::Activity,
                            Epoch => Category::Epoch,
                            Tag(_) => unreachable!(),
                        };
                        MixContent::Scenarios(category, service.personal_wave_discovery(&token)?)
                    }
                };
                Ok(catalog_view::network(content))
            },
            move |this, result| match result {
                Ok(content) => this.render_discovery_mix(&title, content),
                Err(error) => this.detail_error(error, move |this| {
                    this.open_discovery_mix(title.clone(), retry.clone());
                }),
            },
        );
    }

    fn render_discovery_mix(self: &Rc<Self>, title: &str, content: MixContent) {
        self.detail_header(title, "");
        let generation = self.model.borrow().generation;
        let visible = match content {
            MixContent::Playlists(cards) => {
                let grid = catalog_layout::tile_grid();
                for card in cards {
                    if let HomeRecommendation::Playlist(playlist) = card {
                        let subtitle = playlist
                            .track_count
                            .map(track_count_text)
                            .unwrap_or_default();
                        let tile = discovery_tile(
                            self,
                            playlist.cover.as_ref(),
                            &playlist.title,
                            &subtitle,
                            tr!("Открыть плейлист", "Open Playlist"),
                        );
                        connect_card(self, generation, &tile, move |this| {
                            this.open_search_playlist(playlist.clone(), 0);
                        });
                        catalog_layout::append_tile(&grid, &tile);
                    }
                }
                let visible = grid.first_child().is_some();
                self.widgets.detail.append(&grid);
                visible
            }
            MixContent::Scenarios(category, data) => {
                let section = scenarios::Scenarios::for_category(category);
                section.render(self, &data);
                let visible = section.widget.is_visible();
                self.widgets.detail.append(&section.widget);
                self.widgets
                    .discovery
                    .detail_scenarios
                    .replace(Some(section));
                visible
            }
        };
        if !visible {
            self.widgets.detail.append(&text(
                tr!(
                    "Здесь пока нет подборок.",
                    "There are no selections here yet."
                ),
                "dim-label",
            ));
        }
        self.widgets
            .status
            .set_title(tr!("Миксы Яндекс Музыки", "Yandex Music Mixes"));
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
    !model.closed
        && !model.offline
        && model.account_valid
        && generation.is_none_or(|value| value == model.generation)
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
