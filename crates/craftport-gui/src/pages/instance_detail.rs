// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::icons::PageIcon;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use adw::prelude::*;
use craftport_core::LauncherConfig;
use craftport_core::manager::InstanceManager;
use relm4::prelude::*;
use relm4::{SharedState, SimpleComponent};
use tracing::error;

use crate::drag_drop::{DropHint, is_modpack_path};
use crate::pages::instance_detail::files::{
    FilesInit, FilesInput, FilesKind, FilesOutput, FilesPage,
};
use crate::pages::instance_detail::logs::{LogsInit, LogsInput, LogsOutput, LogsPage};
use crate::pages::instance_detail::mods::{ModsInit, ModsInput, ModsOutput, ModsPage, RunningMods};
use crate::pages::instance_detail::screenshots::{
    ScreenshotsInit, ScreenshotsInput, ScreenshotsOutput, ScreenshotsPage,
};
use crate::pages::instance_detail::settings::{
    InstanceSettings, InstanceSettingsInit, InstanceSettingsInput, InstanceSettingsOutput,
};
use crate::t;

pub mod files;
pub mod logs;
pub mod mods;
pub mod screenshots;
pub mod settings;

#[derive(Debug, Clone, Copy)]
pub enum FolderKind {
    Root,
    Saves,
    Screenshots,
    Mods,
    ResourcePacks,
    ShaderPacks,
    Schematics,
    Logs,
}

impl FolderKind {
    fn label(self) -> String {
        match self {
            Self::Root => t!("instance-folder-root", "Instance Directory"),
            Self::Saves => t!("instance-folder-saves", "Saves"),
            Self::Screenshots => t!("instance-folder-screenshots", "Screenshots"),
            Self::Mods => t!("instance-folder-mods", "Mods"),
            Self::ResourcePacks => t!("instance-folder-resourcepacks", "Resource Packs"),
            Self::ShaderPacks => t!("instance-folder-shaderpacks", "Shader Packs"),
            Self::Schematics => t!("instance-folder-schematics", "Schematics"),
            Self::Logs => t!("instance-folder-logs", "Logs"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavPage {
    #[default]
    Mods,
    Logs,
    ResourcePacks,
    ShaderPacks,
    Worlds,
    Schematics,
    Screenshots,
    Settings,
}

impl NavPage {
    fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Mods => "mods",
            Self::Logs => "logs",
            Self::ResourcePacks => "resourcepacks",
            Self::ShaderPacks => "shaderpacks",
            Self::Worlds => "worlds",
            Self::Schematics => "schematics",
            Self::Screenshots => "screenshots",
        }
    }

    fn from_default(tab: craftport_core::config::InstanceDefaultTab) -> Self {
        use craftport_core::config::InstanceDefaultTab;

        match tab {
            InstanceDefaultTab::Mods => Self::Mods,
            InstanceDefaultTab::Settings => Self::Settings,
            InstanceDefaultTab::Logs => Self::Logs,
            InstanceDefaultTab::ResourcePacks => Self::ResourcePacks,
            InstanceDefaultTab::Worlds => Self::Worlds,
            InstanceDefaultTab::ShaderPacks => Self::ShaderPacks,
            InstanceDefaultTab::Schematics => Self::Schematics,
        }
    }

    fn title(self) -> String {
        match self {
            Self::Settings => t!("instance-navigation-page-settings", "Settings"),
            Self::Mods => t!("instance-navigation-page-mods", "Mods"),
            Self::Logs => t!("instance-navigation-page-logs", "Logs"),
            Self::ResourcePacks => t!("instance-tab-resource-packs", "Resource Packs"),
            Self::ShaderPacks => t!("instance-tab-shader-packs", "Shader Packs"),
            Self::Worlds => t!("instance-tab-worlds", "Worlds"),
            Self::Schematics => t!("instance-tab-schematics", "Schematics"),
            Self::Screenshots => t!("instance-tab-screenshots", "Screenshots"),
        }
    }
}

impl FromStr for NavPage {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "settings" => Ok(Self::Settings),
            "mods" => Ok(Self::Mods),
            "logs" => Ok(Self::Logs),
            "resourcepacks" => Ok(Self::ResourcePacks),
            "shaderpacks" => Ok(Self::ShaderPacks),
            "worlds" => Ok(Self::Worlds),
            "schematics" => Ok(Self::Schematics),
            "screenshots" => Ok(Self::Screenshots),
            _ => Err(()),
        }
    }
}

