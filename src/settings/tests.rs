// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use std::{os::unix::fs::symlink, thread};

struct Fixture {
    directory: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let mut random = [0; 16];
        SystemRandom::new().fill(&mut random).unwrap();
        let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let directory = std::env::temp_dir().join(format!("karin-settings-{suffix}"));
        DirBuilder::new().mode(0o700).create(&directory).unwrap();
        Self { directory }
    }

    fn store(&self) -> SettingsStore {
        SettingsStore::at_directory(self.directory.join("application")).unwrap()
    }

    fn file(&self) -> PathBuf {
        self.directory.join("application").join(FILE_NAME)
    }

    fn replace(&self, bytes: &[u8]) {
        std::fs::write(self.file(), bytes).unwrap();
        std::fs::set_permissions(self.file(), std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

#[test]
fn persistent_preferences_roundtrip_preserves_private_modes_and_all_choices() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let missing = store.load().unwrap();
    assert_eq!(missing, defaults(LoadStatus::Missing));
    assert!(missing.preferences.discord_presence);
    assert!(!missing.preferences.close_to_tray);
    assert!(
        !missing
            .preferences
            .personalization
            .mini_player_visualization
    );
    assert!(!fixture.file().exists());
    assert!(!fixture.file().parent().unwrap().exists());
    let preferences = Preferences {
        ui_style: UiStyle::Karin,
        personalization: Personalization {
            accent_mode: AccentMode::Custom,
            custom_accent: AccentColor::new(0xbb, 0x44, 0x66),
            navigation_position: NavigationPosition::Right,
            navigation_presentation: NavigationPresentation::Icons,
            info_panel_position: InfoPanelPosition::Left,
            player_bar_layout: PlayerBarLayout::Compact,
            interface_density: InterfaceDensity::Compact,
            now_playing_background: NowPlayingBackground::Atmosphere,
            now_playing_visualization: NowPlayingVisualization::Spectrum,
            mini_player_visualization: true,
            now_playing_layout: NowPlayingLayout::Vertical,
        },
        appearance: Appearance::Dark,
        remember_login: false,
        forget_pending: true,
        cache_enabled: false,
        cache_limit: CacheLimit::Unlimited,
        track_info_open: false,
        lyrics_external_auto: true,
        discord_presence: false,
        close_to_tray: true,
        volume_percent: 37,
        audio_quality: AudioQuality::Economy,
        auto_audio_cache: AutoAudioCache::default(),
    };
    store.save(&preferences).unwrap();
    let reopened = fixture.store().load().unwrap();
    assert_eq!(reopened.preferences, preferences);
    assert_eq!(reopened.status, LoadStatus::Loaded);
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture.file()).unwrap()).unwrap();
    assert_eq!(saved["preferences"]["discord_presence"], false);
    assert_eq!(saved["preferences"]["close_to_tray"], true);
    assert_eq!(saved["preferences"]["volume_percent"], 37);
    assert_eq!(saved["preferences"]["audio_quality"], "economy");
    assert_eq!(
        saved["preferences"]["personalization"]["custom_accent"],
        "#bb4466"
    );
    let file = std::fs::metadata(fixture.file()).unwrap();
    let directory = std::fs::metadata(fixture.file().parent().unwrap()).unwrap();
    assert_eq!(file.permissions().mode() & 0o7777, 0o600);
    assert_eq!(directory.permissions().mode() & 0o7777, 0o700);
    assert_eq!(file.uid(), rustix::process::geteuid().as_raw());
    assert_eq!(file.nlink(), 1);
    assert_eq!(
        std::fs::read_dir(fixture.file().parent().unwrap())
            .unwrap()
            .count(),
        1,
        "committed writes leave no temporary preference files"
    );
    assert!(!format!("{store:?}").contains("karin-settings-"));
}

#[test]
fn retired_audio_options_preserve_preferences_from_the_acceptance_build() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let preferences = Preferences {
        appearance: Appearance::Dark,
        remember_login: false,
        forget_pending: true,
        cache_enabled: false,
        ..Preferences::default()
    };
    store.save(&preferences).unwrap();
    let mut saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture.file()).unwrap()).unwrap();
    saved["preferences"]["track_transition"] = "crossfade".into();
    saved["preferences"]["crossfade_seconds"] = 7.into();
    fixture.replace(&serde_json::to_vec(&saved).unwrap());

    let reopened = fixture.store().load().unwrap();
    assert_eq!(reopened.status, LoadStatus::Loaded);
    assert_eq!(reopened.preferences, preferences);
    store.save(&reopened.preferences).unwrap();
    let persisted = std::fs::read_to_string(fixture.file()).unwrap();
    assert!(!persisted.contains("track_transition"));
    assert!(!persisted.contains("crossfade_seconds"));
}

