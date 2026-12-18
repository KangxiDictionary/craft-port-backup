// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::icons::PageIcon;
use relm4::tokio;
use std::{collections::HashSet, path::PathBuf, str::FromStr, sync::Arc, time::Duration};

use crate::{
    drag_drop::{DropHint, dropped_paths, is_modpack_path, modpack_hint},
    i18n::{LocalizeError, apply_language},
    icon_cache::IconCache,
    install::{
        InstallContext, InstallTarget, InstalledResource, ModpackInstallSource,
        ResourceInstallItem, UndoRegistry, spawn_install, spawn_java_install,
        spawn_modpack_install, spawn_resource_install, spawn_undo_task,
    },
    pages::{
        accounts::{AccountsInit, AccountsOutput, AccountsPage},
        details::{DetailsInit, DetailsInput, DetailsOutput, DetailsPage},
        download::{
            BrowserShortcut, DownloadInit, DownloadInput, DownloadOutput, DownloadPage,
            browser::TargetInstance,
        },
        home::{HomeInit, HomeInput, HomeOutput, HomePage},
        installer::{InstallerInit, InstallerInput, InstallerOutput, InstallerPage},
        instance_detail::{
            InstanceDetail, InstanceDetailInit, InstanceDetailInput, InstanceDetailOutput,
            mods::RunningMods,
        },
        instances::{InstancesInit, InstancesPage, InstancesPageInput, InstancesPageOutput},
        settings::{SettingsInit, SettingsInput, SettingsOutput, SettingsPage, SettingsScope},
        tasks::{TasksInit, TasksPage},
        updates::{UpdateInit, UpdateInput, UpdateOutput, UpdatePage},
    },
    skin::SkinCache,
    t,
    widgets::{
        about, crash_dialog,
        ms_login::{MsLoginDialog, MsLoginInit, MsLoginInput, MsLoginOutput},
    },
};
use adw::prelude::*;
use craftport_minecraft::{AssetItemData, ModpackManifest, VersionEntry};
use gtk::prelude::*;
use libadwaita::NavigationPage;
use parking_lot::Mutex;
use relm4::{SharedState, prelude::*};

use craftport_auth::AccountStore;
use craftport_core::{
    Instance, LauncherConfig, LauncherDirs,
    crash::CrashContext,
    java::{JavaInstallation, JavaSource, ManagedJavaVersion, download::JavaProvider},
    manager::InstanceManager,
    task::{TaskId, TaskManager},
};
use tracing::{error, warn};

const USER_AGENT: &str = concat!(
    "Mozilla/5.0 (X11; Linux x86_64) CraftPort/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/craftportapp/craft-port)"
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppView {
    #[default]
    Main,
    InstanceDetail,
    Download,
    Installer,
    Updates,
    LauncherSettings,
    Details,
}
impl AppView {
    /// Tag of the navigation page for this view.
    const fn tag(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::InstanceDetail => "instance",
            Self::Download => "download",
            Self::Installer => "installer",
            Self::Updates => "updates",
            Self::LauncherSettings => "launcher-settings",
            Self::Details => "details",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavPage {
    #[default]
    Home,
    Instances,
    Tasks,
    Accounts,
    Settings,
}

const NAV_PAGES: [NavPage; 5] = [
    NavPage::Home,
    NavPage::Instances,
    NavPage::Tasks,
    NavPage::Accounts,
    NavPage::Settings,
];

impl NavPage {
    fn icon(self) -> &'static str {
        match self {
            Self::Home => PageIcon::Home.name(),
            Self::Instances => PageIcon::Instances.name(),
            Self::Tasks => PageIcon::Tasks.name(),
            Self::Accounts => PageIcon::Accounts.name(),
            Self::Settings => PageIcon::Settings.name(),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Instances => "instances",
            Self::Accounts => "accounts",
            Self::Settings => "settings",
            Self::Tasks => "tasks",
        }
    }

    fn title(self) -> String {
        match self {
            Self::Home => t!("navigation-page-home", "Home"),
            Self::Instances => t!("navigation-page-instances", "Instances"),
            Self::Accounts => t!("navigation-page-accounts", "Accounts"),
            Self::Settings => t!("navigation-page-settings", "Game Settings"),
            Self::Tasks => t!("navigation-page-tasks", "Tasks"),
        }
    }
}

impl FromStr for NavPage {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "home" => Ok(Self::Home),
            "instances" => Ok(Self::Instances),
            "accounts" => Ok(Self::Accounts),
            "settings" => Ok(Self::Settings),
            "tasks" => Ok(Self::Tasks),
            _ => Err(()),
        }
    }
}

/// Recursively show or hide the window buttons of every header bar.
fn set_window_buttons(widget: &gtk::Widget, show: bool) {
    if let Some(header) = widget.downcast_ref::<adw::HeaderBar>() {
        header.set_show_start_title_buttons(show);
        header.set_show_end_title_buttons(show);
    }

    let mut child = widget.first_child();

    while let Some(current) = child {
        set_window_buttons(&current, show);
        child = current.next_sibling();
    }
}

pub struct AppModel {
    current_page: NavPage,
    sidebar: gtk::ListBox,
    /// Navigation stack of the window: one sidebar, everything else pushed.
    nav_view: adw::NavigationView,
    instance_page: adw::NavigationPage,
    download_view: adw::NavigationPage,
    installer_view: adw::NavigationPage,
    updates_view: adw::NavigationPage,
    launcher_settings_view: adw::NavigationPage,
    details_page: Controller<DetailsPage>,
    details_view: adw::NavigationPage,
    /// Used to pop up hint messages or errors below.
    toast_overlay: adw::ToastOverlay,
    /// Context-sensitive feedback shown while files are dragged over the window.
    drag_hint: Option<DropHint>,
    home_page: Controller<HomePage>,
    instances_page: Controller<InstancesPage>,
    accounts_page: Controller<AccountsPage>,
    settings_page: Controller<SettingsPage>,
    launcher_settings_page: Controller<SettingsPage>,
    tasks_page: Controller<TasksPage>,
    download_page: Controller<DownloadPage>,
    update_page: Controller<UpdatePage>,
    installer_page: Controller<InstallerPage>,
    ms_login: Controller<MsLoginDialog>,

    instance_detail: Controller<InstanceDetail>,
    stack: adw::ViewStack,
    primary_menu: gtk::gio::Menu,

    #[allow(dead_code)]
    config: Arc<SharedState<LauncherConfig>>,
    #[allow(dead_code)]
    accounts: Arc<SharedState<AccountStore>>,
    #[allow(dead_code)]
    instances: Arc<SharedState<InstanceManager>>,

    client: reqwest::Client,
    bulk_client: reqwest::Client,

    #[allow(dead_code)]
    tasks: Arc<TaskManager>,
    dirs: LauncherDirs,
    active_install: Arc<Mutex<Option<String>>>,
    installed_events: tokio::sync::broadcast::Sender<InstalledResource>,
    game_running: Arc<SharedState<bool>>,
    running_mods: RunningMods,
    undo_registry: UndoRegistry,
    /// Current sidebar page, shared with the window key controller.
    page_cell: std::rc::Rc<std::cell::Cell<NavPage>>,
}

impl AppModel {
    /// Whether a navigation page is currently visible.
    fn shows(&self, page: AppView) -> bool {
        self.nav_view.visible_page_tag().as_deref() == Some(page.tag())
    }

    /// Push a page, or return to it when it is already visible.
    fn open_page(&mut self, page: AppView) {
        self.drag_hint = None;

        if self.shows(page) {
            return;
        }

        if matches!(page, AppView::Main) {
            self.nav_view.pop_to_tag(page.tag());
        } else {
            self.nav_view.push_by_tag(page.tag());
        }
    }

