// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;
use std::sync::Arc;

use craftport_common::Language;
use craftport_common::platform::is_flatpak;
use craftport_common::string::{format_env_vars, parse_env_vars};
use craftport_core::config::{DOWNLOAD_PAGE_SIZES, InstanceDefaultTab, ProxyType};
use craftport_core::java::{self, JavaInstallation, JavaSource};
use craftport_core::{LauncherConfig, LauncherDirs};
use craftport_minecraft::DownloadSource;
use libadwaita::prelude::*;
use relm4::{ComponentParts, SimpleComponent};
use relm4::{SharedState, prelude::*};
use tracing::error;

use crate::i18n::{LocalizeError, apply_language};
use crate::t;
use crate::widgets::java_selector::{
    JavaSelectorInit, JavaSelectorInput, JavaSelectorOutput, JavaSelectorRow,
};
use craftport_core::system::memory_info;

/// Which half of the configuration a settings page edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsScope {
    /// Defaults applied to every game launch (memory, graphics, advanced).
    Game,
    /// Launcher behaviour, downloads and network.
    Launcher,
}

#[derive(Debug, Clone)]
pub struct SettingsInit {
    pub config: Arc<SharedState<LauncherConfig>>,
    pub dirs: LauncherDirs,
    pub scope: SettingsScope,
}

pub struct SettingsPage {
    config: Arc<SharedState<LauncherConfig>>,
    dirs: LauncherDirs,
    scope: SettingsScope,
    proxy_model: gtk::StringList,
    java_selector: Controller<JavaSelectorRow>,
    language_model: gtk::StringList,
    /// Set when max memory changes; cleared after it has been persisted.
    max_memory_dirty: bool,
    cf_api_key: String,
    cf_api_key_busy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsOutput {
    /// Cleans up instance-specific Java settings when the corresponding global Java installation has been removed.
    JavaRemoved(PathBuf),
    ShowToast(String),
}

#[derive(Debug)]
pub enum SettingsInput {
    SetMinMemory(u32),
    SetMaxMemory(u32),
    /// Persist max memory if it changed (sent on pointer/touch/key release or scroll).
    CommitMaxMemory,
    SetMaxConcurrentDownloads(usize),
    SetCloseOnLaunch(bool),
    SelectDefaultJava(Option<PathBuf>),
    ScanJava,
    SaveConfig, // Trigger a save when the mouse is released or focus is lost.
    SelectDownloadSource(DownloadSource),
    SetHideWindowButtons(bool),
    SetLogWordWrap(bool),
    SetLogColorize(bool),
    SetLogAlwaysScroll(bool),
    SetInstanceDefaultTab(InstanceDefaultTab),
    SetCompactResourceLists(bool),
    SetDownloadPageSize(u32),
    SetKeyboardShortcuts(bool),
    SetLogWrapIndent(bool),
    SetProxyType(ProxyType),
    SetProxyHost(String),
    SetProxyPort(u16),
    SetProxyUsername(String),
    SetProxyPassword(String),
    SelectLanguage(usize),
    SetForceWayland(bool),
    SetUseDiscreteGpu(bool),
    SetEnvVars(String),
    SetFullscreen(bool),
    SetAutoGameLanguage(bool),
    SetAutoMemory(bool),
    SetUseSystemNativeLibs(bool),
    SetUseSystemAllocator(bool),
    ImportJava,
    JavaImported(Result<JavaInstallation, String>),
    JavaScanned(Vec<JavaInstallation>),
    RequestRemoveJava(JavaInstallation),
    ConfirmRemoveJava(JavaInstallation),
    JavaRemoved {
        path: PathBuf,
        result: Result<(), String>,
    },
    CurseForgeKeyLoaded(Option<String>),
    SetCurseForgeKey(String),
    CurseForgeKeySaved(Result<String, String>),
    Refresh,
}

fn page_size_index(value: u32) -> u32 {
    DOWNLOAD_PAGE_SIZES
        .iter()
        .position(|size| *size == value)
        .unwrap_or(1) as u32
}

impl SettingsPage {
    fn is_game_scope(&self) -> bool {
        self.scope == SettingsScope::Game
    }

    fn is_launcher_scope(&self) -> bool {
        self.scope == SettingsScope::Launcher
    }

    /// Whether the proxy fields apply (a manual HTTP/SOCKS5 proxy).
    fn proxy_is_manual(&self) -> bool {
        matches!(
            self.config.read().proxy_type,
            ProxyType::Http | ProxyType::Socks5
        )
    }

    fn save_config(&self, sender: &ComponentSender<Self>) {
        if let Err(err) = self.config.read().save(&self.dirs.config_file()) {
            error!("Failed to save configuration: {err}");
            let msg = t!(
                "settings-error-save-configuration",
                "Failed to save configuration: {err}",
                err = err,
            );
            let _ = sender.output(SettingsOutput::ShowToast(msg));
        }
    }

    fn sync_java_selector(&self) {
        let cfg = self.config.read();
        self.java_selector.emit(JavaSelectorInput::Sync {
            java_list: cfg.java_list.clone(),
            selected: cfg.default_java.clone(),
            language: cfg.language,
        });
    }

    fn language_label(lang: Language) -> String {
        match lang {
            Language::System => t!("language-system", "System"),
            Language::English => "English (US)".to_string(),
            Language::SimplifiedChinese => "简体中文".to_string(),
        }
    }

    fn refresh_language_model(&mut self) {
        let mut lang_names: Vec<String> = Vec::with_capacity(Language::ALL.len());
        for lang in Language::ALL {
            lang_names.push(Self::language_label(*lang));
        }
        let name_refs: Vec<&str> = lang_names.iter().map(|s| s.as_str()).collect();
        self.language_model
            .splice(0, self.language_model.n_items(), &name_refs);
    }

