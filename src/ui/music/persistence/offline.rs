// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline access is local and never installs a freshly validated Music session.

use super::*;
use crate::i18n::tr;
use crate::{credentials::SavedAccount, session_lifecycle::PersistenceState};
use kore::session::{OfflineAccess, OfflineAdmission, Reconnect};

const RECONNECT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(6);

fn disconnected(monitor: &gio::NetworkMonitor) -> bool {
    !monitor.is_network_available()
        || matches!(
            monitor.connectivity(),
            gio::NetworkConnectivity::Local
                | gio::NetworkConnectivity::Limited
                | gio::NetworkConnectivity::Portal
        )
}

fn may_restore_offline(error: MusicError, disconnected: bool) -> bool {
    disconnected && matches!(error, MusicError::Network | MusicError::Timeout)
}

impl Controller {
    pub(in crate::ui::music) fn offline_session(&self) -> bool {
        let model = self.model.borrow();
        model.offline && !model.closed
    }

    pub(in crate::ui::music) fn offline_startup_pending(&self) -> bool {
        self.offline_session() && self.persistence.borrow().restore_ticket.is_some()
    }

    pub(in crate::ui::music) fn watch_offline_connectivity(self: &Rc<Self>) {
        if self.persistence.borrow().network_watch.is_some() {
            return;
        }
        let monitor = gio::NetworkMonitor::default();
        let weak = Rc::downgrade(self);
        let watch = monitor.connect_network_changed(move |monitor, _| {
            let Some(this) = weak.upgrade() else { return };
            if disconnected(monitor) {
                this.enter_offline(false);
            } else if this.offline_session() {
                this.retry_offline_session();
            }
        });
        self.persistence.borrow_mut().network_watch = Some((monitor, watch));
    }

    pub(in crate::ui::music) fn restore_offline_on_connection_failure(
        self: &Rc<Self>,
        error: MusicError,
    ) -> bool {
        may_restore_offline(error, self.network_disconnected()) && self.enter_offline(true)
    }

    pub(in crate::ui::music) fn restore_offline_without_online_access(self: &Rc<Self>) -> bool {
        (self.network_disconnected() || self.online_credential_expired())
            && self.enter_offline(true)
    }

    pub(in crate::ui::music) fn enter_offline_after_delivery_loss(self: &Rc<Self>) -> bool {
        self.network_disconnected() && self.enter_offline(false)
    }

    pub(in crate::ui::music) fn online_credential_expired(&self) -> bool {
        self.model
            .borrow()
            .token
            .as_ref()
            .is_some_and(AccessToken::retains_expired_account)
    }

    pub(in crate::ui::music) fn retain_expired_local_account(self: &Rc<Self>) -> bool {
        self.online_credential_expired() && (self.offline_session() || self.enter_offline(false))
    }

    pub(in crate::ui::music) fn offline_login_available(&self) -> bool {
        self.offline_session() && self.online_credential_expired() && !self.network_disconnected()
    }

    pub(in crate::ui::music) fn offline_scope_matches(&self, scope: &AccountScope) -> bool {
        self.persistence.borrow().scope.as_ref() == Some(scope)
    }

    pub(in crate::ui::music) fn retry_offline_session_manually(self: &Rc<Self>) {
        if self.offline_login_available() {
            self.open_login();
        } else {
            self.retry_offline_session();
        }
    }