    fn update_drag_hint(&mut self) {
        let hint = if self.shows(AppView::InstanceDetail) {
            Some(self.instance_detail.model().drop_hint())
        } else if self.shows(AppView::Installer)
            && self.installer_page.model().is_manual_downloads()
        {
            // The manual-download page owns its more specific drop feedback.
            None
        } else {
            Some(modpack_hint())
        };

        if self.drag_hint != hint {
            self.drag_hint = hint;
        }
    }

    fn drag_hint_icon(&self) -> Option<&'static str> {
        self.drag_hint.as_ref().map(|hint| hint.icon)
    }

    fn drag_hint_title(&self) -> String {
        self.drag_hint
            .as_ref()
            .map(|hint| hint.title.clone())
            .unwrap_or_default()
    }

    fn drag_hint_detail(&self) -> String {
        self.drag_hint
            .as_ref()
            .map(|hint| hint.detail.clone())
            .unwrap_or_default()
    }

    /// Pop the current page (header bar back button behaviour).
    fn back(&mut self) {
        self.drag_hint = None;
        self.nav_view.pop();
    }

    /// Show or hide the window buttons on every pushed page.
    fn apply_subpage_window_buttons(&self) {
        let show = !self.config.read().hide_window_buttons_on_subpages;

        for page in [
            &self.instance_page,
            &self.download_view,
            &self.installer_view,
            &self.updates_view,
            &self.launcher_settings_view,
        ] {
            if let Some(child) = page.child() {
                set_window_buttons(&child, show);
            }
        }
    }

    /// Mirror the current page into the sidebar's selected row.
    fn select_sidebar(&self, page: NavPage) {
        let Some(index) = NAV_PAGES.iter().position(|candidate| *candidate == page) else {
            return;
        };
        let index = index as i32;

        if self.sidebar.selected_row().map(|row| row.index()) != Some(index)
            && let Some(row) = self.sidebar.row_at_index(index)
        {
            self.sidebar.select_row(Some(&row));
        }
    }

    fn install_context(&self) -> InstallContext {
        InstallContext {
            mgr: Arc::clone(&self.instances),
            client: self.client.clone(),
            bulk_client: self.bulk_client.clone(),
            dirs: self.dirs.clone(),
            config: Arc::clone(&self.config),
            active_install: Arc::clone(&self.active_install),
            installed_events: self.installed_events.clone(),
            undo_registry: self.undo_registry.clone(),
        }
    }
    fn populate_primary_menu(menu: &gtk::gio::Menu) {
        menu.remove_all();

        let tools = gtk::gio::Menu::new();
        tools.append(
            Some(&t!("app-menu-open-logs", "Open Logs Folder")),
            Some("win.open-logs"),
        );

        let settings_section = gtk::gio::Menu::new();
        settings_section.append(
            Some(&t!("app-menu-launcher-settings", "Launcher Settings")),
            Some("win.launcher-settings"),
        );

        let app_section = gtk::gio::Menu::new();
        app_section.append(Some(&t!("app-menu-about", "About")), Some("win.about"));
        app_section.append(
            Some(&t!("app-menu-credits", "Credits")),
            Some("win.credits"),
        );

        menu.append_section(None, &settings_section);
        menu.append_section(None, &tools);
        menu.append_section(None, &app_section);
    }
}

#[derive(Debug, Clone, Copy)]
pub enum InstanceShortcut {
    Move(i32),
    Edge(bool),
    Activate,
    Open,
}

#[derive(Debug)]
pub enum AppMsg {
    Navigate(NavPage),
    ShowToast(String),
    StartMicrosoftLogin,
    /// Open the reauth dialog; the String is the expired username.
    PromptReauth(String),
    /// Open the instance details page; the String is the instance id.
    OpenInstanceDetail(String),
    OpenDownload,
    /// Open the download centre on the "Game" page (install a new instance).
    OpenGameDownload,
    /// Open the download centre with the catalogue bound to an instance.
    OpenDownloadForInstance(String),
    /// Show the details page of a project.
    OpenResourceDetails {
        item: craftport_minecraft::AssetItemData,
        instance: Option<String>,
    },
    /// Check the installed resources of an instance for updates.
    OpenUpdates(String),
    CloseUpdates,
    CloseDownload,
    OpenVanillaInstaller(VersionEntry),
    CloseInstaller,
    InstanceCreated(Box<Instance>, VersionEntry),
    /// Open the review page with the resources chosen in the download centre.
    OpenResourceReview {
        items: Vec<AssetItemData>,
        instance: Option<String>,
    },
    ResourceInstall {
        items: Vec<ResourceInstallItem>,
        target: InstallTarget,
    },
    /// A batch install finished; refresh the affected instance's resource list.
    ResourcesChanged(String),
    /// A game process started or exited.
    GameRunningChanged(bool),
    /// Undo the last resource task of an instance.
    UndoTask(TaskId),
    /// Keyboard navigation on the instance management page.
    InstanceShortcut(InstanceShortcut),
    /// Go back one navigation page.
    Back,
    /// Files were dropped onto the window.
    DropFiles(Vec<PathBuf>),
    /// A drag entered or moved within the window.
    DragHover,
    /// The active drag left the window or finished.
    DragLeft,
    /// A game process started for this instance.
    GameStarted(String),
    /// Keyboard shortcut for the active download browser.
    DownloadShortcut(BrowserShortcut),
    /// Check updates only for the given installed files.
    CheckSelectedUpdates {
        instance_id: String,
        files: Vec<String>,
    },
    InstallModpack {
        name: String,
        source: ModpackInstallSource,
    },
    ImportLocalModpack(PathBuf),
    LocalModpackParsed {
        path: PathBuf,
        result: Result<Box<ModpackManifest>, String>,
    },
    OpenManualDownloads {
        instance_id: String,
        launch_after: bool,
    },
    InstallJava {
        version: ManagedJavaVersion,
        provider: JavaProvider,
    },
    OpenJavaDownload,
    LaunchBypass(String),
    JavaScanFinished(Vec<JavaInstallation>),
    JavaRemoved(PathBuf),
    OpenLogsFolder,
    ShowAbout,
    ShowCredits,
    OpenLauncherSettings,
    GameCrashed(Box<CrashContext>),
    Refresh,
    Quit,
}

#[relm4::component(pub)]
impl SimpleComponent for AppModel {
    type Input = AppMsg;

    type Output = ();

    type Init = LauncherDirs;

