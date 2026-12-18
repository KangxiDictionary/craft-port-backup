// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Generic folder browser for instance data: resource packs, shader packs,
//! schematics and worlds.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craftport_core::Instance;
use craftport_core::manager::InstanceManager;
use gtk::gio;
use libadwaita::prelude::*;
use relm4::{ComponentParts, SharedState, prelude::*};
use tracing::{error, warn};

use crate::drag_drop::DropHint;
use crate::icons::PageIcon;
use crate::pages::LoadState;
use crate::t;

const DISABLED_SUFFIX: &str = ".disabled";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilesKind {
    ResourcePacks,
    ShaderPacks,
    Schematics,
    Worlds,
}

impl FilesKind {
    fn title(self) -> String {
        match self {
            Self::ResourcePacks => t!("instance-tab-resource-packs", "Resource Packs"),
            Self::ShaderPacks => t!("instance-tab-shader-packs", "Shader Packs"),
            Self::Schematics => t!("instance-tab-schematics", "Schematics"),
            Self::Worlds => t!("instance-tab-worlds", "Worlds"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::ResourcePacks => PageIcon::ResourcePacks.name(),
            Self::ShaderPacks => PageIcon::ShaderPacks.name(),
            Self::Schematics => "x-office-drawing-symbolic",
            Self::Worlds => "applications-games-symbolic",
        }
    }

    pub(crate) fn directory(self, instance: &Instance) -> PathBuf {
        match self {
            Self::ResourcePacks => instance.resourcepacks_dir(),
            Self::ShaderPacks => instance.shaderpacks_dir(),
            Self::Schematics => instance.schematics_dir(),
            Self::Worlds => instance.saves_dir(),
        }
    }

    /// Packs can be enabled and disabled by renaming them.
    fn supports_toggle(self) -> bool {
        matches!(self, Self::ResourcePacks | Self::ShaderPacks)
    }

    fn is_worlds(self) -> bool {
        self == Self::Worlds
    }

    fn accepts_file(self, path: &Path) -> bool {
        let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
            return false;
        };
        let ext = ext.to_ascii_lowercase();

        match self {
            Self::ResourcePacks | Self::ShaderPacks | Self::Worlds => ext == "zip",
            Self::Schematics => matches!(ext.as_str(), "litematic" | "schematic" | "schem" | "nbt"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ResourcePacks => "resourcepacks",
            Self::ShaderPacks => "shaderpacks",
            Self::Schematics => "schematics",
            Self::Worlds => "worlds",
        }
    }

    pub fn title_label(self) -> String {
        self.title()
    }

    pub fn icon_name(self) -> &'static str {
        self.icon()
    }

    pub(crate) fn drop_hint(self) -> DropHint {
        let (title, detail) = match self {
            Self::ResourcePacks => (
                t!(
                    "instance-drop-resourcepacks-title",
                    "Drop resource packs here"
                ),
                t!(
                    "instance-drop-resourcepacks-detail",
                    "Release to add files to the Resource Packs folder. .zip files are detected automatically."
                ),
            ),
            Self::ShaderPacks => (
                t!("instance-drop-shaderpacks-title", "Drop shader packs here"),
                t!(
                    "instance-drop-shaderpacks-detail",
                    "Release to add files to the Shader Packs folder. .zip files are detected automatically."
                ),
            ),
            Self::Worlds => (
                t!("instance-drop-worlds-title", "Drop world archives here"),
                t!(
                    "instance-drop-worlds-detail",
                    "Release to extract .zip world archives into the Saves folder."
                ),
            ),
            Self::Schematics => (
                t!("instance-drop-schematics-title", "Drop schematics here"),
                t!(
                    "instance-drop-schematics-detail",
                    "Release to add .litematic, .schematic, .schem, or .nbt files to this instance."
                ),
            ),
        };

        DropHint::new(self.icon_name(), title, detail)
    }

    fn empty_title(self) -> String {
        match self {
            Self::ResourcePacks => t!(
                "instance-files-empty-resourcepacks-title",
                "No resource packs yet"
            ),
            Self::ShaderPacks => t!(
                "instance-files-empty-shaderpacks-title",
                "No shader packs yet"
            ),
            Self::Worlds => t!("instance-files-empty-worlds-title", "No worlds yet"),
            Self::Schematics => t!("instance-files-empty-schematics-title", "No schematics yet"),
        }
    }

