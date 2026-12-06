// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;
use std::sync::Arc;

use craftport_common::platform::is_flatpak;
use craftport_common::string::{
    format_env_vars, format_shell_args, parse_env_vars, parse_shell_args,
};
use craftport_core::java::JavaInstallation;
use craftport_core::manager::InstanceManager;
use craftport_core::{InstanceConfig, LauncherConfig};

use libadwaita::prelude::*;
use relm4::{ComponentParts, SimpleComponent};
use relm4::{SharedState, prelude::*};
use tracing::error;

use crate::t;
use crate::widgets::java_selector::{
    JavaSelectorInit, JavaSelectorInput, JavaSelectorOutput, JavaSelectorRow,
};
use craftport_core::system::memory_info;

#[derive(Debug)]
pub enum InstanceSettingsOutput {
    ShowToast(String),
}

#[derive(Debug)]
pub enum InstanceSettingsInput {
    SetCurrentInstance(String),
    SetCustomSettings(bool),
    SaveConfig,
    SetName(String),
    SetMaxMemory(u32),
    SelectDefaultJava(Option<PathBuf>),
    CommitMaxMemory,
    SetExtraJvmArgs(String),
    SetForceWayland(bool),
    SetUseDiscreteGpu(bool),
    SetEnvVars(String),
    SetFullscreen(bool),
    SetAutoGameLanguage(bool),
    SetAutoMemory(bool),
    SetSkipJavaCompatCheck(bool),
    SetSkipIntegrityCheck(bool),
    SetUseSystemNativeLibs(bool),
    SetUseSystemAllocator(bool),
    SetDisableDefaultLwjgl(bool),
    SetCustomClasspath(String),
    SetCustomLwjglLibraryPath(String),
    Refresh,
}

pub struct InstanceSettingsInit {
    pub config: Arc<SharedState<LauncherConfig>>,
    pub instances: Arc<SharedState<InstanceManager>>,
}

pub struct InstanceSettings {
    config: Arc<SharedState<LauncherConfig>>,
    instances: Arc<SharedState<InstanceManager>>,
    current: Option<String>,
    java_selector: Controller<JavaSelectorRow>,
    max_memory_dirty: bool,
}

impl InstanceSettings {
    /// Save the settings of the current instance.
    fn save_config(&self, sender: &ComponentSender<Self>) {
        let Some(id) = self.current.as_deref() else {
            return;
        };
        let instances = self.instances.read();
        let Some(instance) = instances.instance(id) else {
            return;
        };

        if let Err(err) = instance.save_config() {
            error!("Failed to save configuration: {err}");
            let msg = t!(
                "instance-settings-error-save-configuration",
                "Failed to save instance {id} configuration: {err}",
                id = id,
                err = err,
            );
            let _ = sender.output(InstanceSettingsOutput::ShowToast(msg));
        }
    }

    fn effective_java(&self) -> Option<JavaInstallation> {
        let instance_java = self.current.as_deref().and_then(|id| {
            let instances = self.instances.read();
            let ins = instances.instance(id)?;
            ins.config.custom_settings.then(|| ins.config.java.clone())
        });

        match instance_java {
            Some(custom_java) => custom_java,
            None => self.config.read().default_java.clone(),
        }
    }

    fn sync_java_selector(&self) {
        let selected = self.effective_java();
        let cfg = self.config.read();
        self.java_selector.emit(JavaSelectorInput::Sync {
            java_list: cfg.java_list.clone(),
            selected,
            language: cfg.language,
        });
    }

    fn current_game_version(&self) -> String {
        let Some(current) = self.current.as_deref() else {
            return t!("instance-settings-none", "None");
        };
        self.instances
            .read()
            .instance(current)
            .map(|ins| {
                format!(
                    "{} • {}",
                    ins.config.game_version,
                    ins.config.mod_loader.label()
                )
            })
            .unwrap_or_else(|| t!("instance-settings-none", "None"))
    }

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

    /// Whether instance-specific settings are enabled for the current instance.
    fn is_custom_enabled(&self) -> bool {
        let Some(current) = self.current.as_deref() else {
            return false;
        };

        self.instances
            .read()
            .instance(current)
            .is_some_and(|ins| ins.config.custom_settings)
    }

