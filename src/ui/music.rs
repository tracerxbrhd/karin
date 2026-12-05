// SPDX-License-Identifier: GPL-3.0-or-later
//! Native account/catalog presentation. Only typed application results reach GTK.

use crate::i18n::tr;
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::Arc,
};

use adw::prelude::*;
use gtk::{gio, glib};

mod account;
#[cfg(test)]
mod artwork_tests;
mod cache_presence;
mod catalog_layout;
mod catalog_view;
mod collection_filter;
mod collection_hero;
mod collection_overview;
mod collection_saved;
mod continuous_loading;
#[cfg(test)]
mod design_tests;
#[cfg(test)]
mod diagnostic_tests;
mod discovery;
mod home;
mod interactions;
mod login;
mod mini;
mod navigation;
#[cfg(test)]
mod navigation_tests;
mod now_playing;
mod now_playing_host;
mod offline_page;
mod open_catalog_link;
mod persistence;
mod playback_restore;
mod player;
mod player_bar;
mod playlist_cache;
mod playlist_creation;
mod playlist_grid;
mod playlist_management;
mod queue_view;
mod radio;
mod reactions;
mod requests;
#[cfg(test)]
mod row_activation_tests;
mod search_header;
#[cfg(test)]
mod search_tests;
mod search_toolbar;
mod search_view;
mod sharing;
pub(in crate::ui) mod sliding_panel;
mod system_media;
#[cfg(test)]
mod test_input;
mod track_extras;
mod track_pane;
pub(super) mod volume_scroll;
mod wave_settings;
mod welcome;
mod workspace;
mod wrap_row;
pub(super) use mini::{MiniCommand, MiniPlayback, MiniSnapshot};
pub(super) use now_playing::MiniBackdrop;
pub(super) use player::music_time as mini_time;
pub(super) use player_bar::{repeat_button, set_order_presentation};
pub(super) use reactions::ReactionSlots;
use requests::{Operation, Requests};
pub(super) use search_header::back_button_content;
type PendingJob = Box<dyn FnOnce(&Rc<Controller>, u64)>;

/// The row owns its typed action; removing/replacing it also removes the
/// action's captured metadata. The list has one user-activation dispatcher.
enum RowAction {
    LoadedTrack(Rc<dyn Fn() -> Option<PlaybackContext>>),
    SearchPlaylist(crate::music::SearchPlaylist),
    Album(String),
    Artist(Artist),
    Queue(usize),
}

use super::{auth::LoginDialog, tray_window::WindowTray};
use crate::auth::AuthorizationCode;
#[cfg(test)]
use crate::auth::BrowserMode;
use crate::{
    artwork::{ArtworkLoader, CoverArt},
    auth::{AuthAttempt, AuthError, AuthProvider},
    music::{
        Album, Artist, MusicError, MusicService, Page, Playlist, SearchKind, Track,
        public_links::CatalogLink,
    },
    queue::{ContextKind, MusicQueue, PlaybackContext},
    session::AccessToken,
};
pub(super) struct MusicPane {
    pub widget: gtk::Box,
    pub player_bar: gtk::Box,
    arrange_player_for_width: Rc<dyn Fn(i32)>,
    controller: Rc<Controller>,
}

struct Model {
    token: Option<AccessToken>,
    account_valid: bool,
    offline: bool,
    busy: bool,
    auth_busy: bool,
    closed: bool,
    generation: u64,
    suspended_generation: Option<u64>,
    view_generation: u64,
    detail_origin: String,
    library_touched: bool,
    delivery_diagnostic: bool,
    delivery_cancellation: Option<crate::stream::DeliveryCancellation>,
    library_page: u32,
    search_page: u32,
    search_scope: Option<SearchKind>,
    queue: MusicQueue,
    attempt: Option<Arc<AuthAttempt>>,
    liked: Option<Result<Page<Track>, MusicError>>,
    playlists: Option<Result<Page<Playlist>, MusicError>>,
    liked_playlists: Option<Result<Page<Playlist>, MusicError>>,
    library_origins: Vec<(u32, u32, crate::catalog_cache::Provenance, bool)>,
    library_displaying: Option<(u32, u32)>,
}

#[derive(Clone)]
struct Widgets {
    workspace: gtk::Box,
    welcome: welcome::Welcome,
    account_menu: gtk::MenuButton,
    account_open: gtk::Button,
    account_launch_error: gtk::Label,
    account: gtk::Label,
    notice: gtk::Label,
    login: gtk::Button,
    logout: gtk::Button,
    spinner: gtk::Spinner,
    status: adw::ActionRow,
    status_revealer: gtk::Revealer,
    home_signedin: gtk::Box,
    home_player: home::Player,
    home_wave_presets: home::carousel::Carousel,
    home_recommendations: home::carousel::Carousel,
    home_wave: home::WaveParts,
    home_library: home::library::Library,
    discovery: Rc<discovery::Discovery>,
    offline_pages: [offline_page::Page; 4],
    stack: gtk::Stack,
    library_mode: gtk::SingleSelection,
    primary_navigation: gtk::Box,
    primary_segments: gtk::Box,
    nav_labels: [gtk::Label; 4],
    nav_wave: gtk::ToggleButton,
    nav_liked: gtk::ToggleButton,
    nav_playlists: gtk::ToggleButton,
    nav_discovery: gtk::ToggleButton,
    nav_search: gtk::Button,
    search_header: search_header::SearchHeader,
    library_feedback: gtk::Box,
    library_refresh: gtk::Button,
    library_rows: gtk::ListBox,
    library_hero: gtk::Box,
    cache_notice: adw::Banner,
    cache_hint: gtk::Label,
    library_previous: gtk::Button,
    library_next: gtk::Button,
    search: gtk::SearchEntry,
    search_sections: gtk::Box,
    search_all: gtk::Button,
    search_scope_title: gtk::Label,
    search_feedback: gtk::Box,
    search_rows: gtk::ListBox,
    search_previous: gtk::Button,
    search_next: gtk::Button,
    detail: gtk::Box,
    queue_rows: gtk::ListBox,
    queue_reorder: Rc<queue_view::QueueReorder>,
    queue_count: gtk::Label,
    queue_paging: gtk::Box,
    player_surface: gtk::Box,
    current: gtk::Label,
    current_artist: gtk::Label,
    current_cache: gtk::Box,
    current_art: gtk::Box,
    current_art_button: gtk::Button,
    current_info: gtk::Button,
    footer_reactions: ReactionSlots,
    player_main: gtk::Box,
    player_revealer: gtk::Revealer,
    position: gtk::Label,
    player_status: gtk::Label,
    play: gtk::Button,
    stop: gtk::Button,
    shuffle: gtk::ToggleButton,
    repeat: gtk::Button,
    queue: gtk::Button,
    lyrics: gtk::ToggleButton,
    progress: gtk::Scale,
    volume: gtk::Scale,
    #[cfg(test)]
    volume_menu: gtk::MenuButton,
    previous: gtk::Button,
    next: gtk::Button,
    clear_queue: gtk::Button,
}

type DetailRefresh = Rc<dyn Fn(&Rc<Controller>, bool)>;

struct Controller {
    app: glib::WeakRef<adw::Application>,
    service: Option<MusicService>,
    provider: Arc<dyn AuthProvider>,
    launch_browser: fn(&str) -> Result<(), AuthError>,
    window: glib::WeakRef<adw::ApplicationWindow>,
    login_dialog: RefCell<Option<LoginDialog>>,
    login_generation: Cell<u64>,
    offline_login_token: RefCell<Option<AccessToken>>,
    retiring_logins: RefCell<Vec<glib::WeakRef<adw::Dialog>>>,
    logout_confirmation: RefCell<Option<account::LogoutConfirmation>>,
    delivery_dialog: RefCell<Option<adw::Dialog>>,
    model: RefCell<Model>,
    widgets: Widgets,
    requests: RefCell<Requests<PendingJob>>,
    search_input: search_view::SearchInput,
    mutation_busy: Cell<bool>,
    artwork: Option<ArtworkLoader>,
    accent: super::style::AccentPresentation,
    player: RefCell<player::MusicPlayback>,
    radio: RefCell<radio::RadioLifecycle>,
    wave_settings_read: RefCell<Option<wave_settings::PendingRead>>,
    system_media: RefCell<system_media::SystemMedia>,
    tray: RefCell<Weak<WindowTray>>,
    persistence: RefCell<persistence::State>,
    collection_overview: collection_overview::CollectionOverview,
    playlist_grid: playlist_grid::PlaylistGrid,
    track_pane: track_pane::TrackPane,
    now_playing: now_playing_host::Host,
    navigation_history: navigation::History,
    info_selection: RefCell<Option<workspace::InfoSelection>>,
    info_host: RefCell<Option<workspace::InfoHost>>,
    navigation_host: RefCell<Option<workspace::NavigationHost>>,
    info_observed: RefCell<Option<workspace::CurrentOccurrence>>,
    info_target_epoch: Cell<u64>,
    pending_catalog_link: Cell<Option<CatalogLink>>,
    pending_catalog_notice: RefCell<Option<adw::Toast>>,
    panel_mode: Cell<workspace::PanelMode>,
    catalog_rows: RefCell<catalog_layout::CatalogRows>,
    current_art_cover: RefCell<Option<Option<CoverArt>>>,
    current_reactions: RefCell<Option<Rc<reactions::ReactionControls>>>,
    mini_reactions_host: RefCell<std::rc::Weak<ReactionSlots>>,
    detail_like_controls: RefCell<Vec<interactions::DetailLike>>,
    catalog: RefCell<Option<crate::catalog_cache::CachedCatalog>>,
    playlist_dialog: RefCell<Option<adw::Dialog>>,
    playlist_management: RefCell<playlist_management::State>,
    playlist_cache: playlist_cache::State,
    can_create_playlist: Cell<bool>,
    detail_refresh: RefCell<Option<DetailRefresh>>,
    refreshing_detail: Cell<bool>,
    music_surface_visible: Cell<bool>,
    detail_cache: Cell<Option<(crate::catalog_cache::Provenance, bool)>>,
    track_feeds: RefCell<Vec<continuous_loading::Feed>>,
    feed_epoch: Cell<u64>,
    playlist_pages: Cell<[u32; 2]>,
    playlist_epochs: Cell<[u64; 2]>,
    playlist_refreshing: Cell<[bool; 2]>,
    content_scroll: RefCell<glib::WeakRef<gtk::ScrolledWindow>>,
    liked_playlist_grid: playlist_grid::PlaylistGrid,
    cache_presence: RefCell<cache_presence::State>,
}

struct OfflineProvider;

impl AuthProvider for OfflineProvider {
    fn begin(&self) -> Result<Arc<AuthAttempt>, AuthError> {
        Err(AuthError::OfflineFixture)
    }

    fn exchange(&self, _: &AuthAttempt, _: AuthorizationCode) -> Result<AccessToken, AuthError> {
        Err(AuthError::OfflineFixture)
    }
}

impl MusicPane {
    pub fn new(
        app: &adw::Application,
        window: &adw::ApplicationWindow,
        experimental: bool,
    ) -> Self {
        Self::with_service(app, window, experimental, MusicService::new().ok())
    }

    /// Explicit visual/structural diagnostic: never contact a real OAuth service.
    /// Ordinary application startup always uses `new` and its live provider.
    pub fn new_offline(
        app: &adw::Application,
        window: &adw::ApplicationWindow,
        _experimental: bool,
    ) -> Self {
        Self::with_provider(
            app,
            window,
            MusicService::new().ok(),
            Arc::new(OfflineProvider),
            launch_system_browser,
        )
    }

    pub(super) fn new_application_fixture(
        app: &adw::Application,
        window: &adw::ApplicationWindow,
        fixture: &crate::application_fixture::ApplicationFixture,
    ) -> Self {
        let pane = Self::with_provider_state(
            app,
            window,
            Some(MusicService::for_application_fixture(&fixture.origin)),
            Arc::new(OfflineProvider),
            launch_system_browser,
            persistence::State::application_fixture(fixture),
        );
        pane.controller.set_fixture_resolver(
            crate::stream::StreamResolver::for_application_fixture(&fixture.origin),
        );
        // Use the normal account-validation and library-loading worker path.
        if !fixture.restores_fixture_account() {
            let controller = pane.controller.clone();
            let token = fixture.token();
            glib::idle_add_local_once(move || controller.authenticate(token));
        }
        pane
    }

    fn with_service(
        app: &adw::Application,
        window: &adw::ApplicationWindow,
        _experimental: bool,
        service: Option<MusicService>,
    ) -> Self {
        Self::with_provider_state(
            app,
            window,
            service,
            crate::auth::public_provider(),
            launch_system_browser,
            persistence::State::system(),
        )
    }

    fn with_provider(
        app: &adw::Application,
        window: &adw::ApplicationWindow,
        service: Option<MusicService>,
        provider: Arc<dyn AuthProvider>,
        launch_browser: fn(&str) -> Result<(), AuthError>,
    ) -> Self {
        Self::with_provider_state(
            app,
            window,
            service,
            provider,
            launch_browser,
            persistence::State::disabled(),
        )
    }

