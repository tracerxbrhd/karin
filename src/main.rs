// SPDX-License-Identifier: GPL-3.0-or-later
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use gtk::{gio, glib};
use karin::music::public_links::CatalogLink;
use karin::{api::YandexApi, application::ConnectionService, audio, config, playback, ui};

mod oauth_cli;

fn main() -> glib::ExitCode {
    let Ok(mut args) = std::env::args_os()
        .skip(1)
        .map(std::ffi::OsString::into_string)
        .collect::<Result<Vec<_>, _>>()
    else {
        eprintln!("Invalid arguments. Run karin --help.");
        return glib::ExitCode::from(2);
    };
    if let Some(result) = karin::run_discord_socket_helper(&args) {
        return if result.is_ok() {
            glib::ExitCode::SUCCESS
        } else {
            glib::ExitCode::FAILURE
        };
    }
    if let Err(error) = karin::accept_restart(&mut args) {
        eprintln!("{error}");
        return glib::ExitCode::FAILURE;
    }
    if args.iter().any(|arg| arg == "--independent-auth") {
        let Some(command) = oauth_cli::IndependentCommand::parse(&args) else {
            eprintln!(
                "Usage: karin --independent-auth login [--remember] | restore | logout\n\
                 Enter registration details only at the local terminal prompt."
            );
            return glib::ExitCode::from(2);
        };
        return match oauth_cli::run_independent(command) {
            Ok(()) => glib::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Independent sign-in: {error}");
                glib::ExitCode::FAILURE
            }
        };
    }
    // Temporary no-op compatibility alias for previous Fedora launch commands.
    // Wave is a normal Music-validated feature; activation never starts it.
    args.retain(|arg| arg != "--experimental-wave");
    let artwork_diagnostic = args.iter().any(|arg| arg == "--artwork-diagnostic");
    if args
        .iter()
        .filter(|arg| *arg == "--artwork-diagnostic")
        .count()
        > 1
    {
        eprintln!("Duplicate artwork diagnostic option.");
        return glib::ExitCode::from(2);
    }
    args.retain(|arg| arg != "--artwork-diagnostic");
    if artwork_diagnostic && !args.is_empty() {
        eprintln!("Run --artwork-diagnostic alone with the ordinary local sign-in window.");
        return glib::ExitCode::from(2);
    }
    if artwork_diagnostic {
        karin::artwork::diagnostics::enable();
    }
    let delivery_diagnostic = args.iter().any(|arg| arg == "--delivery-diagnostic");
    if args
        .iter()
        .filter(|arg| *arg == "--delivery-diagnostic")
        .count()
        > 1
    {
        eprintln!("Duplicate delivery diagnostic option.");
        return glib::ExitCode::from(2);
    }
    args.retain(|arg| arg != "--delivery-diagnostic");
    if delivery_diagnostic && !args.is_empty() {
        eprintln!("Run --delivery-diagnostic alone with the ordinary local sign-in window.");
        return glib::ExitCode::from(2);
    }
    let experimental = args.iter().any(|arg| arg == "--experimental-music");
    if experimental && !cfg!(feature = "experimental-device-auth") {
        eprintln!("Experimental Music login is absent from this public build.");
        return glib::ExitCode::from(2);
    }
    if args
        .iter()
        .filter(|arg| *arg == "--experimental-music")
        .count()
        > 1
    {
        eprintln!("Duplicate experimental option.");
        return glib::ExitCode::from(2);
    }
    args.retain(|arg| arg != "--experimental-music");
    let link_input = match args.as_slice() {
        [flag, url] if flag == "--open-link" => Some((url.as_str(), 0)),
        [fixture, flag, url] if fixture == "--application-fixture" && flag == "--open-link" => {
            Some((url.as_str(), 1))
        }
        [url] if url.starts_with("https://") || url.starts_with("karin-music:") => {
            Some((url.as_str(), 0))
        }
        _ => None,
    };
    let launch_uri = if let Some((url, keep)) = link_input {
        let Some(link) = CatalogLink::parse(url) else {
            eprintln!("Unsupported catalog link. Run karin --help.");
            return glib::ExitCode::from(2);
        };
        args.truncate(keep);
        Some(link.launch_uri())
    } else {
        None
    };
    match args.as_slice() {
        [flag] if flag == "--help" || flag == "-h" => {
            println!(
                "Karin\n\nUsage: karin [--smoke-test | --ui-fixture | --application-fixture | --audio-self-test | --playback-self-test | --probe-service | --diagnostics | --oauth-diagnostic | --delivery-diagnostic | --artwork-diagnostic | --experimental-wave | --version]\n       karin --open-link URL\n       karin --independent-auth login [--remember] | restore | logout\n\n--open-link URL       Open a public Yandex Music track or album in Karin\n--smoke-test          Verify GTK and local playback cleanup without network or sound\n--ui-fixture          Offline sign-in fixture for automated UI captures; never contacts OAuth\n--application-fixture Original local account/audio fixture; requires private XDG profile\n--audio-self-test     Process a synthetic signal through GStreamer fakesink\n--playback-self-test  Decode a generated local WAV through playbin; test controls and cleanup\n--probe-service       Make an anonymous availability request (network required)\n--diagnostics         Open developer diagnostics in a new Karin session (combine with --ui-fixture for offline developer captures)\n--oauth-diagnostic    Opt-in local PKCE experiment; private terminal and system browser required\n--independent-auth    Owner-local sign-in with a separate account store; terminal required\n--delivery-diagnostic Opt-in local delivery-info probe using this window's ordinary sign-in; no media request\n--artwork-diagnostic  Opt-in bounded image-stage categories in the ordinary app; no URLs or personal fields\n--experimental-wave   Deprecated no-op alias; My Wave is available in normal startup"
            );
            if cfg!(feature = "experimental-device-auth") {
                println!(
                    "--experimental-music  Development compatibility flag; ordinary sign-in is unchanged"
                );
            }
            return glib::ExitCode::SUCCESS;
        }
        [flag] if flag == "--version" => {
            println!("{}", config::build_identity());
            return glib::ExitCode::SUCCESS;
        }
        [flag] if flag == "--oauth-diagnostic" => {
            return match oauth_cli::run() {
                Ok(true) => glib::ExitCode::SUCCESS,
                Ok(false) => glib::ExitCode::FAILURE,
                Err(error) => {
                    eprintln!("OAuth diagnostic: {error}");
                    glib::ExitCode::FAILURE
                }
            };
        }
        [flag] if flag == "--audio-self-test" => {
            return match audio::run_test_tone(audio::AudioOutput::Fakesink) {
                Ok(report) => {
                    println!("{report}");
                    glib::ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("{error}");
                    glib::ExitCode::FAILURE
                }
            };
        }
        [flag] if flag == "--playback-self-test" => {
            return match playback::run_self_test() {
                Ok(report) => {
                    println!("{report}");
                    glib::ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("{error}");
                    glib::ExitCode::FAILURE
                }
            };
        }
        [] => {}
        [flag]
            if matches!(
                flag.as_str(),
                "--smoke-test"
                    | "--ui-fixture"
                    | "--application-fixture"
                    | "--probe-service"
                    | "--diagnostics"
            ) => {}
        [fixture, diagnostics] if fixture == "--ui-fixture" && diagnostics == "--diagnostics" => {}
        [fixture, mode]
            if fixture == "--application-fixture" && mode == "--offline-cache-acceptance" => {}
        _ => {
            eprintln!("Unknown arguments. Run karin --help.");
            return glib::ExitCode::from(2);
        }
    }
    let adapter = match YandexApi::new() {
        Ok(adapter) => adapter,
        Err(error) => {
            eprintln!("Cannot initialize service adapter: {error}");
            return glib::ExitCode::FAILURE;
        }
    };
    let service = ConnectionService::new(adapter);
    if args.first().is_some_and(|flag| flag == "--probe-service") {
        return match service.check_connection() {
            Ok(report) => {
                println!(
                    "{report:?}\nThis anonymous response does not establish authentication or music playback."
                );
                glib::ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("{error}");
                glib::ExitCode::FAILURE
            }
        };
    }
    let application_fixture = args
        .first()
        .is_some_and(|flag| flag == "--application-fixture");
    if let Err(error) = ui::prepare_typography() {
        eprintln!("Cannot initialize bundled typography: {error}");
        return glib::ExitCode::FAILURE;
    }
    let fixture = if application_fixture {
        let offline_cache = args
            .get(1)
            .is_some_and(|mode| mode == "--offline-cache-acceptance");
        match karin::application_fixture::ApplicationFixture::new(offline_cache) {
            Ok(fixture) => Some(Rc::new(fixture)),
            Err(error) => {
                eprintln!("{error}");
                return glib::ExitCode::FAILURE;
            }
        }
    } else {
        None
    };
    let diagnostics = args.iter().any(|flag| flag == "--diagnostics");
    let smoke = args.first().is_some_and(|flag| flag == "--smoke-test");
    let offline_auth = smoke || args.first().is_some_and(|flag| flag == "--ui-fixture");
    let smoke_passed = Rc::new(Cell::new(false));
    let app = adw::Application::builder()
        .application_id(config::APP_ID)
        .flags(
            gio::ApplicationFlags::HANDLES_OPEN
                | if offline_auth || application_fixture {
                    gio::ApplicationFlags::NON_UNIQUE
                } else {
                    gio::ApplicationFlags::FLAGS_NONE
                },
        )
        .build();
    let quit = gio::SimpleAction::new("quit", None);
    let weak_app = app.downgrade();
    quit.connect_activate(move |_, _| {
        if let Some(app) = weak_app.upgrade() {
            if let Some(quit) =
                ui::main_application_window(&app).and_then(|window| window.lookup_action("quit"))
            {
                quit.activate(None);
            } else {
                for window in app.windows() {
                    window.close();
                }
            }
        }
    });
    app.add_action(&quit);
    app.set_accels_for_action("app.quit", &["<Primary>q"]);
    app.set_accels_for_action("win.overview", &["<Alt>1"]);
    let about = gio::SimpleAction::new("about", None);
    let weak_app = app.downgrade();
    about.connect_activate(move |_, _| {
        if let Some(window) = weak_app
            .upgrade()
            .and_then(|app| ui::main_application_window(&app))
        {
            let dialog = adw::AboutDialog::builder()
                .application_name("Karin")
                .application_icon(ui::APP_ICON)
                .developer_name("Karin contributors")
                .version(config::VERSION)
                .license_type(gtk::License::Gpl30)
                .copyright("© 2026 Karin contributors")
                .website("https://github.com/tracerxbrhd/karin")
                .comments("Неофициальный музыкальный клиент для Linux: библиотека, поиск, персональное радио, очередь и воспроизведение. Проверенный вход можно сохранять в защищённом системном хранилище; настройки и кеш управляются отдельно.")
                .build();
            dialog.set_debug_info(&config::build_identity());
            dialog.set_debug_info_filename("karin-build.txt");
            ui::present_main_window(&window);
            dialog.present(Some(&window));
        }
    });
    app.add_action(&about);
    if !offline_auth && !application_fixture {
        ui::install_update_action(&app);
    }
    let checked = smoke_passed.clone();
    // Music signal handlers keep weak controller references. Retain the normal
    // window/controller until close, just as the smoke future retains its UI.
    let normal_window = Rc::new(RefCell::new(None::<ui::MainWindow>));
    let open_window = normal_window.clone();
    app.connect_open(move |app, files, _| {
        let Some(link) = files
            .iter()
            .rev()
            .find_map(|file| CatalogLink::parse(&file.uri()))
        else {
            return;
        };
        app.activate();
        if let Some(ui) = open_window.borrow().as_ref() {
            ui.open_catalog_link(link);
        }
    });
    app.connect_activate(move |app| {
        if let Some(ui) = normal_window
            .borrow()
            .as_ref()
            .filter(|ui| ui.window.application().is_some())
        {
            ui::present_main_window(&ui.window);
            return;
        }
        let ui = if let Some(fixture) = &fixture {
            ui::build_application_fixture(app, fixture)
        } else if smoke || (offline_auth && diagnostics) {
            ui::build_offline_diagnostics_fixture(app, service.clone(), experimental)
        } else if diagnostics {
            ui::build_diagnostics(app, service.clone(), experimental)
        } else if offline_auth {
            ui::build_offline_ui_fixture(app, service.clone(), experimental)
        } else {
            ui::build_with_options(app, service.clone(), experimental)
        };
        if application_fixture {
            let title = "Karin — original local acceptance fixture";
            let title = match std::env::var("KARIN_ACCEPTANCE_RUN_ID") {
                Ok(nonce)
                    if nonce.len() == 32
                        && nonce
                            .bytes()
                            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) =>
                {
                    format!("{title} {nonce}")
                }
                _ => title.to_owned(),
            };
            ui.window.set_title(Some(&title));
            ui.window.set_default_size(1440, 900);
        }
        if delivery_diagnostic {
            ui.enable_delivery_diagnostic();
        }
        if !offline_auth {
            ui.enable_tray_preferences();
        }
        ui.window.present();
        if diagnostics {
            ui.open_diagnostics();
        }
        if smoke {
            let app = app.clone();
            let checked = checked.clone();
            glib::spawn_future_local(async move {
                let hold = app.hold();
                let mut layout_passed = true;
                for scheme in [adw::ColorScheme::ForceLight, adw::ColorScheme::ForceDark] {
                    adw::StyleManager::default().set_color_scheme(scheme);
                    for (width, height) in [(420, 720), (900, 650), (1440, 900)] {
                        let selected_page = ui.visible_page();
                        ui.window.set_default_size(width, height);
                        glib::timeout_future(Duration::from_millis(160)).await;
                        if ui.visible_page() != selected_page {
                            eprintln!("GTK layout failure: resizing changed the selected page");
                            layout_passed = false;
                        }
                        for page in ["music-home", "diagnostics"] {
                            ui.show_page(page);
                            glib::timeout_future(Duration::from_millis(60)).await;
                            if let Err(error) = ui.wait_for_layout().await {
                                eprintln!("GTK layout failure at {width}×{height}/{page}: {error}");
                                layout_passed = false;
                            }
                        }
                        if let Err(error) = ui.exercise_welcome_navigation_for_smoke().await {
                            eprintln!("GTK welcome navigation failure at {width}×{height}: {error}");
                            layout_passed = false;
                        }
                        if let Err(error) = ui.exercise_login_for_smoke().await {
                            eprintln!("GTK login dialog failure at {width}×{height}: {error}");
                            layout_passed = false;
                        }
                    }
                }
                let navigation_passed = ui.smoke_check().await;
                let playback_passed = ui.exercise_playback_for_smoke().await;
                for (width, height) in [(420, 720), (900, 650), (1440, 900)] {
                    ui.window.set_default_size(width, height);
                    glib::timeout_future(Duration::from_millis(160)).await;
                    if let Err(error) = ui.wait_for_layout().await {
                        eprintln!("GTK playback layout failure at {width}×{height}: {error}");
                        layout_passed = false;
                    }
                }
                let focus_passed = ui.focus_primary_action();
                let released = ui.close_for_smoke();
                for _ in 0..120 {
                    if released(false) { break; }
                    glib::timeout_future(Duration::from_millis(50)).await;
                }
                {
                    let _hold_until_cleanup = hold;
                    let cleanup_passed = released(true);
                    checked.set(layout_passed && navigation_passed && focus_passed && playback_passed && cleanup_passed);
                    if checked.get() {
                        println!(
                            "GTK smoke test passed: responsive layouts in both themes, header/text allocations, focus, navigation, actual local playback and window/worker cleanup."
                        );
                    } else {
                        eprintln!(
                            "GTK smoke test failed: layout={layout_passed}, navigation={navigation_passed}, focus={focus_passed}, playback={playback_passed}, cleanup={cleanup_passed}."
                        );
                    }
                    app.quit();
                }
            });
        } else {
            let retained = Rc::downgrade(&normal_window);
            ui.window.connect_close_request(move |_| {
                if let Some(retained) = retained.upgrade() {
                    glib::idle_add_local_once(move || {
                        retained.borrow_mut().take();
                    });
                }
                glib::Propagation::Proceed
            });
            *normal_window.borrow_mut() = Some(ui);
        }
    });
    if diagnostics && !offline_auth {
        if let Err(error) = app.register(gio::Cancellable::NONE) {
            eprintln!("Cannot open developer diagnostics: {error}");
            return glib::ExitCode::FAILURE;
        }
        if app.is_remote() {
            eprintln!("Close the running Karin window before launching --diagnostics.");
            // Let GApplication unregister the remote invocation along its
            // normal single-instance path. The existing window is presented.
            let _ = app.run_with_args(&["karin"]);
            return glib::ExitCode::from(2);
        }
    }
    let code = if let Some(uri) = launch_uri {
        app.run_with_args(&["karin", &uri])
    } else {
        app.run_with_args(&["karin"])
    };
    drop(app);
    karin::finish_restart(code == glib::ExitCode::SUCCESS);
    if smoke && !smoke_passed.get() {
        glib::ExitCode::FAILURE
    } else {
        code
    }
}
