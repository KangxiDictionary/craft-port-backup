// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::Arc;

use acl_common::Language;
use acl_common::platform::is_flatpak;
use acl_common::string::{format_env_vars, parse_env_vars};
use acl_core::java::JavaInstallation;
use acl_core::{LauncherConfig, LauncherDirs};
use acl_minecraft::DownloadSource;
use libadwaita::prelude::*;
use relm4::{ComponentParts, SimpleComponent};
use relm4::{SharedState, prelude::*};
use tracing::error;

use crate::i18n::{LocalizeError, apply_language};
use crate::t;
use acl_core::system::memory_info;

#[derive(Debug, Clone)]
pub struct SettingsInit {
    pub config: Arc<SharedState<LauncherConfig>>,
    pub dirs: LauncherDirs,
}

pub struct SettingsPage {
    config: Arc<SharedState<LauncherConfig>>,
    dirs: LauncherDirs,
    java_model: gtk::StringList,
    language_model: gtk::StringList,
    /// Set when max memory changes; cleared after it has been persisted.
    max_memory_dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsOutput {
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
    SelectDefaultJava(usize),
    ScanJava,
    SaveConfig, // Trigger a save when the mouse is released or focus is lost.
    SelectDownloadSource(DownloadSource),
    SelectLanguage(usize),
    SetForceWayland(bool),
    SetUseDiscreteGpu(bool),
    SetEnvVars(String),
    SetFullscreen(bool),
    SetAutoGameLanguage(bool),
    SetAutoMemory(bool),
    ImportJava,
    JavaImported(Result<JavaInstallation, String>),
    JavaScanned(Vec<JavaInstallation>),
    Refresh,
}

impl SettingsPage {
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

    fn refresh_java_model(&mut self) {
        let cfg = self.config.read();

        let mut java_names: Vec<String> = Vec::with_capacity(cfg.java_list.len() + 1);
        java_names.push(t!("settings-java-auto-detect", "Auto-detect (Recommended)"));
        java_names.extend(cfg.java_list.iter().map(|j| {
            let vendor = j.info.vendor.as_deref().unwrap_or("Java");
            format!("{} {}", vendor, j.info.version)
        }));

        let name_refs: Vec<&str> = java_names.iter().map(|s| s.as_str()).collect();

        self.java_model
            .splice(0, self.java_model.n_items(), &name_refs);
    }

    /// Calculate the index of the default-selected Java.
    fn default_java_index(&self) -> u32 {
        let cfg = self.config.read();

        match &cfg.default_java {
            None => 0,
            Some(def) => cfg
                .java_list
                .iter()
                .position(|j| j.path == def.path)
                .map(|pos| (pos + 1) as u32)
                .unwrap_or(0),
        }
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
                add = &adw::ComboRow {
                    #[watch]
                    set_title: &t!("settings-java-runtime-title","Java Runtime"),
                    #[watch]
                    set_subtitle: &model.config.read().default_java.as_ref().map_or_else(
                        || t!("settings-java-runtime-subtitle","Automatically match based on game version"),
                        |j| j.path.display().to_string(),
                    ),
                    set_model: Some(&java_model),
                    #[watch]
                    set_selected: model.default_java_index(),
                    connect_selected_notify[sender] => move |row| {
                        let idx = row.selected();
                        if idx != gtk::INVALID_LIST_POSITION {
                            sender.input(SettingsInput::SelectDefaultJava(idx as usize));
                            sender.input(SettingsInput::SaveConfig);
                        }
                    }
                }
            },

            adw::PreferencesGroup {
                #[watch]
                set_title: &t!("settings-graphics-title", "Graphics & Environment"),

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-graphics-force-wayland-title", "Force Wayland"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-graphics-force-wayland-subtitle",
                        "Force native Wayland (Minecraft 26.3+)"
                    ),
                    #[watch]
                    set_active: model.config.read().force_wayland,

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

                add = &adw::EntryRow {
                    add_css_class: "monospace",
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

                }
            },