pub struct InstanceDetail {
    current_page: NavPage,
    current: Option<String>,
    stack: adw::ViewStack,
    config: Arc<SharedState<LauncherConfig>>,
    instances: Arc<SharedState<InstanceManager>>,
    settings: Controller<InstanceSettings>,
    mods: Controller<ModsPage>,
    logs: Controller<LogsPage>,
    screenshots: Controller<ScreenshotsPage>,
    /// Pages whose tab is only shown while the corresponding folder exists.
    files: Vec<(FilesKind, Controller<FilesPage>)>,
    /// Watches the instance directory so new folders add their tab.
    tab_monitor: Option<gtk::gio::FileMonitor>,
    switcher_bar: adw::ViewSwitcherBar,
    /// Whether the mods page is in multi-select mode.
    selection_active: bool,
}

fn resource_kind(page: NavPage) -> Option<FilesKind> {
    match page {
        NavPage::ResourcePacks => Some(FilesKind::ResourcePacks),
        NavPage::ShaderPacks => Some(FilesKind::ShaderPacks),
        NavPage::Worlds => Some(FilesKind::Worlds),
        NavPage::Schematics => Some(FilesKind::Schematics),
        _ => None,
    }
}

impl InstanceDetail {
    fn current_name(&self) -> String {
        let Some(current) = self.current.as_deref() else {
            return String::new();
        };
        self.instances
            .read()
            .instance(current)
            .map(|ins| ins.config.name.clone())
            .unwrap_or_default()
    }

    pub(crate) fn drop_hint(&self) -> DropHint {
        if self.current_page == NavPage::Screenshots {
            return DropHint::new(
                "image-x-generic-symbolic",
                t!("instance-drop-screenshots-title", "Drop screenshots here"),
                t!(
                    "instance-drop-screenshots-detail",
                    "Release to copy PNG images into this instance's Screenshots folder. Existing files are kept."
                ),
            );
        }

        if let Some(kind) = resource_kind(self.current_page) {
            return kind.drop_hint();
        }

        if self.current_page == NavPage::Mods {
            return DropHint::new(
                PageIcon::Mods.name(),
                t!("instance-drop-mods-title", "Drop mods into this instance"),
                t!(
                    "instance-drop-mods-detail",
                    "Release to add files to the Mods folder. .jar files are detected automatically; other formats ask for confirmation."
                ),
            );
        }

        DropHint::new(
            "document-open-symbolic",
            t!("instance-drop-modpack-title", "Drop a modpack to import"),
            t!(
                "instance-drop-modpack-detail",
                "Release to import a .mrpack or .zip modpack. For mods or other resources, switch to the matching tab first."
            ),
        )
    }

    fn open_directory(path: &Path) -> Result<(), String> {
        if let Err(err) = std::fs::create_dir_all(path) {
            error!("Failed to create directory '{}': {err}", path.display());
            return Err(t!(
                "instance-detail-error-create-directory",
                "Failed to create directory: {err}",
                err = err,
            ));
        }

        if let Err(err) = crate::open::open_directory(path) {
            error!("Failed to open directory '{}': {err}", path.display());
            return Err(t!(
                "instance-detail-error-open-directory",
                "Failed to open directory: {err}",
                err = err,
            ));
        }

        Ok(())
    }

