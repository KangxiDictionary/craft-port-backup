// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::icons::PageIcon;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;

use adw::prelude::*;
use craftport_core::LauncherConfig;
use craftport_core::manager::InstanceManager;
use libadwaita::NavigationPage;
use relm4::prelude::*;
use relm4::{SharedState, SimpleComponent};
use tracing::error;

use crate::pages::instance_detail::mods::{ModsInit, ModsInput, ModsOutput, ModsPage};
use crate::pages::instance_detail::settings::{
    InstanceSettings, InstanceSettingsInit, InstanceSettingsInput, InstanceSettingsOutput,
};
use crate::t;

pub mod mods;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavPage {
    #[default]
    Settings,
    Mods,
}

impl NavPage {
    fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Mods => "mods",
        }
    }

    fn title(self) -> String {
        match self {
            Self::Settings => t!("instance-navigation-page-settings", "Settings"),
            Self::Mods => t!("instance-navigation-page-mods", "Mods"),
        }
    }
}

impl FromStr for NavPage {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "settings" => Ok(Self::Settings),
            "mods" => Ok(Self::Mods),
            _ => Err(()),
        }
    }
}

pub struct InstanceDetail {
    current_page: NavPage,
    current: Option<String>,
    stack: adw::ViewStack,
    instances: Arc<SharedState<InstanceManager>>,
    settings: Controller<InstanceSettings>,
    mods: Controller<ModsPage>,
}

impl InstanceDetail {
    fn current_name(&self) -> String {
        let Some(current) = self.current.as_deref() else {
            return t!("instance-settings-none", "None");
        };
        self.instances
            .read()
            .instance(current)
            .map(|ins| ins.config.name.clone())
            .unwrap_or(t!("instance-settings-none", "None"))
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

        let file = gtk::gio::File::for_path(path);
        if let Err(err) =
            gtk::gio::AppInfo::launch_default_for_uri(&file.uri(), gtk::gio::AppLaunchContext::NONE)
        {
            error!("Failed to open directory '{}': {err}", path.display());
            return Err(t!(
                "instance-detail-error-open-directory",
                "Failed to open directory: {err}",
                err = err,
            ));
        }

        Ok(())
    }
}

#[derive(Debug)]
pub enum InstanceDetailInput {
    ShowToast(String),
    SetCurrentInstance(String),
    OpenFolder(FolderKind),
    Navigate(NavPage),
    ImportMods,
    /// A batch install finished and touched this instance's resources.
    ResourcesChanged(String),
    /// The header "Download Mods" action was activated.
    OpenDownload,
    /// The header "Check for Updates" action was activated.
    CheckUpdates,
    Refresh,
}

#[derive(Debug)]
pub enum InstanceDetailOutput {
    ShowToast(String),
    Back,
    /// Open the download centre bound to this instance.
    OpenDownload(String),
    /// Check this instance's resources for updates.
    CheckUpdates(String),
}

pub struct InstanceDetailInit {
    pub config: Arc<SharedState<LauncherConfig>>,
    pub instances: Arc<SharedState<InstanceManager>>,
    pub icon_cache: Arc<crate::icon_cache::IconCache>,
}

#[relm4::component(pub)]
impl SimpleComponent for InstanceDetail {
    type Init = InstanceDetailInit;
    type Input = InstanceDetailInput;
    type Output = InstanceDetailOutput;

