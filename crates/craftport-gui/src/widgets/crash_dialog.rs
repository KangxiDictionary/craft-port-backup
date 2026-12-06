// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{i18n::LocalizeError, t};
use adw::prelude::*;
use craftport_core::crash::{CrashContext, CrashHint, ExitReason};
use relm4::adw;
use tracing::error;

fn format_exit_reason(reason: ExitReason) -> String {
    match reason {
        ExitReason::Code(code) => t!("crash-exit-code", "Exit code {code}", code = code),
        ExitReason::Signal(sig) => match ExitReason::signal_name(sig) {
            Some(name) => t!(
                "crash-exit-signal-named",
                "Terminated by signal {signal} ({name})",
                signal = sig,
                name = name
            ),
            None => t!(
                "crash-exit-signal",
                "Terminated by signal {signal}",
                signal = sig
            ),
        },

        ExitReason::Unknown => t!("crash-exit-unknown", "Unknown exit status"),
    }
}

fn build_export_filename(instance_id: &str) -> String {
    let timestamp = gtk::glib::DateTime::now_local()
        .ok()
        .and_then(|dt| dt.format("%Y%m%d-%H%M%S").ok())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "latest".to_string());

    format!("craft-port-crash-{instance_id}-{timestamp}.zip")
}

fn build_description(ctx: &CrashContext) -> String {
    let reason_text = format_exit_reason(ctx.exit_reason);
    let notice = t!(
        "crash-dialog-help-notice",
        "If you need help from others, please export and send the logs instead of sending a screenshot of this window."
    );

    let hint = match ctx.detect_hint() {
        Some(CrashHint::OutOfMemory) => Some(t!(
            "crash-dialog-sigkill-hint",
            "The process may have been killed by the system due to running out of memory."
        )),
        Some(CrashHint::MuslNativeCompat) => Some(t!(
            "crash-dialog-musl-compat-hint",
            "Failed to load native libraries under musl. Make sure gcompat and system native libraries (GLFW, OpenAL, FreeType, SDL3) are installed, and that \"Use System Native Libraries\" and \"Use System Memory Allocator\" are enabled."
        )),
        None => None,
    };

    match hint {
        Some(hint_text) => format!(
            "{} · {reason_text}\n{hint_text}\n\n{notice}",
            ctx.instance_name
        ),
        None => format!("{} · {reason_text}\n\n{notice}", ctx.instance_name),
    }
}