    fn with_provider_state(
        app: &adw::Application,
        window: &adw::ApplicationWindow,
        service: Option<MusicService>,
        provider: Arc<dyn AuthProvider>,
        launch_browser: fn(&str) -> Result<(), AuthError>,
        persistence_state: persistence::State,
    ) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 12);
        widget.set_widget_name("music-pane");
        widget.set_vexpand(true);
        widget.append(&persistence_state.banner);
        let welcome = welcome::Welcome::new();
        let login = welcome.login.clone();
        widget.append(&welcome.page);
        let workspace = gtk::Box::new(gtk::Orientation::Vertical, 12);
        workspace.set_visible(false);
        widget.append(&workspace);
        let controller_link: Rc<RefCell<std::rc::Weak<Controller>>> = Rc::default();
        let artwork = ArtworkLoader::new().ok();
        let track_pane = track_pane::TrackPane::new({
            let link = controller_link.clone();
            Rc::new(move |action| {
                if let Some(this) = link.borrow().upgrade() {
                    this.handle_track_pane_action(action);
                }
            })
        });
        let now_playing = now_playing_host::Host::new({
            let link = controller_link.clone();
            move |action| {
                if let Some(this) = link.borrow().upgrade() {
                    this.handle_now_playing_action(action);
                }
            }
        });
        let playlist_grid = playlist_grid::PlaylistGrid::new(artwork.clone(), {
            let link = controller_link.clone();
            Rc::new(move |action| {
                if let Some(this) = link.borrow().upgrade() {
                    this.handle_playlist_action(action);
                }
            })
        });
        let account_controls = account::AccountMenu::new();
        let account = account_controls.name.clone();
        account.set_widget_name("music-account");
        let account_menu = account_controls.menu;
        let account_open = account_controls.open_account;
        let account_launch_error = account_controls.launch_error;
        let logout = account_controls.logout;
        let notice = text(public_notice(), "dim-label");
        notice.set_visible(false);
        // Error feedback is a native inline component; ordinary successful
        // navigation never fills the music workspace with status cards.
        let progress = adw::PreferencesGroup::new();
        let status = adw::ActionRow::builder()
            .title(tr!(
                "Выполните вход для доступа к библиотеке и поиску.",
                "Sign in to open your library and search."
            ))
            .title_lines(0)
            .subtitle_lines(0)
            .build();
        status.set_widget_name("music-status");
        let spinner = gtk::Spinner::new();
        spinner.set_valign(gtk::Align::Center);
        status.add_suffix(&spinner);
        progress.add(&status);
        let status_revealer = gtk::Revealer::new();
        status_revealer.set_child(Some(&progress));
        status_revealer.set_reveal_child(false);
        status_revealer.set_visible(false);
        workspace.append(&status_revealer);

        let navigation = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        navigation.set_widget_name("music-primary-tabs");
        // The native HeaderBar owns this title slot outside music-workspace.
        navigation.add_css_class("karin-font-primary");
        navigation.set_hexpand(false);
        let segments = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        let (nav_wave, label_wave) = search_header::section_button(
            "music-tab-wave",
            "karin-home-symbolic",
            tr!("Главная", "Home"),
            "win.music-home",
        );
        let (nav_liked, label_liked) = search_header::section_button(
            "music-tab-liked",
            "karin-heart-symbolic",
            tr!("Моя коллекция", "My Collection"),
            "win.music-collection",
        );
        let (nav_playlists, label_playlists) = search_header::section_button(
            "music-tab-playlists",
            "karin-playlist-symbolic",
            tr!("Плейлисты", "Playlists"),
            "win.music-playlists",
        );
        let (nav_discovery, label_discovery) = search_header::section_button(
            "music-tab-discovery",
            "karin-discover-symbolic",
            tr!("Что послушать", "Discover"),
            "win.music-discovery",
        );
        for button in [&nav_liked, &nav_playlists, &nav_discovery] {
            button.set_group(Some(&nav_wave));
        }
        for button in [&nav_wave, &nav_discovery, &nav_liked, &nav_playlists] {
            segments.append(button);
        }
        nav_wave.set_active(true);

        let nav_search = icon_button("karin-search-symbolic", tr!("Поиск музыки", "Search Music"));
        nav_search.add_css_class("flat");
        nav_search.add_css_class("music-header-control");
        nav_search.set_widget_name("music-navigation-search");
        nav_search.set_size_request(26, 38);
        let search = search_toolbar::entry(
            tr!("Поиск…", "Search…"),
            "music-search",
            tr!("Поиск музыки", "Search Music"),
        );
        let search_header = search_header::SearchHeader::new(&segments, &search, &nav_search);
        navigation.append(&search_header);
        let stack = gtk::Stack::new();
        // Measure the visible page. GTK 4.14 otherwise measures hidden wrapped
        // pages at their minimum height, forcing their natural width on the
        // entire window even when the visible page fits a compact allocation.
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);
        stack.set_transition_duration(navigation::SECTION_FADE_MS);
        stack.set_widget_name("music-sections");
        // The window owns one adaptive navigation surface. Internal pages
        // expose this stack to that surface and to keyboard actions.
        workspace.append(&stack);
        let home::HomeParts {
            home,
            home_signedin,
            home_player,
            home_wave_presets,
            home_recommendations,
            wave_tools,
            home_wave,
            home_library,
        } = home::HomeParts::new();
        stack.add_titled(&home, Some("home"), tr!("Главная", "Home"));
        // These retained views are loaded only when shown.
        stack.add_named(&wave_tools, Some("wave-tools"));
        stack.add_named(&home_recommendations.widget, Some("discovery-collections"));
        let discovery = Rc::new(discovery::Discovery::new());
        stack.add_titled(
            &discovery.widget,
            Some("discovery"),
            tr!("Что послушать", "Discover"),
        );
        let offline_pages =
            offline_page::Section::ALL.map(|section| offline_page::Page::new(&stack, section));
        stack.set_visible_child_name("home");

        let collection_overview = collection_overview::CollectionOverview::new(artwork.clone(), {
            let link = controller_link.clone();
            Rc::new(move |action| {
                if let Some(this) = link.borrow().upgrade() {
                    this.handle_collection_playlist_action(action);
                }
            })
        });
        stack.add_titled(
            &collection_overview.widget,
            Some("collection"),
            tr!("Моя коллекция", "My Collection"),
        );

        let library = gtk::Box::new(gtk::Orientation::Vertical, 10);
        let library_mode = gtk::SingleSelection::new(Some(gtk::StringList::new(&[
            tr!("Нравится", "Liked Tracks"),
            tr!("Мои плейлисты", "My Playlists"),
            tr!("Понравившиеся плейлисты", "Liked Playlists"),
        ])));
        let library_refresh = icon_button(
            "karin-refresh-symbolic",
            tr!("Обновить библиотеку", "Refresh Library"),
        );
        let library_hero = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        library_hero.set_widget_name("music-library-hero");
        library_hero.add_css_class("music-collection-hero");
        library.append(&library_hero);
        let library_rows = list();
        set_empty(
            &library_rows,
            tr!(
                "Ваша библиотека появится после входа.",
                "Your library appears after you sign in."
            ),
        );
        library.append(&library_rows);
        playlist_grid.widget.set_visible(false);
        let library_feedback = gtk::Box::new(gtk::Orientation::Vertical, 6);
        library_feedback.set_widget_name("music-liked-feed-status");
        library.append(&library_feedback);
        let playlists_page = gtk::Box::new(gtk::Orientation::Vertical, 20);
        playlists_page.set_widget_name("music-playlists-page");
        playlists_page.append(&text(tr!("Мои плейлисты", "My Playlists"), "title-2"));
        playlists_page.append(&playlist_grid.widget);
        let liked_playlist_grid = playlist_grid::PlaylistGrid::new(artwork.clone(), {
            let link = controller_link.clone();
            Rc::new(move |action| {
                if let Some(this) = link.borrow().upgrade() {
                    this.handle_playlist_action(action);
                }
            })
        });
        liked_playlist_grid
            .widget
            .set_widget_name("music-liked-playlists-grid");
        playlists_page.append(&text(
            tr!("Понравившиеся плейлисты", "Liked Playlists"),
            "title-2",
        ));
        playlists_page.append(&liked_playlist_grid.widget);
        stack.add_titled(
            &playlists_page,
            Some("playlists"),
            tr!("Плейлисты", "Playlists"),
        );
        let library_pages = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let library_previous = gtk::Button::with_label(tr!("Назад", "Back"));
        library_previous.set_tooltip_text(Some(tr!(
            "Предыдущая страница библиотеки",
            "Previous Library Page"
        )));
        library_previous.set_visible(false);
        let library_next = gtk::Button::with_label(tr!("Далее", "Next"));
        library_next.set_tooltip_text(Some(tr!(
            "Следующая страница библиотеки",
            "Next Library Page"
        )));
        library_next.set_halign(gtk::Align::Start);
        library_next.set_visible(false);
        library_pages.append(&library_previous);
        library_pages.append(&library_next);
        // Track pagination is driven by the outer scroll threshold.
        stack.add_titled(&library, Some("library"), tr!("Библиотека", "Library"));

        let search_page = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let scope_header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        scope_header.set_visible(false);
        let search_all = gtk::Button::with_label(tr!("Все результаты", "All Results"));
        search_all.set_widget_name("music-search-all");
        search_all.set_icon_name("karin-chevron-left-symbolic");
        search_all.set_tooltip_text(Some(tr!(
            "Вернуться ко всем результатам поиска",
            "Back to All Search Results"
        )));
        search_all.set_visible(false);
        let search_scope_title = text("", "heading");
        search_scope_title.set_wrap(false);
        search_scope_title.set_hexpand(false);
        search_scope_title.set_visible(false);
        let scope_header_weak = scope_header.downgrade();
        search_scope_title.connect_visible_notify(move |title| {
            if let Some(header) = scope_header_weak.upgrade() {
                header.set_visible(title.get_visible());
            }
        });
        scope_header.append(&search_all);
        scope_header.append(&search_scope_title);
        search_page.append(&scope_header);
        let search_feedback = gtk::Box::new(gtk::Orientation::Vertical, 8);
        search_feedback.set_widget_name("music-search-feedback");
        search_feedback.set_visible(false);
        search_page.append(&search_feedback);
        let search_sections = gtk::Box::new(gtk::Orientation::Vertical, 20);
        search_sections.set_widget_name("music-search-sections");
        let search_rows = list();
        set_empty(
            &search_rows,
            tr!(
                "Найдите музыку по названию, исполнителю или настроению.",
                "Find music by title, artist or mood."
            ),
        );
        search_sections.append(&search_rows);
        search_page.append(&search_sections);
        let search_pages = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let search_previous = gtk::Button::with_label(tr!("Назад", "Back"));
        search_previous.set_tooltip_text(Some(tr!(
            "Предыдущая страница поиска",
            "Previous Search Page"
        )));
        search_previous.set_visible(false);
        let search_next = gtk::Button::with_label(tr!("Далее", "Next"));
        search_next.set_tooltip_text(Some(tr!("Следующая страница поиска", "Next Search Page")));
        search_next.set_visible(false);
        search_pages.append(&search_previous);
        search_pages.append(&search_next);
        search_page.append(&search_pages);
        stack.add_titled(&search_page, Some("search"), tr!("Поиск", "Search"));

        let queue_page = gtk::Box::new(gtk::Orientation::Vertical, 10);
        let queue_tools = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let queue_count = text(tr!("Очередь пуста", "Queue is empty"), "dim-label");
        queue_count.set_hexpand(true);
        queue_tools.append(&queue_count);
        let clear_queue = icon_button(
            "karin-trash-symbolic",
            tr!(
                "Очистить очередь и остановить воспроизведение",
                "Clear Queue and Stop Playback"
            ),
        );
        clear_queue.set_widget_name("music-clear-queue");
        clear_queue.set_halign(gtk::Align::Start);
        queue_tools.append(&clear_queue);
        queue_page.append(&queue_tools);
        let queue_paging = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        queue_paging.set_widget_name("music-queue-paging");
        queue_paging.set_visible(false);
        queue_page.append(&queue_paging);
        let queue_rows = list();
        let queue_reorder = Rc::new(queue_view::QueueReorder::new(&queue_rows));
        super::margins(&queue_page, 12);
        queue_page.set_margin_top(8);
        let queue_viewport = gtk::Viewport::builder()
            .child(queue_reorder.widget())
            .scroll_to_focus(true)
            .build();
        let queue_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .vexpand(true)
            .child(&queue_viewport)
            .build();
        queue_scroll.set_widget_name("music-panel-queue-scroll");
        queue_page.append(&queue_scroll);
        track_pane.attach_queue(&queue_page);

        let detail = gtk::Box::new(gtk::Orientation::Vertical, 12);
        stack.add_named(&detail, Some("detail"));
        navigation::keep_input_on_selected_page(&stack);
        let player_bar::PlayerBarParts {
            player_bar,
            arrange_for_width,
            player_revealer,
            player_main,
            current,
            current_artist,
            current_cache,
            current_art,
            current_art_button,
            current_info,
            footer_reactions,
            position,
            player_status,
            play,
            stop,
            previous,
            next,
            queue,
            lyrics,
            shuffle,
            repeat,
            progress,
            volume,
            #[cfg(test)]
            volume_menu,
        } = player_bar::PlayerBarParts::new();

        let cache_notice = adw::Banner::builder()
            .title(tr!(
                "Сохранённые данные могут быть устаревшими.",
                "Saved data may be out of date."
            ))
            .button_label(tr!("Обновить", "Refresh"))
            .revealed(false)
            .build();
        // A collapsed but visible Banner still participates in GtkBox spacing.
        // Keep the whole widget out of normal layout until it has a message.
        cache_notice.set_visible(false);
        cache_notice.connect_revealed_notify(|notice| {
            notice.set_visible(notice.is_revealed());
        });
        workspace.insert_child_after(&cache_notice, Some(&status_revealer));
        let cache_hint = text(tr!("Сохранённые сведения", "Saved Details"), "caption");
        cache_hint.add_css_class("dim-label");
        cache_hint.set_visible(false);
        workspace.insert_child_after(&cache_hint, Some(&cache_notice));
        let widgets = Widgets {
            workspace,
            welcome,
            account_menu,
            account_open,
            account_launch_error,
            account,
            notice,
            login,
            logout,
            spinner,
            status,
            status_revealer,
            home_signedin,
            home_player,
            home_wave_presets,
            home_recommendations,
            home_wave,
            home_library,
            discovery,
            offline_pages,
            stack,
            library_mode,
            primary_navigation: navigation,
            primary_segments: segments,
            nav_labels: [label_wave, label_discovery, label_liked, label_playlists],
            nav_wave,
            nav_liked,
            nav_playlists,
            nav_discovery,
            nav_search,
            search_header,
            library_feedback,
            library_refresh,
            library_rows,
            library_hero,
            cache_notice,
            cache_hint,
            library_previous,
            library_next,
            search,
            search_sections,
            search_all,
            search_scope_title,
            search_feedback,
            search_rows,
            search_previous,
            search_next,
            detail,
            queue_rows,
            queue_reorder,
            queue_count,
            queue_paging,
            player_surface: player_bar.clone(),
            current,
            current_artist,
            current_cache,
            current_art,
            current_art_button,
            current_info,
            footer_reactions,
            player_main,
            player_revealer,
            position,
            player_status,
            play,
            stop,
            shuffle,
            repeat,
            queue,
            lyrics,
            progress,
            volume,
            #[cfg(test)]
            volume_menu,
            previous,
            next,
            clear_queue,
        };
        let controller = Rc::new(Controller {
            app: app.downgrade(),
            window: window.downgrade(),
            service,
            provider,
            launch_browser,
            login_dialog: RefCell::new(None),
            login_generation: Cell::new(0),
            offline_login_token: RefCell::new(None),
            retiring_logins: RefCell::new(Vec::new()),
            logout_confirmation: RefCell::new(None),
            delivery_dialog: RefCell::new(None),
            model: RefCell::new(Model {
                token: None,
                account_valid: false,
                offline: false,
                busy: false,
                auth_busy: false,
                closed: false,
                generation: 0,
                suspended_generation: None,
                view_generation: 0,
                detail_origin: "library".into(),
                library_touched: false,
                delivery_diagnostic: false,
                delivery_cancellation: None,
                library_page: 0,
                search_page: 0,
                search_scope: None,
                queue: MusicQueue::new(),
                attempt: None,
                liked: None,
                playlists: None,
                liked_playlists: None,
                library_origins: Vec::new(),
                library_displaying: None,
            }),
            widgets,
            requests: RefCell::new(Requests::default()),
            search_input: search_view::SearchInput::default(),
            mutation_busy: Cell::new(false),
            artwork,
            accent: super::style::AccentPresentation::new(window),
            player: RefCell::new(player::MusicPlayback::default()),
            radio: RefCell::new(radio::RadioLifecycle::default()),
            wave_settings_read: RefCell::new(None),
            system_media: RefCell::new(system_media::SystemMedia::default()),
            tray: RefCell::default(),
            persistence: RefCell::new(persistence_state),
            collection_overview,
            playlist_grid,
            track_pane,
            now_playing,
            navigation_history: navigation::History::default(),
            info_selection: RefCell::new(None),
            info_host: RefCell::new(None),
            navigation_host: RefCell::new(None),
            info_observed: RefCell::new(None),
            info_target_epoch: Cell::new(0),
            pending_catalog_link: Cell::new(None),
            pending_catalog_notice: RefCell::new(None),
            panel_mode: Cell::new(workspace::PanelMode::Closed),
            catalog_rows: RefCell::new(catalog_layout::CatalogRows::default()),
            current_art_cover: RefCell::new(None),
            current_reactions: RefCell::new(None),
            mini_reactions_host: RefCell::default(),
            detail_like_controls: RefCell::new(Vec::new()),
            catalog: RefCell::new(None),
            playlist_dialog: RefCell::new(None),
            playlist_management: RefCell::new(playlist_management::State::default()),
            playlist_cache: playlist_cache::State::default(),
            can_create_playlist: Cell::new(true),
            detail_refresh: RefCell::new(None),
            refreshing_detail: Cell::new(false),
            music_surface_visible: Cell::new(true),
            detail_cache: Cell::new(None),
            track_feeds: RefCell::new(Vec::new()),
            feed_epoch: Cell::new(0),
            playlist_pages: Cell::new([0, 0]),
            playlist_epochs: Cell::new([0, 0]),
            playlist_refreshing: Cell::new([false, false]),
            content_scroll: RefCell::new(glib::WeakRef::new()),
            liked_playlist_grid,
            cache_presence: RefCell::new(cache_presence::State::default()),
        });
        *controller_link.borrow_mut() = Rc::downgrade(&controller);
        if let (Some(artwork), Some(cache)) = (&controller.artwork, controller.persistent_cache()) {
            artwork.set_persistent_cache(Some(cache));
        }
        controller.connect(window);
        controller.connect_collection_overview();
        controller.connect_workspace();
        controller.connect_music_player();
        controller.connect_footer_extras();
        controller.connect_playlist_management();
        controller.connect_system_media();
        controller.render_controls();
        controller.render_queue();
        controller.start_persistence();
        Self {
            widget,
            player_bar,
            arrange_player_for_width: arrange_for_width,
            controller,
        }
    }

    pub(super) fn toolbar_with_player(&self, toolbar: &adw::ToolbarView) -> gtk::Box {
        toolbar.add_bottom_bar(&self.player_bar);
        self.personalized_toolbar_frame(toolbar)
    }

    /// Explicit metadata-only delivery experiment using this Music session.
    pub fn enable_delivery_diagnostic(&self) {
        self.controller.model.borrow_mut().delivery_diagnostic = true;
    }

    pub fn section_stack(&self) -> gtk::Stack {
        self.controller.widgets.stack.clone()
    }

    pub fn navigation_target(&self, action: &str) -> gtk::Widget {
        match action {
            "music-search" => self.controller.widgets.search.clone().upcast(),
            "music-collection" | "music-library" => {
                self.controller.widgets.nav_liked.clone().upcast()
            }
            "music-playlists" => self.controller.widgets.nav_playlists.clone().upcast(),
            "music-discovery" => self.controller.widgets.nav_discovery.clone().upcast(),
            "music-home" => self.controller.widgets.nav_wave.clone().upcast(),
            "music-queue" => self.controller.widgets.queue_rows.clone().upcast(),
            _ => self.controller.widgets.login.clone().upcast(),
        }
    }

    pub(in crate::ui) fn header_navigation(&self) -> &gtk::Box {
        &self.controller.widgets.primary_navigation
    }

    pub(in crate::ui) fn workspace_surface(&self) -> gtk::Box {
        self.controller.widgets.workspace.clone()
    }

    pub fn primary_action(&self) -> gtk::Button {
        self.controller.widgets.login.clone()
    }

    /// Account actions belong to the window header, never the content's Back
    /// navigation or a direct destructive icon in the music workspace.
    pub fn account_menu(&self) -> gtk::MenuButton {
        self.controller.widgets.account_menu.clone()
    }

    pub fn close(&self) {
        self.controller.close();
    }

    pub(super) fn attach_tray(&self, tray: &Rc<WindowTray>) {
        self.controller.tray.replace(Rc::downgrade(tray));
        let enabled = self.controller.persistence.borrow().close_to_tray_enabled();
        tray.set_enabled(enabled);
    }

    pub(super) fn mini_playback(&self) -> MiniPlayback {
        MiniPlayback::new(&self.controller)
    }

    pub async fn exercise_login_for_smoke(&self) -> Result<(), String> {
        let window = self
            .controller
            .window
            .upgrade()
            .ok_or("Login window is unavailable")?;
        if window.visible_dialog().is_some() || window.dialogs().n_items() != 0 {
            return Err("A previous native dialog is still active".into());
        }
        // Cancel before the first main-loop yield, then reopen while the old
        // dialog is still preparing its native sheet. Its later closed signal
        // must neither leave an orphan modal nor cancel the new attempt.
        self.controller.open_login();
        let cancelled = self
            .controller
            .login_dialog
            .borrow()
            .as_ref()
            .cloned()
            .ok_or("Immediate login dialog was not created")?;
        // This first sheet is already natively presented, though not ready.
        // Native close is valid here and routes through close-attempt.
        if cancelled.dialog.close() {
            return Err("Native dialog close bypassed presentation readiness".into());
        }
        self.controller.open_login();
        let pending_cancelled = self
            .controller
            .login_dialog
            .borrow()
            .as_ref()
            .cloned()
            .ok_or("Pending login dialog was not created")?;
        if window.dialogs().n_items() > 1
            || (cancelled.dialog.parent().is_some() && pending_cancelled.dialog.parent().is_some())
        {
            return Err("A replacement login shadowed a retiring native dialog".into());
        }
        // A queued logical dialog has no native sheet yet. Its ordinary Cancel
        // control must discard it; calling native close() would be invalid.
        pending_cancelled.cancel.emit_clicked();
        self.controller.open_login();
        let reopened = self
            .controller
            .login_dialog
            .borrow()
            .as_ref()
            .cloned()
            .ok_or("Login dialog could not be reopened")?;
        let mut result = Err("Login dialog did not settle".to_owned());
        for _ in 0..40 {
            glib::timeout_future(std::time::Duration::from_millis(25)).await;
            if window.dialogs().n_items() > 1 {
                result = Err("More than one native login dialog was presented".into());
                break;
            }
            if self.controller.model.borrow().busy {
                continue;
            }
            let dialog = self.controller.login_dialog.borrow().as_ref().cloned();
            let Some(dialog) = dialog else {
                break;
            };
            if dialog.dialog != reopened.dialog {
                result = Err("Late dialog close replaced the new attempt".into());
                break;
            }
            if !dialog.presentation_ready()
                || !dialog.dialog.is_mapped()
                || !dialog.cancel.is_sensitive()
                || cancelled.dialog.parent().is_some()
                || pending_cancelled.dialog.parent().is_some()
            {
                continue;
            }
            result = super::check_widget_geometry(dialog.dialog.upcast_ref(), window.upcast_ref());
            if result.is_ok() {
                break;
            }
        }
        self.controller.cancel_login();
        // Dialog::closed marks the beginning of the close animation in 1.5.
        // The native host and parent must both release it before another resize
        // or the normal window-close/resource checks can safely proceed.
        let mut removed = false;
        for _ in 0..80 {
            if window.visible_dialog().is_none()
                && window.dialogs().n_items() == 0
                && cancelled.dialog.parent().is_none()
                && pending_cancelled.dialog.parent().is_none()
                && reopened.dialog.parent().is_none()
            {
                removed = true;
                break;
            }
            glib::timeout_future(std::time::Duration::from_millis(25)).await;
        }
        if !removed {
            return Err("Canceled login dialogs remain in the native window host".into());
        }
        if self.controller.model.borrow().account_valid
            || self.controller.model.borrow().token.is_some()
            || self.controller.login_dialog.borrow().is_some()
            || !self
                .controller
                .widgets
                .status
                .subtitle()
                .is_none_or(|value| value.is_empty())
        {
            return Err("Blocked login/cancellation retained session state".into());
        }
        result
    }

    pub fn verify_layout(&self) -> Result<(), String> {
        if self.widget.is_mapped() && self.widget.width() <= 0 {
            return Err("Music page has no width".into());
        }
        if self.player_bar.is_mapped() && self.player_bar.width() <= 0 {
            return Err("Music player bar has no width".into());
        }
        Ok(())
    }
}

