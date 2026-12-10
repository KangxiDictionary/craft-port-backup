// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Review page of the resource installation flow.
//!
//! The browser collects a selection; this page turns it into a concrete plan:
//! it picks a version per resource, resolves required dependencies, lets the
//! user choose the target instance or folder, and finally hands the plan to the
//! install task.
//!
//! Everything stays inside the window (an `AdwNavigationPage` in the installer
//! stack), which is what the GNOME HIG expects for multi-step flows.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use craftport_core::{
    Instance, LauncherConfig, manager::InstanceManager, resources::installed_metadata,
};
use craftport_minecraft::{
    AssetItemData, AssetVersion, Catalog, DependencyResolution, ProjectHost, ProjectType,
    ResolveContext, ResolvedDependency, dependencies, match_best_version,
};
use gtk::prelude::*;
use libadwaita::prelude::*;
use relm4::{Component, ComponentParts, ComponentSender, SharedState, prelude::*};
use tracing::{error, warn};

use crate::{
    i18n::LocalizeError,
    install::{InstallTarget, ResourceInstallItem},
    t,
};

/// Target selection mode of the review page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TargetMode {
    #[default]
    ExistingInstance,
    CustomDirectory,
}

/// One resource under review.
#[derive(Debug, Clone)]
struct ReviewItem {
    item: AssetItemData,
    versions: Vec<AssetVersion>,
    version: Option<AssetVersion>,
    /// Version was chosen by hand instead of auto-matched.
    manual: bool,
}

impl ReviewItem {
    fn new(item: AssetItemData) -> Self {
        Self {
            item,
            versions: Vec::new(),
            version: None,
            manual: false,
        }
    }

    fn version_subtitle(&self, loading: bool) -> String {
        if loading {
            return t!(
                "installer-asset-fetching-versions",
                "Fetching available versions..."
            );
        }

        match &self.version {
            Some(version) => {
                let source = if self.manual {
                    t!("installer-asset-manual-selected", "Manual")
                } else {
                    t!("installer-asset-auto-matched", "Auto-matched")
                };

                format!(
                    "{} · {} · {}",
                    version.version_number,
                    version.release_type.label(),
                    source
                )
            }
            None => t!(
                "installer-asset-no-compatible-version",
                "No compatible version found"
            ),
        }
    }
}

pub struct ReviewInit {
    pub mgr: Arc<SharedState<InstanceManager>>,
    pub config: Arc<SharedState<LauncherConfig>>,
    pub client: reqwest::Client,
    pub cache_dir: PathBuf,
}

#[derive(Debug)]
pub enum ReviewInput {
    /// Open the page with the resources chosen in the browser.
    Open {
        items: Vec<AssetItemData>,
        /// Instance preselected in the browser.
        instance: Option<String>,
    },
    /// A version was picked by hand on the version-select page.
    SetManualVersion {
        index: usize,
        version: Box<AssetVersion>,
    },
    OpenVersionSelect(usize),
    RemoveItem(usize),
    ModeChanged(TargetMode),
    InstanceSelected(usize),
    ChooseCustomDir,
    CustomDirPicked(PathBuf),
    ConfirmInstall,
    BackClicked,
    Refresh,
    /// The instance list changed; keep the drop-down in sync.
    InstancesUpdated,
    /// Install after the user confirmed creating missing folders.
    PerformInstall {
        items: Vec<ResourceInstallItem>,
        target: InstallTarget,
    },
}

#[derive(Debug, Clone)]
pub enum ReviewOutput {
    Back,
    OpenVersionSelect {
        index: usize,
        title: String,
        target_mc_version: Option<String>,
        versions: Vec<AssetVersion>,
    },
    Install {
        items: Vec<ResourceInstallItem>,
        target: InstallTarget,
    },
    ShowToast(String),
}

#[derive(Debug)]
pub enum ReviewCmdOutput {
    VersionsLoaded {
        request_id: u64,
        result: Result<HashMap<String, Vec<AssetVersion>>, String>,
    },
    DependenciesResolved {
        request_id: u64,
        result: Box<DependencyResolution>,
    },
}

pub struct ReviewPage {
    mgr: Arc<SharedState<InstanceManager>>,
    config: Arc<SharedState<LauncherConfig>>,
    client: reqwest::Client,
    cache_dir: PathBuf,