    /// Widget and icon for a tab.
    fn tab_widget(&self, page: NavPage) -> Option<(gtk::Widget, &'static str)> {
        let (widget, icon): (gtk::Widget, &'static str) = match page {
            NavPage::Mods => (self.mods.widget().clone().upcast(), PageIcon::Mods.name()),
            NavPage::Logs => (
                self.logs.widget().clone().upcast(),
                "utilities-terminal-symbolic",
            ),
            NavPage::Screenshots => (
                self.screenshots.widget().clone().upcast(),
                "image-x-generic-symbolic",
            ),
            NavPage::Settings => (
                self.settings.widget().clone().upcast(),
                PageIcon::Settings.name(),
            ),
            NavPage::ResourcePacks
            | NavPage::ShaderPacks
            | NavPage::Worlds
            | NavPage::Schematics => {
                let kind = match page {
                    NavPage::ResourcePacks => FilesKind::ResourcePacks,
                    NavPage::ShaderPacks => FilesKind::ShaderPacks,
                    NavPage::Worlds => FilesKind::Worlds,
                    _ => FilesKind::Schematics,
                };
                let (_, controller) = self
                    .files
                    .iter()
                    .find(|(page_kind, _)| *page_kind == kind)?;
                (controller.widget().clone().upcast(), kind.icon_name())
            }
        };

        Some((widget, icon))
    }

    fn add_tab(&self, page: NavPage) {
        if let Some((widget, icon)) = self.tab_widget(page) {
            self.stack
                .add_titled_with_icon(&widget, Some(page.as_str()), &page.title(), icon);
        }
    }

    /// Watch the instance directory for folder creation/removal.
    fn watch_instance(&mut self, sender: &ComponentSender<Self>) {
        let Some(id) = self.current.as_deref() else {
            return;
        };

        let game_dir = self
            .instances
            .read()
            .instance(id)
            .map(|instance| instance.game_dir().to_path_buf());

        let Some(game_dir) = game_dir else {
            return;
        };

        let monitor = gtk::gio::File::for_path(&game_dir).monitor_directory(
            gtk::gio::FileMonitorFlags::NONE,
            gtk::gio::Cancellable::NONE,
        );

        if let Ok(monitor) = monitor {
            let sender = sender.clone();
            monitor.connect_changed(move |_, _, _, _| {
                sender.input(InstanceDetailInput::RefreshTabs);
            });
            self.tab_monitor = Some(monitor);
        }
    }

    /// Add or remove the optional tabs based on which folders exist.
    fn preferred_page(&self) -> NavPage {
        NavPage::from_default(self.config.read().instance_default_tab)
    }

    fn page_visible(&self, page: NavPage) -> bool {
        self.tab_widget(page)
            .is_some_and(|(widget, _)| self.stack.page(&widget).is_visible())
    }

    /// Show a page, falling back to the configured default (or Mods) when its
    /// folder is missing.
    fn show_page(&mut self, page: NavPage) {
        let page = if self.page_visible(page) {
            page
        } else {
            let preferred = self.preferred_page();

            if self.page_visible(preferred) {
                preferred
            } else {
                NavPage::Mods
            }
        };

        self.current_page = page;
        self.stack.set_visible_child_name(page.as_str());
    }

    /// Hide the tab bar while a contextual selection action bar is shown.
    fn update_bottom_bar(&self) {
        let hide = self.selection_active && self.current_page == NavPage::Mods;
        self.switcher_bar.set_reveal(!hide);
    }

    fn refresh_tabs(&mut self, _sender: &ComponentSender<Self>) {
        let Some(id) = self.current.clone() else {
            return;
        };

        let existing: Vec<FilesKind> = {
            let guard = self.instances.read();
            let Some(instance) = guard.instance(&id) else {
                return;
            };
            self.files
                .iter()
                .filter(|(kind, _)| kind.directory(instance).is_dir())
                .map(|(kind, _)| *kind)
                .collect()
        };

        for (kind, page) in &self.files {
            let exists = existing.contains(kind);
            let stack_page = self.stack.page(page.widget());

            if stack_page.is_visible() == exists {
                continue;
            }

            stack_page.set_visible(exists);

            if exists {
                // Re-read the folder and (re)start its file monitor.
                page.emit(FilesInput::SetInstance(id.clone()));
            }
        }

        if !self.page_visible(self.current_page) {
            let preferred = self.preferred_page();
            self.current_page = if self.page_visible(preferred) {
                preferred
            } else {
                NavPage::Mods
            };
        }
    }
}