    fn empty_description(self) -> String {
        match self {
            Self::ResourcePacks => t!(
                "instance-files-empty-resourcepacks-description",
                "Downloaded resource packs appear here; you can also drop files into the resourcepacks folder."
            ),
            Self::ShaderPacks => t!(
                "instance-files-empty-shaderpacks-description",
                "Shader packs appear here. Install a shader loader such as Iris to use them."
            ),
            Self::Worlds => t!(
                "instance-files-empty-worlds-description",
                "Single-player worlds appear here after you create one in the game."
            ),
            Self::Schematics => t!(
                "instance-files-empty-schematics-description",
                "Schematic files appear here; save them from a mod such as Litematica."
            ),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FileEntry {
    /// Name on disk, including the disabled suffix.
    file_name: String,
    path: PathBuf,
    is_dir: bool,
    enabled: bool,
    size: u64,
    modified: Option<u64>,
}

impl FileEntry {
    fn display_name(&self) -> &str {
        self.file_name
            .strip_suffix(DISABLED_SUFFIX)
            .unwrap_or(&self.file_name)
    }
}

pub struct FilesPage {
    instances: Arc<SharedState<InstanceManager>>,
    kind: FilesKind,
    game_running: Arc<SharedState<bool>>,
    current: Option<String>,
    group: adw::PreferencesGroup,
    rows: Vec<adw::ActionRow>,
    entries: Vec<FileEntry>,
    dir_exists: bool,
    state: LoadState,
    monitor: Option<gio::FileMonitor>,
    request_id: u64,
}

pub struct FilesInit {
    pub instances: Arc<SharedState<InstanceManager>>,
    pub kind: FilesKind,
    pub game_running: Arc<SharedState<bool>>,
}

#[derive(Debug)]
pub enum FilesInput {
    SetInstance(String),
    Reload,
    Toggle {
        file_name: String,
        enabled: bool,
    },
    /// Toggle after the user confirmed it while the game is running.
    ConfirmToggle {
        file_name: String,
        enabled: bool,
    },
    Reveal(String),
    RequestDelete(String),
    RequestDeleteFolder,
    ConfirmDelete(PathBuf),
    ConfirmDeleteFolder,
    /// Import files dropped on this page.
    DropFiles(Vec<PathBuf>),
    /// Import dropped files after confirmation.
    ConfirmDropFiles(Vec<PathBuf>),
    Refresh,
}

#[derive(Debug)]
pub enum FilesOutput {
    ShowToast(String),
}

#[derive(Debug)]
pub enum FilesCmdOutput {
    Loaded {
        request_id: u64,
        result: Result<Vec<FileEntry>, String>,
    },
}

impl FilesPage {
    fn add_dropped_files(&mut self, paths: Vec<PathBuf>, sender: &ComponentSender<Self>) {
        let Some(dir) = self.directory() else {
            return;
        };

        if let Err(err) = fs::create_dir_all(&dir) {
            let _ = sender.output(FilesOutput::ShowToast(t!(
                "instance-files-drop-error",
                "Failed to add files: {err}",
                err = err
            )));
            return;
        }

        let mut added = 0usize;
        let mut failed = 0usize;

        for path in paths {
            let result = if self.kind.is_worlds() {
                extract_world(&dir, &path)
            } else {
                copy_into_directory(&dir, &path)
            };

            match result {
                Ok(()) => added += 1,
                Err(err) => {
                    warn!("Failed to add '{}': {err}", path.display());
                    failed += 1;
                }
            }
        }

        self.reload(sender);

        let message = if failed == 0 {
            t!(
                "instance-files-drop-added",
                "Added {count} files",
                count = added
            )
        } else {
            t!(
                "instance-files-drop-partial",
                "Added {count} files, {failed} failed",
                count = added,
                failed = failed
            )
        };
        let _ = sender.output(FilesOutput::ShowToast(message));
    }

    fn directory(&self) -> Option<PathBuf> {
        let id = self.current.as_deref()?;
        self.instances
            .read()
            .instance(id)
            .map(|instance| self.kind.directory(instance))
    }

    fn reload(&mut self, sender: &ComponentSender<Self>) {
        self.request_id = self.request_id.wrapping_add(1);
        let request_id = self.request_id;
        let Some(dir) = self.directory() else {
            return;
        };
        let kind = self.kind;

        self.state = LoadState::Loading;
        sender.oneshot_command(async move {
            let result = relm4::tokio::task::spawn_blocking(move || {
                read_entries(&dir, kind).map_err(|err| err.to_string())
            })
            .await
            .unwrap_or_else(|err| Err(err.to_string()));

            FilesCmdOutput::Loaded { request_id, result }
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
                sender.input(FilesInput::Reload);
            });
            self.monitor = Some(monitor);
        }
    }

    fn row(&self, entry: &FileEntry, sender: &ComponentSender<Self>) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(entry.display_name())
            .subtitle(self.subtitle(entry))
            .build();
        row.set_activatable(false);

        if !entry.enabled {
            row.add_css_class("dim-label");
        }

        row.add_prefix(&gtk::Image::from_icon_name(if entry.is_dir {
            "folder-symbolic"
        } else {
            "package-x-generic-symbolic"
        }));

        if self.kind.supports_toggle() {
            let switch = gtk::Switch::builder()
                .active(entry.enabled)
                .valign(gtk::Align::Center)
                .build();
            switch.connect_state_set({
                let sender = sender.clone();
                let file_name = entry.file_name.clone();
                move |_, enabled| {
                    sender.input(FilesInput::Toggle {
                        file_name: file_name.clone(),
                        enabled,
                    });
                    gtk::glib::Propagation::Proceed
                }
            });
            row.add_suffix(&switch);
        }

        let reveal = gtk::Button::builder()
            .icon_name("folder-symbolic")
            .tooltip_text(if entry.is_dir {
                t!("instance-files-open-folder", "Open Folder")
            } else {
                t!("instance-files-reveal", "Show in Files")
            })
            .css_classes(["flat"])
            .valign(gtk::Align::Center)
            .build();
        reveal.connect_clicked({
            let sender = sender.clone();
            let path = entry.path.clone();
            let is_dir = entry.is_dir;
            move |_| {
                let target = if is_dir {
                    path.clone()
                } else {
                    path.parent().unwrap_or(&path).to_path_buf()
                };

                sender.input(FilesInput::Reveal(target.display().to_string()));
            }
        });
        row.add_suffix(&reveal);

        let delete = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text(t!("instance-files-delete", "Delete"))
            .css_classes(["flat"])
            .valign(gtk::Align::Center)
            .build();
        delete.connect_clicked({
            let sender = sender.clone();
            let file_name = entry.file_name.clone();
            move |_| sender.input(FilesInput::RequestDelete(file_name.clone()))
        });
        row.add_suffix(&delete);

        row
    }

    fn can_delete_folder(&self) -> bool {
        matches!(self.state, LoadState::Ready) && self.entries.is_empty() && self.dir_exists
    }

    fn toggle_file(&mut self, file_name: &str, enabled: bool, sender: &ComponentSender<Self>) {
        let Some(dir) = self.directory() else {
            return;
        };

        let target = if enabled {
            file_name
                .strip_suffix(DISABLED_SUFFIX)
                .map(str::to_string)
                .unwrap_or_else(|| file_name.to_string())
        } else {
            format!("{file_name}{DISABLED_SUFFIX}")
        };

        if let Err(err) = fs::rename(dir.join(file_name), dir.join(&target)) {
            let _ = sender.output(FilesOutput::ShowToast(t!(
                "instance-files-error-rename",
                "Failed to rename the file: {err}",
                err = err
            )));
        }

        self.reload(sender);
    }

    fn subtitle(&self, entry: &FileEntry) -> String {
        if self.kind.is_worlds() {
            return entry
                .modified
                .and_then(format_timestamp)
                .unwrap_or_default();
        }

        let mut parts = Vec::new();
        if self.kind.supports_toggle() {
            parts.push(if entry.enabled {
                t!("instance-files-enabled", "Enabled")
            } else {
                t!("instance-files-disabled", "Disabled")
            });
        }
        if !entry.is_dir {
            parts.push(format_size(entry.size));
        }
        parts.join(" · ")
    }

    fn rebuild(&mut self, sender: &ComponentSender<Self>) {
        let rows: Vec<adw::ActionRow> = self
            .entries
            .iter()
            .map(|entry| self.row(entry, sender))
            .collect();

        for row in self.rows.drain(..) {
            self.group.remove(&row);
        }

        for row in &rows {
            self.group.add(row);
        }

        self.rows = rows;
    }
}

#[relm4::component(pub)]
impl Component for FilesPage {
    type Init = FilesInit;
    type Output = FilesOutput;
    type Input = FilesInput;
    type CommandOutput = FilesCmdOutput;

