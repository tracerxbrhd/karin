// SPDX-License-Identifier: GPL-3.0-or-later
//! The native Home composition and the preserved Wave discovery surface.

use super::continuous_loading::FeedSource;
use super::radio::{RadioFailure, RadioPhase, RadioStage, RadioStatus};
use super::*;
use crate::i18n::{tr, tr_format};
use crate::{
    music::{PlaylistId, SearchPlaylist, wave::WaveSource},
    playback::PlaybackState,
};

pub(super) mod carousel;
pub(super) mod library;
mod presentation;
mod track_motion;

pub(super) use presentation::Player;

#[cfg(test)]
mod tests;

pub(super) struct HomeParts {
    pub home: gtk::Box,
    pub home_signedin: gtk::Box,
    pub home_player: Player,
    pub home_wave_presets: carousel::Carousel,
    pub home_recommendations: carousel::Carousel,
    pub wave_tools: gtk::Box,
    pub home_wave: WaveParts,
    pub home_library: library::Library,
}

impl HomeParts {
    pub(super) fn new() -> Self {
        let home = gtk::Box::new(gtk::Orientation::Vertical, 0);
        home.set_widget_name("music-home");
        home.set_vexpand(true);
        let home_signedin = gtk::Box::new(gtk::Orientation::Vertical, 16);
        home_signedin.set_widget_name("music-home-library");
        home_signedin.set_vexpand(true);
        let home_player = Player::new();
        home_signedin.append(&home_player.widget);
        let home_wave_presets = carousel::Carousel::new(carousel::Shelf::WavePresets);
        home_signedin.append(&home_wave_presets.widget);
        let home_recommendations = carousel::Carousel::new(carousel::Shelf::Collections);
        home.append(&home_signedin);

        // The next discovery page is deliberately kept out of public navigation.
        // Contextual Wave entries still use the same controller and saved pins.
        let wave_tools = gtk::Box::new(gtk::Orientation::Vertical, 20);
        wave_tools.set_widget_name("music-wave-tools");
        let home_wave = WaveParts::new();
        wave_tools.append(&home_wave.widget);
        let home_library = library::Library::new(&wave_tools);
        Self {
            home,
            home_signedin,
            home_player,
            home_wave_presets,
            home_recommendations,
            wave_tools,
            home_wave,
            home_library,
        }
    }
}

/// Presentation only: no session identity, service model or network response
/// can enter this widget. The controller supplies fixed categories and the
/// actual snapshot of the same player used by the footer and MPRIS.
#[derive(Clone)]
pub(super) struct WaveParts {
    pub widget: gtk::Box,
    pub primary: gtk::Button,
    pub cancel: gtk::Button,
    pub settings: gtk::Button,
    pub liked: gtk::Button,
    options: gtk::Box,
    primary_content: adw::ButtonContent,
    message: gtk::Label,
    details: gtk::Label,
    disclosure: gtk::Expander,
    disclosure_area: gtk::Box,
    spinner: gtk::Spinner,
}

impl WaveParts {
    fn new() -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.set_widget_name("music-wave-hero");
        widget.add_css_class("card");
        widget.add_css_class("music-wave-hero");
        widget.set_valign(gtk::Align::Start);
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        let title = text(tr!("Моя волна", "My Wave"), "music-wave-title");
        title.set_hexpand(true);
        title.set_valign(gtk::Align::Center);
        heading.append(&title);
        heading.append(&wave_motif());
        widget.append(&heading);
        let subtitle = text(
            tr!(
                "Персональная музыка, которая подстраивается под ваш вкус.",
                "Personalized music that adapts to your taste."
            ),
            "music-wave-subtitle",
        );
        subtitle.add_css_class("dim-label");
        widget.append(&subtitle);

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        actions.set_widget_name("music-wave-actions");
        actions.set_margin_top(4);
        let primary = gtk::Button::new();
        primary.set_widget_name("music-wave-primary");
        primary.set_halign(gtk::Align::Start);
        primary.add_css_class("suggested-action");
        primary.add_css_class("music-wave-primary");
        let primary_content = adw::ButtonContent::builder()
            .icon_name("karin-player-play-symbolic")
            .label(tr!("Слушать", "Listen"))
            .build();
        primary.set_child(Some(&primary_content));
        actions.append(&primary);
        let spinner = gtk::Spinner::new();
        spinner.set_widget_name("music-wave-spinner");
        spinner.set_valign(gtk::Align::Center);
        actions.append(&spinner);
        let cancel = gtk::Button::with_label(tr!("Отменить", "Cancel"));
        cancel.set_widget_name("music-wave-cancel");
        cancel.set_valign(gtk::Align::Center);
        actions.append(&cancel);
        widget.append(&actions);

        let options = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let settings = gtk::Button::with_label(tr!("Настроить", "Customize"));
        settings.set_widget_name("music-wave-settings");
        settings.update_property(&[gtk::accessible::Property::Label(tr!(
            "Настроить Мою волну",
            "Customize My Wave"
        ))]);
        options.append(&settings);
        let liked = gtk::Button::with_label(tr!("По «Мне нравится»", "From Liked Tracks"));
        liked.set_widget_name("music-home-liked-wave");
        liked.update_property(&[gtk::accessible::Property::Label(tr!(
            "Моя волна по коллекции «Мне нравится»",
            "My Wave from Liked Tracks"
        ))]);
        options.append(&liked);
        widget.append(&options);

