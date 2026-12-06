// SPDX-License-Identifier: GPL-3.0-or-later
//! Confirmed per-track library interactions. No optimistic heart or POST retry.

use crate::i18n::tr;
use std::{cell::Cell, rc::Rc};

use adw::prelude::*;
use gtk::glib;

use super::{Controller, MusicError, Operation, text};
use crate::music::interactions::{InteractionError, LikeState};

/// Bundled hearts keep the same vocabulary across desktop icon themes.
/// Only an independently confirmed membership selects the filled state.
pub(super) fn like_icon_name(liked: Option<bool>) -> &'static str {
    if liked == Some(true) {
        "karin-heart-filled-symbolic"
    } else {
        "karin-heart-symbolic"
    }
}

#[derive(Clone)]
struct LikeWidgets {
    button: glib::WeakRef<gtk::Button>,
    refresh: glib::WeakRef<gtk::Button>,
    icon: glib::WeakRef<gtk::Image>,
    label: glib::WeakRef<gtk::Label>,
    message: glib::WeakRef<gtk::Label>,
    confirmed: Rc<Cell<Option<bool>>>,
    compact: bool,
    spinner: glib::WeakRef<gtk::Spinner>,
    feedback: glib::WeakRef<gtk::MenuButton>,
}

/// Weak presentation subscriptions, never a membership cache. A confirmed write
/// retires in-flight detail reads before updating all surviving views of its ID.
pub(super) struct DetailLike {
    generation: u64,
    id: String,
    widgets: LikeWidgets,
}

pub(super) struct RetiredDetailLikes(Vec<LikeWidgets>);

impl RetiredDetailLikes {
    pub(super) fn finish(&self, result: Result<bool, InteractionError>, mutable: bool) {
        for widgets in self.0.iter().filter(|widgets| widgets.alive()) {
            match result {
                Ok(liked) => widgets.confirmed(liked, mutable),
                Err(error) => widgets.unknown(interaction_message(error), true),
            }
        }
    }
}

impl LikeWidgets {
    fn alive(&self) -> bool {
        self.button
            .upgrade()
            .is_some_and(|button| button.root().is_some())
    }

    fn unknown(&self, message: &str, refresh: bool) {
        self.confirmed.set(None);
        if let Some(button) = self.button.upgrade() {
            button.set_sensitive(false);
            button.remove_css_class("liked");
            button.update_state(&[gtk::accessible::State::Pressed(
                gtk::AccessibleTristate::Mixed,
            )]);
            button.set_tooltip_text(Some(tr!(
                "Сначала обновите состояние отметки",
                "Refresh the reaction status first"
            )));
            button.update_property(&[gtk::accessible::Property::Label(tr!(
                "Отметка «Нравится» не проверена",
                "This Like has yet to be verified"
            ))]);
        }
        if let Some(label) = self.label.upgrade() {
            label.set_text(tr!(
                "Отметка не проверена",
                "This reaction has yet to be verified"
            ));
        }
        if let Some(icon) = self.icon.upgrade() {
            icon.remove_css_class("accent");
            icon.add_css_class("dim-label");
            if self.compact {
                icon.set_opacity(if refresh { 1.0 } else { 0.0 });
            }
            icon.set_icon_name(Some(like_icon_name(None)));
        }
        if let Some(spinner) = self.spinner.upgrade() {
            spinner.set_visible(!refresh);
            if refresh {
                spinner.stop();
            } else {
                spinner.start();
            }
        }
        if let Some(feedback) = self.feedback.upgrade() {
            feedback.set_visible(refresh);
            feedback.set_tooltip_text(Some(message));
        }
        if let Some(button) = self.refresh.upgrade() {
            button.set_sensitive(refresh);
        }
        if let Some(label) = self.message.upgrade() {
            label.set_text(message);
            label.set_visible(true);
        }
    }

