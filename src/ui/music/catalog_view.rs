// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-request cache presentation; cached records never authenticate a session.

use super::*;
use crate::catalog_cache::{Cached, CachedCatalog, Provenance};
use crate::i18n::tr;

#[cfg(test)]
mod refresh_tests;
#[cfg(test)]
mod tests;

pub(super) fn network<T>(value: T) -> Cached<T> {
    Cached {
        value,
        provenance: Provenance::Network,
        lease: None,
        cache_error: None,
    }
}

impl Controller {
    pub(super) fn cached_catalog(&self) -> Option<CachedCatalog> {
        if let Some(catalog) = self.catalog.borrow().as_ref() {
            return Some(catalog.clone());
        }
        let cache = self.persistent_cache()?;
        let catalog = CachedCatalog::new(cache);
        self.catalog.replace(Some(catalog.clone()));
        Some(catalog)
    }

    pub(super) fn run_catalog<T, F, D>(
        self: &Rc<Self>,
        operation: Operation,
        library_page: Option<(u32, u32)>,
        force: bool,
        work: F,
        done: D,
    ) where
        T: Send + 'static,
        F: Fn(
                MusicService,
                AccessToken,
                Option<CachedCatalog>,
                bool,
            ) -> Result<Cached<T>, MusicError>
            + Send
            + Sync
            + 'static,
        D: FnOnce(&Rc<Self>, Result<T, MusicError>) + 'static,
    {
        self.run_catalog_attempt(operation, library_page, force, Arc::new(work), done);
    }

    fn run_catalog_attempt<T, F, D>(
        self: &Rc<Self>,
        operation: Operation,
        library_page: Option<(u32, u32)>,
        force: bool,
        work: Arc<F>,
        done: D,
    ) where
        T: Send + 'static,
        F: Fn(
                MusicService,
                AccessToken,
                Option<CachedCatalog>,
                bool,
            ) -> Result<Cached<T>, MusicError>
            + Send
            + Sync
            + 'static,
        D: FnOnce(&Rc<Self>, Result<T, MusicError>) + 'static,
    {
        let catalog = self.cached_catalog();
        let worker = work.clone();
        self.run(
            operation,
            move |service, token| worker(service, token, catalog, force),
            move |this, result| {
                match result {
                    Ok(reply) => {
                        if reply
                            .lease
                            .as_ref()
                            .is_some_and(|lease| !lease.is_current())
                        {
                            if force {
                                done(this, Err(MusicError::Network));
                            } else {
                                // A clear/disable can retire a decoded cached reply
                                // before GTK receives it. Retry this read once from
                                // the network, through the same bounded request lane.
                                this.run_catalog_attempt(operation, library_page, true, work, done);
                            }
                            return;
                        }
                        let provenance = reply.provenance;
                        let cache_error = reply.cache_error.is_some();
                        if let Some((section, page)) = library_page {
                            this.remember_library_origin(section, page, provenance, cache_error);
                        } else if operation == Operation::Detail {
                            this.detail_cache.set(Some((provenance, cache_error)));
                        }
                        done(this, Ok(reply.value));
                        this.refresh_catalog_notice();
                    }
                    Err(error) => {
                        if operation == Operation::Detail {
                            this.detail_cache.set(None);
                        }
                        done(this, Err(error));
                        this.refresh_catalog_notice();
                    }
                }
            },
        );
    }

    pub(super) fn show_cache_provenance(&self, provenance: Provenance, storage_error: bool) {
        if !self.model.borrow().account_valid {
            self.widgets.cache_notice.set_revealed(false);
            self.widgets.cache_hint.set_visible(false);
            return;
        }
        let stale = provenance == Provenance::StaleCache;
        self.widgets.cache_notice.set_title(if stale {
            tr!(
                "Часть данных показана из сохранённой копии и может быть устаревшей.",
                "Some data is from a saved copy and may be out of date."
            )
        } else {
            tr!(
                "Данные получены, но не сохранены в кеше.",
                "The data was loaded but could not be cached."
            )
        });
        self.widgets
            .cache_notice
            .set_revealed(stale || storage_error);
        self.widgets
            .cache_hint
            .set_visible(provenance == Provenance::FreshCache);
    }

    pub(super) fn remember_library_origin(
        &self,
        section: u32,
        page: u32,
        provenance: Provenance,
        storage_error: bool,
    ) {
        let mut model = self.model.borrow_mut();
        model
            .library_origins
            .retain(|(s, p, _, _)| *s != section || *p != page);
        if page < 100 {
            model
                .library_origins
                .push((section, page, provenance, storage_error));
        }
    }

