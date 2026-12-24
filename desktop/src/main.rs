#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod backend;
mod english;
mod failure;
mod files;
mod i18n;
mod pages;
mod picture;
mod session;
mod settings;
mod translation;
mod ui;

use gpui_kit::*;
use rhentai_core::site::{SiteClient, SiteClientConfig};
use session::{SessionStore, SystemKeyring};
use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(all(feature = "e2e", not(debug_assertions)))]
compile_error!("the e2e feature trusts a local fixture and must never be in a release build");

/// `RHENTAI_DATA_DIR` keeps a separate profile, for example on removable media.
fn data_directory() -> Option<PathBuf> {
    match std::env::var_os("RHENTAI_DATA_DIR") {
        Some(directory) if !directory.is_empty() => {
            Some(PathBuf::from(directory)).filter(|path| path.is_absolute())
        }
        _ => dirs::config_dir().map(|directory| directory.join("rhentai")),
    }
}

#[cfg(not(feature = "e2e"))]
fn client_config() -> SiteClientConfig {
    SiteClientConfig::default()
}

/// Sends every site request to a loopback fixture with its own certificate.
#[cfg(feature = "e2e")]
fn client_config() -> SiteClientConfig {
    let variable = |name| std::env::var(name).expect("fixture variable is required");
    let origin: url::Url = variable("RHENTAI_FIXTURE_ORIGIN").parse().unwrap();
    assert!(origin.scheme() == "https" && origin.host_str() == Some("127.0.0.1"));
    let certificate = std::fs::read(variable("RHENTAI_FIXTURE_CA")).unwrap();
    SiteClientConfig {
        test_origin: Some(origin),
        test_root_certificate: Some(rhentai_core::site::fixture_certificate(&certificate).unwrap()),
        min_html_interval: std::time::Duration::ZERO,
        read_max_retries: 0,
        request_timeout: std::time::Duration::from_secs(5),
        ..SiteClientConfig::default()
    }
}

#[cfg(not(feature = "e2e"))]
fn key_store() -> Box<dyn session::KeyStore> {
    Box::new(SystemKeyring)
}

/// Tests must never touch the developer's keyring.
#[cfg(feature = "e2e")]
fn key_store() -> Box<dyn session::KeyStore> {
    struct Fixture;
    impl session::KeyStore for Fixture {
        fn load(&self) -> Result<Option<[u8; 32]>, String> {
            Ok(Some([7; 32]))
        }
        fn store(&self, _: &[u8; 32]) -> Result<(), String> {
            Ok(())
        }
    }
    let _ = SystemKeyring;
    Box::new(Fixture)
}

fn main() -> ExitCode {
    let Some(directory) = data_directory() else {
        eprintln!("No usable data directory; set RHENTAI_DATA_DIR to an absolute path");
        return ExitCode::FAILURE;
    };
    let store = SessionStore::new(&directory, key_store());
    let started = SiteClient::new(client_config())
        .map_err(|error| error.message)
        .and_then(|client| {
            backend::Backend::start(directory, client, store).map_err(|error| error.to_string())
        });
    let backend = match started {
        Ok(backend) => backend,
        Err(error) => {
            eprintln!("RHenTai could not start: {error}");
            return ExitCode::FAILURE;
        }
    };

    let settings = backend.load_settings();
    i18n::select(settings.language);
    // Going on without the chosen proxy could reveal traffic the user wanted to hide.
    let blocked = backend.client().set_proxy(&settings.proxy).is_err();
    if blocked && let Err(error) = backend.client().block_network() {
        eprintln!("RHenTai could not start: {}", error.message);
        return ExitCode::FAILURE;
    }

    gpui_kit::application()
        .with_assets(ui::Icons)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let stopping = backend.clone();
            cx.on_app_quit(move |_| {
                stopping.stop();
                async {}
            })
            .detach();

            let images = cx.new(|_| ui::images::Images::new(backend.clone()));
            let app = cx.new(|_| ui::AppState {
                settings,
                session: backend.session(),
                favorite_names: Vec::new(),
                translations: None,
                newer: None,
                images,
                backend,
            });
            let bounds = Bounds::centered(None, size(px(1240.), px(820.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(760.), px(520.))),
                app_id: Some("rhentai".into()),
                titlebar: Some(TitlebarOptions {
                    title: Some("RHenTai".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| ui::shell::Shell::new(app, window, cx))
            })
            .detach_and_log_err(cx);
        });
    ExitCode::SUCCESS
}
