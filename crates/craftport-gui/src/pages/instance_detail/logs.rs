// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use craftport_core::{LauncherConfig, manager::InstanceManager};
use gtk::{gio, glib};
use libadwaita::prelude::*;
use relm4::{ComponentParts, SharedState, prelude::*, tokio};

use crate::t;

/// How many lines of the log are shown at most.
const MAX_LINES: usize = 5000;
/// How much of the log file is read on a full reload (the newest part).
const MAX_BYTES: u64 = 512 * 1024;
/// Debounce for file monitor events while the game writes the log.
const RELOAD_DEBOUNCE: Duration = Duration::from_millis(250);

pub struct LogsPage {
    config: Arc<SharedState<LauncherConfig>>,
    instances: Arc<SharedState<InstanceManager>>,
    current: Option<String>,
    buffer: gtk::TextBuffer,
    text_view: gtk::TextView,
    scrolled: gtk::ScrolledWindow,
    tags: LogTags,
    /// Whether level colours are currently applied.
    colorize: bool,
    /// Whether wrapped lines are indented after the timestamp.
    wrap_indent: bool,
    /// Whether the view always follows the newest line.
    always_scroll: bool,
    /// Temporarily paused with Pause/Break while `always_scroll` is on.
    paused: bool,
    monitor: Option<gio::FileMonitor>,
    /// A debounced reload is already scheduled.
    reload_pending: Arc<AtomicBool>,
    /// Bytes of `latest.log` already appended to the buffer.
    offset: u64,
    request_id: u64,
    busy: bool,
}

pub struct LogsInit {
    pub config: Arc<SharedState<LauncherConfig>>,
    pub instances: Arc<SharedState<InstanceManager>>,
}

#[derive(Debug)]
pub enum LogsInput {
    SetCurrentInstance(String),
    /// Re-read the whole log (the refresh action in the instance menu).
    Refresh,
    /// A file monitor event; reloads whatever was appended after a short debounce.
    QueueReload,
    /// The log appearance settings changed.
    SettingsChanged,
    /// Pause or resume always-scrolling (Pause/Break).
    TogglePause,
}

#[derive(Debug)]
pub enum LogsOutput {
    ShowToast(String),
}

#[derive(Debug)]
pub enum LogsCmdOutput {
    Loaded {
        request_id: u64,
        result: Result<LoadedLog, String>,
    },
    /// The debounce delay elapsed; read whatever the log gained.
    DebounceElapsed,
}

#[derive(Debug)]
pub struct LoadedLog {
    text: String,
    /// Consumed file length after this read.
    offset: u64,
    /// Whether the file shrank or was replaced, so `text` is a full snapshot.
    full: bool,
    /// Whether the file grew further while reading; another reload is needed.
    remaining: bool,
}

impl LogsPage {
    fn instance_path(&self) -> Option<PathBuf> {
        let id = self.current.as_deref()?;
        self.instances.read().instance(id).map(|ins| ins.logs_dir())
    }

    fn reload(&mut self, sender: &ComponentSender<Self>, full: bool) {
        let Some(dir) = self.instance_path() else {
            self.buffer.set_text("");
            return;
        };

        if self.busy {
            return;
        }

        let request_id = self.request_id.wrapping_add(1);
        self.request_id = request_id;
        self.busy = true;
        let offset = if full { 0 } else { self.offset };

        sender.oneshot_command(async move {
            let result = relm4::tokio::task::spawn_blocking(move || {
                read_log(&dir.join("latest.log"), offset)
            })
            .await
            .unwrap_or_else(|err| Err(err.to_string()));

            LogsCmdOutput::Loaded { request_id, result }
        });
    }

    /// Watch the log directory so new lines show up without polling.
    fn watch(&mut self, sender: &ComponentSender<Self>) {
        self.monitor = None;

        let Some(dir) = self.instance_path() else {
            return;
        };

        let monitor = gio::File::for_path(&dir)
            .monitor_directory(gio::FileMonitorFlags::NONE, None::<&gio::Cancellable>);

        let Ok(monitor) = monitor else {
            return;
        };

        let sender = sender.clone();
        monitor.connect_changed(move |_, file, _, _| {
            if file
                .basename()
                .is_none_or(|name| name == std::path::Path::new("latest.log"))
            {
                sender.input(LogsInput::QueueReload);
            }
        });

        self.monitor = Some(monitor);
    }