    items: Vec<ReviewItem>,
    is_loading: bool,
    /// Whether dependencies are currently being resolved.
    resolving: bool,
    request_id: u64,
    dependency_request_id: u64,

    dependencies: Vec<ResolvedDependency>,
    dependency_warnings: Vec<String>,

    target_mode: TargetMode,
    selected_instance_idx: usize,
    custom_dir: Option<PathBuf>,

    items_group: adw::PreferencesGroup,
    item_rows: Vec<adw::ActionRow>,

    dependency_group: adw::PreferencesGroup,
    dependency_rows: Vec<adw::ActionRow>,

    warning_group: adw::PreferencesGroup,
    warning_rows: Vec<adw::ActionRow>,

    instance_model: gtk::StringList,
}

impl ReviewPage {
    fn has_items(&self) -> bool {
        !self.items.is_empty()
    }

    fn has_instances(&self) -> bool {
        !self.mgr.read().instances.is_empty()
    }

    fn selected_instance(&self) -> Option<Instance> {
        self.mgr
            .read()
            .instances
            .get(self.selected_instance_idx)
            .cloned()
    }

    /// Game version and loader used to pick versions, if an instance is the target.
    fn target_context(&self) -> (Option<String>, Option<String>) {
        match self.target_mode {
            TargetMode::ExistingInstance => match self.selected_instance() {
                Some(instance) => (
                    Some(instance.config.game_version.clone()),
                    instance
                        .config
                        .mod_loader
                        .as_modrinth_loader()
                        .map(str::to_string),
                ),
                None => (None, None),
            },
            TargetMode::CustomDirectory => (None, None),
        }
    }

    fn can_install(&self) -> bool {
        if self.is_loading || self.resolving || !self.has_items() {
            return false;
        }

        let has_target = match self.target_mode {
            TargetMode::ExistingInstance => self.selected_instance().is_some(),
            TargetMode::CustomDirectory => self.custom_dir.is_some(),
        };

        has_target && self.items.iter().all(|item| item.version.is_some())
    }

    fn ready_items(&self) -> Vec<&ReviewItem> {
        self.items
            .iter()
            .filter(|item| item.version.is_some())
            .collect()
    }

    fn total_count(&self) -> usize {
        self.ready_items()
            .len()
            .saturating_add(self.dependencies.len())
    }

    fn install_button_label(&self) -> String {
        if self.is_loading {
            return t!("installer-review-loading", "Loading Versions…");
        }

        if self.resolving {
            return t!("installer-review-resolving", "Checking Dependencies…");
        }

        t!(
            "installer-review-install-button",
            "Install {count}",
            count = self.total_count()
        )
    }

    fn sync_instances(&mut self) {
        let mgr = self.mgr.read();
        let labels: Vec<String> = mgr
            .instances
            .iter()
            .map(|instance| {
                format!(
                    "{} ({} · {})",
                    instance.config.name,
                    instance.config.game_version,
                    instance.config.mod_loader.label()
                )
            })
            .collect();

        let unchanged = self.instance_model.n_items() as usize == labels.len()
            && labels.iter().enumerate().all(|(index, label)| {
                let position = u32::try_from(index).unwrap_or(u32::MAX);
                self.instance_model
                    .string(position)
                    .is_some_and(|value| value.as_str() == label)
            });

        if !unchanged {
            let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            self.instance_model
                .splice(0, self.instance_model.n_items(), &refs);
        }

        if mgr.instances.is_empty() {
            self.selected_instance_idx = 0;
            self.target_mode = TargetMode::CustomDirectory;
        } else if self.selected_instance_idx >= mgr.instances.len() {
            self.selected_instance_idx = 0;
        }
    }

    fn select_active_instance(&mut self) {
        let mgr = self.mgr.read();
        self.selected_instance_idx = mgr
            .config
            .active_id
            .as_deref()
            .and_then(|active_id| mgr.instances.iter().position(|inst| inst.id() == active_id))
            .unwrap_or(0);
    }