impl Drop for MusicPane {
    fn drop(&mut self) {
        self.controller.close();
    }
}

impl Controller {
    fn reset_status(&self) {
        self.widgets.status.set_title(tr!(
            "Выполните вход для доступа к библиотеке и поиску.",
            "Sign in to open your library and search."
        ));
        self.widgets.status.set_subtitle("");
    }

    fn clear_text_focus(&self) {
        if let Some(root) = self.widgets.stack.root()
            && let Ok(window) = root.downcast::<gtk::Window>()
        {
            gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
        }
    }

    fn connect(self: &Rc<Self>, window: &adw::ApplicationWindow) {
        self.connect_queue_reorder(window);
        let weak = Rc::downgrade(self);
        window.connect_close_request(move |_| {
            if let Some(this) = weak.upgrade() {
                this.close();
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        self.widgets.login.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.open_login();
            }
        });
        self.connect_account_menu();
        self.connect_home_player();
        self.connect_home_carousels();
        self.widgets.discovery.bind(self);
        for page in &self.widgets.offline_pages {
            page.bind(self);
        }
        let weak = Rc::downgrade(self);
        self.widgets.status.connect_subtitle_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.render_controls();
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets
            .library_mode
            .connect_selected_notify(move |selection| {
                if let Some(this) = weak.upgrade() {
                    this.widgets
                        .stack
                        .set_visible_child_name(if selection.selected() == 0 {
                            "library"
                        } else {
                            "playlists"
                        });
                    this.show_library();
                }
            });
        let weak = Rc::downgrade(self);
        self.widgets.library_refresh.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let page = this.model.borrow().library_page;
                this.load_library_refresh(page);
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets.library_previous.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let page = this.model.borrow().library_page.saturating_sub(1);
                this.load_library(page);
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets.library_next.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let page = this.model.borrow().library_page.saturating_add(1);
                this.load_library(page);
            }
        });
        self.connect_search_entry();
        let weak = Rc::downgrade(self);
        self.widgets.search_all.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.model.borrow_mut().search_scope = None;
                this.search(0);
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets.search_previous.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let page = this.model.borrow().search_page.saturating_sub(1);
                this.search(page);
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets.search_next.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                let page = this.model.borrow().search_page.saturating_add(1);
                this.search(page);
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets
            .stack
            .connect_visible_child_name_notify(move |_| {
                if let Some(this) = weak.upgrade() {
                    let route = this.widgets.stack.visible_child_name();
                    if route.as_deref() != Some("detail") {
                        this.retire_detail_history();
                    }
                    this.reset_collection_filters();
                    if this.widgets.search_header.is_open()
                        && !this.widgets.search.text().is_empty()
                        && !matches!(route.as_deref(), Some("search" | "detail"))
                    {
                        this.close_global_search(false);
                    }
                    this.sync_primary_navigation(route.as_deref());
                    this.model.borrow_mut().view_generation += 1;
                    this.schedule_visible_feed_scroll_restore();
                    this.interrupt_feed_reads(Operation::Detail);
                    this.requests.borrow_mut().invalidate(Operation::Detail);
                    this.requests.borrow_mut().invalidate(Operation::Delivery);
                    this.cancel_delivery();
                    this.sync_music_back();
                    if route.as_deref() == Some("collection") {
                        this.show_collection_overview();
                    }
                }
            });
        let weak = Rc::downgrade(self);
        self.widgets.home_wave.primary.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.activate_wave_hero();
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets.home_wave.cancel.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.cancel_wave_start();
            }
        });
        self.connect_wave_settings();
        self.connect_home_library();
        let weak = Rc::downgrade(self);
        self.widgets.home_wave.liked.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.start_liked_wave_from_home();
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets.clear_queue.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.stop_music();
                this.model.borrow_mut().queue.clear();
                this.render_queue();
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets.previous.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.skip_music(false, false);
            }
        });
        let weak = Rc::downgrade(self);
        self.widgets.next.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.skip_music(true, false);
            }
        });
        let weak = Rc::downgrade(self);
        super::shortcuts::install_transport(
            window,
            &self.widgets.play,
            &self.widgets.previous,
            &self.widgets.next,
            move || {
                weak.upgrade()
                    .is_some_and(|this| this.now_playing.is_active())
            },
        );
        for (name, page, accelerators) in [
            (
                "music-home",
                "home",
                &["<Primary>1", "<Alt>Home", "<Primary>h"][..],
            ),
            ("music-collection", "collection", &["<Primary>2"][..]),
            ("music-library", "library", &["<Primary>l"][..]),
            (
                "music-playlists",
                "playlists",
                &["<Primary>3", "<Primary>p"][..],
            ),
            ("music-discovery", "discovery", &["<Primary>4"][..]),
            ("music-search", "search", &["<Primary>f"][..]),
        ] {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    this.close_now_playing(false);
                    if page == "search" {
                        this.open_global_search();
                        return;
                    }
                    this.navigate_music_section(page);
                }
            });
            window.add_action(&action);
            if let Some(app) = self.app.upgrade() {
                app.set_accels_for_action(&format!("win.{name}"), accelerators);
            }
        }
        let queue_action = gio::SimpleAction::new("music-queue", None);
        queue_action.set_enabled(false);
        let weak = Rc::downgrade(self);
        queue_action.connect_activate(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.toggle_queue_panel();
            }
        });
        window.add_action(&queue_action);
        if let Some(app) = self.app.upgrade() {
            app.set_accels_for_action("win.music-queue", &["<Primary>j"]);
        }
        let back = gio::SimpleAction::new("music-back", None);
        back.set_enabled(false);
        let weak = Rc::downgrade(self);
        back.connect_activate(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.music_back();
            }
        });
        window.add_action(&back);
        if let Some(app) = self.app.upgrade() {
            app.set_accels_for_action("win.music-back", &["<Alt>Left"]);
        }
    }

    fn render_controls(&self) {
        let model = self.model.borrow();
        let ready = model.account_valid && !model.closed;
        let offline = model.offline;
        if let Some(artwork) = &self.artwork {
            artwork.set_offline(offline);
        }
        let restoring = !ready && self.persistence.borrow().checking_saved_session();
        let signing_in = model.auth_busy || (model.busy && self.login_dialog.borrow().is_some());
        self.widgets.welcome.render(
            ready,
            restoring,
            signing_in,
            !ready && !signing_in && !model.closed && !self.persistence_blocks_login(),
        );
        self.widgets.home_signedin.set_visible(ready);
        if !ready {
            self.widgets.home_library.clear();
            self.widgets.home_player.render(None, self.artwork.as_ref());
            self.widgets.home_wave_presets.clear();
            self.widgets.home_recommendations.clear();
            self.widgets.discovery.clear();
        }
        self.widgets.player_surface.set_visible(ready);
        self.widgets.account_menu.set_visible(ready);
        self.widgets.account_menu.set_sensitive(ready);
        self.collection_overview.set_offline(offline);
        self.collection_overview
            .saved
            .set_login_available(offline && self.offline_login_available());
        let offline_busy = offline && self.requests.borrow().occupied(Operation::Account);
        if offline {
            let login = self.offline_login_available();
            for page in &self.widgets.offline_pages {
                page.update(login, offline_busy);
            }
        }
        self.widgets.nav_liked.set_sensitive(ready);
        self.widgets.nav_playlists.set_sensitive(ready);
        self.widgets.nav_discovery.set_sensitive(ready);
        self.widgets.nav_search.set_sensitive(ready);
        self.widgets.library_refresh.set_sensitive(ready);
        // Independent lanes accept actions during unrelated work. Repeated
        // requests in one lane retain only the latest pending action.
        self.widgets.search.set_sensitive(ready && !offline);
        self.widgets.library_next.set_sensitive(ready);
        self.widgets.library_previous.set_sensitive(ready);
        self.widgets.search_next.set_sensitive(ready);
        self.widgets.search_previous.set_sensitive(ready);
        if let Some(window) = self.window.upgrade() {
            for name in [
                "music-home",
                "music-collection",
                "music-library",
                "music-playlists",
                "music-discovery",
                "music-search",
            ] {
                if let Some(action) = window
                    .lookup_action(name)
                    .and_downcast::<gio::SimpleAction>()
                {
                    action.set_enabled(name == "music-home" || ready);
                }
            }
        }
        self.widgets
            .logout
            .set_sensitive(model.token.is_some() && !model.closed);
        // Catalog feeds, details, mutations and footer Like own their inline
        // feedback. Growing a second global card would move the scroll anchor.
        let visible_work =
            model.auth_busy && (model.account_valid || self.login_dialog.borrow().is_some());
        self.widgets.spinner.set_spinning(visible_work);
        self.widgets.spinner.set_visible(visible_work);
        let has_error = self
            .widgets
            .status
            .subtitle()
            .is_some_and(|message| !message.is_empty());
        let show_status = model.account_valid && (visible_work || has_error);
        self.widgets.status_revealer.set_visible(show_status);
        self.widgets.status_revealer.set_reveal_child(show_status);
        drop(model);
        self.sync_queue_availability();
        self.sync_music_back();
        self.render_catalog_refresh();
        // The shell's visibility handler may synchronously reconcile Music
        // routes and panel focus. Release the controller borrow first.
        self.widgets.workspace.set_visible(ready);
        self.render_wave();
    }

    fn close(&self) {
        // close-request, explicit close and the pane's Drop can all arrive.
        // A repeated close must not render children after native disposal.
        if self.model.borrow().closed {
            return;
        }
        self.clear_pending_catalog_link();
        self.close_playback_restore();
        self.retire_playlist_management();
        self.cancel_radio();
        self.cancel_playlist_cache();
        self.close_persistence();
        self.apply_discord_presence_preference(false);
        self.clear_cache_presence();
        self.dismiss_delivery_probe();
        self.dismiss_logout_confirmation();
        self.stop_music();
        self.clear_system_media();
        self.mutation_busy.set(false);
        self.detail_like_controls.borrow_mut().clear();
        self.playlist_refreshing.set([false, false]);
        self.clear_text_focus();
        self.retire_global_search();
        self.cancel_search_input();
        self.requests.borrow_mut().invalidate_all();
        self.cancel_delivery();
        if let Some(artwork) = &self.artwork {
            artwork.clear();
        }
        let mut model = self.model.borrow_mut();
        if model.closed {
            return;
        }
        model.closed = true;
        model.generation += 1;
        if let Some(token) = model.token.take() {
            token.invalidate();
        }
        model.queue.clear();
        model.queue.reset_modes();
        model.liked = None;
        model.playlists = None;
        model.liked_playlists = None;
        if let Some(attempt) = model.attempt.take() {
            attempt.cancel();
        }
        drop(model);
        self.clear_track_feeds();
        clear_box(&self.widgets.library_hero);
        clear_box(&self.widgets.library_feedback);
        // Retire the target after stop_music rendered its final worker state.
        // With the model closed, no subsequent presentation can rehydrate it.
        self.clear_workspace();
        self.dismiss_login();
        self.shutdown_system_media();
        if let Some(service) = &self.service {
            service.clear_session();
        }
    }

    fn logout(self: &Rc<Self>) {
        self.retire_session(true);
    }

    fn retire_session(self: &Rc<Self>, forget: bool) {
        self.clear_pending_catalog_link();
        self.dismiss_delivery_probe();
        self.retire_playlist_management();
        self.clear_cache_presence();
        self.cancel_radio();
        if forget {
            self.begin_forget_session();
        } else {
            self.unbind_expired_session();
        }
        self.set_info_open(false);
        self.dismiss_logout_confirmation();
        self.cancel_music_cache(crate::audio_cache::diagnostic::Cause::AccountChanged);
        self.stop_music_engine();
        self.clear_system_media();
        self.mutation_busy.set(false);
        self.detail_like_controls.borrow_mut().clear();
        self.playlist_refreshing.set([false, false]);
        self.clear_text_focus();
        self.close_global_search(false);
        self.cancel_search_input();
        self.requests.borrow_mut().invalidate_all();
        self.cancel_delivery();
        if let Some(artwork) = &self.artwork {
            artwork.clear();
        }
        {
            let mut model = self.model.borrow_mut();
            model.generation += 1;
            model.view_generation += 1;
            if let Some(token) = model.token.take() {
                token.invalidate();
            }
            model.account_valid = false;
            model.offline = false;
            model.suspended_generation = None;
            model.auth_busy = false;
            model.busy = false;
            model.queue.clear();
            model.queue.reset_modes();
            model.liked = None;
            model.playlists = None;
            model.liked_playlists = None;
            model.library_origins.clear();
            model.library_displaying = None;
            model.library_page = 0;
            model.search_page = 0;
            model.search_scope = None;
            model.library_touched = false;
            if let Some(attempt) = model.attempt.take() {
                attempt.cancel();
            }
        }
        self.stop_offline_reconnect();
        self.clear_track_feeds();
        self.dismiss_login();
        self.clear_workspace();
        if let Some(service) = &self.service {
            service.clear_session();
        }
        self.widgets
            .account
            .set_text(tr!("Музыка вашего аккаунта", "Music from Your Account"));
        self.widgets.notice.set_text(if forget {
            tr!("Воспроизведение остановлено. Удаление сохранённого входа проверяется отдельно; разрешение Яндекса не отзывается.", "Playback stopped. Karin checks removal of the saved sign-in separately. Yandex access permission remains active.")
        } else {
            tr!("Срок действия сеанса истёк. Войдите снова в Яндекс Музыку.", "Your session expired. Sign in to Yandex Music again.")
        });
        self.reset_status();
        self.widgets.search.set_text("");
        set_empty(
            &self.widgets.library_rows,
            tr!(
                "Ваша библиотека появится после входа.",
                "Your library appears after you sign in."
            ),
        );
        set_empty(
            &self.widgets.search_rows,
            tr!(
                "Введите запрос после входа.",
                "Enter a search after signing in."
            ),
        );
        self.clear_search_feedback();
        clear_box(&self.widgets.library_feedback);
        clear_box(&self.widgets.library_hero);
        self.collection_overview.set_offline(false);
        self.render_collection_overview();
        clear_box(&self.widgets.detail);
        self.widgets.library_next.set_visible(false);
        self.widgets.library_previous.set_visible(false);
        self.widgets.search_next.set_visible(false);
        self.widgets.search_previous.set_visible(false);
        self.widgets.library_mode.set_selected(0);
        self.widgets.stack.set_visible_child_name("home");
        self.render_controls();
        self.render_queue();
    }

    fn cancel_delivery(&self) {
        if let Some(cancellation) = self.model.borrow_mut().delivery_cancellation.take() {
            cancellation.cancel();
        }
    }

    fn sync_busy(&self) {
        let running = self.requests.borrow().busy();
        let mut model = self.model.borrow_mut();
        model.busy = model.auth_busy || running;
    }

    fn run<R: Send + 'static>(
        self: &Rc<Self>,
        operation: Operation,
        work: impl FnOnce(MusicService, AccessToken) -> Result<R, MusicError> + Send + 'static,
        done: impl FnOnce(&Rc<Self>, Result<R, MusicError>) + 'static,
    ) {
        if matches!(operation, Operation::Search | Operation::Detail) {
            write_catalog_line(catalog_line(
                operation,
                CatalogPhase::Requested,
                "requested",
                None,
                None,
            ));
        }
        let generation = self.model.borrow().generation;
        let job: PendingJob = Box::new(move |this, serial| {
            this.start_job(operation, serial, generation, work, done);
        });
        let next = self.requests.borrow_mut().submit(operation, job);
        self.sync_busy();
        self.render_controls();
        if let Some((serial, job)) = next {
            job(self, serial);
        } else {
            catalog_event(operation, "queued_latest", None);
        }
    }

    fn start_job<R: Send + 'static>(
        self: &Rc<Self>,
        operation: Operation,
        serial: u64,
        generation: u64,
        work: impl FnOnce(MusicService, AccessToken) -> Result<R, MusicError> + Send + 'static,
        done: impl FnOnce(&Rc<Self>, Result<R, MusicError>) + 'static,
    ) {
        if !matches!(operation, Operation::Account | Operation::SavedCollection)
            && self.offline_session()
        {
            done(self, Err(MusicError::Network));
            self.finish_job(operation, serial);
            return;
        }
        let (Some(app), Some(service)) = (self.app.upgrade(), self.service.clone()) else {
            done(self, Err(MusicError::Configuration));
            self.finish_job(operation, serial);
            return;
        };
        let token = {
            let model = self.model.borrow();
            if model.closed || model.generation != generation {
                drop(model);
                self.finish_job(operation, serial);
                return;
            }
            model.token.clone()
        };
        let Some(token) = token else {
            done(self, Err(MusicError::Unauthenticated));
            self.finish_job(operation, serial);
            return;
        };
        if token.is_invalidated() {
            self.finish_job(operation, serial);
            return;
        }
        if token.lifetime_elapsed()
            && !(self.offline_session() && operation == Operation::SavedCollection)
        {
            if operation == Operation::Account {
                if self.requests.borrow().current(operation, serial) {
                    done(self, Err(MusicError::SessionExpired));
                }
            } else {
                self.show_error(MusicError::SessionExpired);
            }
            self.finish_job(operation, serial);
            return;
        }
        let hold = app.hold();
        let weak = Rc::downgrade(self);
        let lifecycle = token.clone();
        glib::spawn_future_local(async move {
            let _hold = hold;
            let result = gio::spawn_blocking(move || {
                service.observe_session_refusal(move |service| work(service, token))
            })
            .await;
            let Some(this) = weak.upgrade() else {
                return;
            };
            let same_session = this.owns_request_session(generation, &lifecycle);
            let current = same_session && this.requests.borrow().current(operation, serial);
            if !current {
                catalog_event(operation, "stale_result", None);
            }
            let (result, refusal) = result.unwrap_or((Err(MusicError::Configuration), None));
            let result = if operation == Operation::Account
                && lifecycle.lifetime_elapsed()
                && result.is_ok()
            {
                Err(MusicError::SessionExpired)
            } else {
                result
            };
            if current
                && !matches!(
                    operation,
                    Operation::LikeRead | Operation::Mutation | Operation::PlaylistMutation
                )
                && (operation != Operation::Search || result.is_err())
            {
                catalog_diagnostic(operation, result.as_ref().err().copied());
            }
            let confirmed_refusal = operation != Operation::Account
                && refusal.is_some_and(|refusal| {
                    (same_session || this.owns_suspended_request_session(generation, &lifecycle))
                        && this.service.as_ref().is_some_and(|service| {
                            service.confirms_session_refusal(&lifecycle, refusal)
                        })
                });
            if confirmed_refusal {
                this.show_error(MusicError::AccessDenied);
            } else if same_session
                && operation != Operation::Account
                && let Err(error @ (MusicError::AccessDenied | MusicError::SessionExpired)) =
                    &result
            {
                // A superseded view can still observe a definitive outcome
                // for this exact online session. Local retirement never
                // fabricates an authorization rejection.
                this.show_error(*error);
            } else if current {
                done(&this, result);
                // Some workflows return several independent subresults.
                // Handle a clock expiry after their confirmed refusal has
                // had the chance to retire this session.
                if operation != Operation::Account
                    && this.owns_request_session(generation, &lifecycle)
                    && !this.offline_session()
                    && lifecycle.lifetime_elapsed()
                {
                    this.show_error(MusicError::SessionExpired);
                }
            }
            // Always release the exact running ticket, even after logout or
            // view invalidation. A late ticket cannot release a newer job.
            this.finish_job(operation, serial);
        });
    }

    fn owns_request_session(&self, generation: u64, lifecycle: &AccessToken) -> bool {
        let model = self.model.borrow();
        !model.closed
            && model.generation == generation
            && !lifecycle.is_invalidated()
            && model
                .token
                .as_ref()
                .is_some_and(|token| token.same_lifecycle(lifecycle))
    }

    fn owns_suspended_request_session(&self, generation: u64, lifecycle: &AccessToken) -> bool {
        let model = self.model.borrow();
        !model.closed
            && model.offline
            && model.suspended_generation == Some(generation)
            && !lifecycle.is_invalidated()
            && model
                .token
                .as_ref()
                .is_some_and(|token| token.same_lifecycle(lifecycle))
            && lifecycle
                .saved_account()
                .is_some_and(|account| self.offline_scope_matches(&account.scope))
    }

    fn finish_job(self: &Rc<Self>, operation: Operation, serial: u64) {
        let next = self.requests.borrow_mut().finish(operation, serial);
        self.sync_busy();
        self.render_controls();
        if let Some((serial, job)) = next {
            job(self, serial);
        }
        self.collection_read_completed(operation);
    }

    fn show_error(self: &Rc<Self>, error: MusicError) {
        if error == MusicError::AccessDenied {
            self.logout();
        } else if matches!(
            error,
            MusicError::SessionExpired | MusicError::Unauthenticated
        ) && self
            .model
            .borrow()
            .token
            .as_ref()
            .is_none_or(AccessToken::is_expired)
        {
            if self.retain_expired_local_account() {
                return;
            }
            self.retire_session(false);
        }
        let (title, message) = music_error_message(error);
        self.widgets.status.set_title(title);
        self.widgets.status.set_subtitle(message);
    }

    fn dismiss_delivery_probe(&self) {
        self.cancel_delivery();
        let dialog = self.delivery_dialog.borrow_mut().take();
        if let Some(dialog) = dialog {
            dialog.close();
        }
    }

    fn present_delivery_probe(self: &Rc<Self>, id: String) {
        {
            let model = self.model.borrow();
            if model.closed || !model.account_valid || !model.delivery_diagnostic {
                return;
            }
        }
        let Some(window) = self.window.upgrade() else {
            return;
        };
        self.dismiss_delivery_probe();
        let dialog = adw::Dialog::builder()
            .title(tr!(
                "Диагностика доставки аудио",
                "Audio Delivery Diagnostics"
            ))
            .content_width(420)
            .content_height(260)
            .build();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        super::margins(&body, 20);
        let action = gtk::Button::with_label(tr!(
            "Проверить доставку аудио без загрузки",
            "Check Audio Delivery Without Downloading"
        ));
        action.set_widget_name("music-delivery-probe");
        action.set_halign(gtk::Align::Start);
        let report = text(
            tr!(
                "Локальный opt-in эксперимент: проверяется только информация о доставке. Аудио не загружается.",
                "This local diagnostic checks delivery information without downloading audio."
            ),
            "dim-label",
        );
        report.set_widget_name("music-delivery-report");
        body.append(&report);
        body.append(&action);
        toolbar.set_content(Some(&body));
        dialog.set_child(Some(&toolbar));
        let weak = Rc::downgrade(self);
        dialog.connect_closed(move |dialog| {
            let Some(this) = weak.upgrade() else { return };
            let current = this.delivery_dialog.borrow().as_ref() == Some(dialog);
            if current {
                this.delivery_dialog.borrow_mut().take();
                this.cancel_delivery();
            }
        });
        self.delivery_dialog.replace(Some(dialog.clone()));
        let weak = Rc::downgrade(self);
        action.connect_clicked(move |action| {
            let Some(this) = weak.upgrade() else {
                return;
            };
            this.cancel_delivery();
            let cancellation = crate::stream::DeliveryCancellation::new();
            this.model.borrow_mut().delivery_cancellation = Some(cancellation.clone());
            let id = id.clone();
            let label = report.downgrade();
            let button = action.downgrade();
            action.set_sensitive(false);
            report.set_text(tr!(
                "Проверка информации о доставке…",
                "Checking delivery information…"
            ));
            this.run(
                Operation::Delivery,
                move |service, token| {
                    Ok(match crate::stream::DeliveryProbe::new() {
                        Ok(probe) => probe.probe(&service, &token, &id, &cancellation),
                        Err(report) => report,
                    })
                },
                move |this, result| {
                    this.model.borrow_mut().delivery_cancellation = None;
                    if let Some(label) = label.upgrade() {
                        match result {
                            Ok(report) => label.set_text(&report.to_string()),
                            Err(error) => label.set_text(music_error_message(error).0),
                        }
                    }
                    if let Some(button) = button.upgrade() {
                        button.set_sensitive(true);
                    }
                },
            );
        });
        dialog.present(Some(&window));
    }

    fn enqueue(self: &Rc<Self>, track: Track) {
        if !self.wave_manual_append_allowed() {
            return;
        }
        self.cancel_pending_wave_for_ordinary_action();
        let result = self.model.borrow_mut().queue.append(track);
        if result.is_ok() {
            self.note_playback_queue_edit();
        }
        self.show_queue_addition(
            result.is_ok(),
            tr!("Трек добавлен в очередь.", "Added track to queue."),
        );
        self.render_queue();
    }

    fn enqueue_next(self: &Rc<Self>, track: Track) {
        if !self.wave_manual_append_allowed() {
            return;
        }
        self.cancel_pending_wave_for_ordinary_action();
        let result = self.model.borrow_mut().queue.insert_next(track);
        if result.is_ok() {
            self.note_playback_queue_edit();
        }
        self.show_queue_addition(
            result.is_ok(),
            tr!(
                "Трек будет воспроизведён следующим.",
                "Track will play next."
            ),
        );
        self.render_queue();
        self.publish_mpris();
    }

    fn show_queue_addition(&self, accepted: bool, title: &str) {
        let full = tr!(
            "Вручную можно добавлять треки, пока в очереди меньше 500 позиций. Удалите лишние позиции и повторите.",
            "The queue can hold up to 500 items added manually. Remove items and try again."
        );
        if !accepted {
            self.widgets
                .status
                .set_title(tr!("Очередь заполнена", "Queue is full"));
            // The native status row is revealed by its subtitle, not title.
            self.widgets.status.set_subtitle(full);
        } else if self.widgets.status.subtitle().as_deref() == Some(full) {
            self.widgets.status.set_title(title);
            self.widgets.status.set_subtitle("");
        } else if self
            .widgets
            .status
            .subtitle()
            .is_none_or(|message| message.is_empty())
        {
            self.widgets.status.set_title(title);
        }
    }
}

