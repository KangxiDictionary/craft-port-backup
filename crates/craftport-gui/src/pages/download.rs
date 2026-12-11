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
use craftport_core::java::ManagedJavaVersion;
use craftport_core::java::download::JavaProvider;
use craftport_core::{LauncherConfig, manager::InstanceManager};
use craftport_minecraft::{AssetItemData, ProjectHost, ProjectType, VersionEntry};
use gtk::prelude::*;
use relm4::prelude::*;
use relm4::{SharedState, SimpleComponent, tokio};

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
    config: Arc<SharedState<LauncherConfig>>,
    stack: adw::ViewStack,
    game_page: Controller<GamePage>,
    mod_page: Controller<BrowserPage>,
    modpack_page: Controller<BrowserPage>,
    resource_pack_page: Controller<BrowserPage>,
    shader_page: Controller<BrowserPage>,
    java_page: Controller<JavaPage>,
    switcher_bar: adw::ViewSwitcherBar,
    selected_pages: Vec<ProjectType>,
    page_cell: std::rc::Rc<std::cell::Cell<NavPage>>,
}

impl DownloadPage {
    fn update_switcher(&self) {
        let project_type = match self.current_page {
            NavPage::Mod => Some(ProjectType::Mod),
            NavPage::Modpack => Some(ProjectType::Modpack),
            NavPage::ResourcePack => Some(ProjectType::ResourcePack),
            NavPage::Shader => Some(ProjectType::Shader),
            NavPage::Game | NavPage::Java => None,
        };
        let hide = project_type.is_some_and(|kind| self.selected_pages.contains(&kind));
        self.switcher_bar.set_reveal(!hide);
    }