    /// Fetch the version list of every selected resource.
    fn spawn_fetch_versions(&mut self, sender: &ComponentSender<Self>) {
        if self.items.is_empty() {
            return;
        }

        self.request_id = self.request_id.wrapping_add(1);
        let request_id = self.request_id;
        self.is_loading = true;

        let client = self.client.clone();
        let cache_dir = self.cache_dir.clone();
        let download_source = self.config.read().download_source;
        let (game_version, loader) = self.target_context();
        let requests: Vec<(ProjectHost, String)> = self
            .items
            .iter()
            .map(|item| (item.item.host, item.item.project_id.clone()))
            .collect();

        sender.oneshot_command(async move {
            let catalog = Catalog::new(&client, &cache_dir, download_source);
            let mut versions = HashMap::new();

            for (host, project_id) in requests {
                match catalog
                    .versions_filtered(
                        host,
                        &project_id,
                        game_version.as_deref(),
                        loader.as_deref(),
                    )
                    .await
                {
                    Ok(list) => {
                        versions.insert(project_id, list);
                    }
                    Err(err) => {
                        return ReviewCmdOutput::VersionsLoaded {
                            request_id,
                            result: Err(err.to_i18n()),
                        };
                    }
                }
            }

            ReviewCmdOutput::VersionsLoaded {
                request_id,
                result: Ok(versions),
            }
        });
    }

    /// Resolve dependencies for the current selection.
    fn spawn_resolve_dependencies(&mut self, sender: &ComponentSender<Self>) {
        let selection: Vec<(AssetItemData, AssetVersion)> = self
            .items
            .iter()
            .filter_map(|item| {
                item.version
                    .as_ref()
                    .map(|version| (item.item.clone(), version.clone()))
            })
            .collect();

        self.dependency_request_id = self.dependency_request_id.wrapping_add(1);
        let request_id = self.dependency_request_id;

        self.dependencies.clear();
        self.dependency_warnings.clear();
        self.render_dependencies();
        self.render_warnings();

        if selection.is_empty() {
            self.resolving = false;
            return;
        }

        self.resolving = true;

        let client = self.client.clone();
        let cache_dir = self.cache_dir.clone();
        let download_source = self.config.read().download_source;
        let (game_version, loader) = self.target_context();
        let game_version = game_version.unwrap_or_default();

        let installed = match self.target_mode {
            TargetMode::ExistingInstance => self
                .selected_instance()
                .map(|instance| installed_metadata(&instance.mods_dir()))
                .unwrap_or_default(),
            TargetMode::CustomDirectory => Vec::new(),
        };

        sender.oneshot_command(async move {
            let catalog = Catalog::new(&client, &cache_dir, download_source);
            let context = ResolveContext {
                game_version: &game_version,
                loader: loader.as_deref(),
            };

            let resolution = dependencies::resolve(&catalog, &selection, context, &installed).await;

            ReviewCmdOutput::DependenciesResolved {
                request_id,
                result: Box::new(resolution),
            }
        });
    }

    /// Apply auto-matched versions to every item.
    fn apply_auto_versions(&mut self) {
        let (game_version, loader) = self.target_context();

        for item in &mut self.items {
            if item.manual {
                continue;
            }

            item.version = match_best_version(
                &item.versions,
                item.item.project_type,
                game_version.as_deref(),
                loader.as_deref(),
            );
        }
    }

    fn render_items(&mut self, sender: &ComponentSender<Self>) {
        for row in self.item_rows.drain(..) {
            self.items_group.remove(&row);
        }

        for (index, item) in self.items.iter().enumerate() {
            let row = adw::ActionRow::builder()
                .title(item.item.title.clone())
                .subtitle(item.version_subtitle(self.is_loading))
                .build();

            let change = gtk::Button::with_label(&t!("installer-review-change", "Change"));
            change.set_valign(gtk::Align::Center);
            change.add_css_class("flat");
            change.set_sensitive(!item.versions.is_empty() && !self.is_loading);
            change.connect_clicked({
                let sender = sender.clone();
                move |_| sender.input(ReviewInput::OpenVersionSelect(index))
            });
            row.add_suffix(&change);

            let remove = gtk::Button::from_icon_name("user-trash-symbolic");
            remove.set_valign(gtk::Align::Center);
            remove.add_css_class("flat");
            remove.set_tooltip_text(Some(&t!(
                "installer-review-remove",
                "Remove from selection"
            )));
            remove.connect_clicked({
                let sender = sender.clone();
                move |_| sender.input(ReviewInput::RemoveItem(index))
            });
            row.add_suffix(&remove);

            self.items_group.add(&row);
            self.item_rows.push(row);
        }
    }