    view! {
        #[root]
        adw::ApplicationWindow {
            set_title: Some("Craft Port"),
            set_default_width: 860,
            set_default_height: 540,

            add_controller = gtk::DropTarget::new(
                gtk::glib::Type::INVALID,
                gtk::gdk::DragAction::COPY,
            ) {
                set_types: &[
                    gtk::gdk::FileList::static_type(),
                    gtk::gio::File::static_type(),
                ],

                connect_enter[sender] => move |_, _, _| {
                    sender.input(AppMsg::DragHover);
                    gtk::gdk::DragAction::COPY
                },

                connect_motion[sender] => move |_, _, _| {
                    sender.input(AppMsg::DragHover);
                    gtk::gdk::DragAction::COPY
                },

                connect_leave[sender] => move |_| {
                    sender.input(AppMsg::DragLeft);
                },

                connect_drop[sender] => move |_, value, _, _| {
                    sender.input(AppMsg::DragLeft);
                    let paths = dropped_paths(value);

                    if paths.is_empty() {
                        false
                    } else {
                        sender.input(AppMsg::DropFiles(paths));
                        true
                    }
                }
            },

            gtk::Overlay {
                #[wrap(Some)]
                #[local_ref]
                set_child = toast_overlay -> adw::ToastOverlay {

                #[name = "nav_view"]
                adw::NavigationView {
                    // Root page: the persistent sidebar + content split view.
                    adw::NavigationPage {
                        set_tag: Some("main"),
                        set_title: "Craft Port",
                        #[wrap(Some)]
                        set_child = &adw::NavigationSplitView {
                        #[wrap(Some)]
                        set_sidebar = &adw::NavigationPage {

                            set_title: "Craft Port",

                            #[wrap(Some)]
                            set_child = &adw::ToolbarView {
                                add_top_bar = &adw::HeaderBar {
                                    // The sidebar header is narrow; showing the
                                    // window title there just truncates it to
                                    // "Craf…" between the window controls and the
                                    // menu button. The page title lives in the
                                    // content header instead.
                                    set_show_title: false,

                                    pack_end = &gtk::MenuButton {
                                        set_icon_name: "open-menu-symbolic",
                                        set_primary: true,
                                        #[watch]
                                        set_tooltip_text: Some(&t!("app-menu-tooltip", "Main Menu")),
                                        set_menu_model: Some(&model.primary_menu),
                                    },
                                },
                                #[wrap(Some)]
                                set_content = &gtk::Box {
                                    set_orientation: gtk::Orientation::Vertical,

                                    #[local_ref]
                                    sidebar -> gtk::ListBox {
                                        set_vexpand: true,
                                        set_valign: gtk::Align::Start,
                                    },

                                    gtk::Separator {},

                                    gtk::Button {
                                        add_css_class: "flat",
                                        set_margin_all: 6,
                                        connect_clicked => AppMsg::OpenDownload,

                                        gtk::Box {
                                            set_orientation: gtk::Orientation::Horizontal,
                                            set_spacing: 12,
                                            set_margin_start: 6,
                                            set_margin_end: 6,
                                            set_margin_top: 6,
                                            set_margin_bottom: 6,

                                            gtk::Image {
                                                set_icon_name: Some(PageIcon::Downloads.name()),
                                            },

                                            gtk::Label {
                                                set_hexpand: true,
                                                set_halign: gtk::Align::Start,
                                                #[watch]
                                                set_label: &t!("navigation-page-download", "Download Center"),
                                            },

                                            gtk::Image {
                                                set_icon_name: Some("go-next-symbolic"),
                                                add_css_class: "dim-label",
                                            },

                                        }
                                    },

                                }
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
                                    set_enable_transitions: true,
                                    add_titled_with_icon: (model.home_page.widget(), Some(NavPage::Home.as_str()), &NavPage::Home.title(), PageIcon::Home.name()),
                                    add_titled_with_icon: (model.instances_page.widget(), Some(NavPage::Instances.as_str()), &NavPage::Instances.title(), PageIcon::Instances.name()),
                                    add_titled_with_icon: (model.tasks_page.widget(), Some(NavPage::Tasks.as_str()), &NavPage::Tasks.title(), PageIcon::Tasks.name()),
                                    add_titled_with_icon: (model.accounts_page.widget(), Some(NavPage::Accounts.as_str()), &NavPage::Accounts.title(), PageIcon::Accounts.name()),
                                    add_titled_with_icon: (model.settings_page.widget(), Some(NavPage::Settings.as_str()), &NavPage::Settings.title(), PageIcon::Settings.name()),

                                    #[watch]
                                    set_visible_child_name: model.current_page.as_str(),
                                },
                            }
                        }

                    }
                    },
                },
                },

                add_overlay = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_spacing: 12,
                    set_halign: gtk::Align::Center,
                    set_valign: gtk::Align::Center,
                    set_can_target: false,
                    set_can_focus: false,
                    add_css_class: "drag-drop-hint",
                    #[watch]
                    set_visible: model.drag_hint.is_some(),

                    gtk::Image {
                        #[watch]
                        set_icon_name: model.drag_hint_icon(),
                        set_pixel_size: 36,
                        add_css_class: "drag-drop-hint-icon",
                    },

                    gtk::Label {
                        add_css_class: "drag-drop-hint-title",
                        set_halign: gtk::Align::Center,
                        #[watch]
                        set_label: &model.drag_hint_title(),
                    },

                    gtk::Label {
                        set_halign: gtk::Align::Center,
                        set_justify: gtk::Justification::Center,
                        set_wrap: true,
                        set_width_chars: 32,
                        set_max_width_chars: 44,
                        add_css_class: "dim-label",
                        #[watch]
                        set_label: &model.drag_hint_detail(),
                    },
                },
            },
        },
    }

    fn init(
        dirs: Self::Init,
        root: Self::Root,
        sender: relm4::prelude::ComponentSender<Self>,
    ) -> relm4::prelude::ComponentParts<Self> {
        // Initialize launcher core

        let config = match LauncherConfig::load_or_recommended(&dirs.config_file()) {
            Ok(cfg) => cfg,
            Err(err) => {
                error!("Failed to load config, using defaults: {err}");
                let err = t!(
                    "app-init-error-load-config",
                    "Failed to load config, using defaults: {err}",
                    err = err
                );
                sender.input(AppMsg::ShowToast(err));
                LauncherConfig::default()
            }
        };

        apply_language(config.language);
        config.apply_proxy_env_at_startup();

        let config_state = Arc::new(SharedState::<LauncherConfig>::new());
        *config_state.write() = config;

        let accounts_path = dirs.accounts_file();
        let store = match AccountStore::load_or_default(&accounts_path) {
            Ok(s) => s,
            Err(err) => {
                error!("Failed to load accounts, using defaults: {err}");
                let err_msg = t!(
                    "app-init-error-load-accounts",
                    "Failed to load accounts, using defaults: {err}",
                    err = err
                );
                sender.input(AppMsg::ShowToast(err_msg));
                AccountStore::default()
            }
        };
        let accounts_state = Arc::new(SharedState::<AccountStore>::new());
        *accounts_state.write() = store;

        let instances_mgr =
            match InstanceManager::load(dirs.versions_dir(), dirs.config_dir().to_path_buf()) {
                Ok(s) => s,
                Err(err) => {
                    error!("Failed to load instances, using defaults: {err}");
                    let err_msg = t!(
                        "app-init-error-load-instances",
                        "Failed to load instances, using defaults: {err}",
                        err = err
                    );
                    sender.input(AppMsg::ShowToast(err_msg));
                    InstanceManager::default()
                }
            };

        let instances_state = Arc::new(SharedState::<InstanceManager>::new());
        *instances_state.write() = instances_mgr;

        // Network client
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(10))
            // Timeout after 30s of inactivity (read timeout, not total download duration)
            .read_timeout(Duration::from_secs(30))
            // Set larger initial window sizes directly
            .http2_initial_stream_window_size(Some(2 * 1024 * 1024))
            .http2_initial_connection_window_size(Some(8 * 1024 * 1024))
            // Send keep-alive pings to prevent idle connection drops and reconnects
            .http2_keep_alive_interval(Some(Duration::from_secs(20)))
            .pool_max_idle_per_host(32)
            // Disable Nagle's algorithm; don't hold back my packets
            .tcp_nodelay(true)
            .build()
            .unwrap_or_else(|err| {
                error!("Failed to build custom HTTP client, using default: {err}");
                reqwest::Client::new()
            });

        // Dedicated HTTP/1.1 client for large files so concurrent downloads open
        // independent TCP connections instead of sharing a single HTTP/2 connection.
        let bulk_client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .http1_only()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .pool_max_idle_per_host(32)
            .tcp_nodelay(true)
            .no_gzip()
            .build()
            .unwrap_or_else(|err| {
                error!("Failed to build bulk HTTP client, falling back to default client: {err}");
                client.clone()
            });

        let tasks = TaskManager::new();
        let (installed_events, _) = tokio::sync::broadcast::channel(128);
        let game_running = Arc::new(SharedState::<bool>::new());
        let running_mods: RunningMods = Arc::new(SharedState::new());
        let undo_registry: UndoRegistry = Arc::new(Mutex::new(std::collections::HashMap::new()));

        let active_install: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

        let icon_cache = Arc::new(IconCache::new(client.clone(), dirs.cache_dir()));
        let skin_cache = Arc::new(SkinCache::new(client.clone(), dirs.cache_dir()));

        // Initialize ui widgets

        let ms_login = MsLoginDialog::builder()
            .launch(MsLoginInit {
                parent: root.clone().upcast(),
                store: Arc::clone(&accounts_state),
                accounts_path: accounts_path.clone(),
                client: client.clone(),
            })
            .forward(sender.input_sender(), |msg| match msg {
                MsLoginOutput::ShowToast(message) => AppMsg::ShowToast(message),
            });

        let instance_detail = InstanceDetail::builder()
            .launch(InstanceDetailInit {
                config: Arc::clone(&config_state),
                instances: Arc::clone(&instances_state),
                icon_cache: Arc::clone(&icon_cache),
                game_running: Arc::clone(&game_running),
                running_mods: Arc::clone(&running_mods),
            })
            .forward(sender.input_sender(), |msg| match msg {
                InstanceDetailOutput::ShowToast(message) => AppMsg::ShowToast(message),
                InstanceDetailOutput::OpenDownload(instance_id) => {
                    AppMsg::OpenDownloadForInstance(instance_id)
                }
                InstanceDetailOutput::CheckUpdates(instance_id) => AppMsg::OpenUpdates(instance_id),
                InstanceDetailOutput::ImportModpack(path) => AppMsg::ImportLocalModpack(path),
                InstanceDetailOutput::CheckSelectedUpdates { instance_id, files } => {
                    AppMsg::CheckSelectedUpdates { instance_id, files }
                }
                InstanceDetailOutput::OpenProject {
                    host,
                    project_id,
                    title,
                    icon_url,
                    instance,
                } => AppMsg::OpenResourceDetails {
                    item: craftport_minecraft::AssetItemData {
                        host,
                        project_type: craftport_minecraft::ProjectType::Mod,
                        project_id,
                        title,
                        author: String::new(),
                        description: String::new(),
                        icon_url,
                        downloads: 0,
                        display_categories: Vec::new(),
                        latest_version: None,
                        website_url: None,
                    },
                    instance,
                },
            });

        let update_page = UpdatePage::builder()
            .launch(UpdateInit {
                mgr: Arc::clone(&instances_state),
                config: Arc::clone(&config_state),
                client: client.clone(),
                cache_dir: dirs.cache_dir().to_path_buf(),
            })
            .forward(sender.input_sender(), |msg| match msg {
                UpdateOutput::Back => AppMsg::CloseUpdates,
                UpdateOutput::Install { items, target } => {
                    AppMsg::ResourceInstall { items, target }
                }
                UpdateOutput::ShowToast(message) => AppMsg::ShowToast(message),
            });

        let home_page = HomePage::builder()
            .launch(HomeInit {
                mgr: Arc::clone(&instances_state),
                accounts: Arc::clone(&accounts_state),
                config: Arc::clone(&config_state),
                client: client.clone(),
                bulk_client: bulk_client.clone(),
                dirs: dirs.clone(),
            })
            .forward(sender.input_sender(), |msg| match msg {
                HomeOutput::ShowToast(message) => AppMsg::ShowToast(message),
                HomeOutput::RequestClose => AppMsg::Quit,
                HomeOutput::PromptReauth(username) => AppMsg::PromptReauth(username),
                HomeOutput::OpenInstanceDetail(id) => AppMsg::OpenInstanceDetail(id),
                HomeOutput::OpenManualDownloads {
                    instance_id,
                    launch_after,
                } => AppMsg::OpenManualDownloads {
                    instance_id,
                    launch_after,
                },
                HomeOutput::OpenJavaDownload => AppMsg::OpenJavaDownload,
                HomeOutput::GameCrashed(ctx) => AppMsg::GameCrashed(ctx),
                HomeOutput::GameRunningChanged(running) => AppMsg::GameRunningChanged(running),
                HomeOutput::GameStarted(instance_id) => AppMsg::GameStarted(instance_id),
            });
        let instances_page = InstancesPage::builder()
            .launch(InstancesInit {
                mgr: Arc::clone(&instances_state),
                config: Arc::clone(&config_state),
            })
            .forward(sender.input_sender(), |msg| match msg {
                InstancesPageOutput::ShowToast(message) => AppMsg::ShowToast(message),
                InstancesPageOutput::OpenDetail(id) => AppMsg::OpenInstanceDetail(id),
                InstancesPageOutput::ImportModpack(path) => AppMsg::ImportLocalModpack(path),
                InstancesPageOutput::OpenGameDownload => AppMsg::OpenGameDownload,
            });

        let accounts_page = AccountsPage::builder()
            .launch(AccountsInit {
                store: Arc::clone(&accounts_state),
                config: Arc::clone(&config_state),
                accounts_path,
                client: client.clone(),
                skin_cache,
            })
            .forward(sender.input_sender(), |msg| match msg {
                AccountsOutput::ShowToast(message) => AppMsg::ShowToast(message),
                AccountsOutput::RequestMicrosoftLogin => AppMsg::StartMicrosoftLogin,
            });

        let launcher_settings_page = SettingsPage::builder()
            .launch(SettingsInit {
                config: Arc::clone(&config_state),
                dirs: dirs.clone(),
                scope: SettingsScope::Launcher,
            })
            .forward(sender.input_sender(), |msg| match msg {
                SettingsOutput::ShowToast(message) => AppMsg::ShowToast(message),
                SettingsOutput::JavaRemoved(path) => AppMsg::JavaRemoved(path),
            });

        let settings_page = SettingsPage::builder()
            .launch(SettingsInit {
                config: Arc::clone(&config_state),
                dirs: dirs.clone(),
                scope: SettingsScope::Game,
            })
            .forward(sender.input_sender(), |msg| match msg {
                SettingsOutput::ShowToast(message) => AppMsg::ShowToast(message),
                SettingsOutput::JavaRemoved(path) => AppMsg::JavaRemoved(path),
            });

        let tasks_page = TasksPage::builder()
            .launch(TasksInit {
                config: Arc::clone(&config_state),
                tasks: Arc::clone(&tasks),
                undo: Arc::clone(&undo_registry),
            })
            .forward(sender.input_sender(), |msg| match msg {
                crate::pages::tasks::TasksOutput::Undo(id) => AppMsg::UndoTask(id),
            });

        let download_page = DownloadPage::builder()
            .launch(DownloadInit {
                config: Arc::clone(&config_state),
                mgr: Arc::clone(&instances_state),
                client: client.clone(),
                cache_dir: dirs.cache_dir().to_path_buf(),
                runtimes_dir: dirs.runtimes_dir(),
                icon_cache: Arc::clone(&icon_cache),
                installed_events: installed_events.clone(),
            })
            .forward(sender.input_sender(), |msg| match msg {
                DownloadOutput::SelectGameVersion(entry) => AppMsg::OpenVanillaInstaller(entry),
                DownloadOutput::ShowToast(m) => AppMsg::ShowToast(m),
                DownloadOutput::InstallResources { items, instance } => {
                    AppMsg::OpenResourceReview { items, instance }
                }
                DownloadOutput::InstallJava { version, provider } => {
                    AppMsg::InstallJava { version, provider }
                }
                DownloadOutput::OpenDetails { item, instance } => {
                    AppMsg::OpenResourceDetails { item, instance }
                }
            });

        let details_page = DetailsPage::builder()
            .launch(DetailsInit {
                mgr: Arc::clone(&instances_state),
                client: client.clone(),
                cache_dir: dirs.cache_dir().to_path_buf(),
                icon_cache: Arc::clone(&icon_cache),
            })
            .forward(sender.input_sender(), |msg| match msg {
                DetailsOutput::Install { item, instance } => AppMsg::OpenResourceReview {
                    items: vec![*item],
                    instance,
                },
                DetailsOutput::ShowToast(message) => AppMsg::ShowToast(message),
            });

        let installer_page = InstallerPage::builder()
            .launch(InstallerInit {
                mgr: Arc::clone(&instances_state),
                config: Arc::clone(&config_state),
                client: client.clone(),
                cache_dir: dirs.cache_dir().to_path_buf(),
                active_install: Arc::clone(&active_install),
            })
            .forward(sender.input_sender(), |msg| match msg {
                InstallerOutput::Cancel => AppMsg::CloseInstaller,
                InstallerOutput::ShowToast(m) => AppMsg::ShowToast(m),
                InstallerOutput::Created(ins, entry) => AppMsg::InstanceCreated(ins, entry),
                InstallerOutput::InstallResources { items, target } => {
                    AppMsg::ResourceInstall { items, target }
                }
                InstallerOutput::InstallModpack { name, source } => {
                    AppMsg::InstallModpack { name, source }
                }
                InstallerOutput::LaunchBypass(id) => AppMsg::LaunchBypass(id),
            });

        config_state.subscribe(sender.input_sender(), |_| AppMsg::Refresh);

        let open_logs_action = gtk::gio::SimpleAction::new("open-logs", None);
        open_logs_action.connect_activate({
            let sender = sender.clone();
            move |_, _| sender.input(AppMsg::OpenLogsFolder)
        });
        root.add_action(&open_logs_action);

        let launcher_settings_action = gtk::gio::SimpleAction::new("launcher-settings", None);
        launcher_settings_action.connect_activate({
            let sender = sender.clone();
            move |_, _| sender.input(AppMsg::OpenLauncherSettings)
        });
        root.add_action(&launcher_settings_action);

        let credits_action = gtk::gio::SimpleAction::new("credits", None);
        credits_action.connect_activate({
            let sender = sender.clone();
            move |_, _| sender.input(AppMsg::ShowCredits)
        });
        root.add_action(&credits_action);

        let close_action = gtk::gio::SimpleAction::new("close-window", None);
        close_action.connect_activate({
            let root = root.clone();
            move |_, _| root.close()
        });
        root.add_action(&close_action);

        let quit_action = gtk::gio::SimpleAction::new("quit", None);
        quit_action.connect_activate(move |_, _| relm4::main_application().quit());
        root.add_action(&quit_action);

        let application = relm4::main_application();
        application.set_accels_for_action("win.close-window", &["<Control>w"]);
        application.set_accels_for_action("win.quit", &["<Control>q"]);

        let about_action = gtk::gio::SimpleAction::new("about", None);
        about_action.connect_activate({
            let sender = sender.clone();
            move |_, _| sender.input(AppMsg::ShowAbout)
        });
        root.add_action(&about_action);

        let primary_menu = gtk::gio::Menu::new();
        Self::populate_primary_menu(&primary_menu);

        let toast_overlay = adw::ToastOverlay::new();
        let instance_page = adw::NavigationPage::new(instance_detail.widget(), "");
        instance_page.set_tag(Some(AppView::InstanceDetail.tag()));

        let download_view = adw::NavigationPage::new(download_page.widget(), "");
        download_view.set_tag(Some(AppView::Download.tag()));
        download_view.set_title(&t!("download-page-title", "Download Center"));

        let installer_view = adw::NavigationPage::new(installer_page.widget(), "");
        installer_view.set_tag(Some(AppView::Installer.tag()));
        installer_view.set_title(&t!("installer-page-title", "Installer"));

        let updates_view = adw::NavigationPage::new(update_page.widget(), "");
        updates_view.set_tag(Some(AppView::Updates.tag()));
        updates_view.set_title(&t!("updates-title", "Updates"));

        let launcher_settings_header = adw::HeaderBar::new();
        launcher_settings_header.set_show_start_title_buttons(false);
        launcher_settings_header.set_show_end_title_buttons(false);

        let launcher_settings_toolbar = adw::ToolbarView::new();
        launcher_settings_toolbar.add_top_bar(&launcher_settings_header);
        launcher_settings_toolbar.set_content(Some(launcher_settings_page.widget()));

        let details_view = adw::NavigationPage::new(details_page.widget(), "");
        details_view.set_tag(Some(AppView::Details.tag()));

        let launcher_settings_view = adw::NavigationPage::new(&launcher_settings_toolbar, "");
        launcher_settings_view.set_tag(Some(AppView::LauncherSettings.tag()));
        launcher_settings_view.set_title(&t!("settings-launcher-page-title", "Launcher Settings"));

        // A plain ListBox keeps the sidebar available with older libadwaita;
        // AdwViewSwitcherSidebar needs 1.9 which stable distributions lack.
        let sidebar = gtk::ListBox::new();
        sidebar.set_selection_mode(gtk::SelectionMode::Single);
        sidebar.add_css_class("navigation-sidebar");
        sidebar.set_valign(gtk::Align::Start);

        for page in NAV_PAGES {
            let row = gtk::ListBoxRow::new();
            row.set_activatable(true);

            let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            content.set_margin_top(8);
            content.set_margin_bottom(8);
            content.set_margin_start(12);
            content.set_margin_end(12);

            let icon = gtk::Image::from_icon_name(page.icon());
            icon.set_pixel_size(16);

            let label = gtk::Label::new(Some(&page.title()));
            label.set_halign(gtk::Align::Start);

            content.append(&icon);
            content.append(&label);
            row.set_child(Some(&content));
            sidebar.append(&row);
        }

        sidebar.connect_row_activated({
            let sender = sender.clone();
            move |_, row| {
                if let Some(page) = NAV_PAGES.get(row.index() as usize) {
                    sender.input(AppMsg::Navigate(*page));
                }
            }
        });

        let page_cell = std::rc::Rc::new(std::cell::Cell::new(NavPage::Home));

        let mut model = AppModel {
            current_page: NavPage::Home,
            sidebar,
            nav_view: adw::NavigationView::new(),
            instance_page,
            download_view,
            installer_view,
            updates_view,
            launcher_settings_view,
            details_page,
            details_view,
            toast_overlay,
            drag_hint: None,
            home_page,
            instances_page,
            accounts_page,
            settings_page,
            launcher_settings_page,
            tasks_page,
            download_page,
            update_page,
            installer_page,
            ms_login,
            instance_detail,
            stack: adw::ViewStack::new(),
            primary_menu,
            config: config_state,
            accounts: accounts_state,
            instances: instances_state,
            client,
            bulk_client,
            tasks: Arc::clone(&tasks),
            dirs,
            active_install,
            installed_events,
            game_running,
            running_mods,
            undo_registry,
            page_cell,
        };

        let toast_overlay = &model.toast_overlay;
        let stack = &model.stack;
        let sidebar = &model.sidebar;
        let widgets = view_output!();

        model.nav_view = widgets.nav_view.clone();
        let nav_view = model.nav_view.clone();
        let shortcuts = gtk::EventControllerKey::new();
        shortcuts.set_propagation_phase(gtk::PropagationPhase::Capture);
        shortcuts.connect_key_pressed({
            let sender = sender.clone();
            let config = Arc::clone(&model.config);
            let page_cell = std::rc::Rc::clone(&model.page_cell);
            let nav_view = nav_view.clone();
            let focus_root = root.clone();

            move |_, key, _, _state| {
                let focus = focus_root
                    .root()
                    .and_then(|root| root.downcast::<gtk::Window>().ok())
                    .and_then(|window| gtk::prelude::GtkWindowExt::focus(&window))
                    .filter(|_| focus_root.is_mapped());

                let text_input = crate::widgets::shortcuts::is_text_input(focus.as_ref());
                let empty_input = crate::widgets::shortcuts::text_input_is_empty(focus.as_ref());
                let can_go_back = nav_view
                    .visible_page_tag()
                    .as_deref()
                    .is_some_and(|tag| tag != AppView::Main.tag());

                if key == gtk::gdk::Key::Escape {
                    if text_input {
                        if let Some(window) = focus_root
                            .root()
                            .and_then(|root| root.downcast::<gtk::Window>().ok())
                        {
                            gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
                        }

                        return gtk::glib::Propagation::Stop;
                    }

                    // With no widget focused (the state left by the first
                    // Escape), a second Escape navigates back.
                    if focus.is_none() && can_go_back {
                        sender.input(AppMsg::Back);
                        return gtk::glib::Propagation::Stop;
                    }
                }

                if key == gtk::gdk::Key::BackSpace {
                    // Never steal Backspace from a text field, even when it is
                    // currently empty: it belongs to the editor.
                    if text_input {
                        return gtk::glib::Propagation::Proceed;
                    }

                    if can_go_back {
                        sender.input(AppMsg::Back);
                        return gtk::glib::Propagation::Stop;
                    }

                    return gtk::glib::Propagation::Proceed;
                }

                if text_input && !empty_input {
                    return gtk::glib::Propagation::Proceed;
                }

                if !config.read().keyboard_shortcuts {
                    return gtk::glib::Propagation::Proceed;
                }

                let on_download =
                    nav_view.visible_page_tag().as_deref() == Some(AppView::Download.tag());

                if on_download {
                    let shift = _state.contains(gtk::gdk::ModifierType::SHIFT_MASK);
                    let ctrl = _state.contains(gtk::gdk::ModifierType::CONTROL_MASK);

                    let shortcut = match key {
                        gtk::gdk::Key::space => BrowserShortcut::Toggle,
                        gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter => BrowserShortcut::Open,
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

                    sender.input(AppMsg::DownloadShortcut(shortcut));
                    return gtk::glib::Propagation::Stop;
                }

                if page_cell.get() != NavPage::Instances {
                    return gtk::glib::Propagation::Proceed;
                }

                let on_main = nav_view
                    .visible_page_tag()
                    .as_deref()
                    .is_none_or(|tag| tag == AppView::Main.tag());

                if !on_main {
                    return gtk::glib::Propagation::Proceed;
                }

                let button = crate::widgets::shortcuts::is_button(focus.as_ref());
                let shortcut = match key {
                    gtk::gdk::Key::space if !button => InstanceShortcut::Activate,
                    gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter if !button => {
                        InstanceShortcut::Open
                    }
                    gtk::gdk::Key::Up => InstanceShortcut::Move(-1),
                    gtk::gdk::Key::Down => InstanceShortcut::Move(1),
                    gtk::gdk::Key::Home => InstanceShortcut::Edge(false),
                    gtk::gdk::Key::End => InstanceShortcut::Edge(true),
                    _ => return gtk::glib::Propagation::Proceed,
                };

                sender.input(AppMsg::InstanceShortcut(shortcut));
                gtk::glib::Propagation::Stop
            }
        });
        root.add_controller(shortcuts);

        model.select_sidebar(NavPage::Home);

        for page in [
            &model.instance_page,
            &model.download_view,
            &model.installer_view,
            &model.updates_view,
            &model.launcher_settings_view,
            &model.details_view,
        ] {
            model.nav_view.add(page);
        }

        model.apply_subpage_window_buttons();

        model.stack.connect_visible_child_name_notify({
            let sender = sender.clone();
            move |stack| {
                if let Some(name) = stack.visible_child_name()
                    && let Ok(page) = name.parse::<NavPage>()
                {
                    sender.input(AppMsg::Navigate(page));
                }
            }
        });

        // Collect saved Java entries whose arch is still None (from older config files)
        let javas_without_arch: Vec<(PathBuf, JavaSource)> = model
            .config
            .read()
            .java_list
            .iter()
            .filter(|java| java.info.arch.is_none())
            .map(|java| (java.path.clone(), java.source))
            .collect();

        // Start the async task for Java scanning
        let runtimes_dir = model.dirs.runtimes_dir();
        let sender_bg = sender.input_sender().clone();
        relm4::tokio::task::spawn_blocking(move || {
            let mut discovered =
                craftport_core::java::discover_java_installations(Some(&runtimes_dir));

            if !javas_without_arch.is_empty() {
                let mut seen_paths: HashSet<PathBuf> =
                    discovered.iter().map(|j| j.path.clone()).collect();
                for (path, source) in javas_without_arch {
                    if !path.is_file() || !seen_paths.insert(path.clone()) {
                        continue;
                    }
                    if let Ok(java) = craftport_core::java::probe_java_with_source(&path, source) {
                        discovered.push(java);
                    }
                }
            }

            let _ = sender_bg.send(AppMsg::JavaScanFinished(discovered));
        });

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            AppMsg::Navigate(page) => {
                self.current_page = page;
                self.page_cell.set(page);
                self.select_sidebar(page);
            }
            AppMsg::ShowToast(msg) => {
                let toast = adw::Toast::builder()
                    .title(msg)
                    .use_markup(false)
                    .timeout(3)
                    .build();
                self.toast_overlay.add_toast(toast);
            }
            AppMsg::Quit => {
                relm4::main_application().quit();
            }
            AppMsg::StartMicrosoftLogin => {
                self.ms_login.emit(MsLoginInput::Start);
            }
            AppMsg::PromptReauth(username) => {
                self.ms_login.emit(MsLoginInput::PromptReauth { username });
            }
            AppMsg::Refresh => {
                self.stack
                    .page(self.home_page.widget())
                    .set_title(Some(&NavPage::Home.title()));
                self.stack
                    .page(self.instances_page.widget())
                    .set_title(Some(&NavPage::Instances.title()));
                self.stack
                    .page(self.accounts_page.widget())
                    .set_title(Some(&NavPage::Accounts.title()));
                self.stack
                    .page(self.settings_page.widget())
                    .set_title(Some(&NavPage::Settings.title()));
                self.stack
                    .page(self.tasks_page.widget())
                    .set_title(Some(&NavPage::Tasks.title()));

                Self::populate_primary_menu(&self.primary_menu);
                self.apply_subpage_window_buttons();
            }
            AppMsg::OpenInstanceDetail(id) => {
                let name = self
                    .instances
                    .read()
                    .instance(&id)
                    .map(|instance| instance.config.name.clone())
                    .unwrap_or_default();

                self.instance_page.set_title(&name);
                self.instance_detail
                    .emit(InstanceDetailInput::SetCurrentInstance(id));
                self.open_page(AppView::InstanceDetail);
            }
            AppMsg::OpenDownload => {
                self.open_page(AppView::Download);
                self.download_page.emit(DownloadInput::BindInstance(None));
                self.download_page.emit(DownloadInput::Activate);
            }
            AppMsg::OpenGameDownload => {
                self.open_page(AppView::Download);
                self.download_page.emit(DownloadInput::BindInstance(None));
                self.download_page.emit(DownloadInput::Navigate(
                    crate::pages::download::NavPage::Game,
                ));
                self.download_page.emit(DownloadInput::Activate);
            }
            AppMsg::OpenResourceDetails { item, instance } => {
                self.details_page.emit(DetailsInput::Open {
                    item: Box::new(item),
                    instance,
                });
                self.open_page(AppView::Details);
            }
            AppMsg::OpenUpdates(instance_id) => {
                self.open_page(AppView::Updates);
                self.update_page.emit(UpdateInput::Open(instance_id));
            }
            AppMsg::CheckSelectedUpdates { instance_id, files } => {
                self.open_page(AppView::Updates);
                self.update_page
                    .emit(UpdateInput::OpenSelected { instance_id, files });
            }
            AppMsg::CloseUpdates => {
                self.open_page(AppView::InstanceDetail);
            }
            AppMsg::OpenDownloadForInstance(instance_id) => {
                let instance = self.instances.read().instance(&instance_id).cloned();

                let installed = instance
                    .as_ref()
                    .map(|instance| {
                        craftport_core::resources::installed_projects(&instance.mods_dir())
                    })
                    .unwrap_or_default();

                let binding = instance.as_ref().map(|instance| TargetInstance {
                    id: instance.id().to_string(),
                    game_version: instance.config.game_version.clone(),
                    loader: instance
                        .config
                        .mod_loader
                        .as_modrinth_loader()
                        .map(str::to_string),
                });

                self.open_page(AppView::Download);
                self.download_page
                    .emit(DownloadInput::BindInstance(binding));
                self.download_page
                    .emit(DownloadInput::SetInstalled(installed));
                self.download_page.emit(DownloadInput::Navigate(
                    crate::pages::download::NavPage::Mod,
                ));
                self.download_page.emit(DownloadInput::Activate);
            }

            AppMsg::CloseDownload => self.open_page(AppView::Main),
            AppMsg::CloseInstaller => self.back(),
            AppMsg::InstanceCreated(instance, entry) => {
                spawn_install(&self.tasks, *instance, entry, self.install_context());
                self.current_page = NavPage::Tasks;
                self.open_page(AppView::Main);
            }
            AppMsg::OpenVanillaInstaller(entry) => {
                self.installer_page.emit(InstallerInput::OpenVanilla(entry));
                self.open_page(AppView::Installer);
            }
            AppMsg::OpenResourceReview { items, instance } => {
                self.installer_page
                    .emit(InstallerInput::OpenReview { items, instance });
                self.open_page(AppView::Installer);
            }
            AppMsg::ResourceInstall { items, target } => {
                let _ = spawn_resource_install(
                    &self.tasks,
                    items,
                    target,
                    self.install_context(),
                    sender.input_sender().clone(),
                );
                self.current_page = NavPage::Tasks;
                self.open_page(AppView::Main);
            }
            AppMsg::ResourcesChanged(instance_id) => {
                self.instance_detail
                    .emit(InstanceDetailInput::ResourcesChanged(instance_id));
            }
            AppMsg::Back => {
                self.back();
            }
            AppMsg::DragHover => self.update_drag_hint(),
            AppMsg::DragLeft => {
                self.drag_hint = None;
            }
            AppMsg::DropFiles(paths) => {
                self.drag_hint = None;

                if self.shows(AppView::InstanceDetail) {
                    self.instance_detail
                        .emit(InstanceDetailInput::DropFiles(paths));
                } else {
                    for path in paths {
                        sender.input(AppMsg::ImportLocalModpack(path));
                    }
                }
            }
            AppMsg::DownloadShortcut(shortcut) => {
                if self.shows(AppView::Download) {
                    self.download_page
                        .emit(DownloadInput::BrowserShortcut(shortcut));
                }
            }
            AppMsg::InstanceShortcut(shortcut) => {
                if self.current_page != NavPage::Instances || !self.shows(AppView::Main) {
                    return;
                }

                let input = match shortcut {
                    InstanceShortcut::Move(delta) => InstancesPageInput::KeyboardMove(delta),
                    InstanceShortcut::Edge(last) => InstancesPageInput::KeyboardEdge(last),
                    InstanceShortcut::Activate => InstancesPageInput::KeyboardActivate,
                    InstanceShortcut::Open => InstancesPageInput::KeyboardOpen,
                };
                self.instances_page.emit(input);
            }
            AppMsg::UndoTask(task_id) => {
                let record = self.undo_registry.lock().get(&task_id).cloned();

                match record {
                    Some(record) => {
                        spawn_undo_task(
                            &self.tasks,
                            record,
                            self.install_context(),
                            sender.input_sender().clone(),
                        );
                        self.current_page = NavPage::Tasks;
                        self.open_page(AppView::Main);
                    }
                    None => {
                        sender.input(AppMsg::ShowToast(t!(
                            "tasks-undo-unavailable",
                            "Nothing to undo for this task"
                        )));
                    }
                }
            }
            AppMsg::GameStarted(instance_id) => {
                *self.game_running.write() = true;

                let enabled = self
                    .instances
                    .read()
                    .instance(&instance_id)
                    .map(|instance| {
                        std::fs::read_dir(instance.mods_dir())
                            .into_iter()
                            .flatten()
                            .flatten()
                            .filter_map(|entry| entry.file_name().into_string().ok())
                            .filter(|name| name.to_ascii_lowercase().ends_with(".jar"))
                            .collect::<HashSet<String>>()
                    })
                    .unwrap_or_default();

                *self.running_mods.write() = Some((instance_id, enabled));
            }
            AppMsg::GameRunningChanged(running) => {
                *self.game_running.write() = running;

                if !running {
                    *self.running_mods.write() = None;
                }
            }
            AppMsg::InstallModpack { name, source } => {
                spawn_modpack_install(
                    &self.tasks,
                    name,
                    source,
                    self.install_context(),
                    sender.input_sender().clone(),
                );
                self.current_page = NavPage::Tasks;
                self.open_page(AppView::Main);
            }
            AppMsg::ImportLocalModpack(path) => {
                if !is_modpack_path(&path) {
                    sender.input(AppMsg::ShowToast(t!(
                        "app-import-unsupported-modpack",
                        "Unsupported file format. Please select a .mrpack or .zip file."
                    )));
                    return;
                }

                let sender = sender.clone();
                relm4::tokio::task::spawn_blocking(move || {
                    let result = ModpackManifest::parse_from_zip(&path)
                        .map(Box::new)
                        .map_err(|e| e.to_i18n());
                    sender.input(AppMsg::LocalModpackParsed { path, result });
                });
            }
            AppMsg::LocalModpackParsed { path, result } => match result {
                Ok(manifest) => {
                    self.installer_page
                        .emit(InstallerInput::OpenLocalModpack { path, manifest });

                    self.open_page(AppView::Installer);
                }
                Err(err) => {
                    sender.input(AppMsg::ShowToast(err));
                }
            },
            AppMsg::OpenManualDownloads {
                instance_id,
                launch_after,
            } => {
                // When triggered in the background upon installation completion,
                // show a toast instead of forcefully switching views
                // if the user is configuring other items in the Installer.
                if !launch_after && self.shows(AppView::Installer) {
                    sender.input(AppMsg::ShowToast(t!(
                        "app-manual-downloads-required-toast",
                        "Some modpack files require manual download before launching"
                    )));
                    return;
                }

                self.installer_page
                    .emit(InstallerInput::OpenManualDownloads {
                        instance_id,
                        launch_after,
                    });

                self.open_page(AppView::Installer);
            }
            AppMsg::LaunchBypass(id) => {
                self.open_page(AppView::Main);
                self.current_page = NavPage::Home;
                self.home_page.emit(HomeInput::LaunchBypass(id));
            }
            AppMsg::JavaScanFinished(discovered) => {
                let mut cfg = self.config.write();
                if cfg.apply_discovered_java(discovered)
                    && let Err(err) = cfg.save(&self.dirs.config_file())
                {
                    sender.input(AppMsg::ShowToast(err.to_i18n()));
                }
            }
            AppMsg::InstallJava { version, provider } => {
                spawn_java_install(
                    &self.tasks,
                    version,
                    provider,
                    self.install_context(),
                    sender.input_sender().clone(),
                );
                self.current_page = NavPage::Tasks;
                self.open_page(AppView::Main);
            }
            AppMsg::OpenJavaDownload => {
                self.download_page.emit(DownloadInput::OpenJava);
                self.open_page(AppView::Download);
            }
            AppMsg::JavaRemoved(path) => {
                self.instances.write().instances.iter_mut().for_each(|ins| {
                    if ins.config.java.as_deref() == Some(path.as_path()) {
                        ins.config.java = None;
                        if let Err(err) = ins.save_config() {
                            warn!(
                                "Failed to remove Java {} in instance {}: {}",
                                path.display(),
                                ins.id(),
                                err
                            );
                        }
                    }
                });
            }
            AppMsg::OpenLogsFolder => {
                let logs_dir = self.dirs.logs_dir();
                if let Err(err) = std::fs::create_dir_all(&logs_dir) {
                    error!(
                        "Failed to create logs directory '{}': {err}",
                        logs_dir.display()
                    );
                    sender.input(AppMsg::ShowToast(t!(
                        "app-error-open-logs",
                        "Failed to open logs folder: {err}",
                        err = err
                    )));
                    return;
                }

                let file = gtk::gio::File::for_path(&logs_dir);
                let launcher = gtk::FileLauncher::new(Some(&file));
                let window = self
                    .toast_overlay
                    .root()
                    .and_then(|r| r.downcast::<gtk::Window>().ok());
                launcher.launch(window.as_ref(), gtk::gio::Cancellable::NONE, move |res| {
                    if let Err(err) = res {
                        error!("Failed to open logs directory: {err}");
                    }
                });
            }
            AppMsg::ShowAbout => {
                about::show_about_dialog(&self.toast_overlay, &self.dirs);
            }
            AppMsg::ShowCredits => {
                about::show_credits_dialog(&self.toast_overlay);
            }
            AppMsg::OpenLauncherSettings => {
                self.launcher_settings_page.emit(SettingsInput::Refresh);
                self.open_page(AppView::LauncherSettings);
            }
            AppMsg::GameCrashed(ctx) => {
                crash_dialog::show_crash_dialog(&self.toast_overlay, *ctx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_app_view_default_and_as_str() {
        assert_eq!(AppView::default(), AppView::Main);

        let cases = [
            (AppView::Main, "main"),
            (AppView::InstanceDetail, "instance"),
            (AppView::Download, "download"),
            (AppView::Installer, "installer"),
            (AppView::Updates, "updates"),
        ];

        for (view, expected_str) in cases {
            assert_eq!(view.tag(), expected_str);
        }
    }

    #[test]
    fn test_nav_page_default() {
        assert_eq!(NavPage::default(), NavPage::Home);
    }

    #[test]
    fn test_nav_page_as_str_and_title() {
        let cases = [
            (NavPage::Home, "home", "Home"),
            (NavPage::Instances, "instances", "Instances"),
            (NavPage::Tasks, "tasks", "Tasks"),
            (NavPage::Accounts, "accounts", "Accounts"),
            (NavPage::Settings, "settings", "Game Settings"),
        ];

        for (page, expected_str, expected_title) in cases {
            assert_eq!(page.as_str(), expected_str);
            assert_eq!(page.title(), expected_title);
        }
    }

    #[test]
    fn test_nav_page_from_str_success_and_roundtrip() {
        let pages = [
            NavPage::Home,
            NavPage::Instances,
            NavPage::Tasks,
            NavPage::Accounts,
            NavPage::Settings,
        ];

        for page in pages {
            let str_val = page.as_str();
            let parsed: Result<NavPage, ()> = str_val.parse();
            assert_eq!(parsed, Ok(page));
        }
    }

    #[test]
    fn test_nav_page_from_str_invalid() {
        let invalid_inputs = ["", "Home", "instances ", "unknown", "SETTINGS"];

        for input in invalid_inputs {
            let parsed: Result<NavPage, ()> = input.parse();
            assert!(parsed.is_err());
        }
    }

    fn menu_item_string_attr(
        model: &gtk::gio::MenuModel,
        index: i32,
        attribute: &str,
    ) -> Option<String> {
        model
            .item_attribute_value(index, attribute, None)
            .and_then(|value| value.get::<String>())
    }

    #[test]
    fn test_populate_primary_menu_structure_and_actions() {
        let menu = gtk::gio::Menu::new();
        AppModel::populate_primary_menu(&menu);

        assert_eq!(menu.n_items(), 3);

        let settings_section = menu
            .item_link(0, gtk::gio::MENU_LINK_SECTION)
            .expect("first item should be the settings section");
        assert_eq!(settings_section.n_items(), 1);
        assert_eq!(
            menu_item_string_attr(&settings_section, 0, gtk::gio::MENU_ATTRIBUTE_ACTION).as_deref(),
            Some("win.launcher-settings")
        );

        let tools_section = menu
            .item_link(1, gtk::gio::MENU_LINK_SECTION)
            .expect("second item should be the tools section");
        assert_eq!(tools_section.n_items(), 1);
        assert_eq!(
            menu_item_string_attr(&tools_section, 0, gtk::gio::MENU_ATTRIBUTE_LABEL).as_deref(),
            Some("Open Logs Folder")
        );
        assert_eq!(
            menu_item_string_attr(&tools_section, 0, gtk::gio::MENU_ATTRIBUTE_ACTION).as_deref(),
            Some("win.open-logs")
        );

        let app_section = menu
            .item_link(2, gtk::gio::MENU_LINK_SECTION)
            .expect("third item should be the app section");
        assert_eq!(app_section.n_items(), 2);
        assert_eq!(
            menu_item_string_attr(&app_section, 0, gtk::gio::MENU_ATTRIBUTE_LABEL).as_deref(),
            Some("About")
        );
        assert_eq!(
            menu_item_string_attr(&app_section, 0, gtk::gio::MENU_ATTRIBUTE_ACTION).as_deref(),
            Some("win.about")
        );
        assert_eq!(
            menu_item_string_attr(&app_section, 1, gtk::gio::MENU_ATTRIBUTE_ACTION).as_deref(),
            Some("win.credits")
        );
    }

    #[test]
    fn test_populate_primary_menu_clears_previous_items_on_refresh() {
        let menu = gtk::gio::Menu::new();
        menu.append(Some("Stale Entry"), Some("win.stale"));
        assert_eq!(menu.n_items(), 1);

        AppModel::populate_primary_menu(&menu);
        AppModel::populate_primary_menu(&menu);

        assert_eq!(menu.n_items(), 3);

        let tools_section = menu
            .item_link(1, gtk::gio::MENU_LINK_SECTION)
            .expect("second item should be the tools section");
        assert_eq!(tools_section.n_items(), 1);
        assert_eq!(
            menu_item_string_attr(&tools_section, 0, gtk::gio::MENU_ATTRIBUTE_ACTION).as_deref(),
            Some("win.open-logs")
        );

        let app_section = menu
            .item_link(2, gtk::gio::MENU_LINK_SECTION)
            .expect("third item should be the app section");
        assert_eq!(app_section.n_items(), 2);
        assert_eq!(
            menu_item_string_attr(&app_section, 0, gtk::gio::MENU_ATTRIBUTE_ACTION).as_deref(),
            Some("win.about")
        );
    }
}