fn cover_widget(
    loader: Option<&ArtworkLoader>,
    cover: Option<&CoverArt>,
    size: i32,
) -> gtk::Widget {
    match loader {
        Some(loader) => super::artwork::thumbnail(loader, cover, size).upcast(),
        None => {
            let fallback = gtk::Image::from_icon_name("karin-music-symbolic");
            fallback.set_pixel_size(size / 2);
            fallback.set_size_request(size, size);
            fallback.add_css_class("dim-label");
            fallback.upcast()
        }
    }
}

fn track_count_text(count: u64) -> String {
    crate::i18n::track_count(count)
}

fn format_duration(ms: u64) -> String {
    format!("{}:{:02}", ms / 60_000, (ms / 1_000) % 60)
}

fn public_notice() -> &'static str {
    tr!(
        "Войдите в свой аккаунт Яндекса, чтобы открыть библиотеку и поиск. Karin проверит доступ к Яндекс Музыке после входа.",
        "Sign in to your Yandex account to open your library and search. Karin will check access to Yandex Music after you sign in."
    )
}
fn text(value: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(value));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_hexpand(true);
    if !class.is_empty() {
        label.add_css_class(class);
    }
    label
}
fn icon_button(icon: &str, label: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.set_tooltip_text(Some(label));
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button.set_valign(gtk::Align::Center);
    button
}
fn list() -> gtk::ListBox {
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.connect_row_activated(|_, row| {
        if row.is_activatable() {
            let _ = row.activate_action("catalog-row.activate", None);
        }
    });
    list.add_css_class("boxed-list");
    list
}
fn clear_list(list: &gtk::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}
fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}
fn set_empty(list: &gtk::ListBox, message: &str) {
    clear_list(list);
    let (row, _) = item(message, "");
    row.set_activatable(false);
    row.set_focusable(false);
    list.append(&row);
}
fn item(title: &str, subtitle: &str) -> (gtk::ListBoxRow, gtk::Box) {
    let row = gtk::ListBoxRow::new();
    let body = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    body.set_margin_start(12);
    body.set_margin_end(12);
    body.set_margin_top(8);
    body.set_margin_bottom(8);
    let labels = gtk::Box::new(gtk::Orientation::Vertical, 2);
    labels.set_hexpand(true);
    labels.append(&text(title, "heading"));
    if !subtitle.is_empty() {
        labels.append(&text(subtitle, "dim-label"));
    }
    body.append(&labels);
    row.set_child(Some(&body));
    (row, body)
}