        let message = text("", "body");
        message.set_widget_name("music-wave-status");
        widget.append(&message);
        let details = text("", "caption");
        details.set_widget_name("music-wave-safe-diagnostic");
        let disclosure = gtk::Expander::new(Some(tr!("Подробности", "Details")));
        disclosure.set_widget_name("music-wave-error-details");
        let disclosure_area = crate::ui::disclosure::with_native_expander(&disclosure, &details);
        widget.append(&disclosure_area);
        let parts = Self {
            widget,
            primary,
            cancel,
            settings,
            liked,
            options,
            primary_content,
            message,
            details,
            disclosure,
            disclosure_area,
            spinner,
        };
        parts.render(RadioStatus {
            phase: RadioPhase::Ready,
            playback: None,
            authenticated: false,
        });
        parts
    }

    pub(super) fn render(&self, status: RadioStatus) {
        let failed = matches!(status.phase, RadioPhase::Failed { .. });
        let transport = matches!(status.phase, RadioPhase::Active | RadioPhase::LoadingNext);
        let playing = status.playback == Some(PlaybackState::Playing);
        let resumable = matches!(
            status.playback,
            Some(PlaybackState::Paused | PlaybackState::Ready)
        );
        let starting = status.phase == RadioPhase::Starting;
        let finishing = status.phase == RadioPhase::Finishing;
        let preparing = transport && !playing && !resumable;
        let busy = starting || finishing || preparing;
        self.spinner.set_spinning(busy);
        self.spinner.set_visible(busy);
        let label = if failed {
            tr!("Начать новую волну", "Start a New Wave")
        } else if transport && playing {
            tr!("Пауза", "Pause")
        } else if transport && resumable {
            tr!("Продолжить", "Continue")
        } else if starting || preparing {
            tr!("Загрузка…", "Loading…")
        } else {
            tr!("Слушать", "Listen")
        };
        self.primary_content.set_label(label);
        self.primary_content.set_icon_name(if transport && playing {
            "karin-player-pause-symbolic"
        } else {
            "karin-player-play-symbolic"
        });
        self.primary
            .update_property(&[gtk::accessible::Property::Label(label)]);
        self.primary.set_sensitive(
            status.authenticated
                && !busy
                && (matches!(status.phase, RadioPhase::Ready | RadioPhase::Failed { .. })
                    || (transport && (playing || resumable))),
        );
        self.primary
            .set_tooltip_text(Some(if !status.authenticated {
                tr!(
                    "Войдите в Яндекс, чтобы слушать музыку",
                    "Sign in to Yandex to listen to music"
                )
            } else {
                label
            }));
        // Cancel is a startup operation. Active radio has no separate Finish or
        // Stop affordance: the common player/source change owns that lifecycle.
        self.cancel.set_visible(starting);
        self.cancel.set_sensitive(starting);
        self.options.set_visible(status.authenticated);

        let message = match status.phase {
            RadioPhase::Ready if !status.authenticated => tr!(
                "Войдите в Яндекс, чтобы слушать музыку.",
                "Sign in to Yandex to listen to music."
            ),
            RadioPhase::Starting => tr!("Подбираем первые треки…", "Finding the first tracks…"),
            RadioPhase::LoadingNext if preparing => {
                tr!("Подбираем следующие треки…", "Finding the next tracks…")
            }
            RadioPhase::Finishing => tr!(
                "Готовимся к следующему запуску…",
                "Preparing the next session…"
            ),
            RadioPhase::Failed { failure, .. } => failure_message(failure),
            _ => "",
        };
        self.message.set_text(message);
        self.message.set_visible(!message.is_empty());
        if failed {
            self.message.add_css_class("error");
        } else {
            self.message.remove_css_class("error");
        }
        if let RadioPhase::Failed { stage, failure } = status.phase {
            // Closed local enums only; no response body or service identity.
            self.details.set_text(&tr_format!(
                "Этап: {} · Причина: {}",
                "Stage: {} · Reason: {}",
                stage_label(stage),
                failure_label(failure)
            ));
        } else {
            self.details.set_text("");
            self.disclosure.set_expanded(false);
        }
        self.disclosure_area.set_visible(failed);
    }
}

/// Original static decoration. It never animates or claims playback activity.
fn wave_motif() -> gtk::Box {
    let motif = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    motif.set_widget_name("music-wave-motif");
    motif.add_css_class("music-wave-motif");
    motif.set_valign(gtk::Align::Center);
    motif.set_halign(gtk::Align::End);
    motif.set_can_target(false);
    for height in [10, 20, 32, 44, 32, 20, 10] {
        let bar = gtk::Box::new(gtk::Orientation::Vertical, 0);
        bar.set_size_request(4, height);
        bar.set_valign(gtk::Align::Center);
        motif.append(&bar);
    }
    motif
}

