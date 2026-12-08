// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craftport_core::manager::InstanceManager;
use libadwaita::prelude::*;
use relm4::{ComponentParts, SharedState, prelude::*};
use tracing::error;

use crate::t;

/// How many lines of the log are shown.
const MAX_LINES: usize = 2000;
/// How much of the log file is read (the newest part).
const MAX_BYTES: u64 = 512 * 1024;

pub struct LogsPage {
    instances: Arc<SharedState<InstanceManager>>,
    current: Option<String>,
    buffer: gtk::TextBuffer,
    scrolled: gtk::ScrolledWindow,
    request_id: u64,
    busy: bool,
}

pub struct LogsInit {
    pub instances: Arc<SharedState<InstanceManager>>,
}

#[derive(Debug)]
pub enum LogsInput {
    SetCurrentInstance(String),
    Refresh,
    OpenFolder,
}

#[derive(Debug)]
pub enum LogsOutput {
    ShowToast(String),
}

#[derive(Debug)]
pub enum LogsCmdOutput {
    Loaded {
        request_id: u64,
        result: Result<String, String>,
    },
}

impl LogsPage {
    fn instance_path(&self) -> Option<PathBuf> {
        let id = self.current.as_deref()?;
        self.instances.read().instance(id).map(|ins| ins.logs_dir())
    }

    fn reload(&mut self, sender: &ComponentSender<Self>) {
        self.request_id = self.request_id.wrapping_add(1);
        let request_id = self.request_id;
        self.busy = true;
        self.buffer.set_text("");
        let logs_dir = self.instance_path();

        sender.oneshot_command(async move {
            let result = relm4::tokio::task::spawn_blocking(move || {
                let Some(dir) = logs_dir else {
                    return Err(String::new());
                };
                read_tail(&dir.join("latest.log")).map_err(|err| err.to_string())
            })
            .await
            .unwrap_or_else(|err| Err(err.to_string()));

            LogsCmdOutput::Loaded { request_id, result }
        });
    }
}

#[relm4::component(pub)]
impl Component for LogsPage {
    type Init = LogsInit;
    type Output = LogsOutput;
    type Input = LogsInput;
    type CommandOutput = LogsCmdOutput;

    view! {
        #[root]
        gtk::Box {
            set_orientation: gtk::Orientation::Vertical,

            gtk::Box {
                set_spacing: 6,
                set_margin_top: 6,
                set_margin_bottom: 6,
                set_margin_start: 6,
                set_margin_end: 6,

                gtk::Label {
                    set_hexpand: true,
                    set_halign: gtk::Align::Start,
                    add_css_class: "dim-label",
                    #[watch]
                    set_label: &t!("instance-logs-title", "Latest log (latest.log)"),
                },

                gtk::Button {
                    set_icon_name: "view-refresh-symbolic",
                    add_css_class: "flat",
                    #[watch]
                    set_tooltip_text: Some(&t!("instance-logs-refresh-tooltip", "Reload the log")),
                    #[watch]
                    set_sensitive: !model.busy,
                    connect_clicked => LogsInput::Refresh,
                },

                gtk::Button {
                    set_icon_name: "folder-symbolic",
                    add_css_class: "flat",
                    #[watch]
                    set_tooltip_text: Some(&t!("instance-logs-open-folder-tooltip", "Open the log folder")),
                    connect_clicked => LogsInput::OpenFolder,
                },
            },

            gtk::Separator {},

            #[local_ref]
            scrolled -> gtk::ScrolledWindow {
                set_vexpand: true,
                set_hexpand: true,

                gtk::TextView {
                    set_editable: false,
                    set_cursor_visible: false,
                    set_monospace: true,
                    set_wrap_mode: gtk::WrapMode::None,
                    set_top_margin: 8,
                    set_bottom_margin: 8,
                    set_left_margin: 12,
                    set_right_margin: 12,
                    set_buffer: Some(&model.buffer),
                },
            },
        },
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let buffer = gtk::TextBuffer::new(None);
        let scrolled = gtk::ScrolledWindow::new();

        let model = LogsPage {
            instances: init.instances,
            current: None,
            buffer,
            scrolled,
            request_id: 0,
            busy: false,
        };

        let scrolled = &model.scrolled;
        let widgets = view_output!();

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match msg {
            LogsInput::SetCurrentInstance(id) => {
                self.current = Some(id);
                self.reload(&sender);
            }
            LogsInput::Refresh => {
                self.reload(&sender);
            }
            LogsInput::OpenFolder => {
                let Some(dir) = self.instance_path() else {
                    return;
                };
                if let Err(err) = open_directory(&dir) {
                    error!("Failed to open log folder: {err}");
                    let _ = sender.output(LogsOutput::ShowToast(t!(
                        "instance-logs-error-open-folder",
                        "Failed to open the log folder: {err}",
                        err = err
                    )));
                }
            }
        }
    }

    fn update_cmd(
        &mut self,
        msg: Self::CommandOutput,
        _sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match msg {
            LogsCmdOutput::Loaded { request_id, result } => {
                self.busy = false;

                if request_id != self.request_id {
                    return;
                }

                match result {
                    Ok(text) if !text.trim().is_empty() => {
                        self.buffer.set_text(&text);
                        // Scroll to the newest line.
                        let adj = self.scrolled.vadjustment();
                        adj.set_value(adj.upper() - adj.page_size());
                    }
                    Ok(_) => {
                        self.buffer.set_text(&t!(
                            "instance-logs-empty",
                            "No log yet. Launch this instance once and the log will appear here."
                        ));
                    }
                    Err(err) if err.is_empty() => {}
                    Err(err) => {
                        self.buffer.set_text(&format!(
                            "{}: {err}",
                            t!("instance-logs-error", "Failed to read the log")
                        ));
                    }
                }
            }
        }
    }
}

/// Read the newest `MAX_LINES` lines of a log file.
fn read_tail(path: &Path) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(MAX_BYTES);
    file.seek(SeekFrom::Start(start))?;

    let mut bytes = Vec::with_capacity((len - start) as usize);
    file.read_to_end(&mut bytes)?;

    let text = String::from_utf8_lossy(&bytes);
    // Drop the partial first line when the tail started mid-line.
    let text = if start > 0 {
        text.split_once('\n').map(|(_, rest)| rest).unwrap_or("")
    } else {
        &text
    };

    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(MAX_LINES);

    Ok(lines[from..].join("\n"))
}

fn open_directory(path: &Path) -> Result<(), String> {
    gtk::gio::AppInfo::launch_default_for_uri(
        &format!("file://{}", path.display()),
        gtk::gio::AppLaunchContext::NONE,
    )
    .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn test_read_tail_keeps_last_lines() {
        let dir = std::env::temp_dir().join(format!("craftport-logs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("latest.log");

        let mut file = std::fs::File::create(&path).unwrap();
        for i in 0..(MAX_LINES + 50) {
            writeln!(file, "line {i}").unwrap();
        }
        drop(file);

        let text = read_tail(&path).unwrap();
        assert!(text.contains(&format!("line {}", MAX_LINES + 49)));
        assert!(!text.contains("line 0\n"));
        assert_eq!(text.lines().count(), MAX_LINES);
    }

    #[test]
    fn test_read_tail_handles_missing_file() {
        let path = std::env::temp_dir().join("craftport-does-not-exist.log");
        assert!(read_tail(&path).is_err());
    }
}
