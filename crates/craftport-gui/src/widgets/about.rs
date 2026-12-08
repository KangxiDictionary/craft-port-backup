// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use adw::prelude::*;
use craftport_common::platform::{Libc, is_flatpak};
use craftport_core::{LauncherDirs, system::memory_info};
use relm4::adw;

use crate::{APP_ID, t};

pub fn show_about_dialog(parent: &impl IsA<gtk::Widget>, dirs: &LauncherDirs) {
    let dialog = adw::AboutDialog::builder()
        .application_name("Craft Port")
        .application_icon(APP_ID)
        .developer_name("The Craft Port Authors")
        .version(env!("CARGO_PKG_VERSION"))
        .comments(t!(
            "about-comments",
            "A native GNOME Minecraft launcher built with GTK 4, libadwaita, and Relm4."
        ))
        .website("https://github.com/craftportapp/craft-port")
        .issue_url("https://github.com/craftportapp/craft-port/issues")
        .copyright("© 2026 The Craft Port Authors")
        .license_type(gtk::License::Gpl30)
        .debug_info(build_debug_info(dirs))
        .debug_info_filename("craft-port-debug-info.txt")
        .developers([
            "zhenyan121 https://github.com/zhenyan121",
            &t!(
                "about-dev-borrow-checker",
                "rustc Borrow Checker (Strict Code Reviewer)"
            ),
            &t!("about-dev-cargo-clippy", "Cargo & Clippy (Unpaid Interns)"),
            &t!("about-dev-hairline", "My Hairline (Left the chat)"),
        ])
        .build();

    dialog.add_legal_section(
        &t!("about-disclaimer-title", "Disclaimer"),
        None,
        gtk::License::Custom,
        Some(&t!(
            "about-disclaimer-body",
            "NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT."
        )),
    );

    dialog.add_acknowledgement_section(
        Some(&t!("about-ack-services", "Services & Mirrors")),
        &[
            "BMCLAPI https://bmclapidoc.bangbang93.com",
            "Modrinth https://modrinth.com",
            "CurseForge https://www.curseforge.com",
            "Adoptium https://adoptium.net",
            "Azul Zulu https://www.azul.com",
        ],
    );

    dialog.add_acknowledgement_section(
        Some(&t!("about-ack-reference", "Reference & Ported Logic")),
        &[
            "Prism Launcher https://prismlauncher.org (GPL-3.0: resource management logic and the bundled Breeze icon theme)",
        ],
    );

    dialog.add_acknowledgement_section(
        Some(&t!("about-ack-frameworks", "Built With")),
        &[
            "GTK https://www.gtk.org",
            "Libadwaita https://gnome.pages.gitlab.gnome.org/libadwaita",
            "Relm4 https://relm4.org",
        ],
    );

    dialog.present(Some(parent));
}

/// Project credits: what Craft Port is built on and where its logic comes from.
pub fn show_credits_dialog(parent: &impl IsA<gtk::Widget>) {
    let dialog = adw::Dialog::builder()
        .title(t!("credits-title", "Credits"))
        .content_width(460)
        .content_height(560)
        .build();

    let page = adw::PreferencesPage::new();

    let project = adw::PreferencesGroup::builder()
        .title(t!("credits-project-title", "Craft Port"))
        .build();
    project.add(&credit_row(
        "Craft Port",
        &t!(
            "credits-project-body",
            "GPL-3.0-or-later · a native GNOME Minecraft launcher built with GTK 4, libadwaita and Relm4"
        ),
    ));
    page.add(&project);

    let reference = adw::PreferencesGroup::builder()
        .title(t!("credits-reference-title", "Reference Implementations"))
        .build();
    reference.add(&credit_row(
        "Prism Launcher",
        &t!(
            "credits-prism-body",
            "Resource download, dependency resolution and update logic are ported from Prism Launcher (GPL-3.0). The bundled Breeze icon theme comes from the same project."
        ),
    ));
    page.add(&reference);

    let services = adw::PreferencesGroup::builder()
        .title(t!("credits-services-title", "Services"))
        .build();
    for (name, body) in [
        ("Modrinth", "modrinth.com"),
        ("CurseForge", "curseforge.com"),
        ("BMCLAPI", "bmclapidoc.bangbang93.com"),
        ("Adoptium Temurin", "adoptium.net"),
        ("Azul Zulu", "azul.com"),
    ] {
        services.add(&credit_row(name, body));
    }
    page.add(&services);

    let libraries = adw::PreferencesGroup::builder()
        .title(t!("credits-libraries-title", "Libraries & Assets"))
        .build();
    for (name, body) in [
        ("GTK", "gtk.org"),
        ("libadwaita", "gnome.pages.gitlab.gnome.org/libadwaita"),
        ("Relm4", "relm4.org"),
        (
            "Breeze",
            &t!("credits-breeze-body", "KDE icon theme, via Prism Launcher"),
        ),
        ("Adwaita", &t!("credits-adwaita-body", "GNOME icon theme")),
    ] {
        libraries.add(&credit_row(name, body));
    }
    page.add(&libraries);

    dialog.set_child(Some(&page));
    dialog.present(Some(parent));
}

fn credit_row(title: &str, subtitle: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build()
}