    fn queue_reload(&mut self, sender: &ComponentSender<Self>) {
        if self.reload_pending.swap(true, Ordering::Relaxed) {
            return;
        }

        // Run the debounce through the component's command runtime so it is
        // cancelled when the page is shut down instead of holding a sender.
        let pending = Arc::clone(&self.reload_pending);
        sender.command(move |out, shutdown| {
            shutdown
                .register(async move {
                    tokio::time::sleep(RELOAD_DEBOUNCE).await;
                    pending.store(false, Ordering::Relaxed);
                    let _ = out.send(LogsCmdOutput::DebounceElapsed);
                })
                .drop_on_shutdown()
        });
    }

    fn apply_full(&mut self, log: &LoadedLog) {
        self.buffer.set_text("");
        append_text(&self.buffer, &self.tags, &log.text, self.colorize);
        cap_lines(&self.buffer, MAX_LINES);
        self.apply_wrap_indent();
        self.offset = log.offset;
    }

    fn apply_incremental(&mut self, log: &LoadedLog) {
        append_text(&self.buffer, &self.tags, &log.text, self.colorize);
        cap_lines(&self.buffer, MAX_LINES);
        self.apply_wrap_indent();
        self.offset = log.offset;
    }

    fn follow(&self) {
        let adjustment = self.scrolled.vadjustment();
        let adjustment = adjustment.clone();
        glib::idle_add_local_once(move || {
            adjustment.set_value(adjustment.upper() - adjustment.page_size());
        });
    }

    /// Apply or remove the hanging indent used for wrapped log lines.
    fn apply_wrap_indent(&self) {
        let buffer = &self.buffer;
        let start = buffer.start_iter();
        let end = buffer.end_iter();

        if !self.wrap_indent {
            buffer.remove_tag(&self.tags.wrap_indent, &start, &end);
            return;
        }

        let layout = self.text_view.create_pango_layout(Some("00:00:00 "));
        let width = layout.pixel_size().0.max(0);

        self.tags.wrap_indent.set_left_margin(0);
        self.tags.wrap_indent.set_indent(-width);
        buffer.apply_tag(&self.tags.wrap_indent, &start, &end);
    }

    fn at_bottom(&self) -> bool {
        let adjustment = self.scrolled.vadjustment();
        adjustment.value() + adjustment.page_size() >= adjustment.upper() - 1.0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Level {
    Info,
    Debug,
    Warn,
    Error,
    Fatal,
}

struct LogTags {
    timestamp: gtk::TextTag,
    thread: gtk::TextTag,
    debug: gtk::TextTag,
    warn: gtk::TextTag,
    error: gtk::TextTag,
    fatal: gtk::TextTag,
    stack: gtk::TextTag,
    wrap_indent: gtk::TextTag,
}

impl LogTags {
    fn new(buffer: &gtk::TextBuffer) -> Self {
        let tag = |buffer: &gtk::TextBuffer| {
            buffer
                .create_tag(None, &[])
                .expect("failed to create a log text tag")
        };

        let timestamp = tag(buffer);
        let thread = tag(buffer);
        let debug = tag(buffer);
        let warn = tag(buffer);
        warn.set_weight(600);
        let error = tag(buffer);
        error.set_weight(600);
        let fatal = tag(buffer);
        fatal.set_weight(700);
        let stack = tag(buffer);
        stack.set_style(gtk::pango::Style::Italic);
        let wrap_indent = tag(buffer);
        // The coloured level tags default to priority 0; give the layout tag a
        // higher priority so its negative indent is not overridden.
        wrap_indent.set_priority(1000);

        let tags = Self {
            timestamp,
            thread,
            debug,
            warn,
            error,
            fatal,
            stack,
            wrap_indent,
        };
        tags.apply_palette(adw::StyleManager::default().is_dark());
        tags
    }

    /// Pick readable colours for the current light or dark appearance.
    fn apply_palette(&self, dark: bool) {
        let (timestamp, thread, debug, warn, error, fatal_bg) = if dark {
            (
                "#9a9996", "#c0bfbc", "#57e389", "#ffa348", "#ff7b72", "#c01c28",
            )
        } else {
            (
                "#77767b", "#5e5c64", "#26a269", "#e66100", "#c01c28", "#a51d2d",
            )
        };

        self.timestamp.set_foreground(Some(timestamp));
        self.thread.set_foreground(Some(thread));
        self.debug.set_foreground(Some(debug));
        self.warn.set_foreground(Some(warn));
        self.error.set_foreground(Some(error));

        self.fatal.set_foreground(Some("#ffffff"));
        self.fatal.set_background(Some(fatal_bg));

        self.stack.set_foreground(Some(timestamp));
    }

    fn for_level(&self, level: Level) -> Option<&gtk::TextTag> {
        match level {
            Level::Info => None,
            Level::Debug => Some(&self.debug),
            Level::Warn => Some(&self.warn),
            Level::Error => Some(&self.error),
            Level::Fatal => Some(&self.fatal),
        }
    }
}

struct LogPrefix<'a> {
    timestamp: &'a str,
    thread: &'a str,
    level_name: &'a str,
    level: Level,
    message: &'a str,
}

fn parse_prefix(line: &str) -> Option<LogPrefix<'_>> {
    let rest = line.strip_prefix('[')?;
    let (timestamp, rest) = rest.split_once("] [")?;
    let (thread_level, message) = rest.split_once("]: ")?;
    let (thread, level_name) = thread_level.rsplit_once('/')?;

