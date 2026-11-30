// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

pub mod app;
pub mod i18n;
pub mod i18n_errors_gen;
pub mod icon_cache;
pub mod install;
pub mod pages;
pub mod skin;
pub mod widgets;

mod cache;
use std::process::ExitCode;

use acl_core::LauncherDirs;
use relm4::adw;

use tracing::{error, info};
use tracing_subscriber::EnvFilter;

use crate::app::AppModel;

pub const APP_ID: &str = "io.github.acl_project.AdwaitaCraftLauncher";

fn init_logging() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info"))
        .add_directive("relm4=warn".parse().unwrap()) // Avoid printing framework logs for update_cmd_with_view.
        .add_directive("reqwest=warn".parse().unwrap()) // Avoid having reqwest print the full request body.
        .add_directive("hyper=warn".parse().unwrap());
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

fn register_icons() {
    let bytes =
        gtk::glib::Bytes::from_static(include_bytes!(concat!(env!("OUT_DIR"), "/acl.gresource")));
    match gtk::gio::Resource::from_data(&bytes) {
        Ok(resource) => gtk::gio::resources_register(&resource),
        Err(err) => {
            error!("Failed to register embedded icon resources: {err}");
            return;
        }
    }

    if let Some(display) = gtk::gdk::Display::default() {
        gtk::IconTheme::for_display(&display)
            .add_resource_path("/io/github/acl_project/AdwaitaCraftLauncher/icons");
    }
}

fn main() -> ExitCode {
    init_logging();

    info!("Starting Adwaita Craft Launcher");

    if let Err(err) = adw::init() {
        error!("Failed to initialize libadwaita: {err}");
        return ExitCode::FAILURE;
    }

    register_icons();

    let dirs = match LauncherDirs::new() {
        Ok(dirs) => dirs,
        Err(err) => {
            error!("Failed to resolve launcher directories: {err}");
            return ExitCode::FAILURE;
        }
    };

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
    use super::APP_ID;

    #[test]
    fn test_embedded_gresource_contains_expected_icons() {
        let bytes = gtk::glib::Bytes::from_static(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/acl.gresource"
        )));
        let resource =
            gtk::gio::Resource::from_data(&bytes).expect("embedded gresource should load");

        let app_icon =
            format!("/io/github/acl_project/AdwaitaCraftLauncher/icons/scalable/apps/{APP_ID}.svg");
        let expected_paths = [
            app_icon.as_str(),
            "/io/github/acl_project/AdwaitaCraftLauncher/icons/scalable/actions/acl-grass-block.svg",
            "/io/github/acl_project/AdwaitaCraftLauncher/icons/scalable/actions/acl-dirt.svg",
            "/io/github/acl_project/AdwaitaCraftLauncher/icons/scalable/actions/acl-fabric.svg",
            "/io/github/acl_project/AdwaitaCraftLauncher/icons/scalable/actions/acl-forge.svg",
            "/io/github/acl_project/AdwaitaCraftLauncher/icons/scalable/actions/acl-neoforge.svg",
            "/io/github/acl_project/AdwaitaCraftLauncher/icons/scalable/actions/acl-quilt.svg",
            "/io/github/acl_project/AdwaitaCraftLauncher/icons/scalable/actions/acl-default-avatar.svg",
            "/io/github/acl_project/AdwaitaCraftLauncher/icons/scalable/actions/acl-java-symbolic.svg",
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