#[derive(Debug)]
pub enum InstanceDetailInput {
    ShowToast(String),
    SetCurrentInstance(String),
    OpenFolder(FolderKind),
    /// Create the folder after the user confirmed it is missing.
    ConfirmCreateFolder(FolderKind),
    Navigate(NavPage),
    ImportMods,
    /// Files dropped on the window while this instance is open.
    DropFiles(Vec<PathBuf>),
    /// A batch install finished and touched this instance's resources.
    ResourcesChanged(String),
    /// The instance directory changed; re-evaluate the optional tabs.
    RefreshTabs,
    /// Reload the currently visible page.
    ReloadPage,
    /// Multi-select mode of the mods page changed.
    SelectionModeChanged(bool),
    /// Check updates only for the selected mods.
    CheckSelectedUpdates {
        instance_id: Option<String>,
        files: Vec<String>,
    },
    /// Open the project page of an installed mod.
    OpenProject {
        host: craftport_minecraft::ProjectHost,
        project_id: String,
        title: String,
        icon_url: Option<String>,
        instance: Option<String>,
    },
    /// The header "Download Mods" action was activated.
    OpenDownload,
    /// The header "Check for Updates" action was activated.
    CheckUpdates,
    Refresh,
}

#[derive(Debug)]
pub enum InstanceDetailOutput {
    ShowToast(String),
    /// Open the download centre bound to this instance.
    OpenDownload(String),
    /// Check this instance's resources for updates.
    CheckUpdates(String),
    /// Import a dropped modpack as a new instance.
    ImportModpack(PathBuf),
    /// Check updates only for the selected mods.
    CheckSelectedUpdates {
        instance_id: String,
        files: Vec<String>,
    },
    /// Open the project page of an installed mod.
    OpenProject {
        host: craftport_minecraft::ProjectHost,
        project_id: String,
        title: String,
        icon_url: Option<String>,
        instance: Option<String>,
    },
}

pub struct InstanceDetailInit {
    pub config: Arc<SharedState<LauncherConfig>>,
    pub instances: Arc<SharedState<InstanceManager>>,
    pub icon_cache: Arc<crate::icon_cache::IconCache>,
    pub game_running: Arc<SharedState<bool>>,
    pub running_mods: RunningMods,
}

#[relm4::component(pub)]
#[allow(deprecated)]
impl SimpleComponent for InstanceDetail {
    type Init = InstanceDetailInit;
    type Input = InstanceDetailInput;
    type Output = InstanceDetailOutput;