#[test]
fn malformed_oversized_unknown_and_out_of_range_settings_recover_with_defaults() {
    let fixture = Fixture::new();
    let store = fixture.store();
    store.save(&Preferences::default()).unwrap();
    let invalid = [
        b"{".to_vec(),
        b"null".to_vec(),
        br#"{"version":4,"preferences":{}}"#.to_vec(),
        br#"{"version":1,"preferences":{"appearance":"unsupported"}}"#.to_vec(),
        br#"{"version":1,"preferences":{"access_token":"synthetic-never-accepted"}}"#.to_vec(),
        vec![b' '; MAX_FILE_BYTES as usize + 1],
    ];
    for bytes in invalid {
        fixture.replace(&bytes);
        let recovered = store.load().unwrap();
        assert_eq!(recovered, defaults(LoadStatus::RecoveredCorrupt));
        assert!(!recovered.preferences.discord_presence);
    }
    store
        .update(|preferences| preferences.appearance = Appearance::Light)
        .unwrap();
    assert_eq!(store.load().unwrap().status, LoadStatus::Loaded);
    assert_eq!(
        store.load().unwrap().preferences.appearance,
        Appearance::Light
    );
    let persisted = std::fs::read_to_string(fixture.file()).unwrap();
    assert!(!persisted.contains("synthetic-never-accepted"));
}

