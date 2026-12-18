// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

pub mod app;
pub mod drag_drop;
pub mod i18n;
pub mod i18n_errors_gen;
pub mod icon_cache;
pub mod icons;
pub mod install;
pub mod open;
pub mod pages;
pub mod skin;
pub mod widgets;

mod cache;
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use craftport_core::LauncherDirs;
use relm4::adw;

use tracing::{error, info, warn};
use tracing_appender::{
    non_blocking::WorkerGuard,
    rolling::{RollingFileAppender, Rotation},
};
use tracing_subscriber::{EnvFilter, fmt, layer::SubscriberExt, util::SubscriberInitExt};

use crate::app::AppModel;

pub const APP_ID: &str = "io.github.craftportapp.CraftPort";

fn init_logging(logs_dir: &Path) -> Option<WorkerGuard> {
    let mut filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    // Avoid logging update_cmd_with_view framework logs and full reqwest request bodies, as they may contain sensitive information.
    for directive in ["relm4=warn", "reqwest=warn", "hyper=warn"] {
        if let Ok(parsed) = directive.parse() {
            filter = filter.add_directive(parsed);
        }
    }

    let stdout_layer = fmt::layer();

    let file_appender = std::fs::create_dir_all(logs_dir)
        .map_err(|err| err.to_string())
        .and_then(|()| {
            RollingFileAppender::builder()
                .rotation(Rotation::DAILY)
                .filename_prefix("craft-port")
                .filename_suffix("log")
                .max_log_files(7)
                .build(logs_dir)
                .map_err(|err| err.to_string())
        });

    let (file_layer, guard) = match file_appender {
        Ok(appender) => {
            let (non_blocking, guard) = tracing_appender::non_blocking(appender);
            let layer = fmt::layer().with_ansi(false).with_writer(non_blocking);
            (Some(layer), Some(guard))
        }
        Err(err) => {
            eprintln!("Failed to initialize file logging: {err}");
            (None, None)
        }
    };

    tracing_subscriber::registry()
        .with(filter)
        .with(stdout_layer)
        .with(file_layer)
        .init();

    guard
}

/// Symbolic icons the UI expects from the host icon theme.
///
/// If any of them is missing the theme is considered unusable and the launcher
/// falls back to Adwaita (see `register_icons`).
const THEME_ICONS: &[&str] = &[
    "action-unavailable-symbolic",
    "dialog-error-symbolic",
    "dialog-warning-symbolic",
    "document-open-symbolic",
    "document-save-symbolic",
    "edit-clear-symbolic",
    "edit-copy-symbolic",
    "edit-find-symbolic",
    "folder-open-symbolic",
    "folder-symbolic",
    "go-next-symbolic",
    "go-previous-symbolic",
    "list-add-symbolic",
    "mail-attachment-symbolic",
    "media-playback-start-symbolic",
    "object-select-symbolic",
    "open-menu-symbolic",
    "process-stop-symbolic",
    "selection-mode-symbolic",
    "software-update-available-symbolic",
    "user-trash-symbolic",
    "view-refresh-symbolic",
];

/// Whether `<name>/index.theme` exists in any of the icon directories.
fn icon_theme_is_installed(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }

    let mut roots = vec![
        PathBuf::from("/usr/share/icons"),
        PathBuf::from("/usr/local/share/icons"),
    ];

    if let Ok(home) = std::env::var("HOME") {
        roots.push(PathBuf::from(home).join(".local/share/icons"));
    }

    if let Ok(data_dirs) = std::env::var("XDG_DATA_DIRS") {
        for dir in data_dirs.split(':').filter(|dir| !dir.is_empty()) {
            roots.push(PathBuf::from(dir).join("icons"));
        }
    }

    roots
        .iter()
        .any(|root| root.join(name).join("index.theme").is_file())
}

/// A few extra style classes on top of the Adwaita stylesheet.
const CUSTOM_CSS: &str = r#"
.installed-badge {
    background-color: var(--success-bg-color);
    color: var(--success-fg-color);
    border-radius: 999px;
    padding: 1px 8px;
    font-weight: 700;
}
"#;