    fn update_field<T: PartialEq>(
        &self,
        val: T,
        field: impl FnOnce(&mut LauncherConfig) -> &mut T,
        sender: &ComponentSender<Self>,
    ) {
        let changed = {
            let mut cfg = self.config.write();
            let slot = field(&mut cfg);
            if *slot == val {
                false
            } else {
                *slot = val;
                true
            }
        };
        if changed {
            self.save_config(sender);
        }
    }
}

#[relm4::component(pub)]
impl SimpleComponent for SettingsPage {
    type Init = SettingsInit;
    type Output = SettingsOutput;
    type Input = SettingsInput;

    view! {
        adw::PreferencesPage {
            adw::PreferencesGroup {
                #[watch]
                set_visible: model.is_game_scope(),
                #[watch]
                set_title: &t!("settings-game-title", "Game"),

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-game-fullscreen-title", "Fullscreen"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-game-fullscreen-subtitle",
                        "Launch the game in fullscreen mode"
                    ),
                    #[watch]
                    set_active: model.config.read().fullscreen,

                    connect_active_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetFullscreen(row.is_active()));
                    },
                },

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-game-auto-language-title", "Auto-Set Game Language"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-game-auto-language-subtitle",
                        "Set Minecraft language to match the launcher on first launch"
                    ),
                    #[watch]
                    set_active: model.config.read().auto_game_language,

                    connect_active_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetAutoGameLanguage(row.is_active()
                        ));
                    },
                },
            },

            adw::PreferencesGroup {
                #[watch]
                set_visible: model.is_game_scope(),
                #[watch]
                set_title: &t!("settings-java-title","Java"),

                #[wrap(Some)]
                set_header_suffix = &gtk::Box {

                    set_orientation: gtk::Orientation::Horizontal,
                    set_spacing: 4,
                    set_valign: gtk::Align::Center,

                    gtk::Button {
                        // Flatpak cannot use an external Java runtime
                        set_visible: !is_flatpak(),
                        set_sensitive: !is_flatpak(),

                        set_icon_name: "list-add-symbolic",
                        add_css_class: "flat",
                        #[watch]
                        set_tooltip_text: Some(&t!("settings-java-import", "Import Java runtime")),

                        connect_clicked => SettingsInput::ImportJava,
                    },

                    gtk::Button {
                        set_icon_name: "view-refresh-symbolic",
                        add_css_class: "flat",
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_tooltip_text: Some(&t!("settings-java-rescan","Rescan for installed Java runtimes")),

                        connect_clicked[sender] => move |_| {
                            sender.input(SettingsInput::ScanJava);
                        },
                    },
                },

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-java-auto-memory-title", "Auto Memory"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-java-auto-memory-subtitle",
                        "Automatically allocate maximum memory based on available RAM"
                    ),
                    #[watch]
                    set_active: model.config.read().auto_memory,

                    connect_active_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetAutoMemory(row.is_active()));
                    },
                },

                add = &adw::ActionRow {
                    #[watch]
                    set_sensitive: !model.config.read().auto_memory,
                    #[watch]
                    set_title: &t!("settings-java-max-memory-title","Max Memory"),
                    #[watch]
                    set_subtitle: &format!("{} MB", model.config.read().max_memory_mb),
                    add_suffix = &gtk::Scale {
                        set_width_request: 240,
                        set_hexpand: true,
                        set_draw_value: false,
                        set_digits: 0,
                        set_adjustment: &gtk::Adjustment::new(
                            model.config.read().max_memory_mb as f64,
                            model.config.read().min_memory_mb as f64,
                            ((memory_info().total / (1024 * 1024)) as f64).max(model.config.read().min_memory_mb as f64),
                            256.0,
                            512.0,
                            0.0,
                        ),

                        connect_value_changed[sender] => move |scale| {
                            sender.input(SettingsInput::SetMaxMemory(scale.value() as u32));
                        },

                        // Not a gesture, so it is never cancelled by GtkRange's internal gestures.
                        add_controller = gtk::EventControllerLegacy {
                            set_propagation_phase: gtk::PropagationPhase::Capture,
                            connect_event[sender] => move |_, event| {
                                use gtk::gdk::EventType;
                                if matches!(
                                    event.event_type(),
                                    EventType::ButtonRelease
                                        | EventType::TouchEnd
                                        | EventType::TouchCancel
                                        | EventType::KeyRelease
                                        | EventType::Scroll
                                ) {
                                    sender.input(SettingsInput::CommitMaxMemory);
                                }
                                // Let GtkScale handle the event as usual.
                                gtk::glib::Propagation::Proceed
                            },
                        },

                    },

                },

                add = model.java_selector.widget(),
            },

            adw::PreferencesGroup {
                #[watch]
                set_visible: model.is_game_scope(),
                #[watch]
                set_title: &gtk::glib::markup_escape_text(&t!("settings-graphics-title", "Graphics & Environment")),

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-graphics-force-wayland-title", "Force Wayland"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-graphics-native-wayland-subtitle",
                        "Force the native Wayland driver; turn off to let the game pick its own video driver"
                    ),
                    #[watch]
                    set_active: model.config.read().prefer_native_wayland,

                    connect_active_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetForceWayland(row.is_active()));
                    },

                },

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-graphics-discrete-gpu-title", "Use Discrete GPU"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-graphics-discrete-gpu-subtitle",
                        "Prefer running the game on the dedicated graphics card"
                    ),
                    #[watch]
                    set_active: model.config.read().use_discrete_gpu,

                    connect_active_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetUseDiscreteGpu(row.is_active()));
                    },
                },

            },

            adw::PreferencesGroup {
                #[watch]
                set_visible: model.is_game_scope(),
                #[watch]
                set_title: &t!("settings-advanced-title", "Advanced"),

                add = &adw::SwitchRow {
                    set_visible: !is_flatpak(),
                    #[watch]
                    set_title: &t!(
                        "settings-graphics-system-native-libs-title",
                        "Use System Native Libraries"
                    ),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-graphics-system-native-libs-subtitle",
                        "Use system-installed GLFW, OpenAL, FreeType, and SDL3 when available"
                    ),
                    #[watch]
                    set_active: model.config.read().use_system_native_libs,

                    connect_active_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetUseSystemNativeLibs(row.is_active()));
                    },
                },

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!(
                        "settings-graphics-system-allocator-title",
                        "Use System Memory Allocator"
                    ),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-graphics-system-allocator-subtitle",
                        "Use the system memory allocator instead of bundled jemalloc (LWJGL 3+)"
                    ),
                    #[watch]
                    set_active: model.config.read().use_system_allocator,

                    connect_active_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetUseSystemAllocator(row.is_active()));
                    },
                },

                add = &adw::EntryRow {
                    #[watch]
                    set_title: &t!("settings-graphics-env-vars-title", "Environment Variables"),
                    #[watch]
                    set_text: &format_env_vars(&model.config.read().env_vars),

                    connect_entry_activated[sender] => move |entry| {
                        let text = entry.text().trim().to_string();
                        sender.input(SettingsInput::SetEnvVars(text));
                    },

                    add_controller = gtk::EventControllerFocus {
                        connect_leave[sender] => move |controller| {
                            if let Some(entry) = controller
                                .widget()
                                .and_then(|w| w.downcast::<adw::EntryRow>().ok())
                            {
                                let text = entry.text().trim().to_string();
                                sender.input(SettingsInput::SetEnvVars(text));
                            }
                        }
                    },
                },
            },

            adw::PreferencesGroup {
                #[watch]
                set_visible: model.is_launcher_scope(),
                #[watch]
                set_title: &t!("settings-interface-title", "Interface"),

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-keyboard-shortcuts-title", "Keyboard Shortcuts"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-keyboard-shortcuts-subtitle",
                        "Use file-manager style keys in mod and instance lists: Space selects, Enter opens, arrows and Home/End navigate"
                    ),
                    #[watch]
                    set_active: model.config.read().keyboard_shortcuts,
                    connect_active_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetKeyboardShortcuts(row.is_active()));
                    }
                },
            },

            adw::PreferencesGroup {
                #[watch]
                set_visible: model.is_launcher_scope(),
                #[watch]
                set_title: &t!("settings-downloads-title","Downloads"),

                add = &adw::ComboRow {
                    #[watch]
                    set_title: &t!("settings-downloads-source-title","Download Source"),
                    #[watch]
                    set_subtitle: model.config.read().download_source.label(),
                    set_model: Some(&download_source_model),
                    #[watch]
                    set_selected: model.config.read().download_source.to_index(),
                    connect_selected_notify[sender] => move |row|{
                        let idx = row.selected();
                        if idx != gtk::INVALID_LIST_POSITION {
                            sender.input(SettingsInput::SelectDownloadSource(DownloadSource::from_index(idx)));
                        }
                    }
                },

                add = &adw::SpinRow {
                    #[watch]
                    set_title: &t!("settings-downloads-concurrent-title","Max Concurrent Downloads"),
                    #[watch]
                    set_subtitle: &t!("settings-downloads-concurrent-subtitle","How many files can be downloaded at the same time"),
                    set_digits: 0,

                    set_adjustment: Some(&gtk::Adjustment::new(
                        model.config.read().max_concurrent_downloads as f64,
                        1.0,
                        256.0,
                        1.0,
                        8.0,
                        0.0
                    )),

                    connect_value_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetMaxConcurrentDownloads(row.value() as usize));
                    },

                },

                add = &adw::PasswordEntryRow {
                    #[watch]
                    set_title: &t!(
                        "settings-downloads-cf-api-key-title",
                        "CurseForge API Key"
                    ),
                    #[watch]
                    set_text: &model.cf_api_key,

                    #[watch]
                    set_sensitive: !model.cf_api_key_busy,

                    connect_entry_activated[sender] => move |entry| {
                        sender.input(SettingsInput::SetCurseForgeKey(
                            entry.text().trim().to_string(),
                        ));
                    },

                    add_controller = gtk::EventControllerFocus {
                        connect_leave[sender] => move |controller| {
                            if let Some(entry) = controller.widget()
                                .and_then(|w| w.downcast::<adw::PasswordEntryRow>().ok())
                                {
                                    sender.input(SettingsInput::SetCurseForgeKey(
                                        entry.text().trim().to_string(),
                                    ));
                                }
                        }
                    },

                    add_suffix = &gtk::Button {
                        set_icon_name: "edit-clear-symbolic",
                        add_css_class: "flat",
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_visible: !model.cf_api_key.is_empty(),
                        #[watch]
                        set_tooltip_text: Some(&t!(
                            "settings-downloads-cf-api-key-clear",
                            "Clear custom API key and restore default"
                        )),

                        connect_clicked[sender] => move |_| {
                            sender.input(SettingsInput::SetCurseForgeKey(String::new()));
                        },
                    },

                },
            },

            adw::PreferencesGroup {
                #[watch]
                set_visible: model.is_launcher_scope(),
                #[watch]
                set_title: &t!("settings-launcher-title","Launcher"),
                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-launcher-close-title","Close Launcher On Launch"),
                    #[watch]
                    set_active: model.config.read().close_launcher_on_launch,

                    connect_active_notify[sender] => move |checkbox| {
                        sender.input(SettingsInput::SetCloseOnLaunch(checkbox.is_active()));
                    }
                },
                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!(
                        "settings-launcher-hide-window-buttons-title",
                        "Hide Window Buttons On Subpages"
                    ),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-launcher-hide-window-buttons-subtitle",
                        "Let pushed pages cover the close, minimize and maximize buttons"
                    ),
                    #[watch]
                    set_active: model.config.read().hide_window_buttons_on_subpages,
                    connect_active_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetHideWindowButtons(row.is_active()));
                    }
                },
                add = &adw::ComboRow {
                    #[watch]
                    set_title: &t!("settings-launcher-language-title", "Language"),
                    #[watch]
                    set_subtitle: &t!("settings-launcher-language-subtitle","Set the display language."),

                    set_model: Some(&language_model),
                    #[watch]
                    set_selected: model.config.read().language.to_index(),
                    connect_selected_notify[sender] => move |row| {
                        let idx = row.selected();
                        if idx != gtk::INVALID_LIST_POSITION {
                            sender.input(SettingsInput::SelectLanguage(idx as usize));
                        }
                    }
                }
            },

            adw::PreferencesGroup {
                #[watch]
                set_visible: model.is_launcher_scope(),
                #[watch]
                set_title: &t!("settings-logs-title", "Logs"),

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-logs-wrap-title", "Wrap Log Lines"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-logs-wrap-subtitle",
                        "Wrap long lines instead of scrolling horizontally"
                    ),
                    #[watch]
                    set_active: model.config.read().log_word_wrap,
                    connect_active_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetLogWordWrap(row.is_active()));
                    }
                },

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-logs-color-title", "Colorize Log Levels"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-logs-color-subtitle",
                        "Colour timestamps, warnings, errors and stack traces"
                    ),
                    #[watch]
                    set_active: model.config.read().log_colorize,
                    connect_active_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetLogColorize(row.is_active()));
                    }
                },

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-logs-wrap-indent-title", "Indent Wrapped Lines"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-logs-wrap-indent-subtitle",
                        "Align continuation lines after the timestamp"
                    ),
                    #[watch]
                    set_active: model.config.read().log_wrap_indent,
                    connect_active_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetLogWrapIndent(row.is_active()));
                    }
                },

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-logs-always-scroll-title", "Always Scroll Logs"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-logs-always-scroll-subtitle",
                        "Keep following new lines; press Pause/Break to pause"
                    ),
                    #[watch]
                    set_active: model.config.read().log_always_scroll,
                    connect_active_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetLogAlwaysScroll(row.is_active()));
                    }
                },
            },

            adw::PreferencesGroup {
                #[watch]
                set_visible: model.is_launcher_scope(),
                #[watch]
                set_title: &t!("settings-instances-title", "Instances"),

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-instances-compact-title", "Compact Resource Lists"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-instances-compact-subtitle",
                        "Hide descriptions and use smaller icons in mod and download lists"
                    ),
                    #[watch]
                    set_active: model.config.read().compact_resource_lists,
                    connect_active_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetCompactResourceLists(row.is_active()));
                    }
                },

                add = &adw::ComboRow {
                    #[watch]
                    set_title: &t!(
                        "settings-download-page-size-title",
                        "Results per Page"
                    ),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-download-page-size-subtitle",
                        "Items requested at once. Larger pages load faster but are capped at 50 to avoid platform rate limits"
                    ),
                    set_model: Some(&page_size_model),
                    #[watch]
                    set_selected: page_size_index(model.config.read().download_page_size),
                    connect_selected_notify[sender] => move |row| {
                        let index = row.selected();
                        if let Some(&size) = DOWNLOAD_PAGE_SIZES.get(index as usize) {
                            sender.input(SettingsInput::SetDownloadPageSize(size));
                        }
                    }
                },

                add = &adw::ComboRow {
                    #[watch]
                    set_title: &t!("settings-instances-default-tab-title", "Default Tab"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-instances-default-tab-subtitle",
                        "Tab opened when entering an instance's settings"
                    ),
                    set_model: Some(&instance_tab_model),
                    #[watch]
                    set_selected: model.config.read().instance_default_tab.to_index(),
                    connect_selected_notify[sender] => move |row| {
                        let index = row.selected();
                        if index != gtk::INVALID_LIST_POSITION {
                            sender.input(SettingsInput::SetInstanceDefaultTab(
                                InstanceDefaultTab::from_index(index),
                            ));
                        }
                    }
                },
            },

            adw::PreferencesGroup {
                #[watch]
                set_visible: model.is_launcher_scope(),
                #[watch]
                set_title: &t!("settings-network-title", "Network"),

                add = &adw::ComboRow {
                    #[watch]
                    set_title: &t!("settings-network-proxy-title", "Proxy"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-network-proxy-subtitle",
                        "Used for downloads, authentication and update checks"
                    ),
                    set_model: Some(&model.proxy_model),
                    #[watch]
                    set_selected: model.config.read().proxy_type.to_index(),
                    connect_selected_notify[sender] => move |row| {
                        let index = row.selected();
                        if index != gtk::INVALID_LIST_POSITION {
                            sender.input(SettingsInput::SetProxyType(ProxyType::from_index(index)));
                        }
                    }
                },

                add = &adw::EntryRow {
                    #[watch]
                    set_title: &t!("settings-network-host-title", "Proxy Host"),
                    #[watch]
                    set_visible: model.proxy_is_manual(),
                    #[watch]
                    set_text: &model.config.read().proxy_host,
                    connect_entry_activated[sender] => move |entry| {
                        sender.input(SettingsInput::SetProxyHost(entry.text().trim().to_string()));
                    },
                    add_controller = gtk::EventControllerFocus {
                        connect_leave[sender] => move |controller| {
                            if let Some(entry) = controller.widget()
                                .and_then(|w| w.downcast::<adw::EntryRow>().ok())
                            {
                                sender.input(SettingsInput::SetProxyHost(entry.text().trim().to_string()));
                            }
                        }
                    },
                },

                add = &adw::SpinRow {
                    #[watch]
                    set_title: &t!("settings-network-port-title", "Proxy Port"),
                    #[watch]
                    set_visible: model.proxy_is_manual(),
                    set_digits: 0,
                    set_adjustment: Some(&gtk::Adjustment::new(
                        model.config.read().proxy_port as f64,
                        1.0,
                        65535.0,
                        1.0,
                        100.0,
                        0.0,
                    )),
                    connect_value_notify[sender] => move |row| {
                        sender.input(SettingsInput::SetProxyPort(row.value() as u16));
                    }
                },

                add = &adw::EntryRow {
                    #[watch]
                    set_title: &t!("settings-network-username-title", "Proxy User Name"),
                    #[watch]
                    set_visible: model.proxy_is_manual(),
                    #[watch]
                    set_text: &model.config.read().proxy_username,
                    connect_entry_activated[sender] => move |entry| {
                        sender.input(SettingsInput::SetProxyUsername(entry.text().trim().to_string()));
                    },
                },

                add = &adw::PasswordEntryRow {
                    #[watch]
                    set_title: &t!("settings-network-password-title", "Proxy Password"),
                    #[watch]
                    set_visible: model.proxy_is_manual(),
                    #[watch]
                    set_text: &model.config.read().proxy_password,
                    connect_entry_activated[sender] => move |entry| {
                        sender.input(SettingsInput::SetProxyPassword(entry.text().to_string()));
                    },
                },
            },

        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: relm4::prelude::ComponentSender<Self>,
    ) -> relm4::prelude::ComponentParts<Self> {
        let language_model = gtk::StringList::new(&[]);

        let page_size_strings: Vec<String> = DOWNLOAD_PAGE_SIZES
            .iter()
            .map(|size| size.to_string())
            .collect();
        let page_size_refs: Vec<&str> = page_size_strings.iter().map(String::as_str).collect();
        let page_size_model = gtk::StringList::new(&page_size_refs);

        let instance_tab_model = gtk::StringList::new(&[
            &t!("instance-navigation-page-settings", "Settings"),
            &t!("instance-navigation-page-logs", "Logs"),
            &t!("instance-navigation-page-mods", "Mods"),
            &t!("instance-tab-resource-packs", "Resource Packs"),
            &t!("instance-tab-worlds", "Worlds"),
            &t!("instance-tab-shader-packs", "Shader Packs"),
            &t!("instance-tab-schematics", "Schematics"),
        ]);

        let download_source_model = gtk::StringList::new(
            &DownloadSource::ALL
                .iter()
                .map(|s| s.label())
                .collect::<Vec<_>>(),
        );

        init.config
            .subscribe(sender.input_sender(), |_| SettingsInput::Refresh);

        let java_selector = JavaSelectorRow::builder()
            .launch(JavaSelectorInit { allow_remove: true })
            .forward(sender.input_sender(), |msg| match msg {
                JavaSelectorOutput::Select(path) => SettingsInput::SelectDefaultJava(path),
                JavaSelectorOutput::RequestRemove(java) => SettingsInput::RequestRemoveJava(java),
            });

        // Load keyring to memory
        let sender_bg = sender.clone();
        relm4::tokio::task::spawn(async move {
            match craftport_minecraft::curseforge::load_custom_api_key().await {
                Ok(key) => sender_bg.input(SettingsInput::CurseForgeKeyLoaded(key)),
                Err(err) => {
                    tracing::warn!("Failed to load custom CurseForge API key from keyring: {err}");
                    sender_bg.input(SettingsInput::CurseForgeKeyLoaded(None));
                }
            }
        });

        let proxy_model = gtk::StringList::new(&[
            &t!("settings-network-proxy-none", "None"),
            &t!("settings-network-proxy-system", "System"),
            "HTTP",
            "SOCKS5",
        ]);

        let mut model = SettingsPage {
            config: init.config,
            dirs: init.dirs,
            scope: init.scope,
            proxy_model,
            java_selector,
            language_model: language_model.clone(),
            max_memory_dirty: false,
            cf_api_key: String::new(),
            cf_api_key_busy: true,
        };

        model.sync_java_selector();
        model.refresh_language_model();

        let widgets = view_output!();

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            SettingsInput::SetMinMemory(val) => {
                self.update_field(val, |c| &mut c.min_memory_mb, &sender);
            }
            SettingsInput::SetMaxMemory(val) => {
                let changed = {
                    let mut cfg = self.config.write();
                    if cfg.max_memory_mb == val {
                        false
                    } else {
                        cfg.max_memory_mb = val;
                        true
                    }
                };
                if changed {
                    self.max_memory_dirty = true;
                }
            }
            SettingsInput::CommitMaxMemory => {
                if self.max_memory_dirty {
                    self.max_memory_dirty = false;
                    self.save_config(&sender);
                }
            }
            SettingsInput::SetMaxConcurrentDownloads(val) => {
                self.update_field(val, |c| &mut c.max_concurrent_downloads, &sender);
            }
            SettingsInput::SetCloseOnLaunch(val) => {
                self.update_field(val, |c| &mut c.close_launcher_on_launch, &sender);
            }
            SettingsInput::SelectDefaultJava(path) => {
                let mut cfg = self.config.write();

                if let Some(p) = path.as_deref()
                    && cfg.find_java(p).is_none()
                {
                    return;
                }

                if cfg.default_java == path {
                    return;
                }

                cfg.default_java = path.clone();
                drop(cfg);

                self.save_config(&sender);
                self.java_selector
                    .emit(JavaSelectorInput::UpdateSelected(path));
            }
            SettingsInput::ScanJava => {
                let runtimes_dir = self.dirs.runtimes_dir();
                let sender_c = sender.clone();
                relm4::tokio::task::spawn_blocking(move || {
                    let discovered =
                        craftport_core::java::discover_java_installations(Some(&runtimes_dir));
                    sender_c.input(SettingsInput::JavaScanned(discovered));
                });
            }
            SettingsInput::SaveConfig => {
                self.save_config(&sender);
            }
            SettingsInput::SelectDownloadSource(val) => {
                self.update_field(val, |c| &mut c.download_source, &sender);
            }
            SettingsInput::SetHideWindowButtons(value) => {
                self.update_field(value, |c| &mut c.hide_window_buttons_on_subpages, &sender);
            }
            SettingsInput::SetLogWordWrap(value) => {
                self.update_field(value, |c| &mut c.log_word_wrap, &sender);
            }
            SettingsInput::SetLogColorize(value) => {
                self.update_field(value, |c| &mut c.log_colorize, &sender);
            }
            SettingsInput::SetLogAlwaysScroll(value) => {
                self.update_field(value, |c| &mut c.log_always_scroll, &sender);
            }
            SettingsInput::SetLogWrapIndent(value) => {
                self.update_field(value, |c| &mut c.log_wrap_indent, &sender);
            }
            SettingsInput::SetInstanceDefaultTab(value) => {
                self.update_field(value, |c| &mut c.instance_default_tab, &sender);
            }
            SettingsInput::SetCompactResourceLists(value) => {
                self.update_field(value, |c| &mut c.compact_resource_lists, &sender);
            }
            SettingsInput::SetDownloadPageSize(value) => {
                self.update_field(value, |c| &mut c.download_page_size, &sender);
            }
            SettingsInput::SetKeyboardShortcuts(value) => {
                self.update_field(value, |c| &mut c.keyboard_shortcuts, &sender);
            }
            SettingsInput::SetProxyType(kind) => {
                self.update_field(kind, |c| &mut c.proxy_type, &sender);
                self.config.read().apply_proxy_env();
                let _ = sender.output(SettingsOutput::ShowToast(t!(
                    "settings-network-proxy-restart",
                    "The proxy change takes effect after a restart"
                )));
            }
            SettingsInput::SetProxyHost(value) => {
                self.update_field(value, |c| &mut c.proxy_host, &sender);
                self.config.read().apply_proxy_env();
            }
            SettingsInput::SetProxyPort(value) => {
                self.update_field(value, |c| &mut c.proxy_port, &sender);
                self.config.read().apply_proxy_env();
            }
            SettingsInput::SetProxyUsername(value) => {
                self.update_field(value, |c| &mut c.proxy_username, &sender);
                self.config.read().apply_proxy_env();
            }
            SettingsInput::SetProxyPassword(value) => {
                self.update_field(value, |c| &mut c.proxy_password, &sender);
                self.config.read().apply_proxy_env();
            }
            SettingsInput::SelectLanguage(idx) => {
                let lang = Language::from_index(idx as u32);

                let changed = {
                    let mut cfg = self.config.write();
                    if cfg.language == lang {
                        false
                    } else {
                        cfg.language = lang;
                        true
                    }
                };
                if changed {
                    apply_language(lang);
                    self.save_config(&sender);
                }
            }
            SettingsInput::Refresh => {
                self.sync_java_selector();
                self.refresh_language_model();
            }
            SettingsInput::SetForceWayland(val) => {
                self.update_field(val, |c| &mut c.prefer_native_wayland, &sender);
            }
            SettingsInput::SetUseDiscreteGpu(val) => {
                self.update_field(val, |c| &mut c.use_discrete_gpu, &sender);
            }
            SettingsInput::SetEnvVars(raw) => {
                self.update_field(parse_env_vars(&raw), |c| &mut c.env_vars, &sender);
            }
            SettingsInput::SetFullscreen(val) => {
                self.update_field(val, |c| &mut c.fullscreen, &sender);
            }
            SettingsInput::SetAutoGameLanguage(val) => {
                self.update_field(val, |c| &mut c.auto_game_language, &sender);
            }
            SettingsInput::SetAutoMemory(val) => {
                self.update_field(val, |c| &mut c.auto_memory, &sender);
            }
            SettingsInput::JavaScanned(discovered) => {
                let changed = self.config.write().apply_discovered_java(discovered);
                self.sync_java_selector();
                if changed {
                    self.save_config(&sender);
                }
                let _ = sender.output(SettingsOutput::ShowToast(t!(
                    "settings-toast-refresh-java",
                    "Successfully refreshed the Java list."
                )));
            }
            SettingsInput::ImportJava => {
                let dialog = gtk::FileDialog::builder()
                    .title(t!(
                        "settings-java-import-dialog-title",
                        "Select Java Executable"
                    ))
                    .build();
                let window = relm4::main_application().active_window();
                let sender_c = sender.clone();

                dialog.open(window.as_ref(), gtk::gio::Cancellable::NONE, move |res| {
                    let Ok(file) = res else {
                        return;
                    };
                    let Some(path) = file.path() else {
                        return;
                    };

                    let sender_bg = sender_c.clone();
                    relm4::tokio::task::spawn_blocking(move || {
                        let result =
                            craftport_core::java::import_java(&path).map_err(|e| e.to_i18n());
                        sender_bg.input(SettingsInput::JavaImported(result));
                    });
                });
            }
            SettingsInput::JavaImported(result) => match result {
                Ok(java) => {
                    let version = java.info.version.clone();
                    let added = self.config.write().add_java(java);
                    if added {
                        self.sync_java_selector();
                        self.save_config(&sender);
                        let _ = sender.output(SettingsOutput::ShowToast(t!(
                            "settings-toast-import-java-success",
                            "Imported Java {version}.",
                            version = version
                        )));
                    } else {
                        let _ = sender.output(SettingsOutput::ShowToast(t!(
                            "settings-toast-import-java-exists",
                            "This Java runtime is already in the list."
                        )));
                    }
                }
                Err(err) => {
                    let _ = sender.output(SettingsOutput::ShowToast(err));
                }
            },
            SettingsInput::RequestRemoveJava(java) => {
                let vendor = java.info.vendor.as_deref().unwrap_or("Java");
                let name = format!("{vendor} {}", java.info.version);

                let (heading, body, confirm_label) = match java.source {
                    JavaSource::Imported => (
                        t!(
                            "settings-java-remove-dialog-heading",
                            "Remove Java Runtime?"
                        ),
                        t!(
                            "settings-java-remove-dialog-body",
                            "\"{name}\" will only be removed from the launcher list. Its files on disk will not be deleted.",
                            name = name
                        ),
                        t!("settings-java-remove-dialog-confirm", "Remove"),
                    ),
                    JavaSource::Managed => (
                        t!(
                            "settings-java-delete-dialog-heading",
                            "Delete Java Runtime?"
                        ),
                        t!(
                            "settings-java-delete-dialog-body",
                            "Are you sure you want to permanently delete \"{name}\" and its files?",
                            name = name
                        ),
                        t!("settings-java-delete-dialog-confirm", "Delete"),
                    ),
                    JavaSource::Discovered => return,
                };

                let dialog = adw::AlertDialog::builder()
                    .heading(&heading)
                    .body(&body)
                    .build();

                dialog.add_response(
                    "cancel",
                    &t!("settings-java-remove-dialog-cancel", "Cancel"),
                );
                dialog.add_response("confirm", &confirm_label);
                dialog.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
                dialog.set_default_response(Some("cancel"));
                dialog.set_close_response("cancel");

                let sender_c = sender.clone();
                dialog.connect_response(Some("confirm"), move |_, _| {
                    sender_c.input(SettingsInput::ConfirmRemoveJava(java.clone()));
                });

                dialog.present(Some(self.java_selector.widget()));
            }
            SettingsInput::ConfirmRemoveJava(java) => match java.source {
                JavaSource::Imported => {
                    if self.config.write().remove_java(&java.path) {
                        self.sync_java_selector();
                        self.save_config(&sender);
                        let _ = sender.output(SettingsOutput::ShowToast(t!(
                            "settings-toast-remove-java-success",
                            "Removed Java from the list."
                        )));
                        let _ = sender.output(SettingsOutput::JavaRemoved(java.path));
                    }
                }
                JavaSource::Managed => {
                    let runtimes_dir = self.dirs.runtimes_dir();
                    let path = java.path.clone();
                    let sender_c = sender.clone();
                    relm4::tokio::task::spawn_blocking(move || {
                        let result = java::remove_managed_java_dir(&path, &runtimes_dir)
                            .map_err(|e| e.to_i18n());
                        sender_c.input(SettingsInput::JavaRemoved { path, result });
                    });
                }
                JavaSource::Discovered => {}
            },
            SettingsInput::JavaRemoved { path, result } => match result {
                Ok(()) => {
                    if self.config.write().remove_java(&path) {
                        self.sync_java_selector();
                        let _ = sender.output(SettingsOutput::JavaRemoved(path));
                        self.save_config(&sender);
                    }
                    let _ = sender.output(SettingsOutput::ShowToast(t!(
                        "settings-toast-delete-java-success",
                        "Deleted Java runtime."
                    )));
                }
                Err(err) => {
                    let _ = sender.output(SettingsOutput::ShowToast(err));
                }
            },
            SettingsInput::CurseForgeKeyLoaded(key) => {
                self.cf_api_key_busy = false;
                self.cf_api_key = key.unwrap_or_default();
            }
            SettingsInput::CurseForgeKeySaved(result) => {
                self.cf_api_key_busy = false;
                match result {
                    Ok(saved) => {
                        self.cf_api_key = saved;
                        let msg = if self.cf_api_key.is_empty() {
                            t!(
                                "settings-toast-cf-api-key-cleared",
                                "Custom CurseForge API key cleared."
                            )
                        } else {
                            t!(
                                "settings-toast-cf-api-key-saved",
                                "CurseForge API key saved."
                            )
                        };
                        let _ = sender.output(SettingsOutput::ShowToast(msg));
                    }
                    Err(err) => {
                        let _ = sender.output(SettingsOutput::ShowToast(err));
                    }
                }
            }
            SettingsInput::SetCurseForgeKey(raw) => {
                if self.cf_api_key_busy {
                    return;
                }

                let trimmed = raw.trim().to_string();

                if trimmed == self.cf_api_key {
                    return;
                }

                self.cf_api_key_busy = true;

                let sender_bg = sender.clone();
                relm4::tokio::spawn(async move {
                    let result = craftport_minecraft::curseforge::save_api_key(&raw)
                        .await
                        .map(|()| trimmed)
                        .map_err(|e| e.to_i18n());
                    sender_bg.input(SettingsInput::CurseForgeKeySaved(result));
                });
            }
            SettingsInput::SetUseSystemNativeLibs(val) => {
                self.update_field(val, |c| &mut c.use_system_native_libs, &sender);
            }
            SettingsInput::SetUseSystemAllocator(val) => {
                self.update_field(val, |c| &mut c.use_system_allocator, &sender);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use craftport_core::java::{self, JavaInfo, JavaInstallation};

    fn make_mock_java(path: &str, major_version: u32) -> JavaInstallation {
        JavaInstallation {
            path: PathBuf::from(path),
            info: JavaInfo {
                version: format!("{major_version}.0.1"),
                major_version,
                vendor: Some("MockVendor".to_string()),
                is_64bit: true,
                arch: None,
            },
            source: java::JavaSource::Discovered,
        }
    }

    #[test]
    fn test_settings_msg_equality() {
        let msg1 = SettingsOutput::ShowToast("Success".to_string());
        let msg2 = SettingsOutput::ShowToast("Success".to_string());
        let msg3 = SettingsOutput::ShowToast("Error".to_string());
        assert_eq!(msg1, msg2);
        assert_ne!(msg1, msg3);

        let removed1 = SettingsOutput::JavaRemoved(PathBuf::from("/jvm/21/bin/java"));
        let removed2 = SettingsOutput::JavaRemoved(PathBuf::from("/jvm/21/bin/java"));
        let removed3 = SettingsOutput::JavaRemoved(PathBuf::from("/jvm/17/bin/java"));
        assert_eq!(removed1, removed2);
        assert_ne!(removed1, removed3);
        assert_ne!(msg1, removed1);
    }

    #[test]
    fn test_select_default_java_by_path_logic() {
        let java1 = make_mock_java("/path/java17", 17);
        let java2 = make_mock_java("/path/java21", 21);

        let mut cfg = LauncherConfig {
            java_list: vec![java1.clone(), java2.clone()],
            default_java: Some(java1.path.clone()),
            ..Default::default()
        };

        let select_by_path = |cfg: &mut LauncherConfig, path: Option<PathBuf>| -> bool {
            if let Some(p) = path.as_deref()
                && cfg.find_java(p).is_none()
            {
                return false;
            }
            if cfg.default_java == path {
                return false;
            }
            cfg.default_java = path;
            true
        };

        // Selecting None switches to Auto-detect.
        assert!(select_by_path(&mut cfg, None));
        assert_eq!(cfg.default_java, None);

        // Selecting None again is a no-op.
        assert!(!select_by_path(&mut cfg, None));
        assert_eq!(cfg.default_java, None);

        // Selecting a listed path updates default_java to that path.
        assert!(select_by_path(&mut cfg, Some(java2.path.clone())));
        assert_eq!(cfg.default_java, Some(java2.path.clone()));
        assert_eq!(cfg.default_java(), Some(&java2));

        // Selecting an unlisted path ignores the change and preserves default_java.
        assert!(!select_by_path(
            &mut cfg,
            Some(PathBuf::from("/path/unknown"))
        ));
        assert_eq!(cfg.default_java, Some(java2.path));
    }

    #[test]
    fn test_select_download_source_logic() {
        let mut cfg = LauncherConfig::default();
        assert_eq!(cfg.download_source, DownloadSource::Official);

        // Selecting Bmclapi updates download_source to Bmclapi
        cfg.download_source = DownloadSource::Bmclapi;
        assert_eq!(cfg.download_source, DownloadSource::Bmclapi);

        // Selecting Official updates download_source back to Official
        cfg.download_source = DownloadSource::Official;
        assert_eq!(cfg.download_source, DownloadSource::Official);
    }

    #[test]
    fn test_download_source_combo_row_mapping() {
        let labels: Vec<&'static str> = DownloadSource::ALL.iter().map(|s| s.label()).collect();
        assert_eq!(labels, vec!["Official (Mojang)", "BMCLAPI (Mirror)"]);

        // Verify index-to-source mapping matching combo row selection
        assert_eq!(DownloadSource::from_index(0), DownloadSource::Official);
        assert_eq!(DownloadSource::from_index(1), DownloadSource::Bmclapi);
        assert_eq!(DownloadSource::Official.to_index(), 0);
        assert_eq!(DownloadSource::Bmclapi.to_index(), 1);
    }

    #[test]
    fn test_select_language_logic() {
        let mut cfg = LauncherConfig::default();
        assert_eq!(cfg.language, Language::System);

        let select_language = |cfg: &mut LauncherConfig, idx: usize| {
            cfg.language = Language::from_index(idx as u32);
        };

        select_language(&mut cfg, 1);
        assert_eq!(cfg.language, Language::English);

        select_language(&mut cfg, 2);
        assert_eq!(cfg.language, Language::SimplifiedChinese);

        select_language(&mut cfg, 0);
        assert_eq!(cfg.language, Language::System);

        // Out-of-bounds index falls back to System
        select_language(&mut cfg, 99);
        assert_eq!(cfg.language, Language::System);
    }

    #[test]
    fn test_language_combo_row_mapping() {
        for (idx, &lang) in Language::ALL.iter().enumerate() {
            assert_eq!(Language::from_index(idx as u32), lang);
            assert_eq!(lang.to_index(), idx as u32);
        }
    }

    #[test]
    fn test_language_labels() {
        assert_eq!(
            SettingsPage::language_label(Language::English),
            "English (US)"
        );
        assert_eq!(
            SettingsPage::language_label(Language::SimplifiedChinese),
            "简体中文"
        );
        assert_eq!(SettingsPage::language_label(Language::System), "System");
    }
}