    /// Effective max memory to display (instance override if set, otherwise global).
    fn current_max_memory(&self) -> u32 {
        let global_max = self.config.read().max_memory_mb;
        let Some(current) = self.current.as_deref() else {
            return global_max;
        };

        if !self.is_custom_enabled() {
            return global_max;
        }

        self.instances
            .read()
            .instance(current)
            .and_then(|ins| ins.config.max_memory_mb)
            .unwrap_or(global_max)
    }

    fn current_extra_jvm_args(&self) -> String {
        let Some(current) = self.current.as_deref() else {
            return String::new();
        };
        self.instances
            .read()
            .instance(current)
            .map(|ins| format_shell_args(&ins.config.extra_jvm_args))
            .unwrap_or_default()
    }

    fn current_env_vars(&self) -> String {
        let Some(current) = self.current.as_deref() else {
            return String::new();
        };
        self.instances
            .read()
            .instance(current)
            .map(|ins| format_env_vars(&ins.config.env_vars))
            .unwrap_or_default()
    }

    fn resolve_settings<T: Copy>(
        &self,
        from_global: impl FnOnce(&LauncherConfig) -> T,
        from_instance: impl FnOnce(&InstanceConfig) -> Option<T>,
    ) -> T {
        let global = from_global(&self.config.read());
        let Some(current) = self.current.as_deref() else {
            return global;
        };
        self.instances
            .read()
            .instance(current)
            .filter(|ins| ins.config.custom_settings)
            .and_then(|ins| from_instance(&ins.config))
            .unwrap_or(global)
    }

    fn set_override<T: Copy + PartialEq>(
        &self,
        val: T,
        from_global: impl FnOnce(&LauncherConfig) -> T,
        field: impl FnOnce(&mut InstanceConfig) -> &mut Option<T>,
        sender: &ComponentSender<Self>,
    ) {
        let Some(current) = self.current.as_deref() else {
            return;
        };
        let global = from_global(&self.config.read());
        let changed = {
            let mut instances = self.instances.write();
            let Some(ins) = instances.instance_mut(current) else {
                return;
            };
            if !ins.config.custom_settings {
                return;
            }
            let slot = field(&mut ins.config);
            if slot.unwrap_or(global) == val {
                false
            } else {
                *slot = Some(val);
                true
            }
        };
        if changed {
            self.save_config(sender);
        }
    }

    fn get_instance_setting<T: Default>(&self, field: impl FnOnce(&InstanceConfig) -> T) -> T {
        let Some(current) = self.current.as_deref() else {
            return T::default();
        };
        self.instances
            .read()
            .instance(current)
            .map(|ins| field(&ins.config))
            .unwrap_or_default()
    }

