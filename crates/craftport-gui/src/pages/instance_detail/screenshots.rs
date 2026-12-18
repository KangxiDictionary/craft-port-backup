// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    cmp::Reverse,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::UNIX_EPOCH,
};

use craftport_core::manager::InstanceManager;
use gtk::{gio, prelude::*};
use relm4::{
    Component, ComponentParts, ComponentSender, RelmWidgetExt, SharedState, adw,
    typed_view::grid::{RelmGridItem, TypedGridView},
};
use tracing::warn;

use crate::{pages::LoadState, t};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenshotItem {
    path: PathBuf,
    name: String,
    modified: u64,
}

pub struct ScreenshotWidgets {
    picture: gtk::Picture,
    name: gtk::Label,
}

impl RelmGridItem for ScreenshotItem {
    type Root = gtk::Box;
    type Widgets = ScreenshotWidgets;

    fn setup(_item: &gtk::ListItem) -> (Self::Root, Self::Widgets) {
        relm4::view! {
            root = gtk::Box {
                set_orientation: gtk::Orientation::Vertical,
                set_spacing: 6,
                set_margin_all: 6,
                add_css_class: "screenshot-card",

                #[name = "picture"]
                gtk::Picture {
                    set_size_request: (240, 140),
                    set_content_fit: gtk::ContentFit::Cover,
                    set_can_shrink: true,
                    add_css_class: "screenshot-thumbnail",
                },

                #[name = "name"]
                gtk::Label {
                    set_max_width_chars: 24,
                    set_ellipsize: gtk::pango::EllipsizeMode::End,
                    set_halign: gtk::Align::Start,
                },
            }
        }

        let widgets = ScreenshotWidgets { picture, name };
        (root, widgets)
    }

    fn bind(&mut self, widgets: &mut Self::Widgets, root: &mut Self::Root) {
        widgets.picture.set_filename(Some(&self.path));
        widgets.name.set_label(&self.name);
        root.set_tooltip_text(Some(&self.path.display().to_string()));
    }

    fn unbind(&mut self, widgets: &mut Self::Widgets, root: &mut Self::Root) {
        widgets.picture.set_filename(None::<&Path>);
        widgets.name.set_label("");
        root.set_tooltip_text(None);
    }
}

fn is_png(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
}

fn scan_screenshots(dir: &Path) -> io::Result<Vec<ScreenshotItem>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };

    let mut screenshots = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_file() || !is_png(&path) {
            continue;
        }

        let metadata = entry.metadata()?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |duration| duration.as_secs());
        let name = path
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());

        screenshots.push(ScreenshotItem {
            path,
            name,
            modified,
        });
    }

    screenshots.sort_by_key(|item| (Reverse(item.modified), item.name.to_ascii_lowercase()));
    Ok(screenshots)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ImportSummary {
    added: usize,
    skipped: usize,
}

fn import_screenshots(dir: &Path, paths: &[PathBuf]) -> io::Result<ImportSummary> {
    fs::create_dir_all(dir)?;
    let mut summary = ImportSummary::default();

    for source in paths {
        if !source.is_file() || !is_png(source) {
            summary.skipped += 1;
            continue;
        }

        let Some(file_name) = source.file_name() else {
            summary.skipped += 1;
            continue;
        };
        let destination = dir.join(file_name);

        // Never overwrite an existing screenshot, including the source itself.
        if destination.exists() {
            summary.skipped += 1;
            continue;
        }

        match fs::copy(source, destination) {
            Ok(_) => summary.added += 1,
            Err(err) => {
                warn!("Failed to import screenshot '{}': {err}", source.display());
                summary.skipped += 1;
            }
        }
    }

    Ok(summary)
}

pub struct ScreenshotsInit {
    pub instances: Arc<SharedState<InstanceManager>>,
}

pub struct ScreenshotsPage {
    instances: Arc<SharedState<InstanceManager>>,
    current: Option<String>,
    grid: TypedGridView<ScreenshotItem, gtk::SingleSelection>,
    state: LoadState,
    monitor: Option<gio::FileMonitor>,
    request_id: u64,
}