fn launch_system_browser(url: &str) -> Result<(), AuthError> {
    gio::AppInfo::launch_default_for_uri(url, None::<&gio::AppLaunchContext>)
        .map_err(|_| AuthError::BrowserLoad)
}

fn catalog_diagnostic(operation: Operation, error: Option<MusicError>) {
    let mut line = catalog_line(
        operation,
        CatalogPhase::Result,
        error.map(MusicError::category).unwrap_or("success"),
        error.and_then(MusicError::http_status),
        error.and_then(MusicError::diagnostic_stage),
    );
    if let Some(shape) = error.and_then(MusicError::diagnostic_shape) {
        use std::fmt::Write;
        let _ = write!(line, " shape={shape}");
    }
    write_catalog_line(line);
}

fn catalog_event(operation: Operation, category: &'static str, http: Option<u16>) {
    write_catalog_line(catalog_line(
        operation,
        CatalogPhase::State,
        category,
        http,
        None,
    ));
}

#[derive(Clone, Copy)]
enum CatalogPhase {
    Requested,
    Result,
    State,
}

fn catalog_line(
    operation: Operation,
    phase: CatalogPhase,
    category: &'static str,
    http: Option<u16>,
    stage: Option<&'static str>,
) -> String {
    let event = match (operation, phase) {
        (Operation::Detail, CatalogPhase::Requested) => "detail-requested",
        (Operation::Detail, CatalogPhase::Result) => "detail-result",
        (Operation::Search, CatalogPhase::Requested) => "search-requested",
        (Operation::Search, CatalogPhase::Result) => "search-result",
        (_, CatalogPhase::Requested) => "requested",
        (_, CatalogPhase::Result) => "result",
        (_, CatalogPhase::State) => "state",
    };
    format!(
        "Karin catalog: operation={} outcome={} http={} stage={} event={}",
        operation.category(),
        category,
        http.map(|value| value.to_string())
            .unwrap_or_else(|| "none".into()),
        stage.unwrap_or("none"),
        event,
    )
}

fn write_catalog_line(line: String) {
    use std::io::Write;
    // All values are local finite categories or a numeric status. Never format
    // provider errors, responses, queries, collection names, IDs or URLs.
    let _ = writeln!(std::io::stderr().lock(), "{line}");
}