impl Controller {
    pub(super) fn render_wave(&self) {
        let status = self.radio_status();
        self.widgets.home_wave.render(status);
        let source = self.admitted_wave_source();
        self.widgets
            .home_wave_presets
            .sync_wave_state(status, source.as_deref());
        self.widgets.discovery.update_wave(self);
        self.widgets.home_wave.liked.set_sensitive(
            status.authenticated
                && !matches!(status.phase, RadioPhase::Starting | RadioPhase::Finishing)
                && (matches!(status.phase, RadioPhase::Failed { .. })
                    || !self.wave_source_in_use(&WaveSource::LikedCollection)),
        );
    }

    pub(super) fn start_liked_wave_from_home(self: &Rc<Self>) {
        if self.widgets.home_wave.liked.is_sensitive() {
            self.start_wave_from(WaveSource::LikedCollection);
        }
    }
}

fn stage_label(stage: RadioStage) -> &'static str {
    match stage {
        RadioStage::Session => tr!("создание сессии", "starting the session"),
        RadioStage::Tracks => tr!("получение партии", "loading a batch"),
        RadioStage::Normalization => tr!("проверка треков", "checking tracks"),
        RadioStage::Delivery => tr!("получение аудио", "loading audio"),
        RadioStage::Playback => tr!("воспроизведение", "playback"),
        RadioStage::Feedback => tr!("событие прослушивания", "listening event"),
        RadioStage::Local => tr!("локальное управление", "local controls"),
    }
}

pub(super) fn failure_label(failure: RadioFailure) -> &'static str {
    match failure {
        RadioFailure::Authentication => tr!("нужен повторный вход", "sign-in required"),
        RadioFailure::Forbidden => tr!("доступ отклонён", "access denied"),
        RadioFailure::Restricted => tr!("ограничение сервиса", "service restriction"),
        RadioFailure::RateLimited => tr!("ограничение частоты", "rate limit"),
        RadioFailure::Network => tr!("сеть недоступна", "network unavailable"),
        RadioFailure::Timeout => tr!("время ожидания истекло", "request timed out"),
        RadioFailure::Http => tr!("запрос отклонён", "request refused"),
        RadioFailure::Unsupported => tr!("неподдерживаемый ответ", "unsupported response"),
        RadioFailure::SourceNotAccepted => tr!(
            "сервис не подтвердил источник рекомендаций",
            "the service could not verify the source of recommendations"
        ),
        RadioFailure::Empty => tr!("пустая партия", "empty batch"),
        RadioFailure::Unavailable => tr!("нет доступного аудио", "no audio available"),
        RadioFailure::Busy => tr!(
            "операция уже выполняется",
            "an operation is already in progress"
        ),
        RadioFailure::OutcomeUnknown => {
            tr!("результат записи неизвестен", "the write result is unknown")
        }
        RadioFailure::Capacity => tr!("локальный предел очереди", "local queue limit"),
    }
}

fn failure_message(failure: RadioFailure) -> &'static str {
    match failure {
        RadioFailure::Authentication => {
            tr!(
                "Музыкальная сессия больше не подтверждена. Войдите заново.",
                "Your Music session could not be verified. Sign in again."
            )
        }
        RadioFailure::Forbidden | RadioFailure::Restricted => {
            tr!(
                "Яндекс Музыка не разрешила эту операцию с волной.",
                "Yandex Music did not permit this operation on My Wave."
            )
        }
        RadioFailure::RateLimited => tr!(
            "Сервис ограничил частоту запросов. Попробуйте позднее.",
            "The service limited request frequency. Try again later."
        ),
        RadioFailure::Network | RadioFailure::Timeout => {
            tr!(
                "Не удалось связаться с Яндекс Музыкой. Проверьте подключение.",
                "Could not reach Yandex Music. Check your connection."
            )
        }
        RadioFailure::Http => tr!(
            "Яндекс Музыка отклонила запрос волны.",
            "Yandex Music rejected the My Wave request."
        ),
        RadioFailure::Unsupported => tr!(
            "Не удалось обработать ответ сервиса.",
            "Could not process the service response."
        ),
        RadioFailure::SourceNotAccepted => {
            tr!(
                "Яндекс Музыка не подтвердила выбранный источник рекомендаций.",
                "Yandex Music did not verify the selected source of recommendations."
            )
        }
        RadioFailure::Empty => tr!(
            "В этой партии сервис не вернул доступных треков.",
            "The service returned no playable tracks in this batch."
        ),
        RadioFailure::Unavailable => tr!(
            "Не удалось подготовить аудио для трека волны.",
            "Could not prepare audio for this Wave track."
        ),
        RadioFailure::Busy => tr!(
            "Предыдущая операция ещё выполняется.",
            "The previous operation is still in progress."
        ),
        RadioFailure::OutcomeUnknown => {
            tr!(
                "Неизвестно, принят ли запрос. Автоматического повтора не будет.",
                "The service may have accepted the request. Karin will not retry it automatically."
            )
        }
        RadioFailure::Capacity => tr!(
            "Достигнут локальный предел волны. Можно начать новую сессию.",
            "My Wave reached its local limit. You can start a new session."
        ),
    }
}