#[test]
fn omitted_new_preferences_use_safe_defaults_without_accepting_unknown_fields() {
    let fixture = Fixture::new();
    let store = fixture.store();
    store.save(&Preferences::default()).unwrap();
    fixture.replace(br#"{"version":1,"preferences":{"appearance":"light"}}"#);
    let loaded = store.load().unwrap();
    assert_eq!(loaded.status, LoadStatus::Loaded);
    assert_eq!(loaded.preferences.appearance, Appearance::Light);
    assert!(loaded.preferences.remember_login && loaded.preferences.cache_enabled);
    assert!(!loaded.preferences.forget_pending);
    assert!(!loaded.preferences.discord_presence);
    assert!(!loaded.preferences.close_to_tray);
    assert_eq!(loaded.preferences.cache_limit, CacheLimit::GiB2);
    assert_eq!(loaded.preferences.volume_percent, DEFAULT_VOLUME_PERCENT);

    fixture.replace(br#"{"version":3,"preferences":{"appearance":"light","volume_percent":101}}"#);
    let loaded = store.load().unwrap();
    assert_eq!(loaded.status, LoadStatus::Loaded);
    assert_eq!(loaded.preferences.appearance, Appearance::Light);
    assert_eq!(loaded.preferences.volume_percent, DEFAULT_VOLUME_PERCENT);
    assert_eq!(
        store.save(&Preferences {
            volume_percent: 101,
            ..Preferences::default()
        }),
        Err(SettingsError::InvalidPreferences)
    );
}

#[test]
fn audio_quality_roundtrips_and_invalid_values_preserve_other_preferences() {
    let fixture = Fixture::new();
    let store = fixture.store();
    for quality in AudioQuality::ALL {
        let preferences = Preferences {
            audio_quality: quality,
            forget_pending: true,
            ..Preferences::default()
        };
        store.save(&preferences).unwrap();
        assert_eq!(store.load().unwrap().preferences, preferences);
    }
    for raw in [
        br#"{"version":3,"preferences":{"forget_pending":true}}"#.as_slice(),
        br#"{"version":3,"preferences":{"forget_pending":true,"audio_quality":"invalid"}}"#,
    ] {
        fixture.replace(raw);
        let loaded = store.load().unwrap();
        assert_eq!(loaded.status, LoadStatus::Loaded);
        assert!(loaded.preferences.forget_pending);
        assert_eq!(loaded.preferences.audio_quality, AudioQuality::High);
    }
}

#[test]
fn automatic_audio_cache_defaults_to_collection_and_persists_source_choices() {
    let fixture = Fixture::new();
    let store = fixture.store();
    store.save(&Preferences::default()).unwrap();
    assert_eq!(
        AutoCacheSource::ALL.map(|source| AutoAudioCache::default().enabled(source)),
        [true, false, false, false, false]
    );

    for raw in [
        br#"{"version":1,"preferences":{"appearance":"light"}}"#.as_slice(),
        br#"{"version":3,"preferences":{"appearance":"light","auto_audio_cache":{"wave":"invalid"}}}"#,
    ] {
        fixture.replace(raw);
        let loaded = store.load().unwrap();
        assert_eq!(loaded.status, LoadStatus::Loaded);
        assert_eq!(loaded.preferences.appearance, Appearance::Light);
        assert_eq!(loaded.preferences.auto_audio_cache, AutoAudioCache::default());
    }
    store
        .update(|preferences| {
            preferences
                .auto_audio_cache
                .set(AutoCacheSource::Collection, false);
            preferences
                .auto_audio_cache
                .set(AutoCacheSource::Wave, true);
            preferences
                .auto_audio_cache
                .set(AutoCacheSource::Search, true);
        })
        .unwrap();
    let saved = fixture.store().load().unwrap().preferences;
    assert_eq!(saved.appearance, Appearance::Light);
    assert_eq!(
        AutoCacheSource::ALL.map(|source| saved.auto_audio_cache.enabled(source)),
        [false, true, true, false, false]
    );
}

#[test]
fn stored_discord_choices_survive_default_change_and_resave() {
    let fixture = Fixture::new();
    let store = fixture.store();
    store.save(&Preferences::default()).unwrap();
    for version in [2, FORMAT_VERSION] {
        for (stored, expected) in [
            (None, false),
            (Some(serde_json::json!(false)), false),
            (Some(serde_json::json!(true)), true),
            (Some(serde_json::json!("true")), false),
        ] {
            let mut envelope = serde_json::json!({"version": version, "preferences": {}});
            if let Some(stored) = stored {
                envelope["preferences"]["discord_presence"] = stored;
            }
            fixture.replace(&serde_json::to_vec(&envelope).unwrap());
            let loaded = store.load().unwrap();
            assert_eq!(loaded.status, LoadStatus::Loaded);
            assert_eq!(loaded.preferences.discord_presence, expected);
            store.save(&loaded.preferences).unwrap();
            assert_eq!(
                fixture.store().load().unwrap().preferences,
                loaded.preferences
            );
        }
    }
}

#[test]
fn adding_ui_style_migrates_both_old_schemas_without_losing_color_or_private_choices() {
    let fixture = Fixture::new();
    let store = fixture.store();
    store.save(&Preferences::default()).unwrap();
    for (wire_color, color) in [
        ("system", ColorScheme::System),
        ("light", ColorScheme::Light),
        ("dark", ColorScheme::Dark),
    ] {
        for version in [1, 2] {
            let mut values = serde_json::json!({
                "appearance": wire_color,
                "remember_login": false,
                "forget_pending": true,
                "cache_enabled": false,
                "track_info_open": false
            });
            if version == 1 {
                values["cache_limit_bytes"] = serde_json::json!(1024 * 1024 * 1024_u64);
                values["audio_cache_limit_bytes"] = serde_json::json!(2 * 1024 * 1024 * 1024_u64);
            } else {
                values["cache_limit"] = serde_json::to_value(CacheLimit::GiB3).unwrap();
            }
            let wire = serde_json::to_vec(&serde_json::json!({
                "version": version, "preferences": values
            }))
            .unwrap();
            fixture.replace(&wire);
            let loaded = store.load().unwrap();
            assert_eq!(loaded.status, LoadStatus::Loaded);
            assert_eq!(
                loaded.preferences,
                Preferences {
                    ui_style: UiStyle::System,
                    personalization: Personalization::default(),
                    appearance: color,
                    remember_login: false,
                    forget_pending: true,
                    cache_enabled: false,
                    cache_limit: CacheLimit::GiB3,
                    track_info_open: false,
                    lyrics_external_auto: false,
                    discord_presence: false,
                    close_to_tray: false,
                    volume_percent: crate::settings::DEFAULT_VOLUME_PERCENT,
                    audio_quality: AudioQuality::default(),
                    auto_audio_cache: AutoAudioCache::default(),
                }
            );
            // Ordinary save upgrades the envelope, not another store or cache.
            store.save(&loaded.preferences).unwrap();
            assert_eq!(store.load().unwrap().preferences, loaded.preferences);
            let saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(fixture.file()).unwrap()).unwrap();
            assert_eq!(saved["version"], 3);
        }
    }
}

#[test]
fn retired_style_migrates_to_system_and_roundtrips_every_independent_preference() {
    let fixture = Fixture::new();
    let store = fixture.store();
    store.save(&Preferences::default()).unwrap();
    for version in [2, 3] {
        for appearance in [Appearance::System, Appearance::Light, Appearance::Dark] {
            for cache_limit in CacheLimit::ALL {
                for private_choices in [false, true] {
                    let expected = Preferences {
                        ui_style: UiStyle::System,
                        personalization: Personalization::default(),
                        appearance,
                        remember_login: private_choices,
                        forget_pending: !private_choices,
                        cache_enabled: private_choices,
                        cache_limit,
                        track_info_open: private_choices,
                        lyrics_external_auto: !private_choices,
                        discord_presence: false,
                        close_to_tray: false,
                        volume_percent: crate::settings::DEFAULT_VOLUME_PERCENT,
                        audio_quality: AudioQuality::default(),
                        auto_audio_cache: AutoAudioCache::default(),
                    };
                    let mut values = serde_json::to_value(&expected).unwrap();
                    values["ui_style"] = serde_json::json!("liquid-glass");
                    fixture.replace(
                        &serde_json::to_vec(&serde_json::json!({
                            "version": version,
                            "preferences": values
                        }))
                        .unwrap(),
                    );
                    let loaded = fixture.store().load().unwrap();
                    assert_eq!(loaded.status, LoadStatus::Loaded);
                    assert_eq!(loaded.preferences, expected);
                    store.save(&loaded.preferences).unwrap();
                    let reopened = fixture.store().load().unwrap();
                    assert_eq!(reopened.status, LoadStatus::Loaded);
                    assert_eq!(reopened.preferences, expected);
                    let saved: serde_json::Value =
                        serde_json::from_slice(&std::fs::read(fixture.file()).unwrap()).unwrap();
                    assert_eq!(saved["version"], FORMAT_VERSION);
                    assert_eq!(
                        saved["preferences"],
                        serde_json::to_value(expected).unwrap()
                    );
                    assert_eq!(saved["preferences"]["ui_style"], "system");
                }
            }
        }
    }
}

#[test]
fn unknown_or_malformed_style_never_resets_session_deletion_barrier_or_cache_policy() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let expected = Preferences {
        ui_style: UiStyle::System,
        personalization: Personalization::default(),
        appearance: Appearance::Dark,
        remember_login: false,
        forget_pending: true,
        cache_enabled: false,
        cache_limit: CacheLimit::GiB4,
        track_info_open: false,
        lyrics_external_auto: true,
        discord_presence: true,
        close_to_tray: false,
        volume_percent: crate::settings::DEFAULT_VOLUME_PERCENT,
        audio_quality: AudioQuality::default(),
        auto_audio_cache: AutoAudioCache::default(),
    };
    store.save(&expected).unwrap();
    for style in [
        serde_json::json!("future-style"),
        serde_json::json!("System"),
        serde_json::json!("future_style"),
        serde_json::json!(false),
        serde_json::json!(["system"]),
        serde_json::json!({"access_token":"synthetic-untrusted-field"}),
        serde_json::Value::Null,
    ] {
        let mut values = serde_json::to_value(&expected).unwrap();
        values["ui_style"] = style;
        fixture.replace(
            &serde_json::to_vec(&serde_json::json!({"version":3,"preferences":values})).unwrap(),
        );
        let loaded = store.load().unwrap();
        assert_eq!(loaded.status, LoadStatus::Loaded);
        assert_eq!(loaded.preferences, expected);
        store.save(&loaded.preferences).unwrap();
        assert_eq!(fixture.store().load().unwrap().preferences, expected);
        assert!(
            !std::fs::read_to_string(fixture.file())
                .unwrap()
                .contains("synthetic-untrusted-field")
        );
    }
}

