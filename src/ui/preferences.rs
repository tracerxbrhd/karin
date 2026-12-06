// SPDX-License-Identifier: GPL-3.0-or-later
//! Native persistent preferences. The owner performs all storage and session work.

use crate::i18n::{count_text, is_english, tr, tr_format};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;

use crate::{
    cache::CacheStats,
    discord_presence::Status as DiscordStatus,
    settings::{AudioQuality, AutoCacheSource, CacheLimit, Preferences, UiStyle},
};

mod navigation;
mod personalization;

use navigation::Page;
use personalization::PersonalizationPage;

const MIB: u64 = 1024 * 1024;

#[derive(Clone)]
pub(super) struct PreferencesSnapshot {
    pub values: Preferences,
    pub settings_ready: bool,
    pub storage_supported: bool,
    pub session_status: String,
    pub session_busy: bool,
    pub can_retry_session: bool,
    pub cache_stats: Option<CacheStats>,
    pub cache_busy: bool,
    pub can_retry_cache: bool,
    /// Friendly, non-secret status supplied by the application coordinator.
    pub message: Option<String>,
}

#[derive(Clone)]
pub(super) struct PreferencesCallbacks {
    pub changed: Rc<dyn Fn(Preferences)>,
    pub clear_cache: Rc<dyn Fn()>,
    pub retry_session: Rc<dyn Fn()>,
    pub reload_stats: Rc<dyn Fn()>,
    pub retry_cache: Rc<dyn Fn()>,
}

struct State {
    values: RefCell<Preferences>,
    updating: Cell<bool>,
    ready: Cell<bool>,
    storage_supported: Cell<bool>,
    session_busy: Cell<bool>,
    cache_busy: Cell<bool>,
    can_retry_session: Cell<bool>,
    can_retry_cache: Cell<bool>,
    callbacks: PreferencesCallbacks,
}

#[derive(Default)]
struct MessageReveal {
    serial: Cell<u64>,
    pending: Cell<bool>,
}

impl State {
    fn change(&self, update: impl FnOnce(&mut Preferences)) {
        if self.updating.get() || !self.ready.get() {
            return;
        }
        // Release the borrow before dispatch: a synchronous owner update is
        // allowed to render a newer snapshot or report a rejected operation.
        let previous = self.values.borrow().clone();
        let mut next = previous.clone();
        update(&mut next);
        if next == previous {
            return;
        }
        self.values.replace(next.clone());
        (self.callbacks.changed)(next);
    }
}

pub(super) struct PreferencesView {
    pub dialog: adw::Dialog,
    state: Rc<State>,
    page: Page,
    style_system: gtk::CheckButton,
    style_karin: gtk::CheckButton,
    system_style_row: adw::ActionRow,
    personalization: PersonalizationPage,
    close_to_tray: adw::SwitchRow,
    audio_quality: [gtk::CheckButton; AudioQuality::ALL.len()],
    remember: adw::SwitchRow,
    external_lyrics: adw::SwitchRow,
    discord: adw::SwitchRow,
    discord_status: adw::ActionRow,
    session: adw::ActionRow,
    session_retry: gtk::Button,
    session_spinner: gtk::Spinner,
    cache_enabled: adw::SwitchRow,
    auto_audio_cache: [adw::SwitchRow; AutoCacheSource::ALL.len()],
    cache_limit: gtk::Scale,
    cache_limit_label: gtk::Label,
    cache_usage: adw::ActionRow,
    cache_refresh: gtk::Button,
    cache_clear: gtk::Button,
    cache_spinner: gtk::Spinner,
    operation_status: adw::ActionRow,
    cache_retry: gtk::Button,
    last_message: RefCell<Option<String>>,
    message_reveal: Rc<MessageReveal>,
}