    view! {
        #[root]
        gtk::Box {
            set_orientation: gtk::Orientation::Vertical,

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
                    #[watch]
                    set_icon_name: Some(model.kind.icon()),
                    #[watch]
                    set_title: &model.kind.empty_title(),
                    #[watch]
                    set_description: Some(&model.kind.empty_description()),

                    #[wrap(Some)]
                    set_child = &gtk::Button {
                        add_css_class: "destructive-action",
                        set_halign: gtk::Align::Center,
                        #[watch]
                        set_visible: model.can_delete_folder(),
                        #[watch]
                        set_label: &t!("instance-files-delete-folder", "Delete Empty Folder"),
                        connect_clicked => FilesInput::RequestDeleteFolder,
                    },
                },

                add_named[Some("list")] = &adw::PreferencesPage {
                    adw::PreferencesGroup {
                        set_margin_top: 12,
                        set_margin_bottom: 24,

                        #[local_ref]
                        group -> adw::PreferencesGroup {},
                    },
                },

                #[watch]
                set_visible_child_name: match model.state {
                    LoadState::Idle | LoadState::Loading => "loading",
                    LoadState::Error(_) => "empty",
                    LoadState::Ready if model.entries.is_empty() => "empty",
                    LoadState::Ready => "list",
                },
            },
        },
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        _sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let group = adw::PreferencesGroup::new();