#[test]
fn all_styles_and_color_schemes_roundtrip_independently_without_schema_change() {
    let fixture = Fixture::new();
    let store = fixture.store();
    assert_eq!(Preferences::default().ui_style, UiStyle::System);
    assert_eq!(Preferences::default().appearance, ColorScheme::System);
    for style in [UiStyle::System, UiStyle::Karin] {
        assert_eq!(style.is_available(), style != UiStyle::Karin);
        for color in [ColorScheme::System, ColorScheme::Light, ColorScheme::Dark] {
            let values = Preferences {
                ui_style: style,
                personalization: Personalization::default(),
                appearance: color,
                remember_login: false,
                forget_pending: true,
                cache_enabled: false,
                cache_limit: CacheLimit::Unlimited,
                track_info_open: false,
                lyrics_external_auto: true,
                discord_presence: true,
                close_to_tray: false,
                volume_percent: crate::settings::DEFAULT_VOLUME_PERCENT,
                audio_quality: AudioQuality::default(),
                auto_audio_cache: AutoAudioCache::default(),
            };
            store.save(&values).unwrap();
            assert_eq!(fixture.store().load().unwrap().preferences, values);
            assert_eq!(
                style.effective(),
                if style == UiStyle::Karin {
                    UiStyle::System
                } else {
                    style
                }
            );
            let saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(fixture.file()).unwrap()).unwrap();
            assert_eq!(saved["version"], 3);
            assert_eq!(
                saved["preferences"]["ui_style"],
                match style {
                    UiStyle::System => "system",
                    UiStyle::Karin => "karin",
                }
            );
            // A color edit preserves the independently selected design and all
            // nonvisual preferences, including external-lyrics consent.
            let mut expected = values.clone();
            expected.appearance = ColorScheme::Dark;
            store
                .update(|values| values.appearance = ColorScheme::Dark)
                .unwrap();
            assert_eq!(store.load().unwrap().preferences, expected);
            // Replacing either available or reserved styles uses the same
            // atomic settings store; it cannot rewrite unrelated choices.
            expected.ui_style = UiStyle::System;
            store
                .update(|values| values.ui_style = UiStyle::System)
                .unwrap();
            assert_eq!(store.load().unwrap().preferences, expected);
        }
    }
}