    pub(super) fn refresh_catalog_notice(&self) {
        if let Some(origin) = self.visible_feed_cache_state() {
            if let Some((origin, error)) = origin {
                self.show_cache_provenance(origin, error);
            } else {
                self.widgets.cache_notice.set_revealed(false);
                self.widgets.cache_hint.set_visible(false);
            }
            return;
        }
        let model = self.model.borrow();
        let key = match self.widgets.stack.visible_child_name().as_deref() {
            Some("library") => model.library_displaying,
            Some(route @ ("playlists" | "collection")) => {
                let overview = route == "collection";
                let liked_playlists =
                    overview && self.collection_overview.is_showing_liked_playlists();
                let source = continuous_loading::aggregate_origins(
                    model
                        .library_origins
                        .iter()
                        .filter(|(section, page, _, _)| match section {
                            0 if overview && *page == 0 => {
                                model.liked.as_ref().is_some_and(Result::is_ok)
                            }
                            1 if !overview || !liked_playlists && *page == 0 => {
                                model.playlists.as_ref().is_some_and(Result::is_ok)
                            }
                            2 if !overview || liked_playlists && *page == 0 => {
                                model.liked_playlists.as_ref().is_some_and(Result::is_ok)
                            }
                            _ => false,
                        })
                        .map(|(_, _, origin, error)| (*origin, *error)),
                );
                drop(model);
                if let Some((origin, error)) = source {
                    self.show_cache_provenance(origin, error);
                } else {
                    self.widgets.cache_notice.set_revealed(false);
                    self.widgets.cache_hint.set_visible(false);
                }
                return;
            }
            Some("detail") => {
                let source = self.detail_cache.get();
                drop(model);
                if let Some((origin, error)) = source {
                    self.show_cache_provenance(origin, error);
                } else {
                    self.widgets.cache_notice.set_revealed(false);
                    self.widgets.cache_hint.set_visible(false);
                }
                return;
            }
            _ => None,
        };
        let source = key.and_then(|(section, page)| {
            model
                .library_origins
                .iter()
                .find(|(s, p, _, _)| *s == section && *p == page)
                .map(|(_, _, origin, error)| (*origin, *error))
        });
        drop(model);
        if let Some((origin, error)) = source {
            self.show_cache_provenance(origin, error);
        } else {
            self.widgets.cache_notice.set_revealed(false);
            self.widgets.cache_hint.set_visible(false);
        }
    }

    fn refresh_operation(&self) -> Option<Operation> {
        match self.widgets.stack.visible_child_name().as_deref() {
            Some("collection") => Some(Operation::InitialLibrary),
            Some("library") => Some(Operation::Library),
            Some("playlists") => Some(Operation::PlaylistSections),
            Some("detail") if self.detail_refresh.borrow().is_some() => Some(Operation::Detail),
            Some("search") if !self.widgets.search.text().trim().is_empty() => {
                Some(Operation::Search)
            }
            _ => None,
        }
    }

    fn current_carousel(&self) -> Option<home::carousel::Shelf> {
        match self.widgets.stack.visible_child_name().as_deref() {
            Some("home") => Some(home::carousel::Shelf::WavePresets),
            Some("discovery-collections") => Some(home::carousel::Shelf::Collections),
            _ => None,
        }
    }

    /// The HeaderBar, menu and keyboard shortcut share one action and the
    /// existing bounded request lanes. Its boolean state is presentation only.
    pub(super) fn render_catalog_refresh(&self) {
        let operation = self.refresh_operation();
        let offline_page = self
            .widgets
            .stack
            .visible_child_name()
            .as_deref()
            .is_some_and(offline_page::Section::is_status_route);
        let shelf = self.current_carousel();
        let discovery = self.widgets.stack.visible_child_name().as_deref() == Some("discovery");
        let busy = if offline_page {
            self.requests.borrow().occupied(Operation::Account)
        } else if discovery {
            self.widgets.discovery.loading()
        } else {
            shelf.map_or_else(
                || self.catalog_refresh_busy(operation),
                |shelf| shelf.parts(self).loading(),
            )
        };
        let ready = {
            let model = self.model.borrow();
            model.account_valid && !model.closed
        };
        if let Some(action) = self
            .window
            .upgrade()
            .and_then(|window| window.lookup_action("music-refresh"))
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_enabled(
                ready
                    && (offline_page || discovery || shelf.is_some() || operation.is_some())
                    && !busy,
            );
            action.set_state(&(ready && busy).to_variant());
        }
    }

    pub(super) fn refresh_catalog(self: &Rc<Self>) {
        let ready = {
            let model = self.model.borrow();
            model.account_valid && !model.closed
        };
        if ready
            && self.offline_session()
            && self
                .widgets
                .stack
                .visible_child_name()
                .as_deref()
                .is_some_and(offline_page::Section::is_status_route)
        {
            self.retry_offline_session_manually();
            return;
        }
        if ready && self.widgets.stack.visible_child_name().as_deref() == Some("discovery") {
            self.widgets.discovery.load(self, true);
            return;
        }
        if ready && let Some(shelf) = self.current_carousel() {
            self.load_home_carousel(shelf, true);
            return;
        }
        let Some(operation) = self
            .refresh_operation()
            .filter(|operation| ready && !self.catalog_refresh_busy(Some(*operation)))
        else {
            return;
        };
        self.widgets.status.set_subtitle("");
        match operation {
            Operation::Library => {
                let page = self.model.borrow().library_page;
                self.load_library_refresh(page);
            }
            Operation::PlaylistSections => self.load_playlist_sections(true),
            Operation::Detail => {
                let action = self.detail_refresh.borrow().clone();
                if let Some(action) = action {
                    // Refreshing the current detail is not a navigation intent.
                    // In particular it cannot cancel pending source admission.
                    self.refreshing_detail.set(true);
                    action(self, true);
                    self.refreshing_detail.set(false);
                }
            }
            Operation::Search => {
                let page = self.model.borrow().search_page;
                self.search(page);
            }
            Operation::InitialLibrary => self.refresh_collection(),
            _ => unreachable!("only a current catalog route can be refreshed"),
        }
        self.render_catalog_refresh();
    }

    fn catalog_refresh_busy(&self, operation: Option<Operation>) -> bool {
        let requests = self.requests.borrow();
        if self.widgets.stack.visible_child_name().as_deref() == Some("collection") {
            return [
                Operation::InitialLibrary,
                Operation::Library,
                Operation::PlaylistSections,
                Operation::Mutation,
                Operation::PlaylistMutation,
            ]
            .into_iter()
            .any(|operation| requests.occupied(operation));
        }
        operation.is_some_and(|operation| requests.occupied(operation))
    }
}