impl PreferencesView {
    pub fn new(snapshot: &PreferencesSnapshot, callbacks: &PreferencesCallbacks) -> Self {
        let state = Rc::new(State {
            values: RefCell::new(snapshot.values.clone()),
            updating: Cell::new(true),
            ready: Cell::new(false),
            storage_supported: Cell::new(false),
            session_busy: Cell::new(false),
            cache_busy: Cell::new(false),
            can_retry_session: Cell::new(false),
            can_retry_cache: Cell::new(false),
            callbacks: callbacks.clone(),
        });
        let dialog = adw::Dialog::builder()
            .title(tr!("Настройки", "Preferences"))
            .content_width(1020)
            .content_height(840)
            .width_request(320)
            .height_request(240)
            .build();
        dialog.set_widget_name("karin-preferences");
        let mut page = Page::new(
            "general",
            tr!("Основные", "General"),
            "preferences-system-symbolic",
        );
        let styles = adw::PreferencesGroup::builder()
            .title(tr!("Стиль интерфейса", "Interface Style"))
            .description(tr!(
                "Оформление не изменяет музыкальную библиотеку и воспроизведение.",
                "Your theme settings leave your library and playback intact."
            ))
            .build();
        let system_style_row = adw::ActionRow::builder()
            .title(tr!("Системный", "System"))
            .subtitle(tr!(
                "Нативное оформление GTK и Libadwaita.",
                "Native GTK and Libadwaita styling."
            ))
            .title_lines(0)
            .subtitle_lines(0)
            .use_markup(false)
            .activatable(true)
            .build();
        system_style_row.set_widget_name("preferences-style-system-row");
        let style_system = gtk::CheckButton::new();
        style_system.set_widget_name("preferences-style-system");
        style_system.set_valign(gtk::Align::Center);
        style_system.update_property(&[gtk::accessible::Property::Label(tr!(
            "Стиль интерфейса: системный",
            "Interface Style: System"
        ))]);
        style_system.connect_toggled({
            let state = Rc::clone(&state);
            move |button| {
                if button.is_active() {
                    state.change(|values| values.ui_style = UiStyle::System);
                }
            }
        });
        system_style_row.add_prefix(&style_system);
        system_style_row.set_activatable_widget(Some(&style_system));
        // An older/future persisted Karin choice is rendered honestly as a
        // System fallback. Explicitly activating this row clears that request.
        system_style_row.connect_activated({
            let state = Rc::clone(&state);
            move |_| state.change(|values| values.ui_style = UiStyle::System)
        });
        styles.add(&system_style_row);
        let karin_style_row = adw::ActionRow::builder()
            .title("Karin")
            .subtitle(tr!(
                "В разработке — новый дизайн ещё не интегрирован.",
                "The Karin design is still in development."
            ))
            .title_lines(0)
            .subtitle_lines(0)
            .use_markup(false)
            .sensitive(false)
            .build();
        karin_style_row.set_widget_name("preferences-style-karin-row");
        let style_karin = gtk::CheckButton::new();
        style_karin.set_widget_name("preferences-style-karin");
        style_karin.set_group(Some(&style_system));
        style_karin.set_sensitive(false);
        style_karin.set_valign(gtk::Align::Center);
        style_karin.update_property(&[
            gtk::accessible::Property::Label(tr!(
                "Стиль интерфейса: Karin",
                "Interface Style: Karin"
            )),
            gtk::accessible::Property::Description(tr!(
                "В разработке. Материалы дизайна ещё не интегрированы.",
                "The Karin design is still in development."
            )),
        ]);
        karin_style_row.add_prefix(&style_karin);
        styles.add(&karin_style_row);

        let window = adw::PreferencesGroup::builder()
            .title(tr!("Окно", "Window"))
            .build();
        let close_to_tray = adw::SwitchRow::builder()
            .title(tr!("Сворачивать в системный трей при закрытии", "Minimize to the system tray on close"))
            .subtitle(tr!("Воспроизведение продолжится в фоне. Если трей недоступен, Karin закроется.", "Playback continues in the background. Karin quits if the system tray is unavailable."))
            .title_lines(0)
            .subtitle_lines(0)
            .use_markup(false)
            .build();
        close_to_tray.set_widget_name("preferences-close-to-tray");
        close_to_tray.connect_active_notify({
            let state = Rc::clone(&state);
            move |row| state.change(|values| values.close_to_tray = row.is_active())
        });
        window.add(&close_to_tray);
        page.add("window", &window);

        let playback = adw::PreferencesGroup::builder()
            .title(tr!("Воспроизведение", "Playback"))
            .description(tr!("Качество звука применяется со следующего трека. Если нужного битрейта нет, Karin выберет доступный MP3.", "Sound quality applies from the next track. Karin selects an available MP3 if the requested bitrate is unavailable."))
            .build();
        let mut first_quality = None;
        let audio_quality = AudioQuality::ALL.map(|quality| {
            let (id, title, bitrate, label_ru) = match quality {
                AudioQuality::Economy => (
                    "economy",
                    tr!("Экономное", "Data Saver"),
                    tr!("До 128 кбит/с", "Up to 128 kbps"),
                    "Экономное · до 128 кбит/с",
                ),
                AudioQuality::Standard => (
                    "standard",
                    tr!("Стандартное", "Standard"),
                    tr!("До 192 кбит/с", "Up to 192 kbps"),
                    "Стандартное · до 192 кбит/с",
                ),
                AudioQuality::High => (
                    "high",
                    tr!("Высокое", "High"),
                    tr!(
                        "Максимальный битрейт для трека",
                        "Highest available bitrate for the track"
                    ),
                    "Высокое · максимум для трека",
                ),
            };
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(bitrate)
                .title_lines(0)
                .subtitle_lines(0)
                .use_markup(false)
                .activatable(true)
                .build();
            row.set_widget_name(&format!("preferences-audio-quality-{id}-row"));
            let radio = gtk::CheckButton::new();
            radio.set_valign(gtk::Align::Center);
            radio.set_widget_name(&format!("preferences-audio-quality-{id}"));
            radio.set_group(first_quality.as_ref());
            first_quality.get_or_insert_with(|| radio.clone());
            radio.update_property(&[
                gtk::accessible::Property::Label(tr!(label_ru, title)),
                gtk::accessible::Property::Description(bitrate),
            ]);
            radio.connect_toggled({
                let state = Rc::clone(&state);
                move |button| {
                    if button.is_active() {
                        state.change(|values| values.audio_quality = quality);
                    }
                }
            });
            row.add_prefix(&radio);
            row.set_activatable_widget(Some(&radio));
            playback.add(&row);
            radio
        });
        page.add("playback", &playback);

        let lyrics = adw::PreferencesGroup::builder()
            .title(tr!("Тексты песен", "Lyrics"))
            .build();
        let external_lyrics = adw::SwitchRow::builder()
            .title(tr!("Автоматически искать синхронизированный текст", "Automatically find synced lyrics"))
            .subtitle(tr!("При открытии текста без синхронизации передавать в LRCLIB название, исполнителя, альбом и длительность. Данные аккаунта и токены не передаются.", "Send the title, artist, album and duration to LRCLIB when opening unsynced lyrics. Karin keeps your account data and tokens private."))
            .title_lines(0)
            .subtitle_lines(0)
            .use_markup(false)
            .build();
        external_lyrics.set_widget_name("preferences-external-lyrics");
        external_lyrics.connect_active_notify({
            let state = Rc::clone(&state);
            move |row| state.change(|values| values.lyrics_external_auto = row.is_active())
        });
        lyrics.add(&external_lyrics);
        page.add("lyrics", &lyrics);

        let mut integrations = Page::new(
            "integrations",
            tr!("Интеграции", "Integrations"),
            "karin-speech-symbolic",
        );
        let discord_group = adw::PreferencesGroup::builder()
            .title("Discord")
            .description(tr!("Discord видит, что Karin открыта. Во время воспроизведения и до пяти минут на паузе в профиле видны название, исполнители, альбом и публичная обложка трека. Название открывает страницу в Яндекс Музыке.", "Discord can tell when Karin is open. Your profile shows the track title, artists, album and public artwork while playing and for up to five minutes after pausing. The title links to Yandex Music."))
            .build();
        let discord = adw::SwitchRow::builder()
            .title("Discord Rich Presence")
            .subtitle(tr!(
                "Показывать активность Karin в профиле Discord",
                "Show Karin activity on your Discord profile"
            ))
            .title_lines(0)
            .subtitle_lines(0)
            .use_markup(false)
            .build();
        discord.set_widget_name("preferences-discord-presence");
        discord.connect_active_notify({
            let state = Rc::clone(&state);
            move |row| state.change(|values| values.discord_presence = row.is_active())
        });
        discord_group.add(&discord);
        let discord_status = adw::ActionRow::builder()
            .title(tr!("Подключение Discord", "Discord Connection"))
            .subtitle(discord_status_label(DiscordStatus::Disabled))
            .title_lines(0)
            .subtitle_lines(0)
            .use_markup(false)
            .build();
        discord_status.set_widget_name("preferences-discord-status");
        discord_group.add(&discord_status);
        integrations.add("discord", &discord_group);

        let authorization = adw::PreferencesGroup::builder()
            .title(tr!("Авторизация", "Sign-In"))
            .description(tr!(
                "Пароль и данные страницы входа не сохраняются.",
                "Karin keeps your password and sign-in page data private."
            ))
            .build();
        let remember = adw::SwitchRow::builder()
            .title(tr!("Запоминать вход", "Remember Sign-In"))
            .title_lines(0)
            .subtitle_lines(0)
            .use_markup(false)
            .build();
        remember.set_widget_name("preferences-remember-login");
        remember.connect_active_notify({
            let state = Rc::clone(&state);
            move |row| {
                if state.updating.get() {
                    return;
                }
                let current = state.values.borrow().remember_login;
                let next = row.is_active();
                if state.ready.get()
                    && !state.session_busy.get()
                    && remember_change_allowed(current, next, state.storage_supported.get())
                {
                    state.change(|values| values.remember_login = next);
                    row.set_sensitive(
                        state.ready.get()
                            && !state.session_busy.get()
                            && (state.storage_supported.get()
                                || state.values.borrow().remember_login),
                    );
                } else if next != current {
                    // Programmatic activation cannot turn remembering on
                    // without protected storage or during critical work.
                    state.updating.set(true);
                    row.set_active(current);
                    state.updating.set(false);
                }
            }
        });
        authorization.add(&remember);
        let session = adw::ActionRow::builder()
            .title(tr!("Сохранённый вход", "Saved Sign-In"))
            .title_lines(0)
            .subtitle_lines(0)
            .use_markup(false)
            .build();
        session.set_widget_name("preferences-session-status");
        let session_spinner = gtk::Spinner::new();
        session_spinner.set_valign(gtk::Align::Center);
        session.add_suffix(&session_spinner);
        let session_retry = gtk::Button::with_label(tr!("Повторить проверку", "Check Again"));
        session_retry.set_widget_name("preferences-session-retry");
        session_retry.set_valign(gtk::Align::Center);
        session_retry.connect_clicked({
            let state = Rc::clone(&state);
            move |_| {
                if !state.session_busy.get() && state.can_retry_session.get() {
                    (state.callbacks.retry_session)();
                }
            }
        });
        session.add_suffix(&session_retry);
        authorization.add(&session);
        page.add("authorization", &authorization);

        let storage = adw::PreferencesGroup::builder()
            .title(tr!("Кеширование", "Caching"))
            .description(tr!("Данные, обложки и аудио, допускаемое правилами HTTP-кеша. Доступ к музыке проверяется перед повторным воспроизведением.", "Save data, artwork and audio permitted by HTTP cache rules. Karin checks music access before replay."))
            .build();
        let cache_enabled = adw::SwitchRow::builder()
            .title(tr!("Использовать кеш", "Use Cache"))
            .title_lines(0)
            .subtitle_lines(0)
            .use_markup(false)
            .build();
        cache_enabled.set_widget_name("preferences-cache-enabled");
        cache_enabled.connect_active_notify({
            let state = Rc::clone(&state);
            move |row| {
                state.change(|values| values.cache_enabled = row.is_active());
            }
        });
        storage.add(&cache_enabled);
        let auto_audio_cache = AutoCacheSource::ALL.map(|source| {
            let (id, label) = source.option();
            let row = adw::SwitchRow::builder()
                .title(tr!(
                    label,
                    match source {
                        AutoCacheSource::Collection => "My Collection",
                        AutoCacheSource::Wave => "My Wave",
                        AutoCacheSource::Search => "Search",
                        AutoCacheSource::Catalog => "Albums, artists and other playlists",
                        AutoCacheSource::Other => "Manually added and individual tracks",
                    }
                ))
                .use_markup(false)
                .build();
            row.set_widget_name(&format!("preferences-auto-audio-cache-{id}"));
            row.connect_active_notify({
                let state = Rc::clone(&state);
                move |row| {
                    state.change(|values| values.auto_audio_cache.set(source, row.is_active()))
                }
            });
            row
        });
        let limit_row = adw::PreferencesRow::new();
        limit_row.set_title(tr!("Лимит кеша", "Cache Limit"));
        let limit_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        limit_box.set_margin_start(12);
        limit_box.set_margin_end(12);
        limit_box.set_margin_top(12);
        limit_box.set_margin_bottom(8);
        let limit_heading = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let limit_title = gtk::Label::new(Some(tr!("Лимит кеша", "Cache Limit")));
        limit_title.set_xalign(0.0);
        limit_title.set_hexpand(true);
        let cache_limit_label = gtk::Label::new(Some(cache_limit_text(CacheLimit::default())));
        cache_limit_label.set_widget_name("preferences-cache-limit-value");
        cache_limit_label.add_css_class("dim-label");
        limit_heading.append(&limit_title);
        limit_heading.append(&cache_limit_label);
        limit_box.append(&limit_heading);
        let cache_limit = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 5.0, 1.0);
        cache_limit.set_widget_name("preferences-cache-limit");
        cache_limit.set_accessible_role(gtk::AccessibleRole::Slider);
        cache_limit.set_hexpand(true);
        cache_limit.set_draw_value(false);
        cache_limit.set_digits(0);
        cache_limit.set_round_digits(0);
        cache_limit.set_format_value_func(|_, value| {
            cache_limit_text(limit_from_scale(value).unwrap_or_default()).into()
        });
        cache_limit.update_property(&[
            gtk::accessible::Property::Label(tr!("Лимит кеша", "Cache Limit")),
            gtk::accessible::Property::Description(tr!(
                "Общий размер кеша Karin. Шесть вариантов от 500 МБ до без ограничений.",
                "Total Karin cache size. Six choices from 500 MB to unlimited."
            )),
        ]);
        for limit in CacheLimit::ALL {
            cache_limit.add_mark(f64::from(limit.index()), gtk::PositionType::Bottom, None);
        }
        cache_limit.connect_value_changed({
            let state = Rc::clone(&state);
            let label = cache_limit_label.clone();
            move |scale| {
                if state.updating.get() {
                    return;
                }
                let limit =
                    limit_from_scale(scale.value()).unwrap_or(state.values.borrow().cache_limit);
                let value = f64::from(limit.index());
                if scale.value() != value {
                    scale.set_value(value);
                    return;
                }
                let value_text = cache_limit_text(limit);
                label.set_label(value_text);
                scale.update_property(&[gtk::accessible::Property::ValueText(value_text)]);
                state.change(|values| values.cache_limit = limit);
            }
        });
        limit_box.append(&cache_limit);
        limit_row.set_child(Some(&limit_box));
        storage.add(&limit_row);
        let cache_usage = adw::ActionRow::builder()
            .title(tr!("Размер файлов кеша", "Cache Size on Disk"))
            .title_lines(0)
            .subtitle_lines(0)
            .use_markup(false)
            .build();
        cache_usage.set_widget_name("preferences-cache-usage");
        let cache_spinner = gtk::Spinner::new();
        cache_spinner.set_valign(gtk::Align::Center);
        cache_usage.add_suffix(&cache_spinner);
        let cache_refresh = gtk::Button::from_icon_name("karin-refresh-symbolic");
        cache_refresh.set_widget_name("preferences-cache-refresh");
        cache_refresh.set_valign(gtk::Align::Center);
        cache_refresh.set_tooltip_text(Some(tr!("Обновить размер кеша", "Refresh Cache Size")));
        cache_refresh.update_property(&[gtk::accessible::Property::Label(tr!(
            "Обновить размер кеша",
            "Refresh Cache Size"
        ))]);
        cache_refresh.connect_clicked({
            let state = Rc::clone(&state);
            move |_| {
                if state.ready.get() && !state.cache_busy.get() {
                    (state.callbacks.reload_stats)();
                }
            }
        });
        cache_usage.add_suffix(&cache_refresh);
        storage.add(&cache_usage);
        let operation_status = adw::ActionRow::builder()
            .title(tr!("Состояние операции", "Operation Status"))
            .title_lines(0)
            .subtitle_lines(0)
            .use_markup(false)
            .visible(false)
            .build();
        operation_status.set_widget_name("preferences-operation-status");
        operation_status.set_focusable(true);
        operation_status.set_activatable(false);
        let cache_retry = gtk::Button::with_label(tr!("Повторить", "Retry"));
        cache_retry.set_widget_name("preferences-cache-retry");
        cache_retry.set_valign(gtk::Align::Center);
        cache_retry.connect_clicked({
            let state = Rc::clone(&state);
            move |_| {
                if state.can_retry_cache.get() && !state.cache_busy.get() {
                    (state.callbacks.retry_cache)();
                }
            }
        });
        operation_status.add_suffix(&cache_retry);
        storage.add(&operation_status);
        let clear_row = adw::ActionRow::builder()
            .title(tr!("Очистка кеша", "Clear Cache"))
            .subtitle(tr!(
                "Освобождает занятое место. Вход и текущее воспроизведение сохраняются.",
                "Free up cached space. Your sign-in and current playback continue."
            ))
            .title_lines(0)
            .subtitle_lines(0)
            .use_markup(false)
            .build();
        let cache_clear = gtk::Button::with_label(tr!("Очистить кеш", "Clear Cache"));
        cache_clear.set_widget_name("preferences-cache-clear");
        cache_clear.set_valign(gtk::Align::Center);
        cache_clear.connect_clicked({
            let state = Rc::clone(&state);
            move |_| {
                if state.ready.get() && !state.cache_busy.get() {
                    (state.callbacks.clear_cache)();
                }
            }
        });
        clear_row.add_suffix(&cache_clear);
        storage.add(&clear_row);
        let auto_cache = adw::PreferencesGroup::builder()
            .title(tr!("Автоматическое сохранение аудио", "Automatic Audio Caching"))
            .description(tr!("Сохранять прослушанные треки из выбранных источников. Плейлист можно сохранить в кеш вручную с его страницы.", "Save played tracks from selected sources. You can save a playlist manually from its page."))
            .build();
        for row in &auto_audio_cache {
            auto_cache.add(row);
        }
        page.add("automatic-audio-cache", &auto_cache);
        page.add("cache", &storage);
        let personalization = PersonalizationPage::new(&state, &styles);
        navigation::mount(&dialog, [&page, &personalization.page, &integrations]);
        let message_reveal = Rc::new(MessageReveal::default());
        page.widget.connect_map({
            let status = operation_status.downgrade();
            let reveal = Rc::clone(&message_reveal);
            move |_| {
                if reveal.pending.replace(false) {
                    reveal_message(status.clone(), Rc::clone(&reveal));
                }
            }
        });
        let result = Self {
            dialog,
            state,
            page,
            style_system,
            style_karin,
            system_style_row,
            personalization,
            close_to_tray,
            audio_quality,
            remember,
            external_lyrics,
            discord,
            discord_status,
            session,
            session_retry,
            session_spinner,
            cache_enabled,
            auto_audio_cache,
            cache_limit,
            cache_limit_label,
            cache_usage,
            cache_refresh,
            cache_clear,
            cache_spinner,
            operation_status,
            cache_retry,
            last_message: RefCell::new(None),
            message_reveal,
        };
        result.update(snapshot);
        result
    }

    /// A snapshot render never persists values or dispatches callbacks.
    pub fn update(&self, snapshot: &PreferencesSnapshot) {
        self.state.updating.set(true);
        self.state.values.replace(snapshot.values.clone());
        self.state.ready.set(snapshot.settings_ready);
        self.state.storage_supported.set(snapshot.storage_supported);
        self.state.session_busy.set(snapshot.session_busy);
        self.state.cache_busy.set(snapshot.cache_busy);
        self.state.can_retry_session.set(snapshot.can_retry_session);
        self.state.can_retry_cache.set(snapshot.can_retry_cache);
        let ready = snapshot.settings_ready;
        let effective_style = snapshot.values.ui_style.effective();
        self.style_system
            .set_active(effective_style == UiStyle::System);
        self.style_system.set_sensitive(ready);
        self.system_style_row.set_sensitive(ready);
        self.system_style_row.set_subtitle(if snapshot.values.ui_style == UiStyle::Karin {
            tr!("Karin пока недоступен. Используется системный стиль; выберите его, чтобы сохранить этот выбор.", "The Karin style is unavailable. Select System to keep using the current style.")
        } else {
            tr!("Нативное оформление GTK и Libadwaita.", "Native GTK and Libadwaita styling.")
        });
        self.style_karin.set_active(false);
        self.style_karin.set_sensitive(false);
        self.personalization.render(&snapshot.values, ready);
        self.close_to_tray.set_active(snapshot.values.close_to_tray);
        self.close_to_tray.set_sensitive(ready);
        self.audio_quality[snapshot.values.audio_quality.index() as usize].set_active(true);
        for button in &self.audio_quality {
            button.set_sensitive(ready);
        }
        self.external_lyrics
            .set_active(snapshot.values.lyrics_external_auto);
        self.external_lyrics.set_sensitive(ready);
        self.discord.set_active(snapshot.values.discord_presence);
        self.discord.set_sensitive(ready);
        self.remember.set_active(snapshot.values.remember_login);
        self.remember.set_sensitive(
            ready
                && !snapshot.session_busy
                && (snapshot.storage_supported || snapshot.values.remember_login),
        );
        self.remember.set_subtitle(if snapshot.storage_supported {
            tr!("Защищённое хранилище восстанавливает вход после перезапуска. Отключение удаляет сохранённый вход, оставляя текущий сеанс открытым.", "Protected storage restores your sign-in on restart. Turning this off removes the saved sign-in and keeps the current session open.")
        } else if snapshot.values.remember_login {
            tr!("Хранилище недоступно: текущий вход остаётся только в памяти. Можно отключить запоминание; завершение удаления будет показано отдельно.", "Protected storage is unavailable. Your current sign-in stays in memory. You can turn off Remember Sign-In and check when removal finishes.")
        } else {
            tr!("Хранилище недоступно. Запоминание новых входов выключено, текущий сеанс остаётся в памяти.", "Protected storage is unavailable. New sign-ins cannot be saved. Your current session stays in memory.")
        });
        self.session.set_subtitle(&snapshot.session_status);
        self.session_spinner.set_spinning(snapshot.session_busy);
        self.session_spinner.set_visible(snapshot.session_busy);
        self.session_retry.set_visible(snapshot.can_retry_session);
        self.session_retry
            .set_sensitive(!snapshot.session_busy && snapshot.can_retry_session);
        self.cache_enabled.set_active(snapshot.values.cache_enabled);
        self.cache_enabled.set_sensitive(ready);
        for (row, source) in self.auto_audio_cache.iter().zip(AutoCacheSource::ALL) {
            row.set_active(snapshot.values.auto_audio_cache.enabled(source));
            row.set_sensitive(ready && snapshot.values.cache_enabled);
        }
        self.cache_enabled.set_subtitle(if snapshot.values.cache_enabled {
            tr!("Повторно использует загруженные данные в пределах общего лимита.", "Reuse downloaded data within the total size limit.")
        } else {
            tr!("Чтение и новые записи выключены. Отключение кеша сохраняет существующие данные.", "Cache reading and writing are off. Turning off the cache keeps existing data.")
        });
        self.cache_limit
            .set_value(f64::from(snapshot.values.cache_limit.index()));
        let limit_text = cache_limit_text(snapshot.values.cache_limit);
        self.cache_limit_label.set_label(limit_text);
        self.cache_limit
            .update_property(&[gtk::accessible::Property::ValueText(limit_text)]);
        self.cache_limit.set_sensitive(ready);
        self.cache_usage.set_subtitle(&match snapshot.cache_stats {
            Some(stats) => usage_text(stats),
            None if snapshot.cache_busy => {
                tr!("Обновляем сведения о кеше…", "Updating cache details…").into()
            }
            None => tr!(
                "Размер пока не проверен.",
                "Cache size has yet to be checked."
            )
            .into(),
        });
        self.cache_refresh
            .set_sensitive(ready && !snapshot.cache_busy);
        self.cache_clear
            .set_sensitive(ready && !snapshot.cache_busy);
        self.cache_clear.set_label(if snapshot.cache_busy {
            tr!("Подождите…", "Please wait…")
        } else {
            tr!("Очистить кеш", "Clear Cache")
        });
        self.cache_retry.set_visible(snapshot.can_retry_cache);
        self.cache_retry
            .set_sensitive(snapshot.can_retry_cache && !snapshot.cache_busy);
        self.cache_spinner.set_spinning(snapshot.cache_busy);
        self.cache_spinner.set_visible(snapshot.cache_busy);
        let description = if snapshot.settings_ready {
            tr!(
                "Изменения сохраняются между запусками Karin.",
                "Karin saves changes between launches."
            )
        } else {
            tr!(
                "Настройки временно недоступны до завершения текущей операции.",
                "Preferences will be available when the current operation finishes."
            )
        };
        self.page.set_description(description);
        let message = snapshot
            .message
            .as_deref()
            .filter(|message| !message.is_empty())
            .map(str::to_owned);
        let message_changed = self.last_message.borrow().as_ref() != message.as_ref();
        if message_changed {
            self.last_message.replace(message.clone());
            self.message_reveal
                .serial
                .set(self.message_reveal.serial.get().wrapping_add(1));
            self.message_reveal
                .pending
                .set(message.is_some() && !snapshot.cache_busy && !snapshot.session_busy);
        }
        self.operation_status
            .set_subtitle(message.as_deref().unwrap_or(""));
        self.operation_status.set_visible(message.is_some());
        self.state.updating.set(false);
        if self.dialog.is_mapped() && self.message_reveal.pending.replace(false) {
            reveal_message(
                self.operation_status.downgrade(),
                Rc::clone(&self.message_reveal),
            );
        }
    }

    pub fn set_discord_status(&self, status: DiscordStatus) {
        self.discord_status
            .set_subtitle(discord_status_label(status));
    }

    pub fn watch_discord_status(&self, status: impl Fn() -> DiscordStatus + 'static) {
        self.set_discord_status(status());
        let status = Rc::new(status);
        let timer: Rc<RefCell<Option<gtk::glib::SourceId>>> = Rc::default();
        self.dialog.connect_map({
            let timer = Rc::clone(&timer);
            let row = self.discord_status.downgrade();
            move |_| {
                if timer.borrow().is_some() {
                    return;
                }
                let row = row.clone();
                let status = Rc::clone(&status);
                let source = gtk::glib::timeout_add_local(Duration::from_millis(350), move || {
                    if let Some(row) = row.upgrade() {
                        row.set_subtitle(discord_status_label(status()));
                    }
                    gtk::glib::ControlFlow::Continue
                });
                timer.replace(Some(source));
            }
        });
        self.dialog.connect_unmap(move |_| {
            if let Some(source) = timer.take() {
                source.remove();
            }
        });
    }

    pub fn present(&self, window: &adw::ApplicationWindow) {
        self.dialog.present(Some(window));
    }
}