        let model = FilesPage {
            instances: init.instances,
            kind: init.kind,
            game_running: init.game_running,
            current: None,
            group,
            rows: Vec::new(),
            entries: Vec::new(),
            dir_exists: false,
            state: LoadState::Idle,
            monitor: None,
            request_id: 0,
        };

        let group = &model.group;
        let widgets = view_output!();

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match msg {
            FilesInput::SetInstance(id) => {
                self.current = Some(id);
                self.monitor = None;
                self.watch(&sender);
                self.reload(&sender);
            }
            FilesInput::Reload => {
                self.reload(&sender);
            }
            FilesInput::Toggle { file_name, enabled } => {
                if *self.game_running.read() {
                    let heading = t!("instance-files-running-title", "The game is running");
                    let body = t!(
                        "instance-files-running-body",
                        "Changing files while Minecraft is running can crash the game. Continue anyway?"
                    );
                    let cancel = t!("instance-files-running-cancel", "Cancel");
                    let confirm = t!("instance-files-running-confirm", "Continue");
                    let dialog = relm4::adw::AlertDialog::new(Some(&heading), Some(&body));
                    dialog.add_responses(&[("cancel", &cancel), ("change", &confirm)]);
                    dialog.set_close_response("cancel");
                    dialog.set_default_response(Some("cancel"));

                    let sender = sender.clone();
                    dialog.choose(
                        None::<&gtk::Widget>,
                        None::<&gio::Cancellable>,
                        move |response| {
                            if response == "change" {
                                sender.input(FilesInput::ConfirmToggle {
                                    file_name: file_name.clone(),
                                    enabled,
                                });
                            }
                        },
                    );
                } else {
                    self.toggle_file(&file_name, enabled, &sender);
                }
            }
            FilesInput::ConfirmToggle { file_name, enabled } => {
                self.toggle_file(&file_name, enabled, &sender);
            }
            FilesInput::Reveal(path) => {
                if let Err(err) = crate::open::open_directory(&PathBuf::from(path)) {
                    let _ = sender.output(FilesOutput::ShowToast(err));
                }
            }
            FilesInput::RequestDelete(file_name) => {
                let Some(dir) = self.directory() else {
                    return;
                };
                let path = dir.join(&file_name);

                let heading = t!(
                    "instance-files-delete-title",
                    "Delete “{name}”?",
                    name = file_name
                );
                let body = if *self.game_running.read() {
                    format!(
                        "{}\n\n{}",
                        t!(
                            "instance-files-delete-body",
                            "This permanently deletes the file from the instance."
                        ),
                        t!(
                            "instance-files-delete-running-warning",
                            "Minecraft is running; deleting files now may crash it."
                        )
                    )
                } else {
                    t!(
                        "instance-files-delete-body",
                        "This permanently deletes the file from the instance."
                    )
                };
                let cancel = t!("instance-files-delete-cancel", "Cancel");
                let confirm = t!("instance-files-delete-confirm", "Delete");

                let dialog = relm4::adw::AlertDialog::new(Some(&heading), Some(&body));
                dialog.add_responses(&[("cancel", &cancel), ("delete", &confirm)]);
                dialog.set_close_response("cancel");
                dialog.set_default_response(Some("cancel"));

                let sender = sender.clone();
                dialog.choose(
                    None::<&gtk::Widget>,
                    None::<&gio::Cancellable>,
                    move |response| {
                        if response == "delete" {
                            sender.input(FilesInput::ConfirmDelete(path.clone()));
                        }
                    },
                );
            }
            FilesInput::ConfirmDelete(path) => {
                let result = if path.is_dir() {
                    fs::remove_dir_all(&path)
                } else {
                    fs::remove_file(&path)
                };

                if let Err(err) = result {
                    error!("Failed to delete {}: {err}", path.display());
                    let _ = sender.output(FilesOutput::ShowToast(t!(
                        "instance-files-error-delete",
                        "Failed to delete the file: {err}",
                        err = err
                    )));
                }
                self.reload(&sender);
            }
            FilesInput::RequestDeleteFolder => {
                let Some(dir) = self.directory() else {
                    return;
                };

                if !dir.is_dir() {
                    return;
                }

                let heading = t!("instance-files-delete-folder-title", "Delete this folder?");
                let body = t!(
                    "instance-files-delete-folder-body",
                    "The “{name}” folder is empty. Deleting it hides this tab from the instance menu.",
                    name = self.kind.title()
                );
                let cancel = t!("instance-files-delete-cancel", "Cancel");
                let confirm = t!("instance-files-delete-folder-confirm", "Delete Folder");

                let dialog = relm4::adw::AlertDialog::new(Some(&heading), Some(&body));
                dialog.add_responses(&[("cancel", &cancel), ("delete", &confirm)]);
                dialog.set_close_response("cancel");
                dialog.set_default_response(Some("cancel"));

                let sender = sender.clone();
                dialog.choose(
                    None::<&gtk::Widget>,
                    None::<&gio::Cancellable>,
                    move |response| {
                        if response == "delete" {
                            sender.input(FilesInput::ConfirmDeleteFolder);
                        }
                    },
                );
            }
            FilesInput::ConfirmDeleteFolder => {
                let Some(dir) = self.directory() else {
                    return;
                };

                if let Err(err) = fs::remove_dir(&dir) {
                    error!("Failed to delete folder {}: {err}", dir.display());
                    let _ = sender.output(FilesOutput::ShowToast(t!(
                        "instance-files-error-delete-folder",
                        "Failed to delete the folder: {err}",
                        err = err
                    )));
                }

                self.reload(&sender);
            }
            FilesInput::ConfirmDropFiles(paths) => {
                self.add_dropped_files(paths, &sender);
            }
            FilesInput::DropFiles(paths) => {
                let (accepted, rejected): (Vec<PathBuf>, Vec<PathBuf>) = paths
                    .into_iter()
                    .partition(|path| self.kind.accepts_file(path));

                if rejected.is_empty() {
                    self.add_dropped_files(accepted, &sender);
                } else {
                    let heading = t!(
                        "instance-files-drop-mismatch-title",
                        "Not a {kind} file",
                        kind = self.kind.title()
                    );
                    let body = t!(
                        "instance-files-drop-mismatch-body",
                        "Some dropped files do not look like {kind}. Add them anyway?",
                        kind = self.kind.title()
                    );
                    let cancel = t!("instance-files-drop-cancel", "Cancel");
                    let confirm = t!("instance-files-drop-confirm", "Add Anyway");
                    let dialog = adw::AlertDialog::new(Some(&heading), Some(&body));
                    dialog.add_responses(&[("cancel", &cancel), ("add", &confirm)]);
                    dialog.set_close_response("cancel");
                    dialog.set_default_response(Some("cancel"));

                    let mut all = accepted;
                    all.extend(rejected);
                    let sender = sender.clone();
                    dialog.choose(
                        None::<&gtk::Widget>,
                        None::<&gtk::gio::Cancellable>,
                        move |response| {
                            if response == "add" {
                                sender.input(FilesInput::ConfirmDropFiles(all.clone()));
                            }
                        },
                    );
                }
            }
            FilesInput::Refresh => {
                self.rebuild(&sender);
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
            FilesCmdOutput::Loaded { request_id, result } => {
                if request_id != self.request_id {
                    return;
                }

                match result {
                    Ok(entries) => {
                        self.entries = entries;
                        self.dir_exists = self.directory().is_some_and(|dir| dir.is_dir());
                        self.state = LoadState::Ready;
                        self.rebuild(&sender);
                    }
                    Err(err) => {
                        warn!("Failed to list instance files: {err}");
                        self.entries.clear();
                        self.dir_exists = false;
                        self.state = LoadState::Error(err);
                        self.rebuild(&sender);
                    }
                }
            }
        }
    }
}