fn build_debug_info(dirs: &LauncherDirs) -> String {
    let session = std::env::var("XDG_SESSION_TYPE")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let total_mem_mb = memory_info().total / (1024 * 1024);

    format!(
        "Craft Port: {}\n\
             OS: {} ({})\n\
             Libc: {}\n\
             Flatpak: {}\n\
             Session: {}\n\
             GTK: {}.{}.{}\n\
             Libadwaita: {}.{}.{}\n\
             Memory: {} MB\n\
             Logs Dir: {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        Libc::current().as_str(),
        is_flatpak(),
        session,
        gtk::major_version(),
        gtk::minor_version(),
        gtk::micro_version(),
        adw::major_version(),
        adw::minor_version(),
        adw::micro_version(),
        total_mem_mb,
        dirs.logs_dir().display(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn mock_dirs() -> LauncherDirs {
        LauncherDirs::with_paths(
            PathBuf::from("/virtual/config"),
            PathBuf::from("/virtual/data"),
            PathBuf::from("/virtual/cache"),
        )
    }

    enum SessionEnv<'a> {
        Inherit,
        Set(&'a str),
        Unset,
    }

    /// Runs a test in an isolated single-test subprocess so GTK/libadwaita initialization
    /// happens on the main thread and `XDG_SESSION_TYPE` can be controlled deterministically
    /// without mutating the parent process environment.
    fn run_in_isolated_subprocess(
        test_name: &str,
        guard_env: &str,
        session_env: SessionEnv<'_>,
    ) -> bool {
        if std::env::var_os(guard_env).is_some() {
            return false;
        }

        let exe = std::env::current_exe().expect("failed to resolve current test executable");
        let mut cmd = std::process::Command::new(exe);
        cmd.env(guard_env, "1")
            .args(["--exact", test_name, "--test-threads=1", "--nocapture"]);

        match session_env {
            SessionEnv::Inherit => {}
            SessionEnv::Set(value) => {
                cmd.env("XDG_SESSION_TYPE", value);
            }
            SessionEnv::Unset => {
                cmd.env_remove("XDG_SESSION_TYPE");
            }
        }

        let output = cmd
            .output()
            .expect("failed to spawn isolated about debug info test subprocess");

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "isolated test subprocess failed (status: {:?}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
            output.status,
        );
        assert!(
            stdout.contains("1 passed;"),
            "expected isolated subprocess to execute '{test_name}', got stdout:\n{stdout}",
        );

        true
    }

    #[test]
    fn test_build_debug_info_structure_and_paths() {
        if run_in_isolated_subprocess(
            "widgets::about::tests::test_build_debug_info_structure_and_paths",
            "CRAFTPORT_ABOUT_STRUCTURE_TEST_CHILD",
            SessionEnv::Inherit,
        ) {
            return;
        }

        if adw::init().is_err() {
            return;
        }

        let dirs = mock_dirs();
        let info = build_debug_info(&dirs);

        assert!(info.ends_with('\n'), "debug info should end with a newline");

        let lines: Vec<&str> = info.lines().collect();
        assert_eq!(lines.len(), 9, "unexpected debug info lines: {lines:?}");

        assert_eq!(
            lines[0],
            format!("Craft Port: {}", env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(
            lines[1],
            format!("OS: {} ({})", std::env::consts::OS, std::env::consts::ARCH)
        );
        assert_eq!(lines[2], format!("Libc: {}", Libc::current().as_str()));
        assert_eq!(lines[3], format!("Flatpak: {}", is_flatpak()));
        assert!(
            lines[4].starts_with("Session: "),
            "unexpected session line: {}",
            lines[4]
        );
        assert_eq!(
            lines[5],
            format!(
                "GTK: {}.{}.{}",
                gtk::major_version(),
                gtk::minor_version(),
                gtk::micro_version()
            )
        );
        assert_eq!(
            lines[6],
            format!(
                "Libadwaita: {}.{}.{}",
                adw::major_version(),
                adw::minor_version(),
                adw::micro_version()
            )
        );

        let mem_value = lines[7]
            .strip_prefix("Memory: ")
            .and_then(|s| s.strip_suffix(" MB"))
            .expect("memory line should have 'Memory: <n> MB' format");
        assert!(
            mem_value.parse::<u64>().is_ok(),
            "memory value should be an integer, got: {mem_value}"
        );

        assert_eq!(lines[8], format!("Logs Dir: {}", dirs.logs_dir().display()));
    }

    #[test]
    fn test_build_debug_info_session_from_env() {
        if run_in_isolated_subprocess(
            "widgets::about::tests::test_build_debug_info_session_from_env",
            "CRAFTPORT_ABOUT_SESSION_SET_TEST_CHILD",
            SessionEnv::Set("wayland"),
        ) {
            return;
        }

        if adw::init().is_err() {
            return;
        }

        let info = build_debug_info(&mock_dirs());
        assert!(
            info.lines().any(|line| line == "Session: wayland"),
            "expected 'Session: wayland' in:\n{info}"
        );
    }

    #[test]
    fn test_build_debug_info_session_unset_fallback() {
        if run_in_isolated_subprocess(
            "widgets::about::tests::test_build_debug_info_session_unset_fallback",
            "CRAFTPORT_ABOUT_SESSION_UNSET_TEST_CHILD",
            SessionEnv::Unset,
        ) {
            return;
        }

        if adw::init().is_err() {
            return;
        }

        let info = build_debug_info(&mock_dirs());
        assert!(
            info.lines().any(|line| line == "Session: unknown"),
            "expected 'Session: unknown' in:\n{info}"
        );
    }

    #[test]
    fn test_build_debug_info_session_empty_fallback() {
        if run_in_isolated_subprocess(
            "widgets::about::tests::test_build_debug_info_session_empty_fallback",
            "CRAFTPORT_ABOUT_SESSION_EMPTY_TEST_CHILD",
            SessionEnv::Set(""),
        ) {
            return;
        }

        if adw::init().is_err() {
            return;
        }

        let info = build_debug_info(&mock_dirs());
        assert!(
            info.lines().any(|line| line == "Session: unknown"),
            "expected 'Session: unknown' in:\n{info}"
        );
    }
}