fn reveal_message(row: gtk::glib::WeakRef<adw::ActionRow>, reveal: Rc<MessageReveal>) {
    let serial = reveal.serial.get();
    gtk::glib::idle_add_local_once(move || {
        if reveal.serial.get() != serial {
            return;
        }
        if let Some(row) = row.upgrade() {
            if row.is_mapped() && row.is_visible() {
                row.grab_focus();
            } else if row.is_visible() {
                // A close between scheduling and dispatch must not consume a
                // message that has not yet been shown on the next presentation.
                reveal.pending.set(true);
            }
        }
    });
}

fn limit_from_scale(value: f64) -> Option<CacheLimit> {
    if !value.is_finite() {
        return None;
    }
    CacheLimit::from_index(value.round().clamp(0.0, 5.0) as u32)
}

fn cache_limit_text(limit: CacheLimit) -> &'static str {
    tr!(
        limit.label(),
        match limit {
            CacheLimit::MiB500 => "500 MB",
            CacheLimit::GiB1 => "1 GB",
            CacheLimit::GiB2 => "2 GB",
            CacheLimit::GiB3 => "3 GB",
            CacheLimit::GiB4 => "4 GB",
            CacheLimit::Unlimited => "Unlimited",
        }
    )
}

fn discord_status_label(status: DiscordStatus) -> &'static str {
    tr!(
        status.label(),
        match status {
            DiscordStatus::Disabled => "Off",
            DiscordStatus::PrivateListening => "Activity hidden for this Karin session",
            DiscordStatus::Waiting => "Waiting for Discord",
            DiscordStatus::Connected => "Connected",
            DiscordStatus::Unavailable => "Discord unavailable",
            DiscordStatus::Failed => "Connection failed",
        }
    )
}