fn unique_file_path(dir: &Path, file_name: &str) -> PathBuf {
    let mut candidate = dir.join(file_name);

    if !candidate.exists() {
        return candidate;
    }

    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(file_name);
    let extension = path.extension().and_then(|ext| ext.to_str());
    let mut index = 2;

    loop {
        let name = match extension {
            Some(extension) => format!("{stem} ({index}).{extension}"),
            None => format!("{stem} ({index})"),
        };
        candidate = dir.join(name);

        if !candidate.exists() {
            return candidate;
        }

        index += 1;
    }
}

fn copy_into_directory(dir: &Path, source: &Path) -> io::Result<()> {
    let Some(file_name) = source.file_name().and_then(|name| name.to_str()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid file name",
        ));
    };

    let destination = unique_file_path(dir, file_name);
    fs::copy(source, destination)?;
    Ok(())
}

fn extract_world(dir: &Path, archive_path: &Path) -> io::Result<()> {
    let stem = archive_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid archive name"))?;
    let destination = unique_file_path(dir, stem);

    fs::create_dir_all(&destination)?;

    let file = fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?;

    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?;

        if entry.is_dir() || entry.is_symlink() {
            continue;
        }

        let Some(relative) = entry.enclosed_name() else {
            continue;
        };

        let output = destination.join(relative);
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut writer = fs::File::create(output)?;
        io::copy(&mut entry, &mut writer)?;
    }

    Ok(())
}