fn music_error_message(error: MusicError) -> (&'static str, &'static str) {
    match error {
        MusicError::SearchResponse { kind, .. } => {
            use crate::music::SearchFailureKind;
            music_error_message(match kind {
                SearchFailureKind::Contract => MusicError::InvalidResponse,
                SearchFailureKind::ResponseTooLarge => MusicError::ResponseTooLarge,
                SearchFailureKind::Network => MusicError::Network,
                SearchFailureKind::Timeout => MusicError::Timeout,
            })
        }
        MusicError::Forbidden => (
            tr!(
                "Music API отклонил запрос",
                "Music API rejected the request"
            ),
            tr!(
                "Причина запрета не установлена. Это не означает, что вы ввели неверный пароль Яндекса.",
                "The reason for the refusal is unknown."
            ),
        ),
        MusicError::MissingScopes => (
            tr!(
                "Music API требует дополнительные разрешения",
                "Music API requires additional permissions"
            ),
            tr!(
                "Сервис сообщил об отсутствующих разрешениях для этого запроса. Это не означает неверный пароль Яндекса.",
                "The service reported that this request requires additional permissions."
            ),
        ),
        MusicError::AccessDenied | MusicError::Unauthenticated | MusicError::SessionExpired => (
            tr!("Сеанс больше не действует", "Session expired"),
            tr!(
                "Выполните вход снова, чтобы проверить доступ к Музыке.",
                "Sign in again to check access to Music."
            ),
        ),
        MusicError::Restricted => (
            tr!("Доступ ограничен сервисом", "The service restricted access"),
            tr!(
                "Яндекс Музыка ограничила доступ к этим данным.",
                "Yandex Music restricted access to this data."
            ),
        ),
        MusicError::LyricsNotPermitted => (
            tr!("Текст недоступен", "Lyrics unavailable"),
            tr!(
                "Источник не предоставил разрешение показать текст.",
                "The provider has not granted permission to display these lyrics."
            ),
        ),
        MusicError::RateLimited => (
            tr!("Слишком много запросов", "Too many requests"),
            tr!(
                "Подождите и повторите запрос вручную.",
                "Wait a moment and retry the request."
            ),
        ),
        MusicError::Network => (
            tr!("Нет соединения с Музыкой", "Could not connect to Music"),
            tr!(
                "Проверьте подключение к сети и повторите запрос.",
                "Check your network connection and try again."
            ),
        ),
        MusicError::Timeout => (
            tr!("Сервис не ответил вовремя", "The service timed out"),
            tr!("Повторите запрос позже.", "Try again later."),
        ),
        MusicError::Configuration => (
            tr!("Сетевой клиент недоступен", "Network client unavailable"),
            tr!(
                "Не удалось подготовить подключение к Яндекс Музыке.",
                "Could not prepare the connection to Yandex Music."
            ),
        ),
        MusicError::ResponseTooLarge | MusicError::InvalidResponse => (
            tr!(
                "Ответ сервиса не поддерживается",
                "Unsupported service response"
            ),
            tr!(
                "Не удалось безопасно прочитать данные Яндекс Музыки.",
                "Could not read the Yandex Music data safely."
            ),
        ),
        MusicError::InvalidInput => (
            tr!("Проверьте запрос", "Check your request"),
            tr!(
                "Измените запрос и повторите действие.",
                "Change the request and try again."
            ),
        ),
        MusicError::Http(_) => (
            tr!("Запрос не выполнен", "Request failed"),
            tr!(
                "Яндекс Музыка отклонила запрос. Повторите позже.",
                "Yandex Music rejected the request. Try again later."
            ),
        ),
    }
}

