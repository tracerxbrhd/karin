// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit import of a validated catalog address into the ordinary workspace.

use super::*;
use crate::i18n::tr;

impl MusicPane {
    pub(in crate::ui) fn open_catalog_link(&self, link: CatalogLink) {
        self.controller.open_catalog_link(link);
    }

    pub(in crate::ui) fn install_catalog_link_action(
        &self,
        app: &adw::Application,
        window: &adw::ApplicationWindow,
    ) {
        let action = gio::SimpleAction::new("open-catalog-link", None);
        let controller = Rc::downgrade(&self.controller);
        action.connect_activate(move |_, _| {
            if let Some(controller) = controller.upgrade() {
                controller.present_catalog_link_dialog();
            }
        });
        window.add_action(&action);
        app.set_accels_for_action("win.open-catalog-link", &["<Primary>o"]);
    }
}

impl Controller {
    fn present_catalog_link_dialog(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        if window.visible_dialog().is_some() || self.model.borrow().closed {
            return;
        }
        let dialog = adw::AlertDialog::new(
            Some(tr!("Открыть ссылку", "Open Link")),
            Some(tr!(
                "Вставьте ссылку Яндекс Музыки на трек или альбом.",
                "Paste a Yandex Music link to a track or album."
            )),
        );
        dialog.set_widget_name("music-open-catalog-link");
        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let entry = gtk::Entry::builder()
            .input_purpose(gtk::InputPurpose::Url)
            .max_length(2048)
            .placeholder_text("https://music.yandex.ru/…")
            .activates_default(true)
            .build();
        entry.set_widget_name("music-catalog-link-entry");
        entry.update_property(&[gtk::accessible::Property::Label(tr!(
            "Ссылка Яндекс Музыки",
            "Yandex Music Link"
        ))]);
        content.append(&entry);
        let error = gtk::Label::new(Some(tr!(
            "Поддерживаются ссылки на треки и альбомы.",
            "Karin supports track and album links."
        )));
        error.set_wrap(true);
        error.add_css_class("error");
        error.set_visible(false);
        content.append(&error);
        dialog.set_extra_child(Some(&content));
        dialog.add_responses(&[
            ("cancel", tr!("Отмена", "Cancel")),
            ("open", tr!("Открыть", "Open")),
        ]);
        dialog.set_default_response(Some("open"));
        dialog.set_close_response("cancel");
        dialog.set_response_enabled("open", false);
        dialog.set_response_appearance("open", adw::ResponseAppearance::Suggested);
        dialog.set_focus(Some(&entry));
        let surface = dialog.downgrade();
        entry.connect_changed(move |entry| {
            if let Some(dialog) = surface.upgrade() {
                let input = entry.text();
                let input = input.trim();
                let valid = CatalogLink::parse(input).is_some();
                dialog.set_response_enabled("open", valid);
                error.set_visible(!input.is_empty() && !valid);
            }
        });
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("open"), move |_, _| {
            if let (Some(this), Some(link)) =
                (weak.upgrade(), CatalogLink::parse(entry.text().trim()))
            {
                this.open_catalog_link(link);
            }
        });
        dialog.present(Some(&window));
    }

    pub(super) fn open_catalog_link(self: &Rc<Self>, link: CatalogLink) {
        let (closed, ready) = {
            let model = self.model.borrow();
            (model.closed, model.account_valid)
        };
        if closed {
            return;
        }
        if self.offline_session() {
            self.widgets.status.set_title(tr!(
                "Для открытия ссылки подключитесь к интернету.",
                "Connect to the internet to open this link."
            ));
            self.widgets.status.set_subtitle(tr!(
                "В офлайн-режиме доступна «Моя коллекция».",
                "My Collection is available offline."
            ));
            self.render_controls();
            return;
        }
        if !ready {
            self.pending_catalog_link.set(Some(link));
            if self.pending_catalog_notice.borrow().is_none() {
                self.show_catalog_link_sign_in();
            }
            return;
        }
        self.clear_pending_catalog_link();
        if !self.music_surface_visible.get()
            && let Some(window) = self.window.upgrade()
        {
            let _ = gtk::prelude::WidgetExt::activate_action(&window, "win.overview", None);
        }
        self.close_now_playing(false);
        match link {
            CatalogLink::Album(id) => self.open_album(id.to_string()),
            CatalogLink::Track(_) | CatalogLink::AlbumTrack { .. } => {
                self.remember_detail();
                self.load_linked_track(link, false);
            }
        }
        if let Some(back) = self.widgets.detail.first_child() {
            back.grab_focus();
        }
    }

    fn show_catalog_link_sign_in(self: &Rc<Self>) {
        let Some(overlay) = self
            .widgets
            .workspace
            .ancestor(adw::ToastOverlay::static_type())
            .and_downcast::<adw::ToastOverlay>()
        else {
            return;
        };
        let toast = adw::Toast::builder()
            .title(tr!(
                "Ссылка откроется после входа в аккаунт.",
                "Karin opens the link after you sign in."
            ))
            .button_label(tr!("Войти", "Sign In"))
            .timeout(8)
            .build();
        let weak = Rc::downgrade(self);
        toast.connect_button_clicked(move |_| {
            if let Some(this) = weak.upgrade()
                && this.pending_catalog_link.get().is_some()
            {
                this.open_login();
            }
        });
        let weak = Rc::downgrade(self);
        toast.connect_dismissed(move |toast| {
            if let Some(this) = weak.upgrade() {
                let stored = this.pending_catalog_notice.borrow().as_ref() == Some(toast);
                if stored {
                    this.pending_catalog_notice.take();
                }
            }
        });
        self.pending_catalog_notice.replace(Some(toast.clone()));
        overlay.add_toast(toast);
    }

    pub(super) fn clear_pending_catalog_link(&self) {
        self.pending_catalog_link.set(None);
        if let Some(notice) = self.pending_catalog_notice.take() {
            notice.dismiss();
        }
    }

    fn load_linked_track(self: &Rc<Self>, link: CatalogLink, force: bool) {
        self.detail_loading(
            tr!("Трек", "Track"),
            tr!("Загрузка трека…", "Loading track…"),
        );
        self.detail_refresh
            .replace(Some(Rc::new(move |this, force| {
                this.load_linked_track(link, force);
            })));
        self.run_catalog(
            Operation::Detail,
            None,
            force,
            move |service, token, cache, force| match link {
                CatalogLink::Track(id) => {
                    let id = id.to_string();
                    match cache {
                        Some(cache) => cache.track(&service, &token, &id, force),
                        None => service.track(&token, &id).map(catalog_view::network),
                    }
                }
                CatalogLink::AlbumTrack { album, track } => {
                    let id = album.to_string();
                    let result = match cache {
                        Some(cache) => cache.album(&service, &token, &id, force),
                        None => service.album(&token, &id).map(catalog_view::network),
                    }?;
                    result.map(|album| album_track(album, &id, track))
                }
                CatalogLink::Album(_) => unreachable!("linked track route requires track ID"),
            },
            move |this, result| match result {
                Ok(track) => this.render_linked_track(track),
                Err(error) => this.detail_error(error, move |this| {
                    this.load_linked_track(link, true);
                }),
            },
        );
    }

    fn render_linked_track(self: &Rc<Self>, track: Track) {
        self.detail_header(&track.title, &track.artists.join(", "));
        self.detail_cover(track.cover.as_ref());
        let play = gtk::Button::with_label(tr!("Слушать", "Listen"));
        play.add_css_class("suggested-action");
        play.add_css_class("pill");
        play.set_sensitive(track.available);
        if !track.available {
            let label = text(
                tr!(
                    "Сервис пометил трек как недоступный.",
                    "The service marked this track unavailable."
                ),
                "dim-label",
            );
            self.widgets.detail.append(&label);
        }
        let weak = Rc::downgrade(self);
        let generation = self.model.borrow().generation;
        let link = sharing::track_link(&track);
        play.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade().filter(|this| {
                let model = this.model.borrow();
                model.generation == generation && model.account_valid && !model.closed
            }) {
                this.play_music_track(track.clone());
            }
        });
        self.detail_actions_with_link(play, tr!("Действия с треком", "Track Actions"), link);
        self.widgets
            .status
            .set_title(tr!("Трек получен.", "Track loaded."));
    }
}

fn album_track(album: Album, expected_album: &str, track: u64) -> Result<Track, MusicError> {
    if album.id != expected_album {
        return Err(MusicError::InvalidResponse);
    }
    let track = track.to_string();
    let mut selected = album
        .tracks
        .into_iter()
        .find(|candidate| {
            candidate.id == track
                || candidate.id.split_once(':') == Some((track.as_str(), expected_album))
        })
        .ok_or(MusicError::InvalidResponse)?;
    selected.id = track;
    selected.album_id = Some(album.id);
    selected.album_title = Some(album.title);
    Ok(selected)
}