fn read_entries(dir: &Path, kind: FilesKind) -> std::io::Result<Vec<FileEntry>> {
    let read = match fs::read_dir(dir) {
        Ok(read) => read,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };

    let mut entries = Vec::new();

    for entry in read {
        let entry = entry?;
        let Ok(file_name) = entry.file_name().into_string() else {
            continue;
        };
        let path = entry.path();
        let meta = entry.metadata();

        let Ok(meta) = meta else {
            continue;
        };

        if kind.is_worlds() && !meta.is_dir() {
            continue;
        }

        if file_name.starts_with('.') {
            continue;
        }

        entries.push(FileEntry {
            enabled: kind.is_worlds() || !file_name.ends_with(DISABLED_SUFFIX),
            file_name,
            is_dir: meta.is_dir(),
            size: meta.len(),
            modified: meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs()),
            path,
        });
    }

    if kind.is_worlds() {
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.modified));
    } else {
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase()))
        });
    }

    Ok(entries)
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut unit = 0;

    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }

    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

fn format_timestamp(seconds: u64) -> Option<String> {
    let datetime = gtk::glib::DateTime::from_unix_utc(seconds as i64).ok()?;
    datetime
        .to_local()
        .ok()
        .and_then(|local| local.format("%Y-%m-%d %H:%M").ok())
        .map(|formatted| formatted.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_size() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(1024 * 1024 * 3 / 2), "1.5 MB");
    }
}
