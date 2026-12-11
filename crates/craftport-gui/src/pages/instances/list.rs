// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;
use std::sync::Arc;

use craftport_core::{Instance, LauncherConfig, manager::InstanceManager};

use libadwaita::prelude::*;
use relm4::{SharedState, prelude::*};
use tracing::error;

use crate::{icons::PageIcon, t};

#[derive(Debug, Clone)]
pub struct InstanceRow {
    instance: Instance,
    is_active: bool,
}

#[derive(Debug)]
pub enum InstanceRowInput {
    SetActive(bool),
}

#[derive(Debug)]
pub enum InstanceRowOutput {
    Select(String),
    Remove(String),
    OpenDetail(String),
}

impl InstanceRow {
    fn subtitle(&self) -> String {
        format!(
            "{} • {}",
            self.instance.config.game_version,
            self.instance.config.mod_loader.label()
        )
    }

    fn icon(&self) -> &'static str {
        crate::icons::instance_icon(&self.instance)
    }
}

#[relm4::factory(pub)]
impl FactoryComponent for InstanceRow {
    type Init = (Instance, bool);
    type Input = InstanceRowInput;
    type Output = InstanceRowOutput;
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;

    view! {
        #[root]
        #[name = "row"]
        adw::ActionRow {
            #[watch]
            set_title: &self.instance.config.name,
            #[watch]
            set_subtitle: &self.subtitle(),

            set_selectable: false,
            set_focus_on_click: false,
            set_can_focus: true,
            set_activatable: true,

            connect_activated[sender, id = self.instance.id().to_owned()] => move |_| {
                let _ = sender.output(InstanceRowOutput::Select(id.clone()));
            },

            add_prefix = &gtk::Image {
                set_pixel_size: 40,
                set_valign: gtk::Align::Center,
                set_icon_name: Some(self.icon()),
            },

            #[name = "select_check"]
            add_suffix = &gtk::CheckButton {

                set_valign: gtk::Align::Center,
                add_css_class: "selection-mode",
                set_can_focus: false,
                set_can_target: false,
                #[watch]
                set_active: self.is_active,
            },

            add_suffix = &gtk::Button {
                set_icon_name: PageIcon::Settings.name(),
                set_valign: gtk::Align::Center,
                    add_css_class: "flat",
                    #[watch]
                    set_tooltip_text: Some(&t!("list-tooltip-settings", "Instance settings")),
                    connect_clicked[sender, id = self.instance.id().to_owned()] => move |_| {
                        let _ = sender.output(InstanceRowOutput::OpenDetail(id.clone()));
                    },
            },

            add_suffix = &gtk::Button {

                set_icon_name: "user-trash-symbolic",
                set_valign: gtk::Align::Center,
                add_css_class: "flat",
                #[watch]
                set_tooltip_text: Some(&t!("list-tooltip-remove","Remove instance")),
                connect_clicked[delete_dialog, row] => move |_| {
                    delete_dialog.present(Some(&row));
                },
            },



        },

        #[name = "delete_dialog"]
        adw::AlertDialog {
            #[watch]
            set_heading: Some(&t!("delete-dialog-heading","Delete Instance")),
            #[watch]
            set_body: &t!("delete-dialog-body","Are you sure you want to delete instance \"{name}\"?", name = self.instance.config.name),

            add_response: ("cancel", &t!("delete-dialog-cancel","Cancel")),
            add_response: ("delete",  &t!("delete-dialog-delete","Delete")),

            #[watch]
            set_response_label: ("cancel", &t!("delete-dialog-cancel","Cancel")),
            #[watch]
            set_response_label: ("delete",  &t!("delete-dialog-delete","Delete")),

            set_response_appearance: ("delete", adw::ResponseAppearance::Destructive),
            set_default_response: Some("cancel"),
            set_close_response: "cancel",

            connect_response: (Some("delete"), {
                let sender = sender.clone();
                let id = self.instance.id().to_owned();
                move |_, _| {
                    let _ = sender.output(InstanceRowOutput::Remove(id.clone()));
                }
            }),

        }
    }

    fn init_model(
        (instance, is_active): Self::Init,
        _index: &Self::Index,
        _sender: FactorySender<Self>,
    ) -> Self {
        Self {
            instance,
            is_active,
        }
    }