    fn focus_current_browser(&self) {
        let page = match self.current_page {
            NavPage::Mod => Some(&self.mod_page),
            NavPage::Modpack => Some(&self.modpack_page),
            NavPage::ResourcePack => Some(&self.resource_pack_page),
            NavPage::Shader => Some(&self.shader_page),
            NavPage::Game | NavPage::Java => None,
        };

        if let Some(page) = page {
            page.emit(BrowserInput::KeyboardFocusList);
        }
    }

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
    pub installed_events: tokio::sync::broadcast::Sender<crate::install::InstalledResource>,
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
    /// Show the project details page.
    OpenDetails {
        item: AssetItemData,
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
    /// A browser's selection changed; hide the bottom bar while it is active.
    SelectionChanged(ProjectType, bool),
    /// Keyboard shortcut routed from the download page to the active browser.
    BrowserShortcut(BrowserShortcut),
}

#[derive(Debug, Clone, Copy)]
pub enum BrowserShortcut {
    Toggle,
    Open,
    Move(i32),
    Range(i32),
    Prev,
    Next,
    First,
    Last,
    Scroll(bool),
}

#[derive(Debug)]
pub enum DownloadOutput {
    ShowToast(String),
    SelectGameVersion(VersionEntry),
    InstallResources {
        items: Vec<AssetItemData>,
        instance: Option<String>,
    },
    /// Show the project details page.
    OpenDetails {
        item: AssetItemData,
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
        adw::ToolbarView {
            add_top_bar = &adw::HeaderBar {
                set_show_start_title_buttons: false,
                set_show_end_title_buttons: false,

                #[wrap(Some)]
                set_title_widget = &adw::WindowTitle {
                    set_title: &t!("download-page-title", "Download Center"),
                },
            },

            #[wrap(Some)]
            #[local_ref]
            set_content = stack ->adw::ViewStack {
                set_enable_transitions: true,

                add_titled_with_icon: (model.game_page.widget(), Some(NavPage::Game.as_str()), &NavPage::Game.title(), PageIcon::Game.name()),
                add_titled_with_icon: (model.modpack_page.widget(), Some(NavPage::Modpack.as_str()), &NavPage::Modpack.title(), PageIcon::Modpacks.name()),
                add_titled_with_icon: (model.mod_page.widget(), Some(NavPage::Mod.as_str()), &NavPage::Mod.title(), PageIcon::Mods.name()),
                add_titled_with_icon: (model.resource_pack_page.widget(), Some(NavPage::ResourcePack.as_str()), &NavPage::ResourcePack.title(), PageIcon::ResourcePacks.name()),
                add_titled_with_icon: (model.shader_page.widget(), Some(NavPage::Shader.as_str()), &NavPage::Shader.title(), PageIcon::ShaderPacks.name()),
                add_titled_with_icon: (model.java_page.widget(), Some(NavPage::Java.as_str()), &NavPage::Java.title(), PageIcon::Java.name()),

                #[watch]
                set_visible_child_name: model.current_page.as_str(),
            },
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
                    installed_events: init.installed_events.clone(),
                })
                .forward(sender.input_sender(), move |msg| match msg {
                    BrowserOutput::Install { items, instance } => {
                        DownloadInput::InstallResources { items, instance }
                    }
                    BrowserOutput::OpenDetails { item, instance } => {
                        DownloadInput::OpenDetails { item, instance }
                    }
                    BrowserOutput::ShowToast(message) => DownloadInput::ShowToast(message),
                    BrowserOutput::SelectionChanged(selected) => {
                        DownloadInput::SelectionChanged(project_type, selected)
                    }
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
            config: Arc::clone(&init.config),
            stack: adw::ViewStack::new(),
            game_page,
            mod_page,
            modpack_page,
            resource_pack_page,
            shader_page,
            java_page,
            switcher_bar: adw::ViewSwitcherBar::new(),
            selected_pages: Vec::new(),
            page_cell: std::rc::Rc::new(std::cell::Cell::new(NavPage::Game)),
        };

        let stack = &model.stack;

        model.switcher_bar.set_stack(Some(stack));
        model.switcher_bar.set_reveal(true);
        root.add_bottom_bar(&model.switcher_bar);

        let widgets = view_output!();

        let key_root = root.clone();
        let focus_root = root.clone();
        let key_config = Arc::clone(&model.config);
        let page_cell = std::rc::Rc::clone(&model.page_cell);
        let switcher = model.switcher_bar.clone();
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed({
            let sender = sender.clone();

            move |_, key, _, state| {
                if !key_config.read().keyboard_shortcuts {
                    return gtk::glib::Propagation::Proceed;
                }

                if !matches!(
                    page_cell.get(),
                    NavPage::Mod | NavPage::Modpack | NavPage::ResourcePack | NavPage::Shader
                ) {
                    return gtk::glib::Propagation::Proceed;
                }

                let focus = focus_root
                    .root()
                    .and_then(|root| root.downcast::<gtk::Window>().ok())
                    .and_then(|window| gtk::prelude::GtkWindowExt::focus(&window))
                    .filter(|_| focus_root.is_mapped());

                if crate::widgets::shortcuts::is_text_input(focus.as_ref()) {
                    return gtk::glib::Propagation::Proceed;
                }

                let focus_in_switcher = focus
                    .as_ref()
                    .is_some_and(|focus| &switcher == focus || switcher.is_ancestor(focus));
                let button = crate::widgets::shortcuts::is_button(focus.as_ref());
                let shift = state.contains(gtk::gdk::ModifierType::SHIFT_MASK);
                let ctrl = state.contains(gtk::gdk::ModifierType::CONTROL_MASK);

                let shortcut = match key {
                    gtk::gdk::Key::space if !button || focus_in_switcher => BrowserShortcut::Toggle,
                    gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter
                        if !button || focus_in_switcher =>
                    {
                        BrowserShortcut::Open
                    }
                    gtk::gdk::Key::Up if shift => BrowserShortcut::Range(-1),
                    gtk::gdk::Key::Down if shift => BrowserShortcut::Range(1),
                    gtk::gdk::Key::Up => BrowserShortcut::Move(-1),
                    gtk::gdk::Key::Down => BrowserShortcut::Move(1),
                    gtk::gdk::Key::Left => BrowserShortcut::Prev,
                    gtk::gdk::Key::Right => BrowserShortcut::Next,
                    gtk::gdk::Key::Home if ctrl => BrowserShortcut::First,
                    gtk::gdk::Key::End if ctrl => BrowserShortcut::Last,
                    gtk::gdk::Key::Home => BrowserShortcut::Scroll(false),
                    gtk::gdk::Key::End => BrowserShortcut::Scroll(true),
                    _ => return gtk::glib::Propagation::Proceed,
                };

                sender.input(DownloadInput::BrowserShortcut(shortcut));
                gtk::glib::Propagation::Stop
            }
        });
        key_root.add_controller(keys);

        model.stack.connect_visible_child_name_notify({
            let sender = sender.clone();
            move |stack| {
                if let Some(name) = stack.visible_child_name()
                    && let Ok(page) = name.parse::<NavPage>()
                {
                    sender.input(DownloadInput::Navigate(page));
                }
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
            DownloadInput::OpenDetails { item, instance } => {
                let _ = sender.output(DownloadOutput::OpenDetails { item, instance });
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
                self.page_cell.set(nav);
                self.activate_current_page();
                self.focus_current_browser();
                self.update_switcher();
            }
            DownloadInput::BrowserShortcut(shortcut) => {
                let page = match self.current_page {
                    NavPage::Mod => &self.mod_page,
                    NavPage::Modpack => &self.modpack_page,
                    NavPage::ResourcePack => &self.resource_pack_page,
                    NavPage::Shader => &self.shader_page,
                    NavPage::Game | NavPage::Java => return,
                };

                let input = match shortcut {
                    BrowserShortcut::Toggle => BrowserInput::KeyboardToggle,
                    BrowserShortcut::Open => BrowserInput::KeyboardOpen,
                    BrowserShortcut::Move(delta) => BrowserInput::KeyboardMove(delta),
                    BrowserShortcut::Range(delta) => BrowserInput::KeyboardRange(delta),
                    BrowserShortcut::Prev => BrowserInput::PrevPage,
                    BrowserShortcut::Next => BrowserInput::NextPage,
                    BrowserShortcut::First => BrowserInput::FirstPage,
                    BrowserShortcut::Last => BrowserInput::LastPage,
                    BrowserShortcut::Scroll(bottom) => BrowserInput::KeyboardScroll(bottom),
                };
                page.emit(input);
            }
            DownloadInput::SelectionChanged(project_type, selected) => {
                self.selected_pages.retain(|kind| *kind != project_type);

                if selected {
                    self.selected_pages.push(project_type);
                }

                self.update_switcher();
            }
            DownloadInput::Activate => {
                self.activate_current_page();
                self.focus_current_browser();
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