    fn confirmed(&self, liked: bool, mutable: bool) {
        self.confirmed.set(Some(liked));
        let action = if liked {
            tr!("Убрать отметку «Нравится»", "Remove Like")
        } else {
            tr!("Поставить отметку «Нравится»", "Like Track")
        };
        if let Some(button) = self.button.upgrade() {
            button.set_sensitive(mutable);
            if liked {
                button.add_css_class("liked");
            } else {
                button.remove_css_class("liked");
            }
            button.update_state(&[gtk::accessible::State::Pressed(if liked {
                gtk::AccessibleTristate::True
            } else {
                gtk::AccessibleTristate::False
            })]);
            button.set_tooltip_text(Some(action));
            button.update_property(&[gtk::accessible::Property::Label(action)]);
        }
        if let Some(label) = self.label.upgrade() {
            label.set_text(if liked {
                tr!("В любимом", "Liked")
            } else {
                tr!("Нравится", "Like")
            });
        }
        if let Some(icon) = self.icon.upgrade() {
            icon.set_icon_name(Some(like_icon_name(Some(liked))));
            if self.compact {
                icon.set_opacity(1.0);
            }
            if liked {
                icon.remove_css_class("dim-label");
                icon.add_css_class("accent");
            } else {
                icon.remove_css_class("accent");
                icon.add_css_class("dim-label");
            }
        }
        if let Some(button) = self.refresh.upgrade() {
            button.set_sensitive(true);
        }
        if let Some(spinner) = self.spinner.upgrade() {
            spinner.stop();
            spinner.set_visible(false);
        }
        if let Some(feedback) = self.feedback.upgrade() {
            feedback.set_visible(!mutable);
        }
        if let Some(message) = self.message.upgrade() {
            message.set_text(if mutable {
                if liked {
                    tr!("Отметка подтверждена библиотекой Яндекс Музыки.", "The Like is confirmed in your Yandex Music library.")
                } else {
                    tr!("В библиотеке нет отметки «Нравится» для этого трека.", "There is no Like for this track in your library.")
                }
            } else {
                tr!("Другая правка библиотеки ещё выполняется. После завершения обновите состояние.", "Another library edit is in progress. Refresh when it finishes.")
            });
            // A confirmed footer action needs no explanatory paragraph.
            // Pending, uncertain and refused operations retain their message.
            message.set_visible(!self.compact || !mutable);
        }
    }
}

impl Controller {
    pub(super) fn retire_detail_likes(&self, id: &str) -> RetiredDetailLikes {
        let generation = self.model.borrow().generation;
        let (views, pending_other) = {
            let mut entries = self.detail_like_controls.borrow_mut();
            entries.retain(|entry| entry.generation == generation && entry.widgets.alive());
            let matching = |entry: &&DetailLike| entry.id.split(':').next() == id.split(':').next();
            let views = entries
                .iter()
                .filter(matching)
                .map(|entry| entry.widgets.clone())
                .collect::<Vec<_>>();
            let pending = entries
                .iter()
                .filter(|entry| !matching(entry) && entry.widgets.confirmed.get().is_none())
                .map(|entry| entry.widgets.clone())
                .collect::<Vec<_>>();
            (views, pending)
        };
        if !views.is_empty() {
            self.requests.borrow_mut().invalidate(Operation::LikeRead);
            for widgets in pending_other {
                widgets.unknown(
                    tr!("Проверка отложена из-за правки библиотеки. Обновите отметку.", "Karin postponed this check while the library was being edited. Refresh the reaction."),
                    true,
                );
            }
        }
        for widgets in &views {
            widgets.unknown(
                tr!(
                    "Сохраняем и проверяем отметку…",
                    "Saving and checking your reaction…"
                ),
                false,
            );
        }
        RetiredDetailLikes(views)
    }

    /// Full-size presentation retained by native confirmation/retirement
    /// fixtures; the ordinary selected-track menu uses the compact wrapper.
    #[cfg(test)]
    pub(super) fn like_controls(self: &Rc<Self>, id: String) -> gtk::Box {
        self.like_controls_presentation(id, false)
    }

    /// The selected track's native action menu reuses the confirmed Like path;
    /// opening metadata alone must not start membership reads for every row.
    pub(super) fn selected_like_controls(self: &Rc<Self>, id: String) -> gtk::Box {
        self.like_controls_presentation(id, true)
    }