fn install_css() {
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };

    let provider = gtk::CssProvider::new();
    provider.load_from_string(CUSTOM_CSS);

    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn register_icons() {
    let bytes = gtk::glib::Bytes::from_static(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/craft-port.gresource"
    )));
    match gtk::gio::Resource::from_data(&bytes) {
        Ok(resource) => gtk::gio::resources_register(&resource),
        Err(err) => {
            error!("Failed to register embedded icon resources: {err}");
            return;
        }
    }

    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };

    let icon_theme = gtk::IconTheme::for_display(&display);
    icon_theme.add_resource_path("/io/github/craftportapp/CraftPort/icons");

    // Some desktops (and minimal distributions) point GTK at an icon theme that
    // is not installed, for example "gnome" while only Adwaita is present, or a
    // theme that is missing many of the standard symbolic icons. Every lookup
    // that fails then renders as a missing-image placeholder, so fall back to
    // Adwaita when any of the icons the UI actually uses cannot be resolved.
    let theme_name = icon_theme.theme_name().to_string();
    let installed = icon_theme_is_installed(&theme_name);

    let missing: Vec<&str> = THEME_ICONS
        .iter()
        .copied()
        .filter(|icon| !icon_theme.has_icon(icon))
        .collect();

    if !installed || !missing.is_empty() {
        if installed {
            warn!(
                "Icon theme '{theme_name}' is missing {} icon(s) ({missing:?}), falling back to Adwaita",
                missing.len(),
            );
        } else {
            warn!("Icon theme '{theme_name}' is not installed, falling back to Adwaita");
        }

        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_icon_theme_name(Some("Adwaita"));
        }

        let still_missing: Vec<&str> = THEME_ICONS
            .iter()
            .copied()
            .filter(|icon| !icon_theme.has_icon(icon))
            .collect();

        if !still_missing.is_empty() {
            warn!("Icons still missing after falling back to Adwaita: {still_missing:?}");
        }
    }
}