    fn render_dependencies(&mut self) {
        for row in self.dependency_rows.drain(..) {
            self.dependency_group.remove(&row);
        }

        let has_content = !self.dependencies.is_empty();
        self.dependency_group.set_visible(has_content);

        for dependency in &self.dependencies {
            let subtitle = if dependency.required_by.is_empty() {
                t!("installer-asset-dep-required", "Required")
            } else {
                t!(
                    "installer-review-required-by",
                    "Required by {names}",
                    names = dependency.required_by.join(", ")
                )
            };

            let row = adw::ActionRow::builder()
                .title(dependency.item.title.clone())
                .subtitle(subtitle)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name("mail-attachment-symbolic"));

            self.dependency_group.add(&row);
            self.dependency_rows.push(row);
        }
    }

    fn render_warnings(&mut self) {
        for row in self.warning_rows.drain(..) {
            self.warning_group.remove(&row);
        }

        self.warning_group
            .set_visible(!self.dependency_warnings.is_empty());

        for warning in &self.dependency_warnings {
            let row = adw::ActionRow::builder().title(warning.clone()).build();
            row.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));

            self.warning_group.add(&row);
            self.warning_rows.push(row);
        }
    }
}

#[relm4::component(pub)]
impl Component for ReviewPage {
    type Init = ReviewInit;
    type Input = ReviewInput;
    type Output = ReviewOutput;
    type CommandOutput = ReviewCmdOutput;