    fn like_controls_presentation(self: &Rc<Self>, id: String, compact: bool) -> gtk::Box {
        let container = gtk::Box::new(gtk::Orientation::Vertical, 8);
        container.set_widget_name("music-like-controls");
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let button = gtk::Button::new();
        button.set_widget_name("music-like-toggle");
        button.set_sensitive(false);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let icon = gtk::Image::from_icon_name(like_icon_name(None));
        icon.add_css_class("dim-label");
        let label = text(tr!("Проверка отметки…", "Checking reaction…"), "");
        content.append(&icon);
        content.append(&label);
        button.set_child(Some(&content));
        actions.append(&button);
        let refresh = gtk::Button::from_icon_name("karin-refresh-symbolic");
        refresh.set_widget_name("music-like-refresh");
        refresh.set_tooltip_text(Some(tr!("Обновить отметку «Нравится»", "Refresh Like")));
        refresh.update_property(&[gtk::accessible::Property::Label(tr!(
            "Обновить отметку «Нравится»",
            "Refresh Like"
        ))]);
        actions.append(&refresh);
        container.append(&actions);
        let message = text(
            tr!(
                "Проверка отметки в вашей библиотеке…",
                "Checking the reaction in your library…"
            ),
            "caption",
        );
        message.set_widget_name("music-like-message");
        container.append(&message);
        let widgets = LikeWidgets {
            button: button.downgrade(),
            refresh: refresh.downgrade(),
            icon: icon.downgrade(),
            label: label.downgrade(),
            message: message.downgrade(),
            confirmed: Rc::new(Cell::new(None)),
            compact,
            spinner: glib::WeakRef::new(),
            feedback: glib::WeakRef::new(),
        };
        {
            let mut entries = self.detail_like_controls.borrow_mut();
            entries.retain(|entry| entry.widgets.alive());
            // Only the current detail is ordinarily mapped. Bound retained
            // weak subscriptions even if a synthetic host mounts many views.
            if entries.len() == 64 {
                entries.remove(0);
            }
            entries.push(DetailLike {
                generation: self.model.borrow().generation,
                id: id.clone(),
                widgets: widgets.clone(),
            });
        }
        let initialized = Cell::new(false);
        let weak = Rc::downgrade(self);
        let read_widgets = widgets.clone();
        let read_id = id.clone();
        container.connect_map(move |_| {
            if !initialized.replace(true)
                && let Some(this) = weak.upgrade()
            {
                this.read_like(read_id.clone(), read_widgets.clone());
            }
        });
        let weak = Rc::downgrade(self);
        let read_widgets = widgets.clone();
        let read_id = id.clone();
        refresh.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.read_like(read_id.clone(), read_widgets.clone());
            }
        });
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.change_like(id.clone(), widgets.clone());
            }
        });
        container
    }

    fn read_like(self: &Rc<Self>, id: String, widgets: LikeWidgets) {
        if !widgets.alive() || !self.model.borrow().account_valid || self.model.borrow().closed {
            return;
        }
        if self.mutation_busy.get() {
            widgets.unknown(
                tr!(
                    "Правка библиотеки ещё выполняется. Обновите состояние после её завершения.",
                    "A library edit is in progress. Refresh the status when it finishes."
                ),
                true,
            );
            return;
        }
        widgets.unknown(
            tr!(
                "Проверка отметки в вашей библиотеке…",
                "Checking the reaction in your library…"
            ),
            false,
        );
        let operation = if widgets.compact {
            Operation::CurrentLikeRead
        } else {
            Operation::LikeRead
        };
        self.run(
            operation,
            move |service, token| {
                Ok(service
                    .is_track_liked(&token, &id)
                    .map(|liked| LikeState { liked }))
            },
            move |this, result| {
                let result = result.unwrap_or_else(|error| Err(InteractionError::Music(error)));
                interaction_diagnostic("like_read", result.as_ref().err().copied());
                if let Err(InteractionError::Music(
                    error @ (MusicError::AccessDenied | MusicError::Unauthenticated),
                )) = result
                {
                    this.show_error(error);
                    return;
                }
                if !widgets.alive() {
                    return;
                }
                match result {
                    Ok(state) => widgets.confirmed(state.liked, !this.mutation_busy.get()),
                    Err(error) => widgets.unknown(interaction_message(error), true),
                }
            },
        );
    }

    fn change_like(self: &Rc<Self>, id: String, widgets: LikeWidgets) {
        if !widgets.alive() || !self.model.borrow().account_valid || self.model.borrow().closed {
            return;
        }
        let Some(liked) = widgets.confirmed.get() else {
            // A disabled/late activation must not erase the first uncertain
            // write outcome or imply that the preceding write was never sent.
            return;
        };
        if self.mutation_busy.replace(true) {
            widgets.unknown(tr!("Другая правка библиотеки ещё выполняется. Изменение не отправлено; обновите состояние позже.", "Another library edit is in progress. Refresh the status after it finishes to make this change."), true);
            return;
        }
        // Clear known UI state while the one explicit write and its confirming
        // read are in flight. Repeated clicks cannot enqueue another POST.
        widgets.unknown(
            tr!(
                "Сохранение и проверка отметки…",
                "Saving and checking your reaction…"
            ),
            false,
        );
        self.submit_liked_membership(id, Some(!liked), move |_, result| {
            if widgets.alive() {
                match result {
                    Ok(liked) => widgets.confirmed(liked, true),
                    Err(error) => widgets.unknown(interaction_message(error), true),
                }
            }
        });
    }

    pub(super) fn submit_liked_membership(
        self: &Rc<Self>,
        id: String,
        target: Option<bool>,
        completed: impl FnOnce(&Rc<Self>, Result<bool, InteractionError>) + 'static,
    ) {
        let detail_views = self.retire_detail_likes(&id);
        self.begin_liked_membership_edit();
        let cache = self.persistent_cache();
        let changed_id = id.clone();
        self.run(
            Operation::Mutation,
            move |service, token| {
                let result = if let Some(target) = target {
                    service
                        .set_track_liked(&token, &id, target)
                        .map(|state| state.liked)
                } else {
                    // After an uncertain write, the row can only reread membership.
                    service.is_track_liked(&token, &id)
                };
                if !token.is_expired()
                    && service.cache_scope(&token).is_ok()
                    && let Some(cache) = cache
                {
                    let _ = cache.invalidate_metadata();
                }
                Ok(result)
            },
            move |this, result| {
                this.mutation_busy.set(false);
                let result = result.unwrap_or_else(|error| Err(InteractionError::Music(error)));
                interaction_diagnostic(
                    if target.is_some() {
                        "like_write"
                    } else {
                        "like_read"
                    },
                    result.as_ref().err().copied(),
                );
                if let Err(InteractionError::Music(
                    error @ (MusicError::AccessDenied | MusicError::Unauthenticated),
                )) = result
                {
                    this.show_error(error);
                    return;
                }
                this.finish_liked_membership_edit(&changed_id, result, target == Some(true));
                this.refresh_current_reactions_after_like(&changed_id);
                detail_views.finish(result, true);
                completed(this, result);
            },
        );
    }
}