#[test]
fn unsafe_links_permissions_and_nonregular_files_never_get_followed_or_overwritten() {
    let fixture = Fixture::new();
    let store = fixture.store();
    store.save(&Preferences::default()).unwrap();
    let victim = fixture.directory.join("outside-file");
    std::fs::write(&victim, b"unchanged unrelated material").unwrap();
    std::fs::remove_file(fixture.file()).unwrap();
    symlink(&victim, fixture.file()).unwrap();
    assert_eq!(store.load(), Err(SettingsError::UnsafeLocation));
    assert_eq!(
        store.save(&Preferences::default()),
        Err(SettingsError::UnsafeLocation)
    );
    assert_eq!(
        std::fs::read(&victim).unwrap(),
        b"unchanged unrelated material"
    );
    std::fs::remove_file(fixture.file()).unwrap();
    std::fs::hard_link(&victim, fixture.file()).unwrap();
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(store.load(), Err(SettingsError::UnsafeLocation));
    assert_eq!(
        store.save(&Preferences::default()),
        Err(SettingsError::UnsafeLocation)
    );
    std::fs::remove_file(fixture.file()).unwrap();
    std::fs::create_dir(fixture.file()).unwrap();
    assert_eq!(store.load(), Err(SettingsError::UnsafeLocation));
    std::fs::remove_dir(fixture.file()).unwrap();
    store.save(&Preferences::default()).unwrap();
    std::fs::set_permissions(fixture.file(), std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(store.load(), Err(SettingsError::UnsafeLocation));
    std::fs::set_permissions(fixture.file(), std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::set_permissions(
        fixture.file().parent().unwrap(),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert_eq!(store.load(), Err(SettingsError::UnsafeLocation));

    let linked = fixture.directory.join("linked-application");
    symlink(fixture.file().parent().unwrap(), &linked).unwrap();
    let linked_store = SettingsStore::at_directory(linked).unwrap();
    assert_eq!(linked_store.load(), Err(SettingsError::UnsafeLocation));
    assert!(SettingsStore::at_directory("relative").is_err());
    assert!(SettingsStore::at_directory(fixture.directory.join("../other")).is_err());
}

#[test]
fn damaged_fifo_is_rejected_before_it_can_block_read_or_save() {
    use std::{sync::mpsc, time::Duration};
    let fixture = Fixture::new();
    let store = fixture.store();
    store.save(&Preferences::default()).unwrap();
    std::fs::remove_file(fixture.file()).unwrap();
    let directory = File::open(fixture.file().parent().unwrap()).unwrap();
    rustix::fs::mkfifoat(&directory, FILE_NAME, Mode::RUSR | Mode::WUSR).unwrap();

    for writing in [false, true] {
        let worker_store = store.clone();
        let (sender, receiver) = mpsc::channel();
        let worker = thread::spawn(move || {
            let result = if writing {
                worker_store.save(&Preferences::default())
            } else {
                worker_store.load().map(|_| ())
            };
            sender.send(result).unwrap();
        });
        let completed = receiver.recv_timeout(Duration::from_secs(1));
        if completed.is_err() {
            // Bound the regression itself: an old blocking reader can be
            // released by a nonblocking writer before the assertion fails.
            let writer = rustix::fs::openat(
                &directory,
                FILE_NAME,
                OFlags::WRONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW,
                Mode::empty(),
            )
            .expect("release a regressed blocking FIFO reader");
            drop(writer);
        }
        worker.join().unwrap();
        assert_eq!(completed, Ok(Err(SettingsError::UnsafeLocation)));
    }
}

#[test]
fn unified_limit_choices_roundtrip_and_legacy_allowances_migrate_without_session_reset() {
    let fixture = Fixture::new();
    let store = fixture.store();
    for limit in CacheLimit::ALL {
        let preferences = Preferences {
            cache_limit: limit,
            ..Preferences::default()
        };
        store.save(&preferences).unwrap();
        assert_eq!(store.load().unwrap().preferences, preferences);
        let envelope: serde_json::Value =
            serde_json::from_slice(&std::fs::read(fixture.file()).unwrap()).unwrap();
        assert_eq!(envelope["version"], 3);
        assert!(envelope["preferences"].get("cache_limit_bytes").is_none());
        assert!(
            envelope["preferences"]
                .get("audio_cache_limit_bytes")
                .is_none()
        );
    }
    assert_eq!(CacheLimit::default(), CacheLimit::GiB2);
    assert_eq!(CacheLimit::MiB500.bytes(), Some(500 * 1024 * 1024));
    assert_eq!(CacheLimit::GiB2.bytes(), Some(2 * 1024 * 1024 * 1024));
    assert_eq!(CacheLimit::Unlimited.bytes(), None);
    assert_eq!(CacheLimit::Unlimited.label(), "Без ограничений");
    assert_eq!(CacheLimit::from_index(6), None);
    for (index, limit) in CacheLimit::ALL.into_iter().enumerate() {
        assert_eq!(limit.index(), index as u32);
        assert_eq!(CacheLimit::from_index(index as u32), Some(limit));
    }
    for (metadata, audio, expected) in [
        (256, 256, CacheLimit::GiB2),
        (16, 16, CacheLimit::MiB500),
        (256, 512, CacheLimit::GiB1),
        (1024, 1024, CacheLimit::GiB2),
        (1024, 1025, CacheLimit::GiB3),
        (2048, 2048, CacheLimit::GiB4),
        (4096, 4096, CacheLimit::Unlimited),
    ] {
        let wire = serde_json::json!({"version":1,"preferences":{
            "appearance":"dark", "remember_login":false, "forget_pending":true,
            "cache_enabled":false,"track_info_open":false,
            "cache_limit_bytes":metadata as u64 * 1024 * 1024,
            "audio_cache_limit_bytes":audio as u64 * 1024 * 1024,
        }});
        fixture.replace(&serde_json::to_vec(&wire).unwrap());
        let loaded = store.load().unwrap();
        assert_eq!(loaded.status, LoadStatus::Loaded);
        assert_eq!(loaded.preferences.cache_limit, expected);
        assert_eq!(loaded.preferences.appearance, Appearance::Dark);
        assert!(!loaded.preferences.remember_login);
        assert!(loaded.preferences.forget_pending);
        assert!(!loaded.preferences.cache_enabled);
        assert!(!loaded.preferences.track_info_open);
        store.save(&loaded.preferences).unwrap();
        assert_eq!(
            fixture.store().load().unwrap().preferences,
            loaded.preferences
        );
    }
}

#[test]
fn cache_only_corruption_recovers_quota_without_resetting_valid_session_preferences() {
    let fixture = Fixture::new();
    let store = fixture.store();
    store.save(&Preferences::default()).unwrap();
    for (version, key, raw) in [
        (1, "cache_enabled", serde_json::json!("damaged")),
        (1, "cache_enabled", serde_json::Value::Null),
        (2, "cache_enabled", serde_json::json!(1)),
        (2, "cache_enabled", serde_json::Value::Null),
        (1, "cache_limit_bytes", serde_json::json!(0)),
        (1, "audio_cache_limit_bytes", serde_json::json!(u64::MAX)),
        (1, "cache_limit_bytes", serde_json::json!("damaged")),
        (1, "audio_cache_limit_bytes", serde_json::json!(-1)),
        (1, "cache_limit_bytes", serde_json::Value::Null),
        (2, "cache_limit", serde_json::json!("unknown-choice")),
        (2, "cache_limit", serde_json::json!(u64::MAX)),
        (2, "cache_limit", serde_json::Value::Null),
    ] {
        let mut preferences = serde_json::json!({"appearance":"light","remember_login":false,
            "forget_pending":true,"cache_enabled":false,"track_info_open":false});
        preferences[key] = raw;
        let wire = serde_json::json!({"version":version,"preferences":preferences});
        fixture.replace(&serde_json::to_vec(&wire).unwrap());
        let loaded = store.load().unwrap();
        assert_eq!(loaded.status, LoadStatus::Loaded);
        assert_eq!(loaded.preferences.cache_limit, CacheLimit::GiB2);
        assert_eq!(loaded.preferences.appearance, Appearance::Light);
        assert!(!loaded.preferences.remember_login);
        assert!(loaded.preferences.forget_pending);
        assert_eq!(loaded.preferences.cache_enabled, key == "cache_enabled");
        assert!(!loaded.preferences.track_info_open);
    }
}

#[test]
fn concurrent_updates_preserve_independent_preferences_and_atomic_file_shape() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let appearance_store = store.clone();
    let appearance = thread::spawn(move || {
        appearance_store
            .update(|preferences| preferences.appearance = Appearance::Dark)
            .unwrap();
    });
    let storage_store = store.clone();
    let storage = thread::spawn(move || {
        storage_store
            .update(|preferences| preferences.cache_enabled = false)
            .unwrap();
    });
    appearance.join().unwrap();
    storage.join().unwrap();
    let reopened = fixture.store().load().unwrap();
    assert_eq!(reopened.preferences.appearance, Appearance::Dark);
    assert!(!reopened.preferences.cache_enabled);
    assert_eq!(reopened.status, LoadStatus::Loaded);
    assert_eq!(
        std::fs::read_dir(fixture.file().parent().unwrap())
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn latest_ui_reservation_preserves_logout_barrier_against_stale_worker_saves() {
    let fixture = Fixture::new();
    let store = fixture.store();
    store.save(&Preferences::default()).unwrap();
    let stale = store.reserve_save().unwrap();
    let pending_logout = Preferences {
        forget_pending: true,
        ..Preferences::default()
    };
    let latest = store.reserve_save().unwrap();
    assert!(store.save_if_current(&latest, &pending_logout).unwrap());
    assert!(
        !store
            .save_if_current(&stale, &Preferences::default())
            .unwrap()
    );
    assert!(fixture.store().load().unwrap().preferences.forget_pending);
    let other = fixture.store();
    assert!(
        !other
            .save_if_current(&latest, &Preferences::default())
            .unwrap()
    );
    assert!(store.load().unwrap().preferences.forget_pending);
    let completed = store.reserve_save().unwrap();
    assert!(
        store
            .save_if_current(&completed, &Preferences::default())
            .unwrap()
    );
    assert!(!fixture.store().load().unwrap().preferences.forget_pending);
}

#[test]
fn external_lyrics_permission_defaults_off_and_survives_an_explicit_saved_choice() {
    let fixture = Fixture::new();
    let store = fixture.store();
    assert!(!store.load().unwrap().preferences.lyrics_external_auto);
    store.save(&Preferences::default()).unwrap();
    fixture.replace(br#"{"version":3,"preferences":{"track_info_open":true}}"#);
    assert!(!store.load().unwrap().preferences.lyrics_external_auto);
    store.update(|p| p.lyrics_external_auto = true).unwrap();
    assert!(
        fixture
            .store()
            .load()
            .unwrap()
            .preferences
            .lyrics_external_auto
    );
    store.update(|p| p.lyrics_external_auto = false).unwrap();
    assert!(
        !fixture
            .store()
            .load()
            .unwrap()
            .preferences
            .lyrics_external_auto
    );
}

#[test]
fn malformed_optional_flags_stay_disabled_and_preserve_barriers() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let original = Preferences {
        forget_pending: true,
        remember_login: false,
        appearance: Appearance::Dark,
        ..Preferences::default()
    };
    store.save(&original).unwrap();
    for untrusted in [
        serde_json::json!("true"),
        serde_json::json!(1),
        serde_json::json!(null),
    ] {
        let mut values = serde_json::to_value(&original).unwrap();
        values["lyrics_external_auto"] = untrusted.clone();
        values["close_to_tray"] = untrusted;
        fixture.replace(
            &serde_json::to_vec(&serde_json::json!({"version":3,"preferences":values})).unwrap(),
        );
        assert_eq!(store.load().unwrap().preferences, original);
    }
}

#[test]
fn home_profile_loads_only_for_its_owner_and_forget_supersedes_pending_writes() {
    use crate::cache::AccountScope;
    use home::{Entry, ItemId, Profile};

    let fixture = Fixture::new();
    let store = fixture.store();
    let preferences = Preferences {
        appearance: Appearance::Dark,
        ..Preferences::default()
    };
    store.save(&preferences).unwrap();
    let owner = AccountScope::from_account_id("98765432101").unwrap();
    let other = AccountScope::from_account_id("98765432102").unwrap();
    let mut profile = Profile::default();
    let album = Entry::new(ItemId::Album { id: "34".into() }, "Synthetic album").unwrap();
    profile.record(album.clone());
    profile.record(album.clone());
    assert!(profile.toggle_pin(album));
    assert!(
        profile.toggle_pin(
            Entry::new(
                ItemId::AdvertisedWave {
                    id: "activity:morning".into()
                },
                "Morning"
            )
            .unwrap()
        )
    );

    assert!(
        store
            .reserve_home_write()
            .unwrap()
            .save(&owner, profile.clone())
            .unwrap()
    );
    let reopened = fixture.store();
    assert!(reopened.load_home(&owner).unwrap() == profile);
    assert!(reopened.load_home(&other).unwrap() == Profile::default());
    assert_eq!(reopened.load().unwrap().preferences, preferences);
    let file = fixture.file().with_file_name("home.json");
    let raw = std::fs::read_to_string(&file).unwrap();
    assert!(!raw.contains("98765432101"), "no raw account ID is saved");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o7777,
        0o600
    );

    let stale = store.reserve_home_write().unwrap();
    store.reserve_home_write().unwrap().clear().unwrap();
    assert!(!stale.save(&owner, profile).unwrap());
    assert!(store.load_home(&owner).unwrap() == Profile::default());
    assert!(!file.exists());
    assert_eq!(store.load().unwrap().preferences, preferences);

    symlink(fixture.file(), file).unwrap();
    assert_eq!(
        store.load_home(&owner).err(),
        Some(SettingsError::UnsafeLocation)
    );
    assert!(store.reserve_home_write().unwrap().clear().is_err());
    assert!(
        store
            .reserve_home_write()
            .unwrap()
            .save(&owner, Profile::default())
            .is_err()
    );
    assert_eq!(store.load().unwrap().preferences, preferences);
}

#[test]
fn home_profile_ranks_recent_and_frequent_independently_with_bounded_pins() {
    use home::{Entry, ItemId, MAX_PINS, Profile};

    let album = |n| {
        Entry::new(
            ItemId::Album {
                id: format!("album-{n}"),
            },
            &format!("Album {n}"),
        )
        .unwrap()
    };
    let mut profile = Profile::default();
    for n in 0..14 {
        profile.record(album(n));
    }
    let mut startup = Profile::default();
    startup.record(album(8));
    startup.record(album(8));
    startup.record(album(9));
    profile.merge_visits(startup);

    let recent: Vec<_> = profile.recent().map(|entry| entry.title.as_str()).collect();
    let frequent: Vec<_> = profile
        .frequent()
        .map(|entry| entry.title.as_str())
        .collect();
    assert_eq!(&recent[..3], ["Album 9", "Album 8", "Album 13"]);
    assert_eq!(recent.len(), 12);
    assert_eq!(frequent, ["Album 8", "Album 9"]);
    for n in 0..MAX_PINS {
        assert!(profile.toggle_pin(album(n)));
    }
    assert!(!profile.toggle_pin(album(MAX_PINS)));
    assert!(profile.toggle_pin(album(0)));
    assert!(profile.toggle_pin(album(MAX_PINS)));
}

#[test]
fn home_catalog_wave_pins_restore_typed_selectors_independently_of_collections() {
    use crate::cache::AccountScope;
    use home::{CatalogWave, Entry, ItemId, Profile};
    use std::num::NonZeroU64;

    let fixture = Fixture::new();
    let store = fixture.store();
    let scope = AccountScope::from_account_id("42").unwrap();
    let id = NonZeroU64::new(42).unwrap();
    let selectors = [
        CatalogWave::Track { id },
        CatalogWave::Album { id },
        CatalogWave::Artist { id },
        CatalogWave::Playlist {
            owner: id,
            kind: id,
        },
    ];
    let mut profile = Profile::default();
    assert!(
        profile.toggle_pin(Entry::new(ItemId::Album { id: "42".into() }, "One title").unwrap())
    );
    for selector in selectors {
        let item = Entry::new(ItemId::CatalogWave { selector }, "One title").unwrap();
        profile.record(item.clone());
        assert!(profile.toggle_pin(item));
    }
    assert!(
        profile.recent().next().is_none(),
        "pinning Wave never counts as opening a collection"
    );
    assert!(
        store
            .reserve_home_write()
            .unwrap()
            .save(&scope, profile.clone())
            .unwrap()
    );
    assert!(fixture.store().load_home(&scope).unwrap() == profile);

    for invalid in [
        serde_json::json!({"source": "album", "id": 0}),
        serde_json::json!({"source": "track", "id": "42"}),
        serde_json::json!({"source": "playlist", "owner": 1, "kind": 0}),
        serde_json::json!({"source": "artist", "id": 1, "seed": "artist:9"}),
    ] {
        assert!(serde_json::from_value::<CatalogWave>(invalid).is_err());
    }
}

#[test]
fn personalization_migrates_legacy_values_and_recovers_fields_independently() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let legacy = Preferences {
        appearance: Appearance::Dark,
        remember_login: false,
        forget_pending: true,
        cache_enabled: false,
        close_to_tray: true,
        track_info_open: false,
        volume_percent: 42,
        ..Preferences::default()
    };
    store.save(&legacy).unwrap();
    let mut wire: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture.file()).unwrap()).unwrap();
    assert!(wire["preferences"].get("personalization").is_none());
    assert_eq!(store.load().unwrap().preferences, legacy);

    let mut expected = legacy.clone();
    expected.appearance = Appearance::System;
    expected.personalization.accent_mode = AccentMode::Custom;
    expected.personalization.now_playing_layout = NowPlayingLayout::Vertical;
    expected.personalization.info_panel_position = InfoPanelPosition::Left;
    wire["preferences"]["appearance"] = serde_json::json!(["future-scheme"]);
    wire["preferences"]["personalization"] = serde_json::json!({
        "accent_mode": "custom",
        "custom_accent": "#112233ff",
        "navigation_position": "future-position",
        "navigation_presentation": [],
        "player_bar_layout": true,
        "interface_density": null,
        "info_panel_position": "left",
        "now_playing_background": {"name": "bad format"},
        "now_playing_motion": "future-motion",
        "now_playing_wave_sync": "treble",
        "mini_player_visualization": "not-a-boolean",
        "now_playing_layout": "horizontal",
        "future_field": "ignored"
    });
    fixture.replace(&serde_json::to_vec(&wire).unwrap());
    let loaded = store.load().unwrap();
    assert_eq!(loaded.status, LoadStatus::Loaded);
    assert_eq!(loaded.preferences, expected);
    store.save(&loaded.preferences).unwrap();
    assert_eq!(store.load().unwrap().preferences, expected);
    let migrated: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture.file()).unwrap()).unwrap();
    assert_eq!(
        migrated["preferences"]["personalization"]["now_playing_layout"],
        "vertical"
    );
    assert_eq!(
        migrated["preferences"]["personalization"]["now_playing_visualization"],
        "off"
    );

    wire["preferences"]["personalization"]["now_playing_motion"] =
        serde_json::json!("audio-reactive");
    fixture.replace(&serde_json::to_vec(&wire).unwrap());
    expected.personalization.now_playing_visualization = NowPlayingVisualization::Wave;
    assert_eq!(store.load().unwrap().preferences, expected);
    store.save(&expected).unwrap();
    let migrated: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture.file()).unwrap()).unwrap();
    let design = &migrated["preferences"]["personalization"];
    assert_eq!(design["now_playing_visualization"], "wave");
    assert!(design.get("now_playing_wave_sync").is_none());
    assert_eq!(design["mini_player_visualization"], false);
    assert!(design.get("now_playing_motion").is_none());

    wire["preferences"]["personalization"] = serde_json::json!(42);
    fixture.replace(&serde_json::to_vec(&wire).unwrap());
    expected.personalization = Personalization::default();
    assert_eq!(store.load().unwrap().preferences, expected);
}