    view! {
        #[root]
        adw::ToolbarView {
            add_top_bar = &adw::HeaderBar {
                        set_show_start_title_buttons: false,
                        set_show_end_title_buttons: false,
                        set_show_back_button: false,

                #[wrap(Some)]
                set_title_widget = &adw::WindowTitle {
                    #[watch]
                    set_title: &t!("installer-review-title", "Review"),
                },

                pack_start = &gtk::Button {
                    connect_clicked => ReviewInput::BackClicked,
                    adw::ButtonContent {
                        set_icon_name: "go-previous-symbolic",
                        #[watch]
                        set_label: &t!("instances-create-button-back", "Back"),
                    }
                },

                pack_end = &gtk::Button {
                    add_css_class: "suggested-action",
                    #[watch]
                    set_sensitive: model.can_install(),
                    connect_clicked => ReviewInput::ConfirmInstall,

                    gtk::Box {
                        set_spacing: 8,
                        set_halign: gtk::Align::Center,

                        adw::Spinner {
                            set_width_request: 16,
                            set_height_request: 16,
                            #[watch]
                            set_visible: model.resolving || model.is_loading,
                        },

                        gtk::Label {
                            #[watch]
                            set_label: &model.install_button_label(),
                        },
                    },
                }
            },

            #[wrap(Some)]
            set_content = &adw::PreferencesPage {
                adw::PreferencesGroup {
                    #[watch]
                    set_title: &t!("installer-asset-target-title", "Install Destination"),

                    adw::ComboRow {
                        #[watch]
                        set_title: &t!("installer-asset-install-mode", "Install Mode"),
                        #[watch]
                        set_sensitive: model.has_instances(),

                        #[watch]
                        #[block_signal(mode_handler)]
                        set_model: Some(&gtk::StringList::new(&[
                            &t!("installer-asset-mode-instance", "Install to Instance"),
                            &t!("installer-asset-mode-custom", "Custom Folder"),
                        ])),
                        #[watch]
                        #[block_signal(mode_handler)]
                        set_selected: match model.target_mode {
                            TargetMode::ExistingInstance => 0,
                            TargetMode::CustomDirectory => 1,
                        },

                        connect_selected_notify[sender] => move |combo| {
                            let mode = match combo.selected() {
                                1 => TargetMode::CustomDirectory,
                                _ => TargetMode::ExistingInstance,
                            };
                            sender.input(ReviewInput::ModeChanged(mode));
                        } @mode_handler,
                    },

                    adw::ComboRow {
                        #[watch]
                        set_title: &t!("installer-asset-target-instance", "Target Instance"),
                        set_model: Some(&model.instance_model),
                        #[watch]
                        set_visible: model.target_mode == TargetMode::ExistingInstance && model.has_instances(),

                        #[watch]
                        #[block_signal(instance_handler)]
                        set_selected: if model.has_instances() {
                            model.selected_instance_idx as u32
                        } else {
                            gtk::INVALID_LIST_POSITION
                        },

                        connect_selected_notify[sender] => move |combo| {
                            let index = combo.selected();

                            if index != gtk::INVALID_LIST_POSITION {
                                sender.input(ReviewInput::InstanceSelected(index as usize));
                            }
                        } @instance_handler,
                    },

                    adw::ActionRow {
                        #[watch]
                        set_title: &t!("installer-asset-custom-folder", "Destination Folder"),
                        #[watch]
                        set_subtitle: &model
                            .custom_dir
                            .as_ref()
                            .map(|path| path.display().to_string())
                            .unwrap_or_else(|| t!("installer-asset-no-folder", "Not selected")),
                        #[watch]
                        set_visible: model.target_mode == TargetMode::CustomDirectory,
                        set_activatable: true,
                        connect_activated => ReviewInput::ChooseCustomDir,

                        add_suffix = &gtk::Button {
                            set_icon_name: "folder-open-symbolic",
                            set_valign: gtk::Align::Center,
                            add_css_class: "flat",
                            connect_clicked => ReviewInput::ChooseCustomDir,
                        },
                    },
                },

                #[local_ref]
                items_group -> adw::PreferencesGroup {
                    #[watch]
                    set_title: &t!("installer-review-items-title", "Selected Resources"),
                    #[watch]
                    set_visible: model.has_items(),
                },

                #[local_ref]
                dependency_group -> adw::PreferencesGroup {
                    #[watch]
                    set_title: &t!("installer-asset-deps-title", "Dependencies"),
                },

                #[local_ref]
                warning_group -> adw::PreferencesGroup {
                    #[watch]
                    set_title: &t!("installer-review-warnings-title", "Warnings"),
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        init.config
            .subscribe(sender.input_sender(), |_| ReviewInput::Refresh);
        init.mgr
            .subscribe(sender.input_sender(), |_| ReviewInput::InstancesUpdated);

        let items_group = adw::PreferencesGroup::new();
        let dependency_group = adw::PreferencesGroup::new();
        dependency_group.set_visible(false);
        let warning_group = adw::PreferencesGroup::new();
        warning_group.set_visible(false);

        let mut model = Self {
            mgr: init.mgr,
            config: init.config,
            client: init.client,
            cache_dir: init.cache_dir,
            items: Vec::new(),
            is_loading: false,
            resolving: false,
            request_id: 0,
            dependency_request_id: 0,
            dependencies: Vec::new(),
            dependency_warnings: Vec::new(),
            target_mode: TargetMode::ExistingInstance,
            selected_instance_idx: 0,
            custom_dir: None,
            items_group,
            item_rows: Vec::new(),
            dependency_group,
            dependency_rows: Vec::new(),
            warning_group,
            warning_rows: Vec::new(),
            instance_model: gtk::StringList::new(&[]),
        };

        model.sync_instances();
        model.select_active_instance();

        let items_group = &model.items_group;
        let dependency_group = &model.dependency_group;
        let warning_group = &model.warning_group;

        let widgets = view_output!();

        model.render_items(&sender);

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match msg {
            ReviewInput::Open { items, instance } => {
                self.items = items.into_iter().map(ReviewItem::new).collect();
                self.dependencies.clear();
                self.dependency_warnings.clear();
                self.custom_dir = None;

                self.sync_instances();

                if let Some(instance_id) = instance.as_deref()
                    && let Some(index) = self
                        .mgr
                        .read()
                        .instances
                        .iter()
                        .position(|candidate| candidate.id() == instance_id)
                {
                    self.selected_instance_idx = index;
                } else {
                    self.select_active_instance();
                }

                if self.has_instances() {
                    self.target_mode = TargetMode::ExistingInstance;
                }

                self.render_items(&sender);
                self.render_dependencies();
                self.render_warnings();
                self.spawn_fetch_versions(&sender);
            }

            ReviewInput::SetManualVersion { index, version } => {
                if let Some(item) = self.items.get_mut(index) {
                    item.version = Some(*version);
                    item.manual = true;
                }

                self.is_loading = false;
                self.render_items(&sender);
                self.spawn_resolve_dependencies(&sender);
            }

            ReviewInput::OpenVersionSelect(index) => {
                let Some(item) = self.items.get(index) else {
                    return;
                };

                let (game_version, _) = self.target_context();

                let _ = sender.output(ReviewOutput::OpenVersionSelect {
                    index,
                    title: item.item.title.clone(),
                    target_mc_version: game_version,
                    versions: item.versions.clone(),
                });
            }

            ReviewInput::RemoveItem(index) => {
                if index >= self.items.len() {
                    return;
                }

                self.items.remove(index);
                self.is_loading = false;
                self.render_items(&sender);
                self.spawn_resolve_dependencies(&sender);
            }

            ReviewInput::ModeChanged(mode) => {
                if self.target_mode != mode {
                    self.target_mode = mode;
                    self.apply_auto_versions();
                    self.render_items(&sender);
                    self.spawn_resolve_dependencies(&sender);
                }
            }

            ReviewInput::InstanceSelected(index) => {
                if self.selected_instance_idx != index {
                    self.selected_instance_idx = index;
                    self.apply_auto_versions();
                    self.render_items(&sender);
                    self.spawn_resolve_dependencies(&sender);
                }
            }

            ReviewInput::ChooseCustomDir => {
                let dialog = gtk::FileDialog::builder()
                    .title(t!(
                        "installer-asset-choose-folder",
                        "Choose Destination Folder"
                    ))
                    .build();

                let window = root
                    .root()
                    .and_then(|root| root.downcast::<gtk::Window>().ok());
                let sender = sender.clone();

                dialog.select_folder(
                    window.as_ref(),
                    gtk::gio::Cancellable::NONE,
                    move |result| {
                        if let Ok(file) = result
                            && let Some(path) = file.path()
                        {
                            sender.input(ReviewInput::CustomDirPicked(path));
                        }
                    },
                );
            }

            ReviewInput::CustomDirPicked(path) => {
                self.custom_dir = Some(path);
                self.apply_auto_versions();
                self.render_items(&sender);
                self.spawn_resolve_dependencies(&sender);
            }

            ReviewInput::ConfirmInstall => {
                if !self.can_install() {
                    return;
                }

                let target = match self.target_mode {
                    TargetMode::ExistingInstance => match self.selected_instance() {
                        Some(instance) => InstallTarget::Instance(Box::new(instance)),
                        None => return,
                    },
                    TargetMode::CustomDirectory => match self.custom_dir.clone() {
                        Some(path) => InstallTarget::CustomDir(path),
                        None => return,
                    },
                };

                let mut items: Vec<ResourceInstallItem> = self
                    .items
                    .iter()
                    .filter_map(|item| {
                        item.version.as_ref().map(|version| ResourceInstallItem {
                            item: item.item.clone(),
                            version: version.clone(),
                            required_by: Vec::new(),
                            replaces: None,
                        })
                    })
                    .collect();

                for dependency in &self.dependencies {
                    items.push(ResourceInstallItem {
                        item: dependency.item.clone(),
                        version: dependency.version.clone(),
                        required_by: dependency.required_by.clone(),
                        replaces: None,
                    });
                }

                let missing = missing_folders(&target, &items);

                if missing.is_empty() {
                    let _ = sender.output(ReviewOutput::Install { items, target });
                } else {
                    let heading = t!("installer-missing-folder-title", "Create missing folders?");
                    let body = t!(
                        "installer-missing-folder-body",
                        "The instance does not have these folders yet: {folders}. They will be created for the installation.",
                        folders = missing.join(", ")
                    );
                    let cancel = t!("installer-missing-folder-cancel", "Cancel");
                    let confirm = t!("installer-missing-folder-confirm", "Continue");
                    let dialog = relm4::adw::AlertDialog::new(Some(&heading), Some(&body));
                    dialog.add_responses(&[("cancel", &cancel), ("install", &confirm)]);
                    dialog.set_close_response("cancel");
                    dialog.set_default_response(Some("install"));

                    let sender = sender.clone();
                    dialog.choose(
                        None::<&gtk::Widget>,
                        None::<&gtk::gio::Cancellable>,
                        move |response| {
                            if response == "install" {
                                sender.input(ReviewInput::PerformInstall {
                                    items: items.clone(),
                                    target: target.clone(),
                                });
                            }
                        },
                    );
                }
            }

            ReviewInput::PerformInstall { items, target } => {
                let _ = sender.output(ReviewOutput::Install { items, target });
            }

            ReviewInput::BackClicked => {
                let _ = sender.output(ReviewOutput::Back);
            }

            ReviewInput::InstancesUpdated => {
                self.sync_instances();
                self.select_active_instance();
                self.apply_auto_versions();
                self.render_items(&sender);
            }

            ReviewInput::Refresh => {}
        }
    }

    fn update_cmd(
        &mut self,
        msg: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match msg {
            ReviewCmdOutput::VersionsLoaded { request_id, result } => {
                if request_id != self.request_id {
                    return;
                }

                self.is_loading = false;

                match result {
                    Ok(versions) => {
                        for item in &mut self.items {
                            if let Some(list) = versions.get(&item.item.project_id) {
                                item.versions = list.clone();
                            }
                        }

                        self.apply_auto_versions();
                        self.render_items(&sender);
                        self.spawn_resolve_dependencies(&sender);
                    }
                    Err(err) => {
                        error!("Failed to fetch resource versions: {err}");
                        self.render_items(&sender);
                        let _ = sender.output(ReviewOutput::ShowToast(err));
                    }
                }
            }
            ReviewCmdOutput::DependenciesResolved { request_id, result } => {
                if request_id != self.dependency_request_id {
                    return;
                }

                self.resolving = false;
                self.dependencies = result.dependencies;
                self.dependency_warnings = result.warnings;

                for warning in &self.dependency_warnings {
                    warn!("{warning}");
                }

                self.render_dependencies();
                self.render_warnings();
            }
        }
    }
}

/// Resource folders that the target instance does not have yet.
fn missing_folders(target: &InstallTarget, items: &[ResourceInstallItem]) -> Vec<String> {
    let InstallTarget::Instance(instance) = target else {
        return Vec::new();
    };

    let mut kinds: Vec<ProjectType> = Vec::new();

    for item in items {
        if !kinds.contains(&item.item.project_type) {
            kinds.push(item.item.project_type);
        }
    }

    kinds
        .into_iter()
        .filter_map(|kind| {
            let dir = instance.asset_dir(kind)?;

            if dir.is_dir() {
                None
            } else {
                Some(match kind {
                    ProjectType::Mod => t!("instance-navigation-page-mods", "Mods"),
                    ProjectType::ResourcePack => {
                        t!("instance-tab-resource-packs", "Resource Packs")
                    }
                    ProjectType::Shader => t!("instance-tab-shader-packs", "Shader Packs"),
                    ProjectType::Modpack => t!("download-nav-modpack", "Modpacks"),
                })
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use craftport_minecraft::ProjectType;

    fn item(title: &str, project_type: ProjectType) -> AssetItemData {
        AssetItemData {
            host: craftport_minecraft::ProjectHost::Modrinth,
            project_type,
            project_id: format!("id-{title}"),
            title: title.to_string(),
            author: "author".to_string(),
            description: String::new(),
            icon_url: None,
            downloads: 0,
            display_categories: Vec::new(),
            latest_version: None,
            website_url: None,
        }
    }

    fn version(id: &str, version_number: &str) -> AssetVersion {
        AssetVersion {
            host: craftport_minecraft::ProjectHost::Modrinth,
            id: id.to_string(),
            project_id: format!("id-{version_number}"),
            name: format!("Version {version_number}"),
            version_number: version_number.to_string(),
            release_type: craftport_minecraft::ReleaseType::Release,
            game_versions: vec!["1.20.1".to_string()],
            loaders: vec!["fabric".to_string()],
            date_published: "2026-01-01T00:00:00Z".to_string(),
            downloads: 0,
            primary_file: None,
            dependencies: Vec::new(),
        }
    }

    #[test]
    fn test_review_item_subtitle_reports_state() {
        let mut entry = ReviewItem::new(item("Sodium", ProjectType::Mod));
        assert!(entry.version_subtitle(true).contains("Fetching"));
        assert_eq!(
            entry.version_subtitle(false),
            t!(
                "installer-asset-no-compatible-version",
                "No compatible version found"
            )
        );

        entry.version = Some(version("v1", "1.0.0"));
        entry.manual = false;
        assert!(entry.version_subtitle(false).contains("1.0.0"));

        entry.manual = true;
        assert!(entry.version_subtitle(false).contains("1.0.0"));
    }
}