    pub(in crate::ui::music) fn start_offline_reconnect(self: &Rc<Self>) {
        if self.persistence.borrow().reconnect_timer.is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local(RECONNECT_INTERVAL, move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !this.offline_session() {
                this.persistence.borrow_mut().reconnect_timer.take();
                return glib::ControlFlow::Break;
            }
            this.poll_offline_reconnect();
            glib::ControlFlow::Continue
        });
        self.persistence.borrow_mut().reconnect_timer = Some(timer);
    }

    pub(in crate::ui::music) fn stop_offline_reconnect(&self) {
        if let Some(timer) = self.persistence.borrow_mut().reconnect_timer.take() {
            timer.remove();
        }
    }

    fn poll_offline_reconnect(self: &Rc<Self>) {
        if !self.network_disconnected() {
            self.retry_offline_session();
        }
    }

    fn network_disconnected(&self) -> bool {
        let p = self.persistence.borrow();
        #[cfg(test)]
        if let Some(disconnected) = p.network_disconnected_for_test {
            return disconnected;
        }
        p.network_watch
            .as_ref()
            .is_some_and(|(monitor, _)| disconnected(monitor))
    }

    pub(super) fn enter_offline(self: &Rc<Self>, restoring: bool) -> bool {
        let expired = self.online_credential_expired();
        let account = {
            let model = self.model.borrow();
            if model.closed || model.offline || (!restoring && !model.account_valid) {
                return false;
            }
            model
                .token
                .as_ref()
                .and_then(AccessToken::offline_account)
                .cloned()
        };
        let Some(account) = account else { return false };
        {
            let mut p = self.persistence.borrow_mut();
            let Some(manager) = &p.manager else {
                return false;
            };
            let admission = if restoring {
                OfflineAdmission::Restore {
                    current_ticket: p
                        .restore_ticket
                        .as_ref()
                        .is_some_and(|ticket| manager.is_current(ticket)),
                }
            } else {
                OfflineAdmission::Suspend {
                    remembered: manager.state() == PersistenceState::Remembered,
                    scope: p.scope.as_ref(),
                }
            };
            if !(OfflineAccess {
                enabled: p.enabled,
                ready: p.ready,
                closed: p.closed,
                critical: p.critical,
                forget_pending: p.values.forget_pending,
                remember_login: p.values.remember_login,
            })
            .permits(&account, admission)
            {
                return false;
            }
            p.scope = Some(account.scope.clone());
            p.phase = Phase::Idle;
            p.retry = Retry::Restore;
            p.status = if expired {
                tr!(
                    "Срок входа в Яндекс Музыку истёк. Сохранённая коллекция доступна.",
                    "Your Yandex Music sign-in expired. Your saved collection is available."
                )
            } else {
                tr!(
                    "Нет подключения. Доступна сохранённая коллекция на этом устройстве.",
                    "You are offline. Your saved collection is available on this device."
                )
            }
            .into();
            if let Some(cache) = &p.cache
                && (restoring
                    || !cache
                        .lease()
                        .is_some_and(|lease| lease.matches_scope(&account.scope)))
            {
                cache.bind(Some(account.scope.clone()));
            }
        }
        {
            let mut model = self.model.borrow_mut();
            model.suspended_generation = (!restoring).then_some(model.generation);
            model.generation = model.generation.wrapping_add(1);
            model.account_valid = true;
            model.offline = true;
            model.auth_busy = false;
            model.busy = false;
        }
        if let Some(service) = &self.service {
            if restoring {
                service.clear_session();
            } else {
                service.suspend_session();
            }
        }
        self.requests.borrow_mut().invalidate_all();
        self.mutation_busy.set(false);
        self.can_create_playlist.set(false);
        self.clear_pending_catalog_link();
        self.clear_cache_presence();
        self.cancel_radio();
        let interrupted = if self.is_wave_queue() {
            self.stop_music_engine();
            self.model.borrow_mut().queue.clear();
            self.render_queue();
            self.render_music_player();
            None
        } else {
            self.retire_online_playback_requests()
        };
        self.cancel_playlist_cache();
        self.cancel_music_cache(crate::audio_cache::diagnostic::Cause::AccountChanged);
        self.cancel_delivery();
        self.retire_playlist_management();
        if restoring {
            self.retire_playback_restore();
        } else {
            self.suspend_playback_restore_offline();
        }
        let settings = self.persistence.borrow().settings.clone();
        self.bind_home_account(account.scope.clone(), settings);
        self.bind_playback_account(account.scope.clone());
        self.apply_persistence_policy();
        self.widgets
            .account
            .set_text(account.display_name(crate::credentials::saved_account_fallback_name()));
        self.reset_status();
        self.dismiss_login();
        self.offline_mode_changed();
        self.render_controls();
        self.render_persistence();
        if restoring {
            self.start_playback_restore(account.scope);
        } else if let Some((autoplay, position)) = interrupted {
            self.retry_current_music(autoplay, position);
        }
        true
    }

    pub(in crate::ui::music) fn retry_offline_session(self: &Rc<Self>) {
        if !self.offline_session()
            || self.login_dialog.borrow().is_some()
            || self.requests.borrow().occupied(Operation::Account)
        {
            return;
        }
        if self.online_credential_expired() {
            self.persistence.borrow_mut().status = tr!(
                "Сохранённая коллекция доступна. Для подключения войдите в Яндекс Музыку снова.",
                "Your saved collection is available. Sign in to Yandex Music again to reconnect."
            )
            .into();
            self.render_controls();
            self.render_persistence();
            return;
        }
        self.run(
            Operation::Account,
            |service, token| {
                let account = service.account(&token)?;
                let scope = service.cache_scope(&token)?;
                Ok(SavedAccount::new(scope, &account.display_name))
            },
            |this, result| {
                let decision = Reconnect::decide(result, this.persistence.borrow().scope.as_ref());
                let account = match decision {
                    Reconnect::Verified(account) => account,
                    Reconnect::Retire => {
                        this.logout();
                        return;
                    }
                    Reconnect::Expired => {
                        this.persistence.borrow_mut().status =
                            tr!("Сохранённая коллекция доступна. Для подключения войдите в Яндекс Музыку снова.", "Your saved collection is available. Sign in to Yandex Music again to reconnect.").into();
                        this.render_controls();
                        this.render_persistence();
                        return;
                    }
                    Reconnect::Inconclusive => {
                        this.persistence.borrow_mut().status =
                            tr!("Не удалось восстановить подключение. Сохранённая коллекция остаётся доступной.", "Could not reconnect. Your saved collection is still available.").into();
                        this.render_persistence();
                        return;
                    }
                };
                // The provider can respond just before another disconnection.
                // Keep the local view and discard that process-only receipt if
                // the network has already gone away by the time GTK sees it.
                if this.network_disconnected() {
                    if let Some(service) = &this.service {
                        service.clear_session();
                    }
                    return;
                }
                {
                    let mut model = this.model.borrow_mut();
                    model.offline = false;
                    model.suspended_generation = None;
                    if let Some(token) = model.token.as_mut() {
                        token.set_saved_account(account.clone());
                    }
                }
                let resume_startup = {
                    let mut p = this.persistence.borrow_mut();
                    let ticket = p.restore_ticket.take();
                    let restored = ticket.zip(p.manager.as_ref()).is_some_and(|(ticket, manager)| {
                        manager.accept_restored(&ticket).is_ok()
                    });
                    p.retry = Retry::None;
                    p.status = tr!("Подключение восстановлено. Вход проверен Яндекс Музыкой.", "Connection restored. Yandex Music verified your sign-in.").into();
                    restored
                };
                this.can_create_playlist.set(true);
                this.widgets.account.set_text(account.display_name(crate::credentials::saved_account_fallback_name()));
                this.offline_mode_changed();
                this.render_controls();
                this.render_persistence();
                if resume_startup {
                    this.resume_online_playback_restore(account.scope);
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_connectivity_failures_allow_remembered_offline_restore() {
        for error in [MusicError::Network, MusicError::Timeout] {
            assert!(may_restore_offline(error, true));
            assert!(!may_restore_offline(error, false));
        }
        for error in [
            MusicError::Unauthenticated,
            MusicError::SessionExpired,
            MusicError::AccessDenied,
            MusicError::Http(403),
            MusicError::Http(503),
            MusicError::InvalidResponse,
            MusicError::Configuration,
        ] {
            assert!(!may_restore_offline(error, true));
        }
    }
}