            adw::PreferencesGroup {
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
            }

        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: relm4::prelude::ComponentSender<Self>,
    ) -> relm4::prelude::ComponentParts<Self> {
        let java_model = gtk::StringList::new(&[]);
        let language_model = gtk::StringList::new(&[]);

        let download_source_model = gtk::StringList::new(
            &DownloadSource::ALL
                .iter()
                .map(|s| s.label())
                .collect::<Vec<_>>(),
        );

        init.config
            .subscribe(sender.input_sender(), |_| SettingsInput::Refresh);

        let mut model = SettingsPage {
            config: init.config,
            dirs: init.dirs,
            java_model: java_model.clone(),
            language_model: language_model.clone(),
            max_memory_dirty: false,
        };

        model.refresh_java_model();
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
            SettingsInput::SelectDefaultJava(index) => {
                let mut cfg = self.config.write();
                if index == 0 {
                    cfg.default_java = None;
                } else if let Some(java) = cfg.java_list.get(index - 1).cloned() {
                    cfg.default_java = Some(java);
                }
                drop(cfg);
            }
            SettingsInput::ScanJava => {
                let runtimes_dir = self.dirs.runtimes_dir();
                let sender_c = sender.clone();
                relm4::tokio::task::spawn_blocking(move || {
                    let discovered =
                        acl_core::java::discover_java_installations(Some(&runtimes_dir));
                    sender_c.input(SettingsInput::JavaScanned(discovered));
                });
            }
            SettingsInput::SaveConfig => {
                self.save_config(&sender);
            }
            SettingsInput::SelectDownloadSource(val) => {
                self.update_field(val, |c| &mut c.download_source, &sender);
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
                self.refresh_java_model();
                self.refresh_language_model();
            }
            SettingsInput::SetForceWayland(val) => {
                self.update_field(val, |c| &mut c.force_wayland, &sender);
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
                self.refresh_java_model();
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
                        let result = acl_core::java::import_java(&path).map_err(|e| e.to_i18n());
                        sender_bg.input(SettingsInput::JavaImported(result));
                    });
                });
            }
            SettingsInput::JavaImported(result) => match result {
                Ok(java) => {
                    let version = java.info.version.clone();
                    let added = self.config.write().add_java(java);
                    if added {
                        self.refresh_java_model();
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
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use acl_core::java::{self, JavaInfo, JavaInstallation};

    fn make_mock_java(path: &str, major_version: u32) -> JavaInstallation {
        JavaInstallation {
            path: PathBuf::from(path),
            info: JavaInfo {
                version: format!("{major_version}.0.1"),
                major_version,
                vendor: Some("MockVendor".to_string()),
                is_64bit: true,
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
    }

    #[test]
    fn test_default_java_index_mapping() {
        let java1 = make_mock_java("/path/java17", 17);
        let java2 = make_mock_java("/path/java21", 21);

        let compute_index = |cfg: &LauncherConfig| -> u32 {
            match &cfg.default_java {
                None => 0,
                Some(def) => cfg
                    .java_list
                    .iter()
                    .position(|j| j.path == def.path)
                    .map(|pos| (pos + 1) as u32)
                    .unwrap_or(0),
            }
        };

        let mut cfg = LauncherConfig {
            java_list: vec![java1.clone(), java2.clone()],
            default_java: None,
            ..Default::default()
        };

        // When default_java is None, index must be 0 (Auto-detect)
        assert_eq!(compute_index(&cfg), 0);

        // When default_java is the first Java in list, index is 1
        cfg.default_java = Some(java1);
        assert_eq!(compute_index(&cfg), 1);

        // When default_java is the second Java in list, index is 2
        cfg.default_java = Some(java2);
        assert_eq!(compute_index(&cfg), 2);

        // When default_java is not in java_list, fallback to 0 (Auto-detect)
        let unlisted_java = make_mock_java("/path/unlisted", 8);
        cfg.default_java = Some(unlisted_java);
        assert_eq!(compute_index(&cfg), 0);
    }

    #[test]
    fn test_select_default_java_logic() {
        let java1 = make_mock_java("/path/java17", 17);
        let java2 = make_mock_java("/path/java21", 21);

        let mut cfg = LauncherConfig {
            java_list: vec![java1.clone(), java2.clone()],
            default_java: Some(java1.clone()),
            ..Default::default()
        };

        // Selecting index 0 sets default_java to None (Auto-detect)
        let select_idx = 0;
        if select_idx == 0 {
            cfg.default_java = None;
        } else if let Some(j) = cfg.java_list.get(select_idx - 1).cloned() {
            cfg.default_java = Some(j);
        }
        assert_eq!(cfg.default_java, None);

        // Selecting index 2 sets default_java to java2
        let select_idx = 2;
        if select_idx == 0 {
            cfg.default_java = None;
        } else if let Some(j) = cfg.java_list.get(select_idx - 1).cloned() {
            cfg.default_java = Some(j);
        }
        assert_eq!(cfg.default_java, Some(java2));

        // Selecting out-of-bounds index (e.g. 99) does not modify default_java
        let select_idx = 99;
        if select_idx == 0 {
            cfg.default_java = None;
        } else if let Some(j) = cfg.java_list.get(select_idx - 1).cloned() {
            cfg.default_java = Some(j);
        }
        assert_eq!(cfg.default_java, Some(make_mock_java("/path/java21", 21)));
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