#[test]
fn restoring_appearance_leaves_nonvisual_preferences_intact() {
    let nonvisual = Preferences {
        remember_login: false,
        forget_pending: true,
        cache_enabled: false,
        cache_limit: CacheLimit::MiB500,
        track_info_open: false,
        lyrics_external_auto: true,
        discord_presence: false,
        close_to_tray: true,
        volume_percent: 19,
        audio_quality: AudioQuality::Standard,
        ..Preferences::default()
    };
    let mut changed = nonvisual.clone();
    changed.appearance = Appearance::Light;
    changed.ui_style = UiStyle::Karin;
    changed.personalization.navigation_position = NavigationPosition::Left;
    changed.personalization.now_playing_background = NowPlayingBackground::Glow;
    changed.personalization.now_playing_visualization = NowPlayingVisualization::Wave;
    changed.personalization.custom_accent = AccentColor::new(200, 70, 200);
    changed.reset_appearance();
    assert_eq!(changed, nonvisual);
    changed.reset_appearance();
    assert_eq!(changed, nonvisual);
}

#[test]
fn custom_accent_is_validated_and_roundtrips_canonical_opaque_srgb() {
    let color: AccentColor = serde_json::from_str(r##""#aA01ff""##).unwrap();
    assert_eq!(color.channels(), [170, 1, 255]);
    assert_eq!(serde_json::to_string(&color).unwrap(), r##""#aa01ff""##);
    for invalid in [
        "#abc",
        "AA01FF",
        "#11223344",
        "#gg2233",
        "#д2233",
        "red",
        " #112233",
    ] {
        assert!(AccentColor::try_from(invalid.to_string()).is_err());
    }
}