    view! {
        #[root]
        adw::ToolbarView {
            add_top_bar = &adw::HeaderBar {
                set_show_start_title_buttons: false,
                set_show_end_title_buttons: false,

                #[wrap(Some)]
                set_title_widget = &adw::WindowTitle {
                    #[watch]
                    set_title: &model.current_name(),
                },

                pack_end = &gtk::MenuButton {
                    set_icon_name: "folder-symbolic",
                    #[watch]
                    set_tooltip_text: Some(&t!("instance-detail-tooltip-open-folder", "Open Folder")),
                    set_popover: Some(&folder_popover),
                },
            },

            #[wrap(Some)]
            #[local_ref]
            set_content = stack ->adw::ViewStack {
                set_enable_transitions: false,

            },
        },

        #[name = "folder_popover"]
        gtk::Popover {
            add_css_class: "folder-menu",
            gtk::Box {
                set_orientation: gtk::Orientation::Vertical,
                set_spacing: 4,
                set_margin_top: 6,
                set_margin_bottom: 6,
                set_margin_start: 6,
                set_margin_end: 6,

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::ReloadPage);
                    },
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 12,
                        gtk::Image {
                            set_icon_name: Some("view-refresh-symbolic"),
                            set_halign: gtk::Align::Start,
                        },
                        gtk::Label {
                            set_hexpand: true,
                            set_halign: gtk::Align::End,
                            #[watch]
                            set_label: &t!("instance-detail-refresh-page", "Refresh"),
                        },
                    }
                },

                gtk::Separator {},

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::Root));
                    },
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 12,
                        gtk::Image {
                            set_icon_name: Some("folder-symbolic"),
                            set_halign: gtk::Align::Start,
                        },
                        gtk::Label {
                            set_hexpand: true,
                            set_halign: gtk::Align::End,
                            #[watch]
                            set_label: &t!("instance-folder-root", "Instance Directory"),
                        },
                    }
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::Saves));
                    },
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 12,
                        gtk::Image {
                            set_icon_name: Some("document-save-symbolic"),
                            set_halign: gtk::Align::Start,
                        },
                        gtk::Label {
                            set_hexpand: true,
                            set_halign: gtk::Align::End,
                            #[watch]
                            set_label: &t!("instance-folder-saves", "Saves"),
                        },
                    }
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::Screenshots));
                    },
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 12,
                        gtk::Image {
                            set_icon_name: Some("image-x-generic-symbolic"),
                            set_halign: gtk::Align::Start,
                        },
                        gtk::Label {
                            set_hexpand: true,
                            set_halign: gtk::Align::End,
                            #[watch]
                            set_label: &t!("instance-folder-screenshots", "Screenshots"),
                        },
                    }
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::Mods));
                    },
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 12,
                        gtk::Image {
                            set_icon_name: Some(PageIcon::Mods.name()),
                            set_halign: gtk::Align::Start,
                        },
                        gtk::Label {
                            set_hexpand: true,
                            set_halign: gtk::Align::End,
                            #[watch]
                            set_label: &t!("instance-folder-mods", "Mods"),
                        },
                    }
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::ResourcePacks));
                    },
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 12,
                        gtk::Image {
                            set_icon_name: Some(PageIcon::ResourcePacks.name()),
                            set_halign: gtk::Align::Start,
                        },
                        gtk::Label {
                            set_hexpand: true,
                            set_halign: gtk::Align::End,
                            #[watch]
                            set_label: &t!("instance-folder-resourcepacks", "Resource Packs"),
                        },
                    }
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::ShaderPacks));
                    },
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 12,
                        gtk::Image {
                            set_icon_name: Some(PageIcon::ShaderPacks.name()),
                            set_halign: gtk::Align::Start,
                        },
                        gtk::Label {
                            set_hexpand: true,
                            set_halign: gtk::Align::End,
                            #[watch]
                            set_label: &t!("instance-folder-shaderpacks", "Shader Packs"),
                        },
                    }
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::Schematics));
                    },
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 12,
                        gtk::Image {
                            set_icon_name: Some("x-office-drawing-symbolic"),
                            set_halign: gtk::Align::Start,
                        },
                        gtk::Label {
                            set_hexpand: true,
                            set_halign: gtk::Align::End,
                            #[watch]
                            set_label: &t!("instance-folder-schematics", "Schematics"),
                        },
                    }
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::Logs));
                    },
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 12,
                        gtk::Image {
                            set_icon_name: Some("utilities-terminal-symbolic"),
                            set_halign: gtk::Align::Start,
                        },
                        gtk::Label {
                            set_hexpand: true,
                            set_halign: gtk::Align::End,
                            #[watch]
                            set_label: &t!("instance-folder-logs", "Logs"),
                        },
                    }
                },

            }
        }

    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: relm4::prelude::ComponentSender<Self>,
    ) -> relm4::prelude::ComponentParts<Self> {
        init.instances
            .subscribe(sender.input_sender(), |_| InstanceDetailInput::Refresh);
        init.config
            .subscribe(sender.input_sender(), |_| InstanceDetailInput::Refresh);

        let settings = InstanceSettings::builder()
            .launch(InstanceSettingsInit {
                config: Arc::clone(&init.config),
                instances: Arc::clone(&init.instances),
            })
            .forward(sender.input_sender(), |msg| match msg {
                InstanceSettingsOutput::ShowToast(message) => {
                    InstanceDetailInput::ShowToast(message)
                }
            });

        let logs = LogsPage::builder()
            .launch(LogsInit {
                config: Arc::clone(&init.config),
                instances: Arc::clone(&init.instances),
            })
            .forward(sender.input_sender(), |msg| match msg {
                LogsOutput::ShowToast(message) => InstanceDetailInput::ShowToast(message),
            });

        let mods = ModsPage::builder()
            .launch(ModsInit {
                config: Arc::clone(&init.config),
                instances: Arc::clone(&init.instances),
                icon_cache: Arc::clone(&init.icon_cache),
                game_running: Arc::clone(&init.game_running),
                running_mods: Arc::clone(&init.running_mods),
            })
            .forward(sender.input_sender(), |msg| match msg {
                ModsOutput::ShowToast(message) => InstanceDetailInput::ShowToast(message),
                ModsOutput::OpenDownload => InstanceDetailInput::OpenDownload,
                ModsOutput::OpenUpdates => InstanceDetailInput::CheckUpdates,
                ModsOutput::SelectionModeChanged(active) => {
                    InstanceDetailInput::SelectionModeChanged(active)
                }
                ModsOutput::CheckSelectedUpdates { instance_id, files } => {
                    InstanceDetailInput::CheckSelectedUpdates { instance_id, files }
                }
                ModsOutput::OpenProject {
                    host,
                    project_id,
                    title,
                    icon_url,
                    instance,
                } => InstanceDetailInput::OpenProject {
                    host,
                    project_id,
                    title,
                    icon_url,
                    instance,
                },
            });

        let screenshots = ScreenshotsPage::builder()
            .launch(ScreenshotsInit {
                instances: Arc::clone(&init.instances),
            })
            .forward(sender.input_sender(), |msg| match msg {
                ScreenshotsOutput::ShowToast(message) => InstanceDetailInput::ShowToast(message),
            });

        let files: Vec<(FilesKind, Controller<FilesPage>)> = [
            FilesKind::ResourcePacks,
            FilesKind::Worlds,
            FilesKind::ShaderPacks,
            FilesKind::Schematics,
        ]
        .into_iter()
        .map(|kind| {
            let page = FilesPage::builder()
                .launch(FilesInit {
                    instances: Arc::clone(&init.instances),
                    kind,
                    game_running: Arc::clone(&init.game_running),
                })
                .forward(sender.input_sender(), |msg| match msg {
                    FilesOutput::ShowToast(message) => InstanceDetailInput::ShowToast(message),
                });
            (kind, page)
        })
        .collect();

        let model = Self {
            current_page: NavPage::Settings,
            current: None,
            stack: adw::ViewStack::new(),
            config: init.config,
            instances: init.instances,
            settings,
            mods,
            logs,
            screenshots,
            files,
            tab_monitor: None,
            switcher_bar: adw::ViewSwitcherBar::new(),
            selection_active: false,
        };

        let stack = &model.stack;

        // The tabs live in a bottom bar at every width; the header only shows
        // the instance name.
        model.switcher_bar.set_stack(Some(stack));
        model.switcher_bar.set_reveal(true);
        root.add_bottom_bar(&model.switcher_bar);

        let widgets = view_output!();

        // Fixed order: settings, logs, mods, screenshots, resource packs,
        // worlds, shaders, schematics. Optional tabs are hidden instead of
        // removed so the bottom switcher keeps a stable order.
        for page in [
            NavPage::Settings,
            NavPage::Logs,
            NavPage::Mods,
            NavPage::Screenshots,
            NavPage::ResourcePacks,
            NavPage::Worlds,
            NavPage::ShaderPacks,
            NavPage::Schematics,
        ] {
            model.add_tab(page);
        }

        for (_, page) in &model.files {
            model.stack.page(page.widget()).set_visible(false);
        }

        model.stack.connect_visible_child_name_notify({
            let sender = sender.clone();
            move |stack| {
                if let Some(name) = stack.visible_child_name()
                    && let Ok(page) = name.parse::<NavPage>()
                {
                    sender.input(InstanceDetailInput::Navigate(page));
                }
            }
        });

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            InstanceDetailInput::ShowToast(message) => {
                let _ = sender.output(InstanceDetailOutput::ShowToast(message));
            }
            InstanceDetailInput::SetCurrentInstance(id) => {
                self.current = Some(id.clone());
                self.current_page = self.preferred_page();
                self.settings
                    .emit(InstanceSettingsInput::SetCurrentInstance(id.clone()));
                self.mods.emit(ModsInput::SetCurrentInstance(id.clone()));
                self.logs.emit(LogsInput::SetCurrentInstance(id.clone()));
                self.screenshots
                    .emit(ScreenshotsInput::SetInstance(id.clone()));
                self.tab_monitor = None;

                for (_, page) in &self.files {
                    page.emit(FilesInput::SetInstance(id.clone()));
                }

                self.watch_instance(&sender);
                self.refresh_tabs(&sender);
                self.show_page(self.current_page);
            }
            InstanceDetailInput::OpenFolder(kind) => {
                let Some(id) = self.current.as_deref() else {
                    return;
                };
                let instances = self.instances.read();
                let Some(instance) = instances.instance(id) else {
                    return;
                };

                let target_dir = match kind {
                    FolderKind::Root => instance.game_dir().to_path_buf(),
                    FolderKind::Saves => instance.saves_dir(),
                    FolderKind::Screenshots => instance.screenshots_dir(),
                    FolderKind::Mods => instance.mods_dir(),
                    FolderKind::ResourcePacks => instance.resourcepacks_dir(),
                    FolderKind::ShaderPacks => instance.shaderpacks_dir(),
                    FolderKind::Schematics => instance.schematics_dir(),
                    FolderKind::Logs => instance.logs_dir(),
                };

                if target_dir.is_dir() {
                    if let Err(err) = crate::open::open_directory(&target_dir) {
                        let _ = sender.output(InstanceDetailOutput::ShowToast(err));
                    }
                } else {
                    let heading = t!("instance-folder-missing-title", "Folder not found");
                    let body = t!(
                        "instance-folder-missing-body",
                        "This instance is missing “{folder}”. Create it and open it?",
                        folder = kind.label()
                    );
                    let cancel = t!("instance-folder-missing-cancel", "Cancel");
                    let confirm = t!("instance-folder-missing-create", "Create");
                    let dialog = relm4::adw::AlertDialog::new(Some(&heading), Some(&body));
                    dialog.add_responses(&[("cancel", &cancel), ("create", &confirm)]);
                    dialog.set_close_response("cancel");
                    dialog.set_default_response(Some("create"));

                    let sender = sender.clone();
                    dialog.choose(
                        None::<&gtk::Widget>,
                        None::<&gtk::gio::Cancellable>,
                        move |response| {
                            if response == "create" {
                                sender.input(InstanceDetailInput::ConfirmCreateFolder(kind));
                            }
                        },
                    );
                }
            }
            InstanceDetailInput::ConfirmCreateFolder(kind) => {
                let Some(id) = self.current.as_deref() else {
                    return;
                };
                let instances = self.instances.read();
                let Some(instance) = instances.instance(id) else {
                    return;
                };

                let target_dir = match kind {
                    FolderKind::Root => instance.game_dir().to_path_buf(),
                    FolderKind::Saves => instance.saves_dir(),
                    FolderKind::Screenshots => instance.screenshots_dir(),
                    FolderKind::Mods => instance.mods_dir(),
                    FolderKind::ResourcePacks => instance.resourcepacks_dir(),
                    FolderKind::ShaderPacks => instance.shaderpacks_dir(),
                    FolderKind::Schematics => instance.schematics_dir(),
                    FolderKind::Logs => instance.logs_dir(),
                };

                if let Err(err) = Self::open_directory(&target_dir) {
                    let _ = sender.output(InstanceDetailOutput::ShowToast(err));
                }
            }
            InstanceDetailInput::ReloadPage => match self.current_page {
                NavPage::Mods => self.mods.emit(ModsInput::Reload),
                NavPage::Logs => self.logs.emit(LogsInput::Refresh),
                NavPage::Screenshots => self.screenshots.emit(ScreenshotsInput::Reload),
                NavPage::Settings => {}
                page => {
                    let kind = match page {
                        NavPage::ResourcePacks => FilesKind::ResourcePacks,
                        NavPage::ShaderPacks => FilesKind::ShaderPacks,
                        NavPage::Worlds => FilesKind::Worlds,
                        NavPage::Schematics => FilesKind::Schematics,
                        NavPage::Mods
                        | NavPage::Logs
                        | NavPage::Screenshots
                        | NavPage::Settings => {
                            return;
                        }
                    };
                    if let Some((_, controller)) =
                        self.files.iter().find(|(page_kind, _)| *page_kind == kind)
                    {
                        controller.emit(FilesInput::Reload);
                    }
                }
            },
            InstanceDetailInput::RefreshTabs => {
                if self.stack.is_transition_running() {
                    let sender = sender.clone();
                    gtk::glib::timeout_add_local_once(
                        std::time::Duration::from_millis(80),
                        move || sender.input(InstanceDetailInput::RefreshTabs),
                    );
                    return;
                }
                self.refresh_tabs(&sender);
                self.show_page(self.current_page);
            }
            InstanceDetailInput::Refresh => {
                for page in [
                    NavPage::Mods,
                    NavPage::Logs,
                    NavPage::Screenshots,
                    NavPage::ResourcePacks,
                    NavPage::ShaderPacks,
                    NavPage::Worlds,
                    NavPage::Schematics,
                    NavPage::Settings,
                ] {
                    if let Some((widget, _)) = self.tab_widget(page)
                        && self.stack.child_by_name(page.as_str()).is_some()
                    {
                        self.stack.page(&widget).set_title(Some(&page.title()));
                    }
                }

                for (_, page) in &self.files {
                    page.emit(FilesInput::Refresh);
                }
                self.screenshots.emit(ScreenshotsInput::Reload);
            }
            InstanceDetailInput::Navigate(page) => {
                self.current_page = page;
                self.show_page(page);
                self.update_bottom_bar();
            }
            InstanceDetailInput::SelectionModeChanged(active) => {
                self.selection_active = active;
                self.update_bottom_bar();
            }
            InstanceDetailInput::CheckSelectedUpdates { instance_id, files } => {
                if let Some(instance_id) = instance_id {
                    let _ = sender
                        .output(InstanceDetailOutput::CheckSelectedUpdates { instance_id, files });
                }
            }
            InstanceDetailInput::OpenProject {
                host,
                project_id,
                title,
                icon_url,
                instance,
            } => {
                let _ = sender.output(InstanceDetailOutput::OpenProject {
                    host,
                    project_id,
                    title,
                    icon_url,
                    instance,
                });
            }
            InstanceDetailInput::DropFiles(paths) => {
                if self.current_page == NavPage::Screenshots {
                    self.screenshots.emit(ScreenshotsInput::DropFiles(paths));
                } else if self.current_page == NavPage::Mods {
                    self.mods.emit(ModsInput::DropFiles(paths));
                } else if let Some(kind) = resource_kind(self.current_page) {
                    if let Some((_, page)) =
                        self.files.iter().find(|(candidate, _)| *candidate == kind)
                    {
                        page.emit(FilesInput::DropFiles(paths));
                    }
                } else {
                    for path in paths {
                        if is_modpack_path(&path) {
                            let _ = sender.output(InstanceDetailOutput::ImportModpack(path));
                        } else {
                            let _ = sender.output(InstanceDetailOutput::ShowToast(t!(
                                "instance-drop-not-resource",
                                "Drop resource files onto a resource tab"
                            )));
                        }
                    }
                }
            }
            InstanceDetailInput::ImportMods => {
                self.mods.emit(ModsInput::OpenImportDialog);
            }
            InstanceDetailInput::OpenDownload => {
                if let Some(id) = self.current.clone() {
                    let _ = sender.output(InstanceDetailOutput::OpenDownload(id));
                }
            }
            InstanceDetailInput::CheckUpdates => {
                if let Some(id) = self.current.clone() {
                    let _ = sender.output(InstanceDetailOutput::CheckUpdates(id));
                }
            }
            InstanceDetailInput::ResourcesChanged(id) => {
                if self.current.as_deref() == Some(id.as_str()) {
                    self.mods.emit(ModsInput::Reload);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_nav_page_from_str_and_as_str() {
        assert_eq!(NavPage::default(), NavPage::Mods);
        assert_eq!(NavPage::Settings.as_str(), "settings");
        assert_eq!(NavPage::Mods.as_str(), "mods");
        assert_eq!(NavPage::Screenshots.as_str(), "screenshots");

        assert_eq!("settings".parse::<NavPage>(), Ok(NavPage::Settings));
        assert_eq!("mods".parse::<NavPage>(), Ok(NavPage::Mods));
        assert_eq!("screenshots".parse::<NavPage>(), Ok(NavPage::Screenshots));
        assert_eq!("unknown".parse::<NavPage>(), Err(()));
        assert_eq!("Mods".parse::<NavPage>(), Err(()));
        assert_eq!("".parse::<NavPage>(), Err(()));
    }
}