pub(super) fn interaction_message(error: InteractionError) -> &'static str {
    match error {
        InteractionError::Conflict => {
            tr!(
                "Библиотека изменилась. Обновите состояние перед новой правкой.",
                "The library changed. Refresh the status before editing again."
            )
        }
        InteractionError::WriteOutcomeUnknown => {
            tr!(
                "Изменение могло сохраниться, но надёжный ответ не получен. Обновите состояние; запрос не повторяется автоматически.",
                "The change may have been saved. Refresh the status to check the result before you retry."
            )
        }
        InteractionError::ConfirmationUnavailable => {
            tr!(
                "Запрос отправлен, но результат не удалось проверить. Обновите состояние; изменение не считается подтверждённым.",
                "Karin could not verify the request result. Refresh the status to check the change."
            )
        }
        InteractionError::ConfirmationMismatch => {
            tr!(
                "Библиотека не подтвердила изменение. Обновите состояние перед новой правкой.",
                "The library did not confirm the change. Refresh the status before trying again."
            )
        }
        InteractionError::Music(error) => super::music_error_message(error).1,
    }
}

pub(super) fn interaction_diagnostic(operation: &'static str, error: Option<InteractionError>) {
    use std::io::Write;
    let (category, http) = match error {
        None => ("confirmed", None),
        Some(InteractionError::Music(error)) => (error.category(), error.http_status()),
        Some(InteractionError::Conflict) => ("conflict", Some(409)),
        Some(InteractionError::WriteOutcomeUnknown) => ("write-outcome-unknown", None),
        Some(InteractionError::ConfirmationUnavailable) => ("confirmation-unavailable", None),
        Some(InteractionError::ConfirmationMismatch) => ("confirmation-mismatch", None),
    };
    let _ = writeln!(
        std::io::stderr().lock(),
        "Karin library: operation={} outcome={} http={}",
        operation,
        category,
        http.map(|status| status.to_string())
            .unwrap_or_else(|| "none".into())
    );
}

#[cfg(test)]
mod tests;