#[derive(Debug)]
pub enum ScreenshotsInput {
    SetInstance(String),
    Reload,
    Open(PathBuf),
    OpenFolder,
    DropFiles(Vec<PathBuf>),
}

#[derive(Debug)]
pub enum ScreenshotsOutput {
    ShowToast(String),
}

#[derive(Debug)]
pub enum ScreenshotsCmdOutput {
    Loaded {
        request_id: u64,
        result: Result<Vec<ScreenshotItem>, String>,
    },
    Imported {
        result: Result<ImportSummary, String>,
    },
}

impl ScreenshotsPage {
    fn directory(&self) -> Option<PathBuf> {
        let id = self.current.as_deref()?;
        self.instances
            .read()
            .instance(id)
            .map(|instance| instance.screenshots_dir())
    }

    fn reload(&mut self, sender: &ComponentSender<Self>) {
        self.request_id = self.request_id.wrapping_add(1);
        let request_id = self.request_id;
        let Some(dir) = self.directory() else {
            self.grid.clear();
            self.state = LoadState::Ready;
            return;
        };

        self.state = LoadState::Loading;
        sender.oneshot_command(async move {
            let result = relm4::tokio::task::spawn_blocking(move || {
                scan_screenshots(&dir).map_err(|err| err.to_string())
            })
            .await
            .unwrap_or_else(|err| Err(err.to_string()));

            ScreenshotsCmdOutput::Loaded { request_id, result }
        });
    }

    fn watch(&mut self, sender: &ComponentSender<Self>) {
        let Some(dir) = self.directory() else {
            return;
        };

        let monitor = gio::File::for_path(&dir)
            .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE);

        if let Ok(monitor) = monitor {
            let sender = sender.clone();
            monitor.connect_changed(move |_, _, _, _| {
                sender.input(ScreenshotsInput::Reload);
            });
            self.monitor = Some(monitor);
        }
    }

    fn import_files(&self, paths: Vec<PathBuf>, sender: &ComponentSender<Self>) {
        let Some(dir) = self.directory() else {
            return;
        };

        sender.oneshot_command(async move {
            let result = relm4::tokio::task::spawn_blocking(move || {
                import_screenshots(&dir, &paths).map_err(|err| err.to_string())
            })
            .await
            .unwrap_or_else(|err| Err(err.to_string()));

            ScreenshotsCmdOutput::Imported { result }
        });
    }
}

#[relm4::component(pub)]
impl Component for ScreenshotsPage {
    type Init = ScreenshotsInit;
    type Input = ScreenshotsInput;
    type Output = ScreenshotsOutput;
    type CommandOutput = ScreenshotsCmdOutput;