pub fn show_crash_dialog(parent: &impl IsA<gtk::Widget>, ctx: CrashContext) {
    let description = build_description(&ctx);
    let toast_overlay = adw::ToastOverlay::new();

    relm4::view! {
        dialog = adw::Dialog {
            set_title: &t!("crash-dialog-window-title", "Game Crashed"),
            set_content_width: 400,

            #[wrap(Some)]
            #[local_ref]
            set_child = &toast_overlay -> adw::ToastOverlay {
                #[wrap(Some)]
                set_child = &adw::StatusPage {
                add_css_class: "compact",
                set_icon_name: Some("dialog-warning-symbolic"),
                set_title: &t!("crash-dialog-heading", "Game Exited Abnormally"),
                set_description: Some(&description),

                    #[wrap(Some)]
                    set_child = &adw::Clamp {
                        set_maximum_size: 260,

                        #[wrap(Some)]
                        set_child = &gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 8,
                            set_margin_top: 8,

                            #[name = "export_btn"]
                            gtk::Button {
                                add_css_class: "suggested-action",

                                adw::ButtonContent {
                                    set_icon_name: "document-save-symbolic",
                                    set_label: &t!("crash-dialog-button-export-logs", "Export Logs…"),
                                },
                            },

                            #[name = "open_log_btn"]
                            gtk::Button {
                                adw::ButtonContent {
                                    set_icon_name: "document-open-symbolic",
                                    set_label: &t!("crash-dialog-button-open-log", "Open Log"),
                                },
                            },

                            #[name = "close_btn"]
                                gtk::Button {
                                set_label: &t!("crash-dialog-button-close", "Close"),
                            },
                        },
                    },
                },
            },
        }
    }

    // Open Log
    {
        let log_path = ctx.primary_log_path();
        let parent_weak = parent.as_ref().downgrade();
        let toast_weak = toast_overlay.downgrade();

        open_log_btn.connect_clicked(move |_| {
            let file = gtk::gio::File::for_path(&log_path);
            let launcher = gtk::FileLauncher::new(Some(&file));
            let window = parent_weak
                .upgrade()
                .and_then(|w| w.root())
                .and_then(|r| r.downcast::<gtk::Window>().ok());
            let toast_weak = toast_weak.clone();

            launcher.launch(window.as_ref(), gtk::gio::Cancellable::NONE, move |res| {
                if let Err(err) = res {
                    error!("Failed to open crash log: {err}");
                    if let Some(overlay) = toast_weak.upgrade() {
                        overlay.add_toast(
                            adw::Toast::builder()
                                .title(&t!(
                                    "crash-dialog-error-open-log",
                                    "Failed to open log: {err}",
                                    err = err
                                ))
                                .use_markup(false)
                                .build(),
                        );
                    }
                }
            });
        });
    }

    // Export Logs
    {
        let parent_weak = parent.as_ref().downgrade();
        let toast_weak = toast_overlay.downgrade();
        let export_weak = export_btn.downgrade();

        export_btn.connect_clicked(move |_| {
            let filter = gtk::FileFilter::new();
            filter.set_name(Some(&t!(
                "crash-dialog-export-filter",
                "ZIP Archives (*.zip)"
            )));
            filter.add_suffix("zip");

            let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);

            let file_dialog = gtk::FileDialog::builder()
                .title(t!("crash-dialog-export-title", "Export Crash Logs"))
                .initial_name(build_export_filename(&ctx.instance_id))
                .filters(&filters)
                .default_filter(&filter)
                .build();

            let window = parent_weak
                .upgrade()
                .and_then(|w| w.root())
                .and_then(|r| r.downcast::<gtk::Window>().ok());

            let ctx = ctx.clone();
            let toast_weak = toast_weak.clone();
            let export_weak = export_weak.clone();

            file_dialog.save(window.as_ref(), gtk::gio::Cancellable::NONE, move |res| {
                let Ok(file) = res else {
                    return;
                };
                let Some(dest) = file.path() else {
                    return;
                };

                if let Some(btn) = export_weak.upgrade() {
                    btn.set_sensitive(false);
                }

                gtk::glib::spawn_future_local(async move {
                    let export_res =
                        relm4::tokio::task::spawn_blocking(move || ctx.export_crash_bundle(&dest))
                            .await;

                    if let Some(btn) = export_weak.upgrade() {
                        btn.set_sensitive(true);
                    }

                    let msg = match export_res {
                        Ok(Ok(())) => t!(
                            "crash-dialog-export-success",
                            "Crash logs exported successfully."
                        ),
                        Ok(Err(err)) => {
                            error!("Failed to export crash logs: {err}");
                            t!(
                                "crash-dialog-export-failed",
                                "Failed to export crash logs: {err}",
                                err = err.to_i18n()
                            )
                        }
                        Err(err) => {
                            error!("Crash log export task failed: {err}");
                            t!(
                                "crash-dialog-export-failed",
                                "Failed to export crash logs: {err}",
                                err = err
                            )
                        }
                    };

                    if let Some(overlay) = toast_weak.upgrade() {
                        overlay
                            .add_toast(adw::Toast::builder().title(&msg).use_markup(false).build());
                    }
                });
            });
        });
    }

    // Close
    {
        let dialog_weak = dialog.downgrade();
        close_btn.connect_clicked(move |_| {
            if let Some(dialog) = dialog_weak.upgrade() {
                dialog.close();
            }
        });
    }

    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;
    use craftport_core::ModLoader;
    use std::path::PathBuf;
    use std::time::UNIX_EPOCH;

    fn strip_bidi_isolates(s: &str) -> String {
        s.chars()
            .filter(|&c| c != '\u{2068}' && c != '\u{2069}')
            .collect()
    }

    fn mock_crash_context(exit_reason: ExitReason) -> CrashContext {
        CrashContext {
            instance_id: "fabric-1-21".to_string(),
            instance_name: "Fabric 1.21".to_string(),
            game_version: "1.21.1".to_string(),
            mod_loader: ModLoader::Fabric,
            mod_loader_version: Some("0.16.5".to_string()),
            game_dir: PathBuf::from("/mock/game"),
            launcher_logs_dir: PathBuf::from("/mock/logs"),
            spawn_time: UNIX_EPOCH,
            pid: Some(1234),
            java_version: "21.0.4".to_string(),
            max_memory_mb: 4096,
            exit_reason,
        }
    }

    #[test]
    fn test_format_exit_reason() {
        assert_eq!(
            strip_bidi_isolates(&format_exit_reason(ExitReason::Code(1))),
            "Exit code 1"
        );
        assert_eq!(
            strip_bidi_isolates(&format_exit_reason(ExitReason::Signal(9))),
            "Terminated by signal 9 (SIGKILL)"
        );
        assert_eq!(
            strip_bidi_isolates(&format_exit_reason(ExitReason::Signal(11))),
            "Terminated by signal 11 (SIGSEGV)"
        );
        assert_eq!(
            strip_bidi_isolates(&format_exit_reason(ExitReason::Signal(99))),
            "Terminated by signal 99"
        );
        assert_eq!(
            strip_bidi_isolates(&format_exit_reason(ExitReason::Unknown)),
            "Unknown exit status"
        );
    }

    #[test]
    fn test_build_export_filename_structure() {
        let name = build_export_filename("my-instance");
        let rest = name
            .strip_prefix("craft-port-crash-my-instance-")
            .expect("filename should start with craft-port-crash-<instance_id>-");
        let ts = rest
            .strip_suffix(".zip")
            .expect("filename should end with .zip");

        let is_valid_timestamp = ts == "latest"
            || (ts.len() == 15
                && ts.as_bytes()[8] == b'-'
                && ts[..8].bytes().all(|b| b.is_ascii_digit())
                && ts[9..].bytes().all(|b| b.is_ascii_digit()));
        assert!(
            is_valid_timestamp,
            "unexpected timestamp segment in filename: {name}"
        );
    }

    #[test]
    fn test_build_description_normal_and_sigkill() {
        let notice = "If you need help from others, please export and send the logs instead of sending a screenshot of this window.";
        let sigkill_hint =
            "The process may have been killed by the system due to running out of memory.";

        let normal_desc =
            strip_bidi_isolates(&build_description(&mock_crash_context(ExitReason::Code(1))));
        assert_eq!(
            normal_desc,
            format!("Fabric 1.21 · Exit code 1\n\n{notice}")
        );
        assert!(!normal_desc.contains(sigkill_hint));

        let sigkill_desc = strip_bidi_isolates(&build_description(&mock_crash_context(
            ExitReason::Signal(9),
        )));
        assert_eq!(
            sigkill_desc,
            format!("Fabric 1.21 · Terminated by signal 9 (SIGKILL)\n{sigkill_hint}\n\n{notice}")
        );
    }

    #[test]
    fn test_build_description_musl_compat_log() {
        use craftport_common::{
            fs::TempDirGuard,
            platform::{Libc, is_flatpak},
        };
        use std::io::Write;
        use std::time::Duration;

        let temp =
            TempDirGuard::create_in_temp("craftport-crash-dialog-musl").expect("create temp dir");
        let game_dir = temp.path().join("game");
        let logs_dir = game_dir.join("logs");
        std::fs::create_dir_all(&logs_dir).expect("create logs dir");

        let spawn_time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let output_log = logs_dir.join("game-output.log");
        let mut file = std::fs::File::create(&output_log).expect("create game-output.log");
        file.write_all(b"Error loading shared library libc.so.6: No such file or directory\n")
            .expect("write musl compat error");
        file.set_modified(spawn_time + Duration::from_secs(1))
            .expect("set mtime");

        let mut ctx = mock_crash_context(ExitReason::Code(1));
        ctx.game_dir = game_dir;
        ctx.spawn_time = spawn_time;

        let notice = "If you need help from others, please export and send the logs instead of sending a screenshot of this window.";
        let musl_hint = "Failed to load native libraries under musl. Make sure gcompat and system native libraries (GLFW, OpenAL, FreeType, SDL3) are installed, and that \"Use System Native Libraries\" and \"Use System Memory Allocator\" are enabled.";

        let desc = strip_bidi_isolates(&build_description(&ctx));
        if Libc::current().is_musl() && !is_flatpak() {
            assert_eq!(
                desc,
                format!("Fabric 1.21 · Exit code 1\n{musl_hint}\n\n{notice}")
            );
        } else {
            assert_eq!(desc, format!("Fabric 1.21 · Exit code 1\n\n{notice}"));
            assert!(!desc.contains(musl_hint));
        }
    }
}