    fn set_instance_setting<T: PartialEq>(
        &self,
        val: T,
        field: impl FnOnce(&mut InstanceConfig) -> &mut T,
        sender: &ComponentSender<Self>,
    ) {
        let Some(current) = self.current.as_deref() else {
            return;
        };

        let changed = {
            let mut instances = self.instances.write();
            let Some(ins) = instances.instance_mut(current) else {
                return;
            };
            let slot = field(&mut ins.config);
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
impl SimpleComponent for InstanceSettings {
    type Init = InstanceSettingsInit;
    type Input = InstanceSettingsInput;
    type Output = InstanceSettingsOutput;

    view! {
        adw::PreferencesPage{
            adw::PreferencesGroup {
                #[watch]
                set_title: &t!("instance-settings-base-title","Base"),

                add = &adw::EntryRow {
                    #[watch]
                    set_title: &t!("instance-settings-name-title","Instance Name"),
                    #[watch]
                    set_text: &model.current_name(),

                    connect_entry_activated[sender] => move |entry| {
                        let name = entry.text().trim().to_string();
                        if !name.is_empty() {
                            sender.input(InstanceSettingsInput::SetName(name));
                        }
                    },

                    // Automatically save when focus leaves
                    add_controller = gtk::EventControllerFocus {
                        connect_leave[sender] => move |controller| {
                            if let Some(entry) = controller.widget().and_then(|w| w.downcast::<adw::EntryRow>().ok()) {
                                let name = entry.text().trim().to_string();
                                if !name.is_empty() {
                                    sender.input(InstanceSettingsInput::SetName(name));
                                }
                            }
                        }
                    },
                },

                add = &adw::ActionRow {
                    add_css_class: "property",
                    #[watch]
                    set_title: &t!("instance-settings-version-title", "Game Version"),
                    #[watch]
                    set_subtitle: &model.current_game_version(),
                },

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("instance-settings-custom-title", "Instance-Specific Settings"),
                    #[watch]
                    set_active: model.is_custom_enabled(),
                    connect_active_notify[sender] => move |row| {
                        sender.input(InstanceSettingsInput::SetCustomSettings(row.is_active()));
                    },
                }

            },
            adw::PreferencesGroup {
                #[watch]
                set_title: &t!("settings-game-title", "Game"),

                #[watch]
                set_sensitive: model.is_custom_enabled(),

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-game-fullscreen-title", "Fullscreen"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-game-fullscreen-subtitle",
                        "Launch the game in fullscreen mode"
                    ),
                    #[watch]
                    set_active: model.resolve_settings(|g| g.fullscreen, |i| i.fullscreen),

                    connect_active_notify[sender] => move |row| {
                        sender.input(InstanceSettingsInput::SetFullscreen(row.is_active()));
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
                    set_active: model.resolve_settings(|g| g.auto_game_language, |i| i.auto_game_language),

                    connect_active_notify[sender] => move |row| {
                        sender.input(InstanceSettingsInput::SetAutoGameLanguage(row.is_active()));
                    },
                },
            },

            adw::PreferencesGroup {
                #[watch]
                set_title: &t!("settings-java-title","Java"),

                #[watch]
                set_sensitive: model.is_custom_enabled(),

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-java-auto-memory-title", "Auto Memory"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-java-auto-memory-subtitle",
                        "Automatically allocate maximum memory based on available RAM"
                    ),
                    #[watch]
                    set_active: model.resolve_settings(|g| g.auto_memory, |i| i.auto_memory),

                    connect_active_notify[sender] => move |row| {
                        sender.input(InstanceSettingsInput::SetAutoMemory(row.is_active()));
                    },
                },

                add = &adw::ActionRow {
                    #[watch]
                    set_sensitive: !model.resolve_settings(|g| g.auto_memory, |i| i.auto_memory),
                    #[watch]
                    set_title: &t!("settings-java-max-memory-title","Max Memory"),
                    #[watch]
                    set_subtitle: &format!("{} MB", model.current_max_memory()),
                    add_suffix = &gtk::Scale {
                        set_width_request: 240,
                        set_hexpand: true,
                        set_draw_value: false,
                        set_digits: 0,
                        set_adjustment: &gtk::Adjustment::new(
                            model.current_max_memory() as f64,
                            model.config.read().min_memory_mb as f64,
                            ((memory_info().total / (1024 * 1024)) as f64).max(model.config.read().min_memory_mb as f64),
                            256.0,
                            512.0,
                            0.0,
                        ),

                        #[watch]
                        set_value: model.current_max_memory() as f64,

                        connect_value_changed[sender] => move |scale| {
                            sender.input(InstanceSettingsInput::SetMaxMemory(scale.value() as u32));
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
                                    sender.input(InstanceSettingsInput::CommitMaxMemory);
                                }
                                // Let GtkScale handle the event as usual.
                                gtk::glib::Propagation::Proceed
                            },
                        },

                    },

                },
                add = model.java_selector.widget(),
                add = &adw::EntryRow {
                    #[watch]
                    set_title: &t!("instance-settings-extra-jvm-args-title", "Extra JVM Arguments"),
                    #[watch]
                    set_text: &model.current_extra_jvm_args(),

                    connect_entry_activated[sender] => move |entry| {
                        let text = entry.text().trim().to_string();
                        sender.input(InstanceSettingsInput::SetExtraJvmArgs(text));
                        sender.input(InstanceSettingsInput::SaveConfig);
                    },

                    add_controller = gtk::EventControllerFocus {
                        connect_leave[sender] => move |controller| {
                            if let Some(entry) = controller.widget().and_then(|w| w.downcast::<adw::EntryRow>().ok()) {
                                let text = entry.text().trim().to_string();
                                sender.input(InstanceSettingsInput::SetExtraJvmArgs(text));
                                sender.input(InstanceSettingsInput::SaveConfig);
                            }
                        }
                    },
                },
            },

            adw::PreferencesGroup {
                #[watch]
                set_title: &gtk::glib::markup_escape_text(&t!("settings-graphics-title", "Graphics & Environment")),

                #[watch]
                set_sensitive: model.is_custom_enabled(),

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!("settings-graphics-force-wayland-title", "Force Wayland"),
                    #[watch]
                    set_subtitle: &t!(
                        "settings-graphics-force-wayland-subtitle",
                        "Force native Wayland (Minecraft 26.3+)"
                    ),
                    #[watch]
                    set_active: model.resolve_settings(|g| g.force_wayland, |i| i.force_wayland),

                    connect_active_notify[sender] => move |row| {
                        sender.input(InstanceSettingsInput::SetForceWayland(row.is_active()));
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
                    set_active: model.resolve_settings(|g| g.use_discrete_gpu, |i| i.use_discrete_gpu),

                    connect_active_notify[sender] => move |row| {
                        sender.input(InstanceSettingsInput::SetUseDiscreteGpu(row.is_active()));
                    },
                },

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
                    set_active: model.resolve_settings(
                        |g| g.use_system_native_libs,
                        |i| i.use_system_native_libs,
                    ),

                    connect_active_notify[sender] => move |row| {
                        sender.input(InstanceSettingsInput::SetUseSystemNativeLibs(row.is_active()));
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
                    set_active: model.resolve_settings(
                        |g| g.use_system_allocator,
                        |i| i.use_system_allocator,
                    ),

                    connect_active_notify[sender] => move |row| {
                        sender.input(InstanceSettingsInput::SetUseSystemAllocator(row.is_active()));
                    },
                },

                add = &adw::EntryRow {
                    #[watch]
                    set_title: &t!("settings-graphics-env-vars-title", "Environment Variables"),
                    #[watch]
                      set_text: &model.current_env_vars(),

                    connect_entry_activated[sender] => move |entry| {
                          let text = entry.text().trim().to_string();
                          sender.input(InstanceSettingsInput::SetEnvVars(text));
                    },

                    add_controller = gtk::EventControllerFocus {
                        connect_leave[sender] => move |controller| {
                            if let Some(entry) = controller
                                .widget()
                                .and_then(|w| w.downcast::<adw::EntryRow>().ok())
                            {
                                let text = entry.text().trim().to_string();
                                sender.input(InstanceSettingsInput::SetEnvVars(text));
                            }
                        }
                    },
                },
            },

            adw::PreferencesGroup {
                #[watch]
                set_title: &t!("instance-settings-advanced-title", "Advanced"),

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!(
                        "instance-settings-skip-integrity-title",
                        "Skip Integrity Check"
                    ),

                    #[watch]
                    set_subtitle: &t!(
                        "instance-settings-skip-integrity-subtitle",
                        "Skip checking and redownloading game files before launch"
                    ),

                    #[watch]
                    set_active: model.get_instance_setting(|i| i.skip_integrity_check),

                    connect_active_notify[sender] => move |row| {
                        sender.input(InstanceSettingsInput::SetSkipIntegrityCheck(row.is_active()));
                    },

                },

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!(
                        "instance-settings-skip-java-compat-title",
                        "Skip Java Compatibility Check"
                    ),

                    #[watch]
                    set_subtitle: &t!(
                        "instance-settings-skip-java-compat-subtitle",
                        "Allow launching with a Java version that does not match the game requirement"
                    ),

                    #[watch]
                    set_active: model.get_instance_setting(|i| i.skip_java_compatibility_check),

                    connect_active_notify[sender] => move |row| {
                        sender.input(InstanceSettingsInput::SetSkipJavaCompatCheck(row.is_active()));
                    },

                },

                add = &adw::SwitchRow {
                    #[watch]
                    set_title: &t!(
                        "instance-settings-disable-default-lwjgl-title",
                        "Disable Default LWJGL"
                    ),
                    #[watch]
                    set_subtitle: &t!(
                        "instance-settings-disable-default-lwjgl-subtitle",
                        "Exclude default LWJGL libraries from classpath and native extraction"
                    ),
                    #[watch]
                    set_active: model.get_instance_setting(|i| i.disable_default_lwjgl),

                    connect_active_notify[sender] => move |row| {
                        sender.input(InstanceSettingsInput::SetDisableDefaultLwjgl(row.is_active()));
                    },
                },

                add = &adw::EntryRow {
                    #[watch]
                    set_title: &t!(
                        "instance-settings-custom-classpath-title",
                        "Custom Classpath Prefix"
                    ),
                    #[watch]
                    set_text: &model.get_instance_setting(|i| i.custom_classpath.clone().unwrap_or_default()),

                    connect_entry_activated[sender] => move |entry| {
                        let text = entry.text().trim().to_string();
                        sender.input(InstanceSettingsInput::SetCustomClasspath(text));
                    },

                    add_controller = gtk::EventControllerFocus {
                        connect_leave[sender] => move |controller| {
                            if let Some(entry) = controller
                                .widget()
                                .and_then(|w| w.downcast::<adw::EntryRow>().ok())
                            {
                                let text = entry.text().trim().to_string();
                                sender.input(InstanceSettingsInput::SetCustomClasspath(text));
                            }
                        }
                    },
                },

                add = &adw::EntryRow {
                    #[watch]
                    set_title: &t!(
                        "instance-settings-custom-lwjgl-library-path-title",
                        "Custom LWJGL Native Library Path"
                    ),

                    #[watch]
                    set_text: &model.get_instance_setting(|i| {
                        i.custom_lwjgl_library_path.clone().unwrap_or_default()
                    }),

                    connect_entry_activated[sender] => move |entry| {
                        let text = entry.text().trim().to_string();
                        sender.input(InstanceSettingsInput::SetCustomLwjglLibraryPath(text));
                    },

                    add_controller = gtk::EventControllerFocus {
                    connect_leave[sender] => move |controller| {
                            if let Some(entry) = controller
                                .widget()
                                .and_then(|w| w.downcast::<adw::EntryRow>().ok())
                            {
                                let text = entry.text().trim().to_string();
                                sender.input(InstanceSettingsInput::SetCustomLwjglLibraryPath(text));
                            }
                        }
                    },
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
            .subscribe(sender.input_sender(), |_| InstanceSettingsInput::Refresh);
        let java_selector = JavaSelectorRow::builder()
            .launch(JavaSelectorInit {
                allow_remove: false,
            })
            .forward(sender.input_sender(), |msg| match msg {
                JavaSelectorOutput::Select(path) => InstanceSettingsInput::SelectDefaultJava(path),
                JavaSelectorOutput::RequestRemove(_) => InstanceSettingsInput::Refresh,
            });
        let model = Self {
            config: init.config,
            instances: init.instances,
            current: None,
            java_selector,
            max_memory_dirty: false,
        };

        model.sync_java_selector();

        let widgets = view_output!();

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            InstanceSettingsInput::SetCurrentInstance(id) => {
                self.current = Some(id);
                self.java_selector
                    .emit(JavaSelectorInput::SetExpanded(false));
                self.sync_java_selector();
            }
            InstanceSettingsInput::SetMaxMemory(val) => {
                if !self.is_custom_enabled() {
                    return;
                }
                let Some(current) = self.current.as_deref() else {
                    return;
                };
                if let Some(ins) = self.instances.write().instance_mut(current) {
                    ins.config.max_memory_mb = Some(val);
                    self.max_memory_dirty = true;
                }
            }
            InstanceSettingsInput::CommitMaxMemory => {
                if self.max_memory_dirty {
                    self.max_memory_dirty = false;
                    self.save_config(&sender);
                }
            }
            InstanceSettingsInput::SelectDefaultJava(path) => {
                if !self.is_custom_enabled() {
                    return;
                }
                let Some(current) = self.current.as_deref() else {
                    return;
                };
                let selected = match path {
                    None => None,
                    Some(ref p) => match self
                        .config
                        .read()
                        .java_list
                        .iter()
                        .find(|j| j.path == *p)
                        .cloned()
                    {
                        Some(java) => Some(java),
                        None => return,
                    },
                };
                let changed = {
                    let mut instances = self.instances.write();
                    if let Some(ins) = instances.instance_mut(current) {
                        if ins.config.java == selected {
                            false
                        } else {
                            ins.config.java = selected.clone();
                            true
                        }
                    } else {
                        false
                    }
                };
                if changed {
                    self.java_selector
                        .emit(JavaSelectorInput::UpdateSelected(selected));
                    self.save_config(&sender);
                }
            }
            InstanceSettingsInput::SetName(name) => {
                let Some(current) = self.current.as_deref() else {
                    return;
                };
                let changed = {
                    let mut mgr = self.instances.write();
                    if let Some(ins) = mgr.instance_mut(current) {
                        if ins.config.name == name {
                            false
                        } else {
                            ins.config.name = name;
                            true
                        }
                    } else {
                        false
                    }
                };
                if changed {
                    self.save_config(&sender);
                }
            }
            InstanceSettingsInput::SaveConfig => {
                self.save_config(&sender);
            }
            InstanceSettingsInput::SetCustomSettings(enabled) => {
                let Some(current) = self.current.as_deref() else {
                    return;
                };
                let changed = {
                    let mut mgr = self.instances.write();
                    if let Some(ins) = mgr.instance_mut(current) {
                        if ins.config.custom_settings == enabled {
                            false
                        } else {
                            ins.config.custom_settings = enabled;
                            true
                        }
                    } else {
                        false
                    }
                };
                if changed {
                    self.save_config(&sender);
                }
                if !enabled {
                    self.java_selector
                        .emit(JavaSelectorInput::SetExpanded(false));
                }
                self.sync_java_selector();
            }
            InstanceSettingsInput::Refresh => {
                self.sync_java_selector();
            }
            InstanceSettingsInput::SetExtraJvmArgs(raw) => {
                let Some(current) = self.current.as_deref() else {
                    return;
                };
                let args = parse_shell_args(&raw);
                if let Some(ins) = self.instances.write().instance_mut(current) {
                    ins.config.extra_jvm_args = args;
                }
            }
            InstanceSettingsInput::SetForceWayland(val) => {
                self.set_override(val, |g| g.force_wayland, |i| &mut i.force_wayland, &sender);
            }
            InstanceSettingsInput::SetUseDiscreteGpu(val) => {
                self.set_override(
                    val,
                    |g| g.use_discrete_gpu,
                    |i| &mut i.use_discrete_gpu,
                    &sender,
                );
            }
            InstanceSettingsInput::SetFullscreen(val) => {
                self.set_override(val, |g| g.fullscreen, |i| &mut i.fullscreen, &sender);
            }
            InstanceSettingsInput::SetAutoGameLanguage(val) => {
                self.set_override(
                    val,
                    |g| g.auto_game_language,
                    |i| &mut i.auto_game_language,
                    &sender,
                );
            }
            InstanceSettingsInput::SetEnvVars(raw) => {
                if !self.is_custom_enabled() {
                    return;
                }
                let Some(current) = self.current.as_deref() else {
                    return;
                };
                let parsed = parse_env_vars(&raw);
                let changed = {
                    let mut instances = self.instances.write();
                    if let Some(ins) = instances.instance_mut(current) {
                        if ins.config.env_vars == parsed {
                            false
                        } else {
                            ins.config.env_vars = parsed;
                            true
                        }
                    } else {
                        false
                    }
                };
                if changed {
                    self.save_config(&sender);
                }
            }
            InstanceSettingsInput::SetAutoMemory(val) => {
                self.set_override(val, |g| g.auto_memory, |i| &mut i.auto_memory, &sender);
            }
            InstanceSettingsInput::SetSkipIntegrityCheck(val) => {
                self.set_instance_setting(val, |ins| &mut ins.skip_integrity_check, &sender);
            }
            InstanceSettingsInput::SetSkipJavaCompatCheck(val) => {
                self.set_instance_setting(
                    val,
                    |ins| &mut ins.skip_java_compatibility_check,
                    &sender,
                );
            }
            InstanceSettingsInput::SetUseSystemNativeLibs(val) => {
                self.set_override(
                    val,
                    |g| g.use_system_native_libs,
                    |i| &mut i.use_system_native_libs,
                    &sender,
                );
            }
            InstanceSettingsInput::SetUseSystemAllocator(val) => {
                self.set_override(
                    val,
                    |g| g.use_system_allocator,
                    |i| &mut i.use_system_allocator,
                    &sender,
                );
            }
            InstanceSettingsInput::SetDisableDefaultLwjgl(val) => {
                self.set_instance_setting(val, |ins| &mut ins.disable_default_lwjgl, &sender);
            }
            InstanceSettingsInput::SetCustomClasspath(raw) => {
                let val = (!raw.is_empty()).then_some(raw);
                self.set_instance_setting(val, |ins| &mut ins.custom_classpath, &sender);
            }
            InstanceSettingsInput::SetCustomLwjglLibraryPath(raw) => {
                let val = (!raw.is_empty()).then_some(raw);
                self.set_instance_setting(val, |ins| &mut ins.custom_lwjgl_library_path, &sender);
            }
        }
    }
}