    fn update(&mut self, msg: Self::Input, _sender: FactorySender<Self>) {
        match msg {
            InstanceRowInput::SetActive(active) => {
                self.is_active = active;
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListInput {
    SelectInstance(String),
    RemoveInstance(String),
    OpenDetail(String),
    /// Keyboard: focus the row this many places away.
    KeyboardMove(i32),
    /// Keyboard: focus the first (false) or last (true) row.
    KeyboardEdge(bool),
    /// Keyboard: activate (select) the focused row.
    KeyboardActivate,
    /// Keyboard: open the focused row's settings.
    KeyboardOpen,
    /// Ask the user for a modpack archive to import.
    ImportModpack,
    /// Open the download centre on the "Game" page.
    OpenGameDownload,
    Refresh,
}

/// Management page for installed instances.
pub struct ListPage {
    mgr: Arc<SharedState<InstanceManager>>,
    instance_rows: FactoryVecDeque<InstanceRow>,
}

#[derive(Debug, Clone)]
pub enum ListOutput {
    ShowToast(String),
    OpenDetail(String),
    /// Import a local modpack file.
    ImportModpack(PathBuf),
    /// Open the download centre on the "Game" page to install a new instance.
    OpenGameDownload,
}

impl ListPage {
    fn active_index(&self) -> Option<usize> {
        let active = self
            .mgr
            .read()
            .active_instance()
            .map(|instance| instance.id().to_owned())?;

        self.instance_rows
            .iter()
            .position(|row| row.instance.id() == active)
    }

    fn instance_at(&self, index: usize) -> Option<String> {
        self.instance_rows
            .iter()
            .nth(index)
            .map(|row| row.instance.id().to_owned())
    }

    fn save_config(&self, sender: &ComponentSender<Self>) {
        if let Err(err) = self.mgr.read().save() {
            let msg = format!("Failed to save instances: {err}");
            error!("{msg}");
            let _ = sender.output(ListOutput::ShowToast(msg));
        }
    }

    fn rebuild_rows(&mut self) {
        let instances = self.mgr.read();
        let active_id = instances.config.active_id.clone();
        let mut guard = self.instance_rows.guard();
        guard.clear();
        for instance in &instances.instances {
            let is_active = Some(instance.id().to_string()) == active_id;
            guard.push_back((instance.clone(), is_active));
        }
    }
}

pub struct ListPageInit {
    pub mgr: Arc<SharedState<InstanceManager>>,
    pub config: Arc<SharedState<LauncherConfig>>,
}

#[relm4::component(pub)]
impl SimpleComponent for ListPage {
    type Init = ListPageInit;
    type Input = ListInput;
    type Output = ListOutput;

    view! {
        #[root]
        #[name = "page"]
        adw::PreferencesPage {
            #[watch]
            set_title: &t!("instances-list-title","Instances"),

            // Entry points pinned above the instance list.
            adw::PreferencesGroup {
                gtk::Box {
                    set_orientation: gtk::Orientation::Horizontal,
                    set_homogeneous: true,
                    set_spacing: 8,

                    gtk::Button {
                        connect_clicked => ListInput::ImportModpack,
                        adw::ButtonContent {
                            set_icon_name: "document-open-symbolic",
                            #[watch]
                            set_label: &t!("instances-list-import-modpack", "Import Modpack"),
                        },
                    },

                    gtk::Button {
                        add_css_class: "suggested-action",
                        connect_clicked => ListInput::OpenGameDownload,
                        adw::ButtonContent {
                            set_icon_name: "list-add-symbolic",
                            #[watch]
                            set_label: &t!("instances-list-new-instance", "Install New Instance"),
                        },
                    },
                },
            },

            #[local_ref]
            instances_group -> adw::PreferencesGroup {
                #[watch]
                set_title: &t!("instances-list-title","Instances"),
                #[watch]
                set_description: Some(&t!("instances-list-description","Select an instance to launch Minecraft")),


            },

        },


    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let instance_rows = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::default())
            .forward(sender.input_sender(), |output| match output {
                InstanceRowOutput::Select(id) => ListInput::SelectInstance(id),
                InstanceRowOutput::Remove(id) => ListInput::RemoveInstance(id),
                InstanceRowOutput::OpenDetail(id) => ListInput::OpenDetail(id),
            });

        init.config
            .subscribe(sender.input_sender(), |_| ListInput::Refresh);
        init.mgr
            .subscribe(sender.input_sender(), |_| ListInput::Refresh);

        let mut model = Self {
            mgr: init.mgr,
            instance_rows,
        };

        model.rebuild_rows();

        let instances_group = model.instance_rows.widget();
        let widgets = view_output!();

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>) {
        match msg {
            ListInput::SelectInstance(id) => {
                let res = self.mgr.write().set_active_instance(&id).map(|_| ());

                if let Err(err) = res {
                    error!("Failed to select instance: {err}");
                    let msg = t!(
                        "instance-list-error-select-instance",
                        "Failed to select instance: {err}",
                        err = err
                    );
                    let _ = sender.output(ListOutput::ShowToast(msg));
                    return;
                }
                self.save_config(&sender);

                for (i, row) in self.instance_rows.iter().enumerate() {
                    let is_active = row.instance.id() == id;
                    self.instance_rows
                        .send(i, InstanceRowInput::SetActive(is_active));
                }
            }
            ListInput::RemoveInstance(id) => {
                if let Err(err) = self.mgr.write().remove_instance(&id) {
                    error!("Failed to remove instance: {err}");
                    let msg = t!(
                        "instance-list-error-remove-instance",
                        "Failed to remove instance: {err}",
                        err = err
                    );
                    let _ = sender.output(ListOutput::ShowToast(msg));
                    return;
                }
                self.save_config(&sender);
                self.rebuild_rows();
            }
            ListInput::OpenGameDownload => {
                let _ = sender.output(ListOutput::OpenGameDownload);
            }
            ListInput::ImportModpack => {
                let filter = gtk::FileFilter::new();
                filter.set_name(Some(&t!(
                    "download-modpack-import-filter",
                    "Modpack Files (*.mrpack, *.zip)"
                )));
                filter.add_suffix("mrpack");
                filter.add_suffix("zip");

                let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
                filters.append(&filter);

                let dialog = gtk::FileDialog::builder()
                    .title(t!("download-modpack-import-dialog-title", "Import Modpack"))
                    .filters(&filters)
                    .default_filter(&filter)
                    .build();

                let window = relm4::main_application().active_window();
                let sender = sender.clone();

                dialog.open(
                    window.as_ref(),
                    gtk::gio::Cancellable::NONE,
                    move |result| {
                        let Ok(file) = result else {
                            return;
                        };
                        if let Some(path) = file.path() {
                            let _ = sender.output(ListOutput::ImportModpack(path));
                        }
                    },
                );
            }
            ListInput::Refresh => {
                self.rebuild_rows();
            }

            ListInput::KeyboardMove(delta) => {
                let count = self.instance_rows.len();

                if count == 0 {
                    return;
                }

                let current = self.active_index().unwrap_or(0);
                let target = (current as i32 + delta).clamp(0, count as i32 - 1) as usize;

                if let Some(id) = self.instance_at(target) {
                    sender.input(ListInput::SelectInstance(id));
                }
            }
            ListInput::KeyboardEdge(last) => {
                let count = self.instance_rows.len();

                if count == 0 {
                    return;
                }

                if let Some(id) = self.instance_at(if last { count - 1 } else { 0 }) {
                    sender.input(ListInput::SelectInstance(id));
                }
            }
            ListInput::KeyboardActivate => {
                if let Some(index) = self.active_index() {
                    if let Some(id) = self.instance_at(index) {
                        sender.input(ListInput::SelectInstance(id));
                    }
                } else if let Some(id) = self.instance_at(0) {
                    sender.input(ListInput::SelectInstance(id));
                }
            }
            ListInput::KeyboardOpen => {
                if let Some(id) = self
                    .active_index()
                    .and_then(|index| self.instance_at(index))
                {
                    let _ = sender.output(ListOutput::OpenDetail(id));
                }
            }
            ListInput::OpenDetail(id) => {
                let _ = sender.output(ListOutput::OpenDetail(id));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use craftport_core::ModLoader;
    use craftport_minecraft::VersionType;

    use super::*;

    fn make_row(mod_loader: ModLoader, version_type: Option<VersionType>) -> InstanceRow {
        let mut instance = Instance::new("test-inst", "Test", "1.21.1", Path::new("/versions"))
            .expect("should create in-memory instance");
        instance.config.mod_loader = mod_loader;
        instance.config.version_type = version_type;

        InstanceRow {
            instance,
            is_active: false,
        }
    }

    #[test]
    fn test_instance_row_icon_vanilla_version_types() {
        assert_eq!(
            make_row(ModLoader::Vanilla, Some(VersionType::Release)).icon(),
            "craftport-grass-block"
        );
        assert_eq!(
            make_row(ModLoader::Vanilla, None).icon(),
            "craftport-grass-block"
        );
        assert_eq!(
            make_row(ModLoader::Vanilla, Some(VersionType::Snapshot)).icon(),
            "craftport-command-block"
        );
        assert_eq!(
            make_row(ModLoader::Vanilla, Some(VersionType::OldBeta)).icon(),
            "craftport-cobblestone"
        );
        assert_eq!(
            make_row(ModLoader::Vanilla, Some(VersionType::OldAlpha)).icon(),
            "craftport-cobblestone"
        );
    }

    #[test]
    fn test_instance_row_icon_mod_loaders_take_precedence() {
        let loaders = [
            (ModLoader::Fabric, "craftport-fabric"),
            (ModLoader::Forge, "craftport-forge"),
            (ModLoader::NeoForge, "craftport-neoforge"),
            (ModLoader::Quilt, "craftport-quilt"),
        ];
        let version_types = [
            None,
            Some(VersionType::Release),
            Some(VersionType::Snapshot),
            Some(VersionType::OldBeta),
            Some(VersionType::OldAlpha),
        ];

        for (loader, expected_icon) in loaders {
            for version_type in version_types {
                assert_eq!(make_row(loader, version_type).icon(), expected_icon);
            }
        }
    }
}