    view! {
        #[root]
        adw::NavigationSplitView {
            #[wrap(Some)]
            set_sidebar = &adw::NavigationPage {

                #[watch]
                set_title: &model.current_name(),

                #[wrap(Some)]
                set_child = &adw::ToolbarView {
                    add_top_bar = &adw::HeaderBar {
                        // The sidebar header is narrow; a window title would be
                        // truncated between the window controls and the menu.
                        set_show_title: false,

                        pack_end = &gtk::MenuButton {
                            set_icon_name: "folder-symbolic",
                            #[watch]
                            set_tooltip_text: Some(&t!("instance-detail-tooltip-open-folder", "Open Folder")),
                            set_popover: Some(&folder_popover),
                        },
                    },
                    #[wrap(Some)]
                    set_content = &gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,

                        adw::ViewSwitcherSidebar {
                            set_vexpand: true,
                            set_stack: Some(stack),
                        },

                        gtk::Separator {},

                        gtk::Button {
                            add_css_class: "flat",
                            set_margin_all: 6,
                            connect_clicked[sender] => move |_| {
                                let _ = sender.output(InstanceDetailOutput::Back);
                            },

                            gtk::Box {
                                set_orientation: gtk::Orientation::Horizontal,
                                set_spacing: 12,
                                set_margin_start: 6,
                                set_margin_end: 6,
                                set_margin_top: 6,
                                set_margin_bottom: 6,

                                gtk::Image {
                                    set_icon_name: Some(PageIcon::Instances.name()),
                                },

                                gtk::Label {
                                    set_hexpand: true,
                                    set_halign: gtk::Align::Start,
                                    #[watch]
                                    set_label: &t!("instance-detail-back-to-instances", "All Instances"),
                                },

                                gtk::Image {
                                    set_icon_name: Some("go-next-symbolic"),
                                    add_css_class: "dim-label",
                                },
                            }
                        },
                    },
                },
            },

            #[wrap(Some)]
            set_content = &NavigationPage {

                #[watch]
                set_title: &model.current_page.title(),

                #[wrap(Some)]
                set_child = &adw::ToolbarView {

                    add_top_bar = &adw::HeaderBar {},

                    #[wrap(Some)]
                    #[local_ref]
                    set_content = stack ->adw::ViewStack {

                        add_titled_with_icon: (model.settings.widget(), Some(NavPage::Settings.as_str()), &NavPage::Settings.title(), PageIcon::Settings.name()),
                        add_titled_with_icon: (model.mods.widget(), Some(NavPage::Mods.as_str()), &NavPage::Mods.title(), PageIcon::Mods.name()),

                        #[watch]
                        set_visible_child_name: model.current_page.as_str(),
                    },
                }
            }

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
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::Root));
                    },
                    adw::ButtonContent {
                        set_icon_name: "folder-symbolic",
                        #[watch]
                        set_label: &t!("instance-folder-root", "Instance Directory"),
                    }
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::Saves));
                    },
                    adw::ButtonContent {
                        set_icon_name: "document-save-symbolic",
                        #[watch]
                        set_label: &t!("instance-folder-saves", "Saves"),
                    }
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::Screenshots));
                    },
                    adw::ButtonContent {
                        set_icon_name: "image-x-generic-symbolic",
                        #[watch]
                        set_label: &t!("instance-folder-screenshots", "Screenshots"),
                    }
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::Mods));
                    },
                    adw::ButtonContent {
                        set_icon_name: PageIcon::Mods.name(),
                        #[watch]
                        set_label: &t!("instance-folder-mods", "Mods"),
                    }
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::ResourcePacks));
                    },
                    adw::ButtonContent {
                        set_icon_name: PageIcon::ResourcePacks.name(),
                        #[watch]
                        set_label: &t!("instance-folder-resourcepacks", "Resource Packs"),
                    }
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::ShaderPacks));
                    },
                    adw::ButtonContent {
                        set_icon_name: PageIcon::ShaderPacks.name(),
                        #[watch]
                        set_label: &t!("instance-folder-shaderpacks", "Shader Packs"),
                    }
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::Schematics));
                    },
                    adw::ButtonContent {
                         set_icon_name: "x-office-drawing-symbolic",
                        #[watch]
                        set_label: &t!("instance-folder-schematics", "Schematics"),
                    }
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked[sender, folder_popover] => move |_| {
                        folder_popover.popdown();
                        sender.input(InstanceDetailInput::OpenFolder(FolderKind::Logs));
                    },
                    adw::ButtonContent {
                        set_icon_name: "utilities-terminal-symbolic",
                        #[watch]
                        set_label: &t!("instance-folder-logs", "Logs"),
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

        let mods = ModsPage::builder()
            .launch(ModsInit {
                config: init.config,
                instances: Arc::clone(&init.instances),
                icon_cache: Arc::clone(&init.icon_cache),
            })
            .forward(sender.input_sender(), |msg| match msg {
                ModsOutput::ShowToast(message) => InstanceDetailInput::ShowToast(message),
                ModsOutput::OpenDownload => InstanceDetailInput::OpenDownload,
                ModsOutput::OpenUpdates => InstanceDetailInput::CheckUpdates,
            });

        let model = Self {
            current_page: NavPage::Settings,
            current: None,
            stack: adw::ViewStack::new(),
            instances: init.instances,
            settings,
            mods,
        };

        let stack = &model.stack;

        let widgets = view_output!();

        model.stack.connect_visible_child_name_notify({
            let sender = sender.clone();
            let split_view = root.clone();
            move |stack| {
                if let Some(name) = stack.visible_child_name()
                    && let Ok(page) = name.parse::<NavPage>()
                {
                    sender.input(InstanceDetailInput::Navigate(page));
                }
                split_view.set_show_content(true);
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
                self.current_page = NavPage::Settings;
                self.settings
                    .emit(InstanceSettingsInput::SetCurrentInstance(id.clone()));
                self.mods.emit(ModsInput::SetCurrentInstance(id));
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

                if let Err(err) = Self::open_directory(&target_dir) {
                    let _ = sender.output(InstanceDetailOutput::ShowToast(err));
                }
            }
            InstanceDetailInput::Refresh => {
                self.stack
                    .page(self.settings.widget())
                    .set_title(Some(&NavPage::Settings.title()));
                self.stack
                    .page(self.mods.widget())
                    .set_title(Some(&NavPage::Mods.title()));
            }
            InstanceDetailInput::Navigate(page) => {
                self.current_page = page;
                if page == NavPage::Mods {
                    self.mods.emit(ModsInput::Reload);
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
        assert_eq!(NavPage::default(), NavPage::Settings);
        assert_eq!(NavPage::Settings.as_str(), "settings");
        assert_eq!(NavPage::Mods.as_str(), "mods");

        assert_eq!("settings".parse::<NavPage>(), Ok(NavPage::Settings));
        assert_eq!("mods".parse::<NavPage>(), Ok(NavPage::Mods));
        assert_eq!("unknown".parse::<NavPage>(), Err(()));
        assert_eq!("Mods".parse::<NavPage>(), Err(()));
        assert_eq!("".parse::<NavPage>(), Err(()));
    }
}