    let level = match level_name {
        "TRACE" | "DEBUG" => Level::Debug,
        "WARN" | "WARNING" => Level::Warn,
        "ERROR" | "SEVERE" => Level::Error,
        "FATAL" => Level::Fatal,
        _ => Level::Info,
    };

    Some(LogPrefix {
        timestamp,
        thread,
        level_name,
        level,
        message,
    })
}

fn wrap_mode(wrap: bool) -> gtk::WrapMode {
    if wrap {
        gtk::WrapMode::WordChar
    } else {
        gtk::WrapMode::None
    }
}

/// Append log text, colouring timestamps, thread names, levels and stack traces.
fn append_text(buffer: &gtk::TextBuffer, tags: &LogTags, text: &str, colorize: bool) {
    let mut current = Level::Info;

    for line in text.lines() {
        let mut end = buffer.end_iter();

        if !colorize {
            buffer.insert(&mut end, line);
            buffer.insert(&mut end, "\n");
            continue;
        }

        if let Some(prefix) = parse_prefix(line) {
            current = prefix.level;

            buffer.insert_with_tags(&mut end, prefix.timestamp, &[&tags.timestamp]);
            buffer.insert(&mut end, " ");
            buffer.insert_with_tags(&mut end, "[", &[&tags.thread]);
            buffer.insert_with_tags(&mut end, prefix.thread, &[&tags.thread]);
            buffer.insert_with_tags(&mut end, "/", &[&tags.thread]);

            if let Some(tag) = tags.for_level(prefix.level) {
                buffer.insert_with_tags(&mut end, prefix.level_name, &[tag]);
            } else {
                buffer.insert(&mut end, prefix.level_name);
            }

            buffer.insert_with_tags(&mut end, "]: ", &[&tags.thread]);
            insert_message(buffer, tags, &mut end, prefix.message, prefix.level);
        } else {
            let trimmed = line.trim_start();

            if trimmed.starts_with("at ") || line.starts_with('\t') {
                buffer.insert_with_tags(&mut end, line, &[&tags.stack]);
            } else if line.contains("Exception")
                || trimmed.starts_with("Caused by:")
                || trimmed.starts_with("... ")
            {
                buffer.insert_with_tags(&mut end, line, &[&tags.error]);
            } else if let Some(tag) = tags.for_level(current) {
                buffer.insert_with_tags(&mut end, line, &[tag]);
            } else {
                buffer.insert(&mut end, line);
            }
        }

        buffer.insert(&mut end, "\n");
    }
}

fn insert_message(
    buffer: &gtk::TextBuffer,
    tags: &LogTags,
    end: &mut gtk::TextIter,
    message: &str,
    level: Level,
) {
    let tag = if message.contains("Exception") || message.trim_start().starts_with("Caused by:") {
        Some(&tags.error)
    } else {
        tags.for_level(level)
    };

    if let Some(tag) = tag {
        buffer.insert_with_tags(end, message, &[tag]);
    } else {
        buffer.insert(end, message);
    }
}

fn cap_lines(buffer: &gtk::TextBuffer, max_lines: usize) {
    let lines = buffer.line_count();
    if lines <= max_lines as i32 {
        return;
    }

    let excess = lines - max_lines as i32;
    let mut start = buffer.start_iter();
    let mut end = buffer.start_iter();
    end.forward_lines(excess);
    buffer.delete(&mut start, &mut end);
}

