// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::icons::PageIcon;
use std::collections::HashSet;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use crate::icon_cache::IconCache;
use crate::pages::download::browser::{BrowserInit, BrowserInput, BrowserOutput, BrowserPage};
use crate::pages::download::game::{GameInit, GameInput, GameOutput, GamePage};
use crate::pages::download::java::{JavaInit, JavaOutput, JavaPage};
use crate::t;
use adw::prelude::*;
use craftport_core::java::ManagedJavaVersion;
use craftport_core::java::download::JavaProvider;
use craftport_core::{LauncherConfig, manager::InstanceManager};
use craftport_minecraft::{AssetItemData, ProjectHost, ProjectType, VersionEntry};
use libadwaita::NavigationPage;
use relm4::prelude::*;
use relm4::{SharedState, SimpleComponent};

pub mod browser;
pub mod game;
pub mod java;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavPage {
    #[default]
    Game,
    Mod,
    Modpack,
    ResourcePack,
    Shader,
    Java,
}

impl NavPage {
    fn as_str(self) -> &'static str {
        match self {
            Self::Game => "game",
            Self::Mod => "mod",
            Self::ResourcePack => "resource-pack",
            Self::Shader => "shader",
            Self::Modpack => "modpack",
            Self::Java => "java",
        }
    }

    fn title(self) -> String {
        match self {
            Self::Game => t!("download-navigation-page-game", "Game"),
            Self::Mod => t!("download-navigation-page-mod", "Mods"),
            Self::ResourcePack => t!("download-navigation-page-resource-pack", "Resource Packs"),
            Self::Shader => t!("download-navigation-page-shader", "Shaders"),
            Self::Modpack => t!("download-navigation-page-modpack", "Modpacks"),
            Self::Java => t!("download-navigation-page-java", "Java"),
        }
    }
}

impl FromStr for NavPage {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "game" => Ok(Self::Game),
            "mod" => Ok(Self::Mod),
            "resource-pack" => Ok(Self::ResourcePack),
            "shader" => Ok(Self::Shader),
            "modpack" => Ok(Self::Modpack),
            "java" => Ok(Self::Java),
            _ => Err(()),
        }
    }
}

pub struct DownloadPage {
    current_page: NavPage,
    stack: adw::ViewStack,
    game_page: Controller<GamePage>,
    mod_page: Controller<BrowserPage>,
    modpack_page: Controller<BrowserPage>,
    resource_pack_page: Controller<BrowserPage>,
    shader_page: Controller<BrowserPage>,
    java_page: Controller<JavaPage>,
}

impl DownloadPage {
    fn activate_current_page(&self) {
        match self.current_page {
            NavPage::Game => self.game_page.emit(GameInput::EnsureLoaded),
            NavPage::Mod => self.mod_page.emit(BrowserInput::EnsureLoaded),
            NavPage::Modpack => self.modpack_page.emit(BrowserInput::EnsureLoaded),
            NavPage::ResourcePack => self.resource_pack_page.emit(BrowserInput::EnsureLoaded),
            NavPage::Shader => self.shader_page.emit(BrowserInput::EnsureLoaded),
            NavPage::Java => {}
        }
    }
}

pub struct DownloadInit {
    pub config: Arc<SharedState<LauncherConfig>>,
    pub mgr: Arc<SharedState<InstanceManager>>,
    pub client: reqwest::Client,
    pub cache_dir: PathBuf,
    pub runtimes_dir: PathBuf,
    pub icon_cache: Arc<IconCache>,
}

#[derive(Debug)]
pub enum DownloadInput {
    Navigate(NavPage),
    Refresh,
    SelectGameVersion(VersionEntry),
    ShowToast(String),
    /// The browser confirmed a selection; forward it to the review page.
    InstallResources {
        items: Vec<AssetItemData>,
        instance: Option<String>,
    },
    /// Update the "installed" badges of every browser page.
    SetInstalled(HashSet<(ProjectHost, String)>),
    /// Preselect the instance the browser filters/badges against.
    BindInstance(Option<crate::pages::download::browser::TargetInstance>),
    InstallJava {
        version: ManagedJavaVersion,
        provider: JavaProvider,
    },
    OpenJava,
    Activate,
}

#[derive(Debug)]
pub enum DownloadOutput {
    ShowToast(String),
    Back,
    SelectGameVersion(VersionEntry),
    InstallResources {
        items: Vec<AssetItemData>,
        instance: Option<String>,
    },
    InstallJava {
        version: ManagedJavaVersion,
        provider: JavaProvider,
    },
}