fn friendly_search_error(error: MusicError) -> &'static str {
    match error {
        MusicError::SearchResponse { kind, .. } => {
            use crate::music::SearchFailureKind;
            friendly_search_error(match kind {
                SearchFailureKind::Network => MusicError::Network,
                SearchFailureKind::Timeout => MusicError::Timeout,
                SearchFailureKind::Contract => MusicError::InvalidResponse,
                SearchFailureKind::ResponseTooLarge => MusicError::ResponseTooLarge,
            })
        }
        MusicError::Network => tr!(
            "Проверьте подключение к сети и попробуйте ещё раз.",
            "Check your network connection and try again."
        ),
        MusicError::Timeout => tr!(
            "Сервис не ответил вовремя. Попробуйте ещё раз.",
            "The service timed out. Try again."
        ),
        MusicError::RateLimited => tr!(
            "Слишком много запросов. Немного подождите и повторите поиск.",
            "Too many requests. Wait a moment and search again."
        ),
        MusicError::Forbidden | MusicError::MissingScopes | MusicError::Restricted => {
            tr!(
                "Сервис ограничил этот поиск. Попробуйте повторить запрос позже.",
                "The service limited this search. Try again later."
            )
        }
        MusicError::InvalidInput => tr!(
            "Уточните поисковый запрос и попробуйте ещё раз.",
            "Refine the query and search again."
        ),
        _ => tr!(
            "Не удалось прочитать результаты. Повторите поиск позже.",
            "Could not read the results. Search again later."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };

    /// Empty responses for small read-only features unrelated to a fixture.
    /// All other server assertions remain enforced.
    pub(super) fn empty_secondary_catalog_response(path: &str) -> Option<serde_json::Value> {
        match path {
            "/rotor/wave/settings" => return Some(json!({"result":{}})),
            "/landing3" => return Some(json!({"result":{"blocks":[]}})),
            _ => {}
        }
        let id = path.strip_prefix("/tracks/")?.strip_suffix("/similar")?;
        if id.is_empty() || id.len() > 20 || !id.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        Some(json!({"result":{"track":{"id":id},"similarTracks":[]}}))
    }

    #[track_caller]
    pub(super) fn pump_until(mut condition: impl FnMut() -> bool) {
        let context = glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if condition() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "native fixture operation timed out"
            );
            if context.pending() {
                context.iteration(false);
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    // Optional review evidence from this test-only fixture window. No synthetic
    // catalog, account or token is compiled into the normal application.
    pub(super) fn capture_native(name: &str) {
        capture_native_themed(name, |_| {});
    }

    pub(super) fn capture_native_themed(name: &str, mut inspect: impl FnMut(&'static str)) {
        let Ok(directory) = std::env::var("KARIN_TEST_CAPTURE_DIR") else {
            return;
        };
        let directory = std::path::PathBuf::from(directory);
        // Static synthetic fixture evidence uses reduced motion so an opening
        // Adw.Dialog fade cannot masquerade as settled layout. Normal smoke,
        // interactive WebKit and the full-window capture script keep their
        // ordinary motion settings in separate processes.
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }
        std::fs::create_dir_all(&directory).unwrap();
        for (theme, scheme) in [
            ("light", adw::ColorScheme::ForceLight),
            ("dark", adw::ColorScheme::ForceDark),
        ] {
            adw::StyleManager::default().set_color_scheme(scheme);
            let painted = Instant::now() + Duration::from_millis(180);
            pump_until(|| Instant::now() >= painted);
            inspect(theme);
            let result = std::process::Command::new("xdotool")
                .args([
                    "search",
                    "--onlyvisible",
                    "--name",
                    "^Karin synthetic HTTP fixture$",
                ])
                .output()
                .unwrap();
            assert!(result.status.success());
            let id = String::from_utf8(result.stdout).unwrap();
            let id = id.lines().next().unwrap();
            assert!(id.bytes().all(|byte| byte.is_ascii_digit()));
            assert!(
                std::process::Command::new("import")
                    .args(["-silent", "-screen", "-window", id])
                    .arg(directory.join(format!("{name}-{theme}.png")))
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }

    pub(super) fn contains_text(widget: &gtk::Widget, wanted: &str) -> bool {
        if widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text().contains(wanted))
        {
            return true;
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if contains_text(&widget, wanted) {
                return true;
            }
            child = widget.next_sibling();
        }
        false
    }

    fn button_with_label(widget: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        if let Some(button) = widget.downcast_ref::<gtk::Button>()
            && button.label().as_deref() == Some(label)
        {
            return Some(button.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if let Some(button) = button_with_label(&widget, label) {
                return Some(button);
            }
            child = widget.next_sibling();
        }
        None
    }

    fn rows(list: &gtk::ListBox) -> usize {
        let mut count = 0;
        let mut child = list.first_child();
        while let Some(widget) = child {
            count += 1;
            child = widget.next_sibling();
        }
        count
    }

    struct FixtureProvider {
        blocked: Arc<AtomicBool>,
    }

    impl AuthProvider for FixtureProvider {
        fn begin(&self) -> Result<Arc<AuthAttempt>, AuthError> {
            if self.blocked.load(Ordering::Acquire) {
                return Err(AuthError::MusicPermissionUnavailable);
            }
            AuthAttempt::for_test("http://127.0.0.1:1/authorize", BrowserMode::System)
        }

        fn exchange(
            &self,
            attempt: &AuthAttempt,
            code: crate::auth::AuthorizationCode,
        ) -> Result<AccessToken, AuthError> {
            if attempt.is_cancelled() {
                return Err(AuthError::Cancelled);
            }
            assert_eq!(code.expose(), "synthetic-ui-code");
            Ok(AccessToken::for_test(
                "synthetic-ui-token",
                Duration::from_secs(60),
            ))
        }
    }

    // Replaces only the system-browser launch in an explicit test window. The
    // real callback listener validates state and consumes the opaque code.
    fn launch_fixture_callback(authorization: &str) -> Result<(), AuthError> {
        let authorization = reqwest::Url::parse(authorization).unwrap();
        let value = |key| {
            authorization
                .query_pairs()
                .find(|(name, _)| name == key)
                .unwrap()
                .1
                .into_owned()
        };
        let mut callback = reqwest::Url::parse(&value("redirect_uri")).unwrap();
        callback
            .query_pairs_mut()
            .append_pair("state", &value("state"))
            .append_pair("code", "synthetic-ui-code");
        assert_eq!(callback.host_str(), Some("127.0.0.1"));
        thread::spawn(move || {
            let response = reqwest::blocking::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(4))
                .build()
                .unwrap()
                .get(callback)
                .send()
                .unwrap();
            assert!(response.status().is_success());
        });
        Ok(())
    }

    fn assert_no_credential_fields(widget: &gtk::Widget) {
        assert!(!widget.is::<gtk::Entry>());
        assert!(!widget.is::<gtk::PasswordEntry>());
        let mut child = widget.first_child();
        while let Some(current) = child {
            assert_no_credential_fields(&current);
            child = current.next_sibling();
        }
    }

    fn validation_failure_cancel_and_retry(app: &adw::Application) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let requested = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server_requested = requested.clone();
        let finished = Arc::new(AtomicBool::new(false));
        let server_finished = finished.clone();
        let (release_validation, wait_for_release) = std::sync::mpsc::channel();
        let account =
            json!({"result":{"account":{"uid":1234,"displayName":"Synthetic retry account"}}})
                .to_string();
        let playlists = json!({"result":[{"kind":3,"title":"Synthetic independent playlist","trackCount":0,"owner":{"uid":1234}}]}).to_string();
        let responses = vec![
            ("GET /account/status", 200, account.clone(), true),
            (
                "GET /account/status",
                403,
                "synthetic-private-provider-message".to_owned(),
                false,
            ),
            ("GET /account/status", 200, account.clone(), false),
            (
                "GET /users/1234/likes/tracks",
                403,
                "synthetic-private-provider-message".to_owned(),
                false,
            ),
            ("GET /users/1234/playlists/list", 200, playlists, false),
            (
                "GET /users/1234/likes/playlists",
                503,
                "{}".to_owned(),
                false,
            ),
            ("GET /account/status", 200, account, true),
        ];
        let server = thread::spawn(move || {
            for (index, (prefix, status, body, delayed)) in responses.into_iter().enumerate() {
                let deadline = Instant::now() + Duration::from_secs(8);
                let mut stream = loop {
                    let mut stream = loop {
                        match listener.accept() {
                            Ok((stream, _)) => break stream,
                            Err(error)
                                if error.kind() == std::io::ErrorKind::WouldBlock
                                    && Instant::now() < deadline =>
                            {
                                thread::sleep(Duration::from_millis(5))
                            }
                            Err(error) => panic!("validation fixture request missing: {error}"),
                        }
                    };
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut request = Vec::new();
                    let mut byte = [0];
                    while !request.ends_with(b"\r\n\r\n") {
                        assert_eq!(stream.read(&mut byte).unwrap(), 1);
                        request.push(byte[0]);
                        assert!(request.len() < 32 * 1024);
                    }
                    let request = String::from_utf8(request).unwrap();
                    if request.starts_with("GET /rotor/wave/settings?") {
                        assert!(request.contains("authorization: OAuth synthetic-ui-token"));
                        let body = empty_secondary_catalog_response("/rotor/wave/settings")
                            .unwrap()
                            .to_string();
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        continue;
                    }
                    assert!(request.starts_with(prefix));
                    break stream;
                };
                server_requested.store(index + 1, Ordering::Release);
                if delayed {
                    wait_for_release
                        .recv_timeout(Duration::from_secs(8))
                        .unwrap();
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
            server_finished.store(true, Ordering::Release);
        });
        let blocked = Arc::new(AtomicBool::new(false));
        let ui = super::super::build_with_music_pane(
            app,
            crate::application::ConnectionService::new(crate::api::YandexApi::new().unwrap()),
            |app, window| {
                MusicPane::with_provider(
                    app,
                    window,
                    Some(MusicService::for_test(&format!("http://{address}/"))),
                    Arc::new(FixtureProvider {
                        blocked: blocked.clone(),
                    }),
                    launch_fixture_callback,
                )
            },
        );
        let pane = &ui.music;
        let window = ui.window.clone();
        window.set_title(Some("Karin synthetic HTTP fixture"));
        window.set_default_size(900, 650);
        window.present();
        let this = &pane.controller;
        pump_until(|| this.widgets.welcome.login.is_mapped());
        assert!(this.widgets.welcome.page.is_mapped());
        assert!(!this.widgets.workspace.is_mapped());
        assert!(!this.widgets.primary_navigation.is_mapped());
        assert!(!this.widgets.player_surface.is_mapped());
        assert!(!this.widgets.account_menu.is_mapped());
        for name in [
            "music-collection",
            "music-library",
            "music-playlists",
            "music-discovery",
            "music-search",
            "music-queue",
        ] {
            assert!(!window.lookup_action(name).unwrap().is_enabled());
        }
        assert!(this.widgets.login.grab_focus());
        this.widgets.login.emit_clicked();
        pump_until(|| requested.load(Ordering::Acquire) == 1);
        assert!(!this.model.borrow().account_valid);
        assert!(
            this.login_dialog.borrow().is_some(),
            "Music validation keeps its dialog open"
        );
        let cancel = this.login_dialog.borrow().as_ref().unwrap().cancel.clone();
        cancel.emit_clicked();
        assert!(this.model.borrow().token.is_none());
        release_validation.send(()).unwrap();
        this.widgets.login.emit_clicked();
        pump_until(|| requested.load(Ordering::Acquire) == 2 && !this.model.borrow().busy);
        assert!(!this.model.borrow().account_valid);
        assert!(this.model.borrow().token.is_none());
        let dialog = this.login_dialog.borrow().as_ref().unwrap().clone();
        assert!(contains_text(
            dialog.dialog.upcast_ref(),
            "Music API отклонил запрос"
        ));
        assert!(!contains_text(pane.widget.upcast_ref(), "HTTP 403"));
        assert!(!contains_text(
            window.upcast_ref(),
            "synthetic-private-provider-message"
        ));
        assert!(
            this.widgets
                .status
                .subtitle()
                .is_none_or(|value| value.is_empty())
        );
        capture_native("login-music-permission-denied");
        dialog.retry.emit_clicked();
        pump_until(|| this.model.borrow().account_valid && !this.model.borrow().busy);
        assert!(this.login_dialog.borrow().is_none());
        assert!(this.model.borrow().account_valid);
        assert_eq!(
            this.model.borrow().liked.as_ref().unwrap().as_ref().err(),
            Some(&MusicError::Forbidden)
        );
        assert!(contains_text(
            this.widgets.library_feedback.upcast_ref(),
            "Не удалось загрузить следующие треки"
        ));
        assert!(
            button_with_label(this.widgets.library_feedback.upcast_ref(), "Повторить").is_some()
        );
        assert!(!contains_text(
            this.widgets.library_feedback.upcast_ref(),
            "HTTP"
        ));
        this.widgets.library_mode.set_selected(1);
        pump_until(|| requested.load(Ordering::Acquire) == 6 && !this.model.borrow().busy);
        assert!(matches!(this.model.borrow().liked_playlists, Some(Err(_))));
        assert!(contains_text(
            this.playlist_grid.widget.upcast_ref(),
            "Synthetic independent playlist"
        ));
        window
            .lookup_action("music-collection")
            .unwrap()
            .activate(None);
        let overview = this.collection_overview.widget.upcast_ref();
        assert_eq!(
            this.widgets.stack.visible_child_name().as_deref(),
            Some("collection")
        );
        assert!(contains_text(
            overview,
            "Не удалось загрузить избранные треки"
        ));
        assert!(contains_text(overview, "Synthetic independent playlist"));
        button_with_label(overview, "Понравившиеся")
            .unwrap()
            .downcast::<gtk::ToggleButton>()
            .unwrap()
            .set_active(true);
        assert!(contains_text(overview, "Не удалось загрузить плейлисты"));
        assert_eq!(requested.load(Ordering::Acquire), 6);
        this.logout();
        assert!(!contains_text(overview, "Synthetic independent playlist"));
        assert!(
            this.widgets
                .status
                .subtitle()
                .is_none_or(|value| value.is_empty())
        );
        assert!(!contains_text(
            pane.widget.upcast_ref(),
            "Music API отклонил запрос"
        ));
        blocked.store(true, Ordering::Release);
        this.widgets.login.emit_clicked();
        pump_until(|| !this.model.borrow().busy);
        assert!(
            this.widgets
                .status
                .subtitle()
                .is_none_or(|value| value.is_empty())
        );
        this.cancel_login();
        blocked.store(false, Ordering::Release);
        this.widgets.login.emit_clicked();
        pump_until(|| requested.load(Ordering::Acquire) == 7);
        let weak = Rc::downgrade(&pane.controller);
        pane.close();
        assert!(this.model.borrow().token.is_none());
        assert!(this.login_dialog.borrow().is_none());
        window.close();
        drop(ui);
        drop(window);
        release_validation.send(()).unwrap();
        pump_until(|| finished.load(Ordering::Acquire));
        server.join().unwrap();
        pump_until(|| weak.upgrade().is_none());
    }

    #[test]
    #[ignore = "requires an isolated GTK display; run explicitly under Xvfb"]
    fn native_music_session_catalog_queue_and_logout() {
        gtk::init().unwrap();
        adw::init().unwrap();
        let unpresented = LoginDialog::new();
        let unpresented_weak = unpresented.dialog.downgrade();
        unpresented.request_close();
        drop(unpresented);
        assert!(
            unpresented_weak.upgrade().is_none(),
            "Readiness ticks must not retain an unmapped dialog"
        );
        let track = json!({"id":"42","title":"Synthetic UI track","durationMs":123000,"available":true,
            "artists":[{"id":11,"name":"Synthetic artist"}],"albums":[{"id":7,"title":"Synthetic album"}]});
        let account =
            json!({"result":{"account":{"uid":1234,"displayName":"Synthetic UI account"}}});
        let liked = json!({"result":{"library":{"uid":1234,"revision":1,"tracks":vec![json!({"id":42,"albumId":7});51]}}});
        let liked_after_refresh = json!({"result":{"library":{"uid":1234,"revision":2,"tracks":vec![json!({"id":42,"albumId":7});50]}}});
        let tracks = json!({"result":[track.clone()]});
        let playlists = json!({"result":[{"kind":3,"title":"Synthetic playlist","trackCount":1,"owner":{"uid":1234}}]});
        let playlist = json!({"result":{"kind":3,"title":"Synthetic playlist","trackCount":1,"tracks":[{"id":42,"albumId":7}]}});
        let search = json!({"result":{"text":"Synthetic","tracks":{"total":1,"perPage":20,"page":0,"results":[track.clone()]}}});
        let album = json!({"result":{"id":7,"title":"Synthetic album","artists":[{"id":11,"name":"Synthetic artist"}],"volumes":[vec![track;63]]}});
        let membership_body = liked.to_string();
        let dislike_body =
            json!({"result":{"library":{"uid":1234,"revision":1,"tracks":[]}}}).to_string();
        let responses = vec![
            ("GET /account/status", account, false),
            ("GET /users/1234/likes/tracks", liked.clone(), false),
            ("POST /tracks", tracks.clone(), false),
            ("GET /users/1234/playlists/list", playlists.clone(), false),
            ("GET /users/1234/likes/tracks", liked.clone(), false),
            ("POST /tracks", tracks.clone(), false),
            ("GET /users/1234/likes/tracks", liked.clone(), false),
            ("GET /users/1234/likes/tracks", liked_after_refresh, false),
            ("POST /tracks", tracks.clone(), false),
            (
                "GET /users/1234/likes/playlists",
                json!({"result":[]}),
                false,
            ),
            ("GET /users/1234/playlists/3", playlist, false),
            ("POST /tracks", tracks.clone(), false),
            ("GET /search", search.clone(), false),
            ("POST /tracks", tracks, false),
            ("GET /albums/7/with-tracks", album, false),
            ("GET /search", search, true),
        ];
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let served = Arc::new(AtomicBool::new(false));
        let server_done = served.clone();
        let wave_requested = Arc::new(AtomicBool::new(false));
        let server_wave_requested = wave_requested.clone();
        let late_started = Arc::new(AtomicBool::new(false));
        let server_late_started = late_started.clone();
        let (release_search, wait_for_release) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let mut responses = responses.into_iter().peekable();
            while let Some((prefix, response, delayed)) = responses.peek() {
                let deadline = Instant::now() + Duration::from_secs(8);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            thread::sleep(Duration::from_millis(5))
                        }
                        Err(error) => panic!("native fixture expected a loopback request: {error}"),
                    }
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut byte = [0];
                while !bytes.ends_with(b"\r\n\r\n") {
                    assert_eq!(stream.read(&mut byte).unwrap(), 1);
                    bytes.push(byte[0]);
                    assert!(bytes.len() < 32 * 1024);
                }
                let request = String::from_utf8(bytes).unwrap();
                if request.starts_with("POST /rotor/") {
                    server_wave_requested.store(true, Ordering::Release);
                }
                let independent_dislike = request.starts_with("GET /users/1234/dislikes/tracks");
                let independent_membership = !request.starts_with(prefix)
                    && (request.starts_with("GET /users/1234/likes/tracks") || independent_dislike);
                let independent_catalog = request
                    .strip_prefix("GET ")
                    .and_then(|line| line.split_whitespace().next())
                    .and_then(|target| target.split('?').next())
                    .and_then(empty_secondary_catalog_response);
                let independent_read = independent_membership || independent_catalog.is_some();
                assert!(request.starts_with(prefix) || independent_read);
                assert!(
                    !request
                        .to_ascii_lowercase()
                        .contains("x-yandex-music-client:")
                );
                assert!(request.contains("authorization: OAuth synthetic-ui-token"));
                let length = request
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|n| n.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                assert!(length < 32 * 1024);
                stream.read_exact(&mut vec![0; length]).unwrap();
                if *delayed && !independent_read {
                    server_late_started.store(true, Ordering::Release);
                    wait_for_release
                        .recv_timeout(Duration::from_secs(8))
                        .unwrap();
                }
                let body = if let Some(response) = independent_catalog {
                    response.to_string()
                } else if independent_dislike {
                    dislike_body.clone()
                } else if independent_membership {
                    membership_body.clone()
                } else {
                    response.to_string()
                };
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                if !independent_read {
                    responses.next();
                }
            }
            server_done.store(true, Ordering::Release);
        });
        let app = adw::Application::builder()
            .application_id("io.github.tracerxbrhd.Karin.NativeFixture")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let blocked = Arc::new(AtomicBool::new(true));
        let ui = super::super::build_with_music_pane(
            &app,
            crate::application::ConnectionService::new(crate::api::YandexApi::new().unwrap()),
            |app, window| {
                MusicPane::with_provider(
                    app,
                    window,
                    Some(MusicService::for_test(&format!("http://{address}/"))),
                    Arc::new(FixtureProvider {
                        blocked: blocked.clone(),
                    }),
                    launch_fixture_callback,
                )
            },
        );
        let pane = &ui.music;
        let window = ui.window.clone();
        window.set_title(Some("Karin synthetic HTTP fixture"));
        window.set_default_size(900, 650);
        window.present();
        let this = &pane.controller;
        assert_eq!(this.radio_status().phase, radio::RadioPhase::Ready);
        assert!(!this.radio_status().authenticated);
        assert!(!this.widgets.home_wave.primary.is_sensitive());
        assert!(this.radio_idle_for_test());
        assert!(this.wave_session_for_test().is_none());
        // Cancel before native readiness and immediately replace the logical
        // attempt. The old implementation presents two sheets synchronously,
        // exposing Libadwaita 1.5's shadowed-dialog weak-focus lifetime bug.
        this.open_login();
        let retiring = this.login_dialog.borrow().as_ref().unwrap().clone();
        retiring.cancel.emit_clicked();
        this.open_login();
        let pending = this.login_dialog.borrow().as_ref().unwrap().clone();
        assert!(retiring.dialog.parent().is_some());
        assert!(
            pending.dialog.parent().is_none(),
            "replacement login must wait for native unparenting"
        );
        assert_eq!(window.dialogs().n_items(), 1);
        assert!(this.model.borrow().attempt.is_none());
        assert!(this.model.borrow().auth_busy);
        let pending_generation = this.model.borrow().generation;
        retiring.cancel.emit_clicked();
        retiring.retry.emit_clicked();
        assert_eq!(this.model.borrow().generation, pending_generation);
        assert_eq!(
            this.login_dialog.borrow().as_ref().unwrap().dialog,
            pending.dialog,
            "retiring controls must not cancel or restart a pending login"
        );
        pump_until(|| {
            assert!(window.dialogs().n_items() <= 1);
            pending.dialog.parent().is_some()
                && pending.presentation_ready()
                && !this.model.borrow().busy
        });
        assert!(retiring.dialog.parent().is_none());
        let presented_generation = this.model.borrow().generation;
        retiring.cancel.emit_clicked();
        retiring.retry.emit_clicked();
        assert_eq!(this.model.borrow().generation, presented_generation);
        assert_eq!(
            this.login_dialog.borrow().as_ref().unwrap().dialog,
            pending.dialog,
            "late native close must not cancel the replacement attempt"
        );
        pending.cancel.emit_clicked();
        pump_until(|| window.dialogs().n_items() == 0 && pending.dialog.parent().is_none());
        drop(pending);
        drop(retiring);
        assert_eq!(
            this.widgets.login.label().as_deref(),
            Some(welcome::LOGIN_LABEL)
        );
        this.widgets.login.emit_clicked();
        pump_until(|| !this.model.borrow().busy);
        let dialog = this.login_dialog.borrow().as_ref().unwrap().clone();
        assert_no_credential_fields(dialog.dialog.upcast_ref());
        assert!(contains_text(dialog.dialog.upcast_ref(), "не подтверждён"));
        assert!(!this.widgets.search.is_sensitive());
        assert!(this.model.borrow().token.is_none());
        capture_native("login-blocked");
        dialog.retry.emit_clicked();
        pump_until(|| !this.model.borrow().busy);
        dialog.cancel.emit_clicked();
        assert!(this.login_dialog.borrow().is_none());
        assert!(
            this.widgets
                .status
                .subtitle()
                .is_none_or(|value| value.is_empty())
        );
        blocked.store(false, Ordering::Release);
        this.widgets.login.emit_clicked();
        let accepted_dialog = this.login_dialog.borrow().as_ref().unwrap().dialog.clone();
        pump_until(|| this.model.borrow().account_valid && !this.model.borrow().busy);
        assert!(this.login_dialog.borrow().is_none());
        // Logical completion starts the native closing animation. Wait for
        // actual unparenting before asserting/capturing the exposed library.
        pump_until(|| {
            window.visible_dialog().is_none()
                && window.dialogs().n_items() == 0
                && accepted_dialog.parent().is_none()
                && dialog.dialog.parent().is_none()
        });
        drop(accepted_dialog);
        drop(dialog);
        assert_eq!(this.widgets.account.text(), "Synthetic UI account");
        assert_eq!(
            this.widgets.stack.visible_child_name().as_deref(),
            Some("home")
        );
        assert!(this.widgets.home_signedin.is_visible());
        assert!(!this.widgets.welcome.page.is_visible());
        assert!(this.widgets.workspace.is_visible());
        assert!(this.widgets.home_player.widget.is_mapped());
        assert!(this.widgets.home_wave_presets.widget.is_mapped());
        assert!(!this.widgets.home_recommendations.widget.is_mapped());
        for retired_notice in ["Функция проходит проверку", "Предварительная версия"]
        {
            assert!(!contains_text(
                this.widgets.home_signedin.upcast_ref(),
                retired_notice
            ));
        }
        assert!(!this.widgets.home_wave.widget.is_mapped());
        assert!(contains_text(
            this.widgets.home_signedin.upcast_ref(),
            "Выберите музыку, чтобы начать"
        ));
        assert_eq!(this.radio_status().phase, radio::RadioPhase::Ready);
        assert!(this.radio_status().authenticated);
        assert!(
            this.widgets.home_wave.primary.is_sensitive(),
            "validated startup keeps the retained Wave route ready"
        );
        assert!(!this.widgets.home_wave.cancel.is_visible());
        assert!(this.radio_idle_for_test());
        assert!(this.wave_session_for_test().is_none());
        assert!(!wave_requested.load(Ordering::Acquire));
        capture_native("home");
        gtk::prelude::WidgetExt::activate_action(&window, "win.diagnostics", None).unwrap();
        gtk::prelude::WidgetExt::activate_action(&window, "win.music-search", None).unwrap();
        pump_until(|| {
            gtk::prelude::GtkWindowExt::focus(&window).is_some_and(|focus| {
                focus.is::<gtk::SearchEntry>()
                    || focus.ancestor(gtk::SearchEntry::static_type()).is_some()
            })
        });
        assert_eq!(ui.stack.visible_child_name().as_deref(), Some("home"));
        assert_eq!(
            this.widgets.stack.visible_child_name().as_deref(),
            Some("home"),
            "opening global search keeps Home visible until a query is submitted"
        );
        assert!(this.widgets.search.is_mapped());
        gtk::prelude::WidgetExt::activate_action(&window, "win.music-library", None).unwrap();
        assert_eq!(
            this.widgets.stack.visible_child_name().as_deref(),
            Some("library")
        );
        this.widgets.stack.set_visible_child_name("library");
        this.show_library();
        assert_eq!(rows(&this.widgets.library_rows), 50);
        assert!(!this.widgets.library_next.is_visible());
        let liked_feed = this
            .track_feeds
            .borrow()
            .iter()
            .find(|feed| feed.rows == this.widgets.library_rows)
            .unwrap()
            .clone();
        let first_row = this.widgets.library_rows.row_at_index(0).unwrap();
        capture_native("library");
        pump_until(|| {
            let data = liked_feed.data.borrow();
            data.items.len() == 51 && !data.has_more
        });
        assert_eq!(rows(&this.widgets.library_rows), 51);
        assert!(contains_text(
            this.widgets.library_hero.upcast_ref(),
            "51 трек"
        ));
        assert!(contains_text(
            this.widgets.library_hero.upcast_ref(),
            "1 ч 44 мин"
        ));
        assert_eq!(
            this.widgets.library_rows.row_at_index(0),
            Some(first_row.clone())
        );
        assert!(!liked_feed.data.borrow().has_more);
        assert!(!this.widgets.library_previous.is_visible());
        // A confirmed membership mutation can shift every remote page offset.
        // Retiring its loaded snapshot must restart at page zero/new epoch,
        // never append the next cursor to the former membership snapshot.
        let old_epoch = liked_feed.data.borrow().epoch;
        let old_menu = first_row
            .child()
            .unwrap()
            .last_child()
            .unwrap()
            .downcast::<gtk::MenuButton>()
            .unwrap();
        let old_actions = [
            "Открыть сведения о треке",
            "Воспроизвести",
            "Добавить в очередь",
            "Открыть альбом",
        ]
        .into_iter()
        .map(|label| button_with_label(old_menu.popover().unwrap().upcast_ref(), label).unwrap())
        .collect::<Vec<_>>();
        this.invalidate_liked_feeds();
        this.model.borrow_mut().liked = None;
        assert!(contains_text(
            this.widgets.library_feedback.upcast_ref(),
            "Библиотека изменилась"
        ));
        let refresh =
            button_with_label(this.widgets.library_feedback.upcast_ref(), "Обновить").unwrap();
        refresh.emit_clicked();
        pump_until(|| !this.model.borrow().busy);
        let fresh_feed = this
            .track_feeds
            .borrow()
            .iter()
            .find(|feed| feed.rows == this.widgets.library_rows)
            .unwrap()
            .clone();
        assert!(fresh_feed.data.borrow().epoch > old_epoch);
        assert_eq!(
            fresh_feed.data.borrow().next_page,
            1,
            "membership restart requests provider page zero"
        );
        assert_eq!(
            rows(&this.widgets.library_rows),
            50,
            "old51positions are replaced explicitly, never appended across shifted membership"
        );
        assert!(!fresh_feed.data.borrow().has_more);
        assert_eq!(
            this.model
                .borrow()
                .liked
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .items
                .len(),
            50
        );
        assert!(this.model.borrow().queue.items().is_empty());
        first_row
            .activate_action("catalog-row.activate", None)
            .unwrap();
        assert!(
            this.model.borrow().queue.items().is_empty(),
            "retired-source actions cannot play against a new membership cursor"
        );
        for old_action in old_actions {
            old_action.emit_clicked();
        }
        assert!(this.model.borrow().queue.items().is_empty());
        assert_eq!(
            this.widgets.stack.visible_child_name().as_deref(),
            Some("library"),
            "late retired-source popup actions cannot change the current route"
        );
        this.widgets.library_mode.set_selected(1);
        pump_until(|| !this.model.borrow().busy);
        assert!(contains_text(
            this.playlist_grid.widget.upcast_ref(),
            "Synthetic playlist"
        ));
        let playlist_tile = this
            .playlist_grid
            .tiles
            .child_at_index(1)
            .and_then(|child| child.child())
            .and_downcast::<gtk::Button>()
            .expect("the owned grid has a Create tile followed by its playlist");
        assert_eq!(playlist_tile.widget_name(), "music-playlist-tile");
        playlist_tile.emit_clicked();
        pump_until(|| !this.model.borrow().busy);
        assert!(contains_text(
            this.widgets.detail.upcast_ref(),
            "Synthetic UI track"
        ));
        ui.show_page("music-search");
        this.widgets.search.set_text("Synthetic");
        this.widgets.search.emit_by_name::<()>("activate", &[]);
        pump_until(|| !this.model.borrow().busy);
        assert!(contains_text(
            this.widgets.search_rows.upcast_ref(),
            "Synthetic UI track"
        ));
        capture_native("search");
        let row = this
            .widgets
            .search_rows
            .first_child()
            .unwrap()
            .downcast::<gtk::ListBoxRow>()
            .unwrap();
        let menu = row
            .child()
            .unwrap()
            .last_child()
            .unwrap()
            .downcast::<gtk::MenuButton>()
            .unwrap();
        menu.popup();
        pump_until(|| menu.popover().unwrap().is_visible());
        button_with_label(menu.popover().unwrap().upcast_ref(), "Добавить в очередь")
            .unwrap()
            .emit_clicked();
        assert_eq!(this.model.borrow().queue.items().len(), 1);
        assert_eq!(this.widgets.current.text(), "Synthetic UI track");
        this.set_panel_mode(workspace::PanelMode::Queue);
        pump_until(|| this.widgets.queue_rows.is_mapped());
        assert_eq!(
            this.widgets.stack.visible_child_name().as_deref(),
            Some("search")
        );
        capture_native("queue");
        this.set_panel_mode(workspace::PanelMode::Closed);
        pump_until(|| !this.info_is_open());
        this.widgets.stack.set_visible_child_name("search");
        menu.popup();
        pump_until(|| menu.popover().unwrap().is_visible());
        button_with_label(
            menu.popover().unwrap().upcast_ref(),
            "Открыть сведения о треке",
        )
        .unwrap()
        .emit_clicked();
        pump_until(|| {
            this.panel_mode.get() == workspace::PanelMode::TrackInfo
                && !menu.popover().unwrap().is_mapped()
                && this.track_pane.album.is_mapped()
                && this.track_pane.album.is_sensitive()
        });
        assert_eq!(
            this.widgets.stack.visible_child_name().as_deref(),
            Some("search")
        );
        let native = std::process::Command::new("xdotool")
            .args([
                "search",
                "--onlyvisible",
                "--name",
                "^Karin synthetic HTTP fixture$",
            ])
            .output()
            .unwrap();
        assert!(native.status.success());
        let native = String::from_utf8(native.stdout).unwrap();
        let native = native.lines().next().unwrap();
        assert!(native.bytes().all(|byte| byte.is_ascii_digit()));
        let (x, y) = super::test_input::pointer(
            &window,
            &this.track_pane.album,
            super::test_input::Target::Center,
        );
        assert!(
            std::process::Command::new("xdotool")
                .args([
                    "mousemove",
                    "--window",
                    native,
                    &x.to_string(),
                    &y.to_string(),
                    "click",
                    "1"
                ])
                .status()
                .unwrap()
                .success()
        );
        pump_until(|| {
            this.widgets.stack.visible_child_name().as_deref() == Some("detail")
                && !this.model.borrow().busy
        });
        // A collection's Play action belongs inside its hero. Locate the
        // actual track list by type instead of an obsolete child position.
        let album_rows = {
            let mut child = this.widgets.detail.first_child();
            loop {
                let widget = child.expect("album detail must contain its real track list");
                child = widget.next_sibling();
                if let Ok(rows) = widget.downcast::<gtk::ListBox>() {
                    break rows;
                }
            }
        };
        assert_eq!(rows(&album_rows), 50);
        capture_native("album");
        let album_feed = this
            .track_feeds
            .borrow()
            .iter()
            .find(|feed| matches!(feed.source, continuous_loading::FeedSource::Album(_)))
            .unwrap()
            .clone();
        let original_album_row = album_rows.row_at_index(0).unwrap();
        this.request_track_feed(&album_feed, false);
        assert_eq!(rows(&album_rows), 63);
        assert_eq!(album_rows.row_at_index(0), Some(original_album_row));
        assert!(!album_feed.data.borrow().has_more);
        ui.show_page("music-search");
        this.widgets.search.set_text("Late result");
        this.widgets.search.emit_by_name::<()>("activate", &[]);
        assert!(this.model.borrow().busy);
        assert!(this.widgets.search.is_sensitive());
        // Hold a real response before editing, so the test also covers the
        // case where cancellation cannot prevent the original HTTP request.
        pump_until(|| late_started.load(Ordering::Acquire));
        let previous_view = this.model.borrow().view_generation;
        this.widgets
            .search
            .set_text("Changed before the old response");
        assert!(this.model.borrow().view_generation > previous_view);
        this.logout();
        release_search.send(()).unwrap();
        pump_until(|| served.load(Ordering::Acquire));
        server.join().unwrap();
        assert!(
            !wave_requested.load(Ordering::Acquire),
            "startup, sign-in and navigation cannot start radio without Listen"
        );
        let settle = Instant::now() + Duration::from_millis(100);
        pump_until(|| Instant::now() >= settle);
        assert!(this.model.borrow().token.is_none());
        assert!(!this.model.borrow().account_valid);
        assert!(this.model.borrow().queue.items().is_empty());
        assert!(
            this.widgets.library_hero.first_child().is_none(),
            "logout removes the retained cover, count and collection Play action"
        );
        assert!(this.widgets.library_feedback.first_child().is_none());
        assert!(!contains_text(
            pane.widget.upcast_ref(),
            "Synthetic UI track"
        ));
        assert!(!contains_text(
            pane.widget.upcast_ref(),
            "Synthetic UI account"
        ));
        assert!(this.widgets.welcome.page.is_visible());
        assert!(!this.widgets.workspace.is_visible());
        assert!(!this.widgets.primary_navigation.is_mapped());
        assert!(!this.widgets.player_surface.is_mapped());
        assert!(!this.widgets.home_signedin.is_visible());
        assert!(!this.widgets.status_revealer.reveals_child());
        let weak = Rc::downgrade(&pane.controller);
        pane.close();
        assert!(this.widgets.library_hero.first_child().is_none());
        let closed_generation = this.model.borrow().generation;
        this.widgets
            .player_status
            .set_tooltip_text(Some("synthetic repeated-close marker"));
        pane.close();
        assert_eq!(this.model.borrow().generation, closed_generation);
        assert_eq!(
            this.widgets.player_status.tooltip_text().as_deref(),
            Some("synthetic repeated-close marker"),
            "a repeated close must not render disposed player widgets"
        );
        window.close();
        drop(ui);
        drop(window);
        pump_until(|| weak.upgrade().is_none());
        validation_failure_cancel_and_retry(&app);
        continuous_loading::exercise_parallel_playlist_more();
    }
}