/// Read the log file, either from the beginning (bounded window) or from the
/// last consumed offset. Returns only complete lines.
fn read_log(path: &Path, offset: u64) -> Result<LoadedLog, String> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path).map_err(|err| err.to_string())?;
    let len = file.metadata().map_err(|err| err.to_string())?.len();

    let (start, full) = if offset == 0 || len < offset {
        (len.saturating_sub(MAX_BYTES), true)
    } else {
        (offset, false)
    };

    if !full && start == len {
        return Ok(LoadedLog {
            text: String::new(),
            offset: len,
            full: false,
            remaining: false,
        });
    }

    file.seek(SeekFrom::Start(start))
        .map_err(|err| err.to_string())?;

    let mut bytes = Vec::new();
    file.take(len - start)
        .read_to_end(&mut bytes)
        .map_err(|err| err.to_string())?;

    // Drop a partially written last line; it is read on the next pass.
    let complete_len = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |index| index + 1);
    bytes.truncate(complete_len);

    let mut text = String::from_utf8_lossy(&bytes).into_owned();

    if full {
        // Start at a line boundary when the window does not begin at byte 0.
        if start > 0
            && let Some(index) = text.find('\n')
        {
            text.drain(..=index);
        }

        let lines: Vec<&str> = text.lines().collect();
        if lines.len() > MAX_LINES {
            text = lines[lines.len() - MAX_LINES..].join("\n");
            text.push('\n');
        }
    }

    let consumed = start + complete_len as u64;

    Ok(LoadedLog {
        text,
        offset: consumed,
        full,
        remaining: consumed < len,
    })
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

            #[local_ref]
            scrolled -> gtk::ScrolledWindow {
                set_vexpand: true,
                set_hexpand: true,

                #[local_ref]
                text_view -> gtk::TextView {
                    set_editable: false,
                    set_cursor_visible: false,
                    set_monospace: true,
                    set_top_margin: 8,
                    set_bottom_margin: 8,
                    set_left_margin: 12,
                    set_right_margin: 12,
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
        let text_view = gtk::TextView::new();
        text_view.set_buffer(Some(&buffer));
        let scrolled = gtk::ScrolledWindow::new();
        let tags = LogTags::new(&buffer);

        let colorize = init.config.read().log_colorize;
        let always_scroll = init.config.read().log_always_scroll;
        let wrap_indent = init.config.read().log_wrap_indent;
        text_view.set_wrap_mode(wrap_mode(init.config.read().log_word_wrap));

        init.config
            .subscribe(sender.input_sender(), |_| LogsInput::SettingsChanged);

        // Pause/Break pauses the always-scrolling view. The controller lives on
        // the window so it works regardless of which child has focus, and only
        // reacts while this page is actually visible.
        {
            let controller = gtk::EventControllerKey::new();
            controller.set_propagation_phase(gtk::PropagationPhase::Capture);
            let sender_keys = sender.clone();
            let page = root.clone().downgrade();
            controller.connect_key_pressed(move |_, key, _, _| {
                let visible = page.upgrade().is_some_and(|page| page.is_mapped());

                if visible && matches!(key, gtk::gdk::Key::Pause | gtk::gdk::Key::Break) {
                    sender_keys.input(LogsInput::TogglePause);
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });

            let added = std::rc::Rc::new(std::cell::Cell::new(false));
            root.connect_map(move |root| {
                if added.get() {
                    return;
                }

                if let Some(window) = root
                    .root()
                    .and_then(|root| root.downcast::<gtk::Window>().ok())
                {
                    window.add_controller(controller.clone());
                    added.set(true);
                }
            });
        }

        // Keep the level colours readable when the system switches appearance.
        {
            let palette_tags = LogTags::new(&buffer);
            adw::StyleManager::default().connect_dark_notify(move |manager| {
                palette_tags.apply_palette(manager.is_dark());
            });
        }

        let model = LogsPage {
            config: init.config,
            instances: init.instances,
            current: None,
            buffer,
            text_view,
            scrolled,
            tags,
            colorize,
            wrap_indent,
            always_scroll,
            paused: false,
            monitor: None,
            reload_pending: Arc::new(AtomicBool::new(false)),
            offset: 0,
            request_id: 0,
            busy: false,
        };

        let scrolled = &model.scrolled;
        let text_view = &model.text_view;
        let widgets = view_output!();

        model.apply_wrap_indent();

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match msg {
            LogsInput::SetCurrentInstance(id) => {
                self.current = Some(id);
                self.buffer.set_text("");
                self.offset = 0;
                self.paused = false;
                self.watch(&sender);
                self.reload(&sender, true);
            }
            LogsInput::Refresh => {
                self.reload(&sender, true);
            }
            LogsInput::QueueReload => {
                self.queue_reload(&sender);
            }
            LogsInput::SettingsChanged => {
                let (wrap, colorize, always_scroll, wrap_indent) = {
                    let config = self.config.read();
                    (
                        config.log_word_wrap,
                        config.log_colorize,
                        config.log_always_scroll,
                        config.log_wrap_indent,
                    )
                };

                self.text_view.set_wrap_mode(wrap_mode(wrap));
                self.wrap_indent = wrap_indent;
                self.apply_wrap_indent();

                let always_scroll_changed = always_scroll != self.always_scroll;
                self.always_scroll = always_scroll;

                if !always_scroll {
                    self.paused = false;
                } else if always_scroll_changed && !self.paused {
                    self.follow();
                }

                if colorize != self.colorize {
                    self.colorize = colorize;
                    self.reload(&sender, true);
                }
            }
            LogsInput::TogglePause => {
                if !self.always_scroll {
                    return;
                }

                self.paused = !self.paused;

                if self.paused {
                    let _ = sender.output(LogsOutput::ShowToast(t!(
                        "instance-logs-paused",
                        "Log auto-scroll paused (press Pause/Break to resume)"
                    )));
                } else {
                    self.follow();
                    let _ = sender.output(LogsOutput::ShowToast(t!(
                        "instance-logs-resumed",
                        "Log auto-scroll resumed"
                    )));
                }
            }
        }
    }

    fn update_cmd(
        &mut self,
        msg: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match msg {
            LogsCmdOutput::DebounceElapsed => {
                if self.busy {
                    // A previous read is still running; check again shortly.
                    self.queue_reload(&sender);
                } else {
                    self.reload(&sender, false);
                }
            }
            LogsCmdOutput::Loaded { request_id, result } => {
                self.busy = false;

                if request_id != self.request_id {
                    return;
                }

                let follow = if self.buffer.char_count() == 0 {
                    true
                } else if self.always_scroll {
                    !self.paused
                } else {
                    self.at_bottom()
                };

                match result {
                    Ok(log) if log.full || !log.text.is_empty() => {
                        if log.full {
                            self.apply_full(&log);

                            if self.buffer.char_count() == 0 {
                                self.buffer.set_text(&t!(
                                    "instance-logs-empty",
                                    "No log yet. Launch this instance once and the log will appear here."
                                ));
                            }
                        } else {
                            self.apply_incremental(&log);
                        }

                        if follow {
                            self.follow();
                        }

                        if log.remaining {
                            self.queue_reload(&sender);
                        }
                    }
                    Ok(log) => {
                        self.offset = log.offset;

                        if self.buffer.char_count() == 0 {
                            self.buffer.set_text(&t!(
                                "instance-logs-empty",
                                "No log yet. Launch this instance once and the log will appear here."
                            ));
                        }
                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_prefix_reads_timestamp_thread_and_level() {
        let prefix = parse_prefix("[12:34:56] [Render thread/WARN]: something odd").unwrap();

        assert_eq!(prefix.timestamp, "12:34:56");
        assert_eq!(prefix.thread, "Render thread");
        assert_eq!(prefix.level_name, "WARN");
        assert_eq!(prefix.level, Level::Warn);
        assert_eq!(prefix.message, "something odd");
    }

    #[test]
    fn test_parse_prefix_levels() {
        assert_eq!(
            parse_prefix("[00:00:00] [main/DEBUG]: x").unwrap().level,
            Level::Debug
        );
        assert_eq!(
            parse_prefix("[00:00:00] [main/ERROR]: x").unwrap().level,
            Level::Error
        );
        assert_eq!(
            parse_prefix("[00:00:00] [main/INFO]: x").unwrap().level,
            Level::Info
        );
    }

    #[test]
    fn test_parse_prefix_rejects_continuation_lines() {
        assert!(parse_prefix("\tat com.example.Thing.method(Thing.java:1)").is_none());
        assert!(parse_prefix("Caused by: java.lang.RuntimeException").is_none());
    }

    #[test]
    fn test_read_log_tail_drops_partial_line() {
        let temp =
            craftport_common::fs::TempDirGuard::create_in_temp("log_tail").expect("temp dir");
        let path = temp.path().join("latest.log");
        std::fs::write(&path, "one\ntwo\nthree").expect("write log");

        let log = read_log(&path, 0).unwrap();

        assert_eq!(log.text, "one\ntwo\n");
        assert!(log.full);
    }

    #[test]
    fn test_read_log_incremental_from_offset() {
        let temp = craftport_common::fs::TempDirGuard::create_in_temp("log_incremental")
            .expect("temp dir");
        let path = temp.path().join("latest.log");
        std::fs::write(&path, "one\ntwo\n").expect("write log");

        let first = read_log(&path, 0).unwrap();
        assert_eq!(first.offset, 8);

        std::fs::write(&path, "one\ntwo\nthree\n").expect("append log");
        let second = read_log(&path, first.offset).unwrap();

        assert_eq!(second.text, "three\n");
        assert!(!second.full);
        assert_eq!(second.offset, 14);
    }
}
