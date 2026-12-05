// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use crate::i18n::{tr, tr_format};

const ARTIST_BATCH: usize = 48;

pub(super) fn build(controller: &Rc<Controller>, force: bool, show_artists: bool) {
    let view = gtk::Box::new(gtk::Orientation::Vertical, 12);
    view.set_widget_name("music-dislikes-detail");
    let track_tab =
        presentation::section_choice(tr!("Треки", "Tracks"), "music-disliked-tracks-tab");
    let artist_tab =
        presentation::section_choice(tr!("Исполнители", "Artists"), "music-disliked-artists-tab");
    artist_tab.set_group(Some(&track_tab));
    track_tab.set_active(true);
    let controls = presentation::choices();
    controls.append(&track_tab);
    controls.append(&artist_tab);
    view.append(&controls);

    let stack = gtk::Stack::new();
    stack.set_hhomogeneous(false);
    stack.set_vhomogeneous(false);
    stack.set_transition_duration(navigation::SECTION_FADE_MS);
    let tracks = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let rows = list();
    rows.set_widget_name("music-disliked-tracks");
    let status = gtk::Box::new(gtk::Orientation::Vertical, 6);
    tracks.append(&rows);
    tracks.append(&status);
    stack.add_named(&tracks, Some("tracks"));
    let artists = ArtistsList::new(&artist_tab);
    stack.add_named(&artists.widget, Some("artists"));
    stack.set_visible_child_name("tracks");
    navigation::keep_input_on_selected_page(&stack);
    view.append(&stack);
    controller.widgets.detail.append(&view);

    let artist_selected = Rc::new(Cell::new(false));
    let saved_tab = artist_selected.clone();
    controller
        .detail_refresh
        .replace(Some(Rc::new(move |this, force| {
            this.open_dislikes_page(force, saved_tab.get());
        })));
    let tracked_stack = stack.clone();
    let selected = artist_selected.clone();
    // Load the track panel when it is first opened, so a refresh while on
    // Artists does not contend with an unrelated remote track read.
    let track_feed = Cell::new(false);
    let request_tracks = {
        let rows = rows.clone();
        let status = status.clone();
        let weak = Rc::downgrade(controller);
        let tab = track_tab.downgrade();
        move || {
            if track_feed.replace(true) {
                return;
            }
            if let (Some(this), Some(tab)) = (weak.upgrade(), tab.upgrade()) {
                let feed = this.new_track_feed(
                    continuous_loading::FeedSource::Disliked,
                    ContextKind::Queue,
                    None,
                    &rows,
                    &status,
                );
                this.set_disliked_track_count(&feed, &tab);
                this.request_track_feed(&feed, force);
            }
        }
    };
    let request_tracks = Rc::new(request_tracks);
    let request_tab = request_tracks.clone();
    track_tab.connect_toggled(move |button| {
        if button.is_active() {
            selected.set(false);
            navigation::select_stack_page(&tracked_stack, "tracks");
            request_tab();
        }
    });
    let weak = Rc::downgrade(controller);
    artists.bind(controller);
    artist_tab.connect_toggled(move |button| {
        if button.is_active() {
            artist_selected.set(true);
            navigation::select_stack_page(&stack, "artists");
            if let Some(this) = weak.upgrade() {
                artists.load(&this);
            }
        }
    });
    if show_artists {
        artist_tab.set_active(true);
    } else {
        request_tracks();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Load {
    Idle,
    Active,
    Ready,
    Failed,
}

struct ArtistsList {
    widget: gtk::Box,
    search: gtk::SearchEntry,
    rows: gtk::ListBox,
    status: gtk::Label,
    spinner: gtk::Spinner,
    retry: gtk::Button,
    more: gtk::Button,
    tab: glib::WeakRef<gtk::ToggleButton>,
    phase: Cell<Load>,
    artists: RefCell<Vec<Artist>>,
    visible: RefCell<Vec<usize>>,
    shown: Cell<usize>,
}

impl ArtistsList {
    fn new(tab: &gtk::ToggleButton) -> Rc<Self> {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.set_widget_name("music-disliked-artists");
        let search = search_toolbar::entry(
            tr!("Поиск по исполнителям", "Filter Artists"),
            "music-disliked-artists-search",
            tr!(
                "Поиск по исполнителям с дизлайком",
                "Search your disliked artists"
            ),
        );
        search.set_sensitive(false);
        let rows = list();
        catalog_layout::song_list(&rows);
        let status = text("", "dim-label");
        let spinner = gtk::Spinner::new();
        spinner.set_halign(gtk::Align::Center);
        spinner.set_visible(false);
        let retry = gtk::Button::with_label(tr!("Повторить", "Retry"));
        let more = gtk::Button::with_label(tr!("Показать ещё", "Show More"));
        for button in [&retry, &more] {
            button.set_halign(gtk::Align::Start);
            button.set_visible(false);
        }
        widget.append(&search);
        widget.append(&rows);
        widget.append(&spinner);
        widget.append(&status);
        widget.append(&retry);
        widget.append(&more);
        Rc::new(Self {
            widget,
            search,
            rows,
            status,
            spinner,
            retry,
            more,
            tab: tab.downgrade(),
            phase: Cell::new(Load::Idle),
            artists: RefCell::new(Vec::new()),
            visible: RefCell::new(Vec::new()),
            shown: Cell::new(0),
        })
    }

    fn bind(self: &Rc<Self>, controller: &Rc<Controller>) {
        let weak = Rc::downgrade(controller);
        let page = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| {
            if let (Some(this), Some(page)) = (weak.upgrade(), page.upgrade()) {
                page.project(&this);
            }
        });
        let weak = Rc::downgrade(controller);
        let page = Rc::downgrade(self);
        self.more.connect_clicked(move |_| {
            if let (Some(this), Some(page)) = (weak.upgrade(), page.upgrade()) {
                page.append(&this);
            }
        });
        let weak = Rc::downgrade(controller);
        let page = Rc::downgrade(self);
        self.retry.connect_clicked(move |_| {
            if let (Some(this), Some(page)) = (weak.upgrade(), page.upgrade()) {
                page.load(&this);
            }
        });
    }

    fn load(self: &Rc<Self>, controller: &Rc<Controller>) {
        if controller.offline_session() || matches!(self.phase.get(), Load::Active | Load::Ready) {
            return;
        }
        self.phase.set(Load::Active);
        self.retry.set_visible(false);
        self.spinner.set_visible(true);
        self.spinner.start();
        presentation::set_facts(&self.status, "");
        let weak = Rc::downgrade(self);
        controller.run(
            Operation::DislikedArtists,
            |service, token| service.disliked_artists(&token),
            move |this, result| {
                let Some(page) = weak.upgrade().filter(|page| {
                    page.widget.is_ancestor(&this.widgets.detail)
                        && this.widgets.stack.visible_child_name().as_deref() == Some("detail")
                        && !this.offline_session()
                }) else {
                    return;
                };
                page.spinner.stop();
                page.spinner.set_visible(false);
                match result {
                    Ok(artists) => {
                        if let Some(tab) = page.tab.upgrade() {
                            tab.set_label(&tr_format!(
                                "Исполнители · {}",
                                "Artists · {}",
                                artists.len()
                            ));
                        }
                        page.search.set_sensitive(!artists.is_empty());
                        page.artists.replace(artists);
                        page.phase.set(Load::Ready);
                        page.project(this);
                    }
                    Err(_) => {
                        page.phase.set(Load::Failed);
                        presentation::set_facts(
                            &page.status,
                            tr!(
                                "Не удалось загрузить исполнителей.",
                                "Could not load artists."
                            ),
                        );
                        page.retry.set_visible(true);
                    }
                }
            },
        );
    }

    fn project(&self, controller: &Rc<Controller>) {
        let query = presentation::search_query(&self.search);
        let artists = self.artists.borrow();
        self.visible.replace(
            artists
                .iter()
                .enumerate()
                .filter_map(|(index, artist)| {
                    presentation::matches_query(&query, &artist.name).then_some(index)
                })
                .collect(),
        );
        self.shown.set(0);
        clear_list(&self.rows);
        presentation::set_facts(
            &self.status,
            if artists.is_empty() {
                tr!(
                    "В этом разделе пока нет исполнителей.",
                    "There are no artists in this section yet."
                )
            } else if self.visible.borrow().is_empty() {
                tr!("Совпадений нет.", "No matches.")
            } else {
                ""
            },
        );
        self.append(controller);
    }

    fn append(&self, controller: &Rc<Controller>) {
        let artists = self.artists.borrow();
        let positions = self.visible.borrow();
        let start = self.shown.get();
        let end = (start + ARTIST_BATCH).min(positions.len());
        for &index in &positions[start..end] {
            let artist = &artists[index];
            let (row, body) = catalog_layout::catalog_item(&artist.name, "");
            row.set_widget_name("music-disliked-artist-row");
            let cover = cover_widget(controller.artwork.as_ref(), artist.cover.as_ref(), 40);
            body.prepend(&cover);
            controller.row_action(&row, RowAction::Artist(artist.clone()));
            self.rows.append(&row);
        }
        self.shown.set(end);
        self.more.set_visible(end < positions.len());
    }
}