#[relm4::component(pub)]
impl SimpleComponent for DownloadPage {
    type Init = DownloadInit;
    type Input = DownloadInput;
    type Output = DownloadOutput;

    view! {
        #[root]
        adw::NavigationSplitView {
            #[wrap(Some)]
            set_sidebar = &adw::NavigationPage {

                #[watch]
                set_title: &t!("download-page-title", "Download Center"),

                #[wrap(Some)]
                set_child = &adw::ToolbarView {
                    add_top_bar = &adw::HeaderBar {
                        // This header only spans the sidebar, so showing the
                        // window title here just truncates it between the
                        // window controls and the edge of the sidebar. The page
                        // title is shown in the content header instead.
                        set_show_title: false,
                    },
                    #[wrap(Some)]
                    set_content = &gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,

                        adw::ViewSwitcherSidebar {
                            set_vexpand: true,
                            set_stack: Some(stack),
                        },

                        gtk::Separator {},

                        // Leaving the download centre mirrors the "Download
                        // Center" entry at the bottom of the main sidebar, and
                        // keeps the header free of extra buttons.
                        gtk::Button {
                            add_css_class: "flat",
                            set_margin_all: 6,
                            connect_clicked[sender] => move |_| {
                                let _ = sender.output(DownloadOutput::Back);
                            },

                            gtk::Box {
                                set_orientation: gtk::Orientation::Horizontal,
                                set_spacing: 12,
                                set_margin_start: 6,
                                set_margin_end: 6,
                                set_margin_top: 6,
                                set_margin_bottom: 6,

                                gtk::Image {
                                    set_icon_name: Some(PageIcon::Home.name()),
                                },

                                gtk::Label {
                                    set_hexpand: true,
                                    set_halign: gtk::Align::Start,
                                    #[watch]
                                    set_label: &t!("download-page-back-to-main", "Main Menu"),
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

                        add_titled_with_icon: (model.game_page.widget(), Some(NavPage::Game.as_str()), &NavPage::Game.title(), PageIcon::Game.name()),
                        add_titled_with_icon: (model.modpack_page.widget(), Some(NavPage::Modpack.as_str()), &NavPage::Modpack.title(), PageIcon::Modpacks.name()),
                        add_titled_with_icon: (model.mod_page.widget(), Some(NavPage::Mod.as_str()), &NavPage::Mod.title(), PageIcon::Mods.name()),
                        add_titled_with_icon: (model.resource_pack_page.widget(), Some(NavPage::ResourcePack.as_str()), &NavPage::ResourcePack.title(), PageIcon::ResourcePacks.name()),
                        add_titled_with_icon: (model.shader_page.widget(), Some(NavPage::Shader.as_str()), &NavPage::Shader.title(), PageIcon::ShaderPacks.name()),
                        add_titled_with_icon: (model.java_page.widget(), Some(NavPage::Java.as_str()), &NavPage::Java.title(), PageIcon::Java.name()),

                        #[watch]
                        set_visible_child_name: model.current_page.as_str(),
                    },
                }
            }

        },
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        init.config
            .subscribe(sender.input_sender(), |_| DownloadInput::Refresh);

        let game_page = GamePage::builder()
            .launch(GameInit {
                config: Arc::clone(&init.config),
                client: init.client.clone(),
                cache_dir: init.cache_dir.clone(),
            })
            .forward(sender.input_sender(), |msg| match msg {
                GameOutput::Selected(version) => DownloadInput::SelectGameVersion(version),
                GameOutput::ShowToast(message) => DownloadInput::ShowToast(message),
            });

        let launch_browser = |project_type: ProjectType| {
            BrowserPage::builder()
                .launch(BrowserInit {
                    project_type,
                    mgr: Arc::clone(&init.mgr),
                    config: Arc::clone(&init.config),
                    client: init.client.clone(),
                    cache_dir: init.cache_dir.clone(),
                    icon_cache: Arc::clone(&init.icon_cache),
                })
                .forward(sender.input_sender(), |msg| match msg {
                    BrowserOutput::Install { items, instance } => {
                        DownloadInput::InstallResources { items, instance }
                    }
                    BrowserOutput::ShowToast(message) => DownloadInput::ShowToast(message),
                })
        };

        let mod_page = launch_browser(ProjectType::Mod);
        let resource_pack_page = launch_browser(ProjectType::ResourcePack);
        let shader_page = launch_browser(ProjectType::Shader);
        let modpack_page = launch_browser(ProjectType::Modpack);

        let java_page = JavaPage::builder()
            .launch(JavaInit {
                config: Arc::clone(&init.config),
                runtimes_dir: init.runtimes_dir,
            })
            .forward(sender.input_sender(), |msg| match msg {
                JavaOutput::InstallJava { version, provider } => {
                    DownloadInput::InstallJava { version, provider }
                }
            });

        let model = DownloadPage {
            current_page: NavPage::Game,
            stack: adw::ViewStack::new(),
            game_page,
            mod_page,
            modpack_page,
            resource_pack_page,
            shader_page,
            java_page,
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
                    sender.input(DownloadInput::Navigate(page));
                }
                split_view.set_show_content(true);
            }
        });

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            DownloadInput::Refresh => {
                self.stack
                    .page(self.game_page.widget())
                    .set_title(Some(&NavPage::Game.title()));
                self.stack
                    .page(self.modpack_page.widget())
                    .set_title(Some(&NavPage::Modpack.title()));
                self.stack
                    .page(self.mod_page.widget())
                    .set_title(Some(&NavPage::Mod.title()));
                self.stack
                    .page(self.resource_pack_page.widget())
                    .set_title(Some(&NavPage::ResourcePack.title()));
                self.stack
                    .page(self.shader_page.widget())
                    .set_title(Some(&NavPage::Shader.title()));
                self.stack
                    .page(self.java_page.widget())
                    .set_title(Some(&NavPage::Java.title()));
            }
            DownloadInput::SelectGameVersion(version) => {
                let _ = sender.output(DownloadOutput::SelectGameVersion(version));
            }
            DownloadInput::ShowToast(message) => {
                let _ = sender.output(DownloadOutput::ShowToast(message));
            }
            DownloadInput::InstallResources { items, instance } => {
                let _ = sender.output(DownloadOutput::InstallResources { items, instance });
            }
            DownloadInput::BindInstance(instance) => {
                self.mod_page
                    .emit(BrowserInput::SelectTargetInstance(instance.clone()));
                self.modpack_page
                    .emit(BrowserInput::SelectTargetInstance(instance.clone()));
                self.resource_pack_page
                    .emit(BrowserInput::SelectTargetInstance(instance.clone()));
                self.shader_page
                    .emit(BrowserInput::SelectTargetInstance(instance));
            }
            DownloadInput::SetInstalled(installed) => {
                self.mod_page
                    .emit(BrowserInput::SetInstalled(installed.clone()));
                self.modpack_page
                    .emit(BrowserInput::SetInstalled(installed.clone()));
                self.resource_pack_page
                    .emit(BrowserInput::SetInstalled(installed.clone()));
                self.shader_page.emit(BrowserInput::SetInstalled(installed));
            }
            DownloadInput::Navigate(nav) => {
                self.current_page = nav;
                self.activate_current_page();
            }
            DownloadInput::Activate => {
                self.activate_current_page();
            }
            DownloadInput::InstallJava { version, provider } => {
                let _ = sender.output(DownloadOutput::InstallJava { version, provider });
            }
            DownloadInput::OpenJava => {
                self.current_page = NavPage::Java;
                self.activate_current_page();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_download_nav_page_default_as_str_and_title() {
        assert_eq!(NavPage::default(), NavPage::Game);

        let cases = [
            (NavPage::Game, "game", "Game"),
            (NavPage::Mod, "mod", "Mods"),
            (NavPage::Modpack, "modpack", "Modpacks"),
            (NavPage::ResourcePack, "resource-pack", "Resource Packs"),
            (NavPage::Shader, "shader", "Shaders"),
            (NavPage::Java, "java", "Java"),
        ];
        for (page, expected_str, expected_title) in cases {
            assert_eq!(page.as_str(), expected_str);
            assert_eq!(page.title(), expected_title);
        }
    }

    #[test]
    fn test_download_nav_page_from_str() {
        assert_eq!("game".parse::<NavPage>(), Ok(NavPage::Game));
        assert_eq!("mod".parse::<NavPage>(), Ok(NavPage::Mod));
        assert_eq!("modpack".parse::<NavPage>(), Ok(NavPage::Modpack));
        assert_eq!(
            "resource-pack".parse::<NavPage>(),
            Ok(NavPage::ResourcePack)
        );
        assert_eq!("shader".parse::<NavPage>(), Ok(NavPage::Shader));
        assert_eq!("java".parse::<NavPage>(), Ok(NavPage::Java));

        assert_eq!("".parse::<NavPage>(), Err(()));
        assert_eq!("unknown".parse::<NavPage>(), Err(()));
    }
}