fn main() -> ExitCode {
    let dirs = match LauncherDirs::new() {
        Ok(dirs) => dirs,
        Err(err) => {
            eprintln!("Failed to resolve launcher directories: {err}");
            return ExitCode::FAILURE;
        }
    };

    // Retain the guard for the entire lifetime of the program; do not bind to `_`.
    let _log_guard = init_logging(&dirs.logs_dir());

    info!("Starting Craft Port");

    if let Err(err) = adw::init() {
        error!("Failed to initialize libadwaita: {err}");
        return ExitCode::FAILURE;
    }

    register_icons();
    install_css();

    let app = relm4::RelmApp::new(APP_ID);

    // Load the global stylesheet embedded at compile time.
    relm4::set_global_css(include_str!("style.css"));

    let rt = match relm4::tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(err) => {
            error!("Failed to initialize Tokio runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    let _guard = rt.enter();

    app.run::<AppModel>(dirs);

    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::{APP_ID, init_logging};
    use craftport_common::fs::TempDirGuard;

    /// Runs a test in an isolated single-test subprocess so global tracing
    /// subscriber initialization cannot collide across tests.
    fn run_in_isolated_subprocess(test_name: &str, env_var: &str) -> Option<std::process::Output> {
        if std::env::var_os(env_var).is_some() {
            return None;
        }

        let exe = std::env::current_exe().expect("failed to resolve current test executable");
        let output = std::process::Command::new(exe)
            .env(env_var, "1")
            .env_remove("RUST_LOG")
            .args(["--exact", test_name, "--test-threads=1", "--nocapture"])
            .output()
            .expect("failed to spawn isolated logging test subprocess");

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "isolated logging test subprocess failed (status: {:?}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
            output.status,
        );
        assert!(
            stdout.contains("1 passed;"),
            "expected isolated subprocess to execute '{test_name}', got stdout:\n{stdout}"
        );

        Some(output)
    }

    #[test]
    fn test_init_logging_creates_log_file_and_writes_plain_text() {
        if let Some(output) = run_in_isolated_subprocess(
            "tests::test_init_logging_creates_log_file_and_writes_plain_text",
            "CRAFTPORT_LOGGING_FILE_TEST_CHILD",
        ) {
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                stdout.contains("File logging test marker"),
                "expected log message on stdout, got:\n{stdout}"
            );
            return;
        }

        let temp = TempDirGuard::create_in_temp("init_logging_file")
            .expect("failed to create temp test dir");
        let logs_dir = temp.path().join("nested").join("logs");
        assert!(!logs_dir.exists());

        let guard = init_logging(&logs_dir);
        assert!(guard.is_some(), "file logging guard should be returned");
        assert!(logs_dir.is_dir(), "logs directory should be created");

        tracing::info!("File logging test marker");
        // Dropping the guard flushes buffered records to disk before reading.
        drop(guard);

        let log_files: Vec<_> = std::fs::read_dir(&logs_dir)
            .expect("failed to read logs directory")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("craft-port.") && name.ends_with(".log"))
            })
            .collect();

        assert_eq!(
            log_files.len(),
            1,
            "expected exactly one rotating log file in {}, found: {:?}",
            logs_dir.display(),
            log_files
        );

        let content =
            std::fs::read_to_string(&log_files[0]).expect("failed to read generated log file");
        assert!(
            content.contains("File logging test marker"),
            "expected log message in file, got:\n{content}"
        );
        assert!(
            !content.contains('\x1b'),
            "log file output should not contain ANSI escape codes, got:\n{content}"
        );
    }

    #[test]
    fn test_init_logging_falls_back_when_logs_dir_is_invalid() {
        if let Some(output) = run_in_isolated_subprocess(
            "tests::test_init_logging_falls_back_when_logs_dir_is_invalid",
            "CRAFTPORT_LOGGING_FALLBACK_TEST_CHILD",
        ) {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr.contains("Failed to initialize file logging:"),
                "expected fallback error on stderr, got:\n{stderr}"
            );
            assert!(
                stdout.contains("Stdout fallback test marker"),
                "expected stdout logging to remain functional, got:\n{stdout}"
            );
            return;
        }

        let temp = TempDirGuard::create_in_temp("init_logging_fallback")
            .expect("failed to create temp test dir");
        let file_path = temp.path().join("not_a_dir");
        std::fs::write(&file_path, b"occupied").expect("failed to create blocking file");

        let guard = init_logging(&file_path);
        assert!(
            guard.is_none(),
            "file logging should fall back to stdout when logs_dir is not a directory"
        );

        tracing::info!("Stdout fallback test marker");
    }

    #[test]
    fn test_embedded_gresource_contains_expected_icons() {
        let bytes = gtk::glib::Bytes::from_static(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/craft-port.gresource"
        )));
        let resource =
            gtk::gio::Resource::from_data(&bytes).expect("embedded gresource should load");

        let app_icon =
            format!("/io/github/craftportapp/CraftPort/icons/scalable/apps/{APP_ID}.svg");
        let expected_paths = [
            app_icon.as_str(),
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-grass-block.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-dirt.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-command-block.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-cobblestone.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-fabric.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-forge.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-neoforge.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-quilt.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-default-avatar.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-java-symbolic.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-home.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-instances.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-tasks.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-downloads.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-modpacks.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-mods.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-game.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-resourcepacks.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-shaderpacks.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-java.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-accounts.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-settings.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-home-light.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-instances-light.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-tasks-light.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-downloads-light.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-modpacks-light.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-mods-light.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-game-light.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-resourcepacks-light.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-shaderpacks-light.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-java-light.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-accounts-light.svg",
            "/io/github/craftportapp/CraftPort/icons/scalable/actions/craftport-settings-light.svg",
        ];

        for path in expected_paths {
            let data = resource
                .lookup_data(path, gtk::gio::ResourceLookupFlags::NONE)
                .unwrap_or_else(|err| panic!("missing icon resource '{path}': {err}"));
            assert!(
                !data.is_empty(),
                "icon resource '{path}' should not be empty"
            );
        }
    }
}