fn remember_change_allowed(current: bool, next: bool, supported: bool) -> bool {
    current != next && (supported || !next)
}

fn usage_text(stats: CacheStats) -> String {
    let size = if stats.bytes >= 1024 * MIB {
        tr_format!(
            "{:.1} ГиБ",
            "{:.1} GiB",
            stats.bytes as f64 / (1024 * MIB) as f64
        )
    } else if stats.bytes >= MIB {
        tr_format!("{:.1} МиБ", "{:.1} MiB", stats.bytes as f64 / MIB as f64)
    } else if stats.bytes >= 1024 {
        tr_format!("{:.1} КиБ", "{:.1} KiB", stats.bytes as f64 / 1024.0)
    } else {
        tr_format!("{} Б", "{} B", stats.bytes)
    };
    let size = if is_english() {
        size
    } else {
        size.replace('.', ",")
    };
    let count = count_text(
        stats.entries as u64,
        ["запись", "записи", "записей"],
        ["entry", "entries"],
    );
    format!("{size} · {count}")
}

#[cfg(test)]
mod tests;

/// Reuse the Preferences input fixture's viewport reveal and actual native hit
/// checks when an application-level test activates a control in this dialog.
#[cfg(test)]
pub(crate) fn click_native_for_test(
    window: &adw::ApplicationWindow,
    id: &str,
    widget: &impl IsA<gtk::Widget>,
) {
    tests::click(window, id, widget);
}