    view! {
        #[root]
        gtk::Box {
            set_orientation: gtk::Orientation::Vertical,
            set_spacing: 6,

            gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 6,
                set_margin_top: 12,
                set_margin_start: 12,
                set_margin_end: 12,

                gtk::Button {
                    set_tooltip_text: Some(&t!("instance-screenshots-open-folder-tooltip", "Open Screenshots Folder")),
                    connect_clicked => ScreenshotsInput::OpenFolder,
                    adw::ButtonContent {
                        set_icon_name: "folder-symbolic",
                        set_label: &t!("instance-folder-screenshots", "Screenshots"),
                    },
                },

                gtk::Button {
                    set_tooltip_text: Some(&t!("instance-screenshots-refresh-tooltip", "Refresh Screenshots")),
                    connect_clicked => ScreenshotsInput::Reload,
                    adw::ButtonContent {
                        set_icon_name: "view-refresh-symbolic",
                        set_label: &t!("instance-detail-refresh-page", "Refresh"),
                    },
                },
            },

            gtk::Stack {
                set_vexpand: true,
                set_transition_type: gtk::StackTransitionType::Crossfade,

                add_named[Some("loading")] = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_halign: gtk::Align::Center,
                    set_valign: gtk::Align::Center,
                    set_spacing: 12,
                    adw::Spinner { set_width_request: 32, set_height_request: 32 },
                },

                add_named[Some("empty")] = &adw::StatusPage {
                    set_icon_name: Some("image-x-generic-symbolic"),
                    set_title: &t!("instance-screenshots-empty-title", "No screenshots yet"),
                    set_description: Some(&t!(
                        "instance-screenshots-empty-description",
                        "Take screenshots in Minecraft, or drop PNG files here to add them to this instance."
                    )),

                    #[wrap(Some)]
                    set_child = &gtk::Button {
                        add_css_class: "suggested-action",
                        set_halign: gtk::Align::Center,
                        set_label: &t!("instance-screenshots-open-folder", "Open Screenshots Folder"),
                        connect_clicked => ScreenshotsInput::OpenFolder,
                    },
                },

                add_named[Some("error")] = &adw::StatusPage {
                    set_icon_name: Some("dialog-error-symbolic"),
                    set_title: &t!("instance-screenshots-error-title", "Failed to load screenshots"),
                    #[watch]
                    set_description: Some(model.state.error_message()),

                    #[wrap(Some)]
                    set_child = &gtk::Button {
                        set_halign: gtk::Align::Center,
                        set_label: &t!("instance-detail-refresh-page", "Refresh"),
                        connect_clicked => ScreenshotsInput::Reload,
                    },
                },

                add_named[Some("grid")] = &gtk::ScrolledWindow {
                    set_vexpand: true,
                    set_hexpand: true,
                    set_margin_start: 6,
                    set_margin_end: 6,
                    set_margin_bottom: 12,

                    #[local_ref]
                    grid -> gtk::GridView {
                        set_orientation: gtk::Orientation::Vertical,
                        set_min_columns: 2,
                        set_max_columns: 5,
                        set_single_click_activate: true,
                    },
                },

                #[watch]
                set_visible_child_name: match model.state {
                    LoadState::Idle | LoadState::Loading => "loading",
                    LoadState::Error(_) => "error",
                    LoadState::Ready if model.grid.is_empty() => "empty",
                    LoadState::Ready => "grid",
                },
            },
        },
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let grid: TypedGridView<ScreenshotItem, gtk::SingleSelection> = TypedGridView::new();
        let grid_view = grid.view.clone();
        let selection_model = grid.selection_model.clone();
        grid_view.connect_activate({
            let sender = sender.clone();
            move |_, position| {
                let path = selection_model
                    .item(position)
                    .and_then(|object| object.downcast::<gtk::glib::BoxedAnyObject>().ok())
                    .and_then(|boxed| {
                        boxed
                            .try_borrow::<ScreenshotItem>()
                            .ok()
                            .map(|item| item.path.clone())
                    });

                if let Some(path) = path {
                    sender.input(ScreenshotsInput::Open(path));
                }
            }
        });

        let model = Self {
            instances: init.instances,
            current: None,
            grid,
            state: LoadState::Idle,
            monitor: None,
            request_id: 0,
        };

        let grid = &model.grid.view;
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match msg {
            ScreenshotsInput::SetInstance(id) => {
                self.current = Some(id);
                self.monitor = None;
                self.watch(&sender);
                self.reload(&sender);
            }
            ScreenshotsInput::Reload => self.reload(&sender),
            ScreenshotsInput::Open(path) => {
                if let Err(err) = crate::open::open_path(&path) {
                    let _ = sender.output(ScreenshotsOutput::ShowToast(t!(
                        "instance-screenshots-open-error",
                        "Failed to open screenshot: {err}",
                        err = err
                    )));
                }
            }
            ScreenshotsInput::OpenFolder => {
                let Some(dir) = self.directory() else {
                    return;
                };

                let result = fs::create_dir_all(&dir)
                    .map_err(|err| err.to_string())
                    .and_then(|()| crate::open::open_path(&dir));

                if let Err(err) = result {
                    let _ = sender.output(ScreenshotsOutput::ShowToast(t!(
                        "instance-screenshots-open-folder-error",
                        "Failed to open screenshots folder: {err}",
                        err = err
                    )));
                } else {
                    self.watch(&sender);
                }
            }
            ScreenshotsInput::DropFiles(paths) => self.import_files(paths, &sender),
        }
    }

    fn update_cmd(
        &mut self,
        msg: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match msg {
            ScreenshotsCmdOutput::Loaded { request_id, result } => {
                if request_id != self.request_id {
                    return;
                }

                match result {
                    Ok(items) => {
                        self.grid.clear();
                        self.grid.extend_from_iter(items);
                        self.state = LoadState::Ready;
                    }
                    Err(err) => {
                        self.grid.clear();
                        self.state = LoadState::Error(err);
                    }
                }
            }
            ScreenshotsCmdOutput::Imported { result } => {
                match result {
                    Ok(summary) => {
                        let _ = sender.output(ScreenshotsOutput::ShowToast(t!(
                            "instance-screenshots-import-result",
                            "Added {added} screenshots, {skipped} skipped",
                            added = summary.added,
                            skipped = summary.skipped
                        )));
                    }
                    Err(err) => {
                        let _ = sender.output(ScreenshotsOutput::ShowToast(t!(
                            "instance-screenshots-import-error",
                            "Failed to import screenshots: {err}",
                            err = err
                        )));
                    }
                }

                self.watch(&sender);
                self.reload(&sender);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craftport_common::fs::TempDirGuard;
    use std::time::{Duration, SystemTime};

    #[test]
    fn test_scan_screenshots_filters_and_sorts() {
        let temp = TempDirGuard::create_in_temp("screenshots-scan").expect("create temp dir");
        let dir = temp.path();
        fs::write(dir.join("older.png"), b"old").expect("write old screenshot");
        fs::write(dir.join("newer.PNG"), b"new").expect("write new screenshot");
        fs::write(dir.join("notes.txt"), b"ignored").expect("write non-image");
        fs::create_dir(dir.join("directory.png")).expect("create directory with image suffix");

        for (name, seconds) in [("older.png", 100), ("newer.PNG", 200)] {
            let file = fs::OpenOptions::new()
                .write(true)
                .open(dir.join(name))
                .expect("open screenshot timestamp");
            file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
                .expect("set screenshot timestamp");
        }

        let items = scan_screenshots(dir).expect("scan screenshots");
        let names: Vec<&str> = items.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, ["newer", "older"]);
        assert!(items.iter().all(|item| item.path.is_file()));
    }

    #[test]
    fn test_scan_screenshots_missing_directory_is_empty() {
        let temp = TempDirGuard::create_in_temp("screenshots-missing").expect("create temp dir");
        let result =
            scan_screenshots(&temp.path().join("missing")).expect("scan missing directory");
        assert!(result.is_empty());
    }

    #[test]
    fn test_import_screenshots_skips_duplicates_and_unsupported_files() {
        let temp = TempDirGuard::create_in_temp("screenshots-import").expect("create temp dir");
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        fs::create_dir(&source).expect("create source dir");
        fs::write(source.join("one.png"), b"one").expect("write PNG");
        fs::write(source.join("two.PNG"), b"two").expect("write uppercase PNG");
        fs::write(source.join("notes.txt"), b"ignored").expect("write unsupported file");
        fs::create_dir(&destination).expect("create destination dir");
        fs::write(destination.join("one.png"), b"existing").expect("write duplicate");

        let paths = vec![
            source.join("one.png"),
            source.join("two.PNG"),
            source.join("notes.txt"),
            source.clone(),
        ];
        let summary = import_screenshots(&destination, &paths).expect("import screenshots");

        assert_eq!(
            summary,
            ImportSummary {
                added: 1,
                skipped: 3,
            }
        );
        assert_eq!(
            fs::read(destination.join("one.png")).expect("read duplicate"),
            b"existing"
        );
        assert_eq!(
            fs::read(destination.join("two.PNG")).expect("read imported PNG"),
            b"two"
        );
    }
}
