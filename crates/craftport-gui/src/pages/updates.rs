// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Update page: check every installed resource of an instance for a newer
//! version and install the selected ones.
//!
//! The page is a full window view (like the download centre) rather than a
//! dialog, so the update list can be as long as it needs to be and the flow
//! stays inside the window, as the GNOME HIG asks.

use std::{path::PathBuf, sync::Arc};

use craftport_core::{Instance, LauncherConfig, manager::InstanceManager, resources};
use craftport_minecraft::{Catalog, ResourceMetadata, UpdateCandidate, check_updates};
use gtk::prelude::*;
use libadwaita::prelude::*;
use relm4::{Component, ComponentParts, ComponentSender, SharedState, prelude::*};
use tracing::error;

use crate::{
    i18n::LocalizeError,
    install::{InstallTarget, ResourceInstallItem},
    pages::LoadState,
    t,
};

/// One rendered update row.
struct UpdateRow {
    expander: adw::ExpanderRow,
    switch: gtk::Switch,
}

pub struct UpdateInit {
    pub mgr: Arc<SharedState<InstanceManager>>,
    pub config: Arc<SharedState<LauncherConfig>>,
    pub client: reqwest::Client,
    pub cache_dir: PathBuf,
}

#[derive(Debug)]
pub enum UpdateInput {
    /// Check the resources of the given instance.
    Open(String),
    /// Check only the given files of an instance.
    OpenSelected {
        instance_id: String,
        files: Vec<String>,
    },
    Toggle {
        index: usize,
        enabled: bool,
    },
    ToggleAll(bool),
    Apply,
    Back,
    Retry,
    Refresh,
}

#[derive(Debug, Clone)]
pub enum UpdateOutput {
    Back,
    Install {
        items: Vec<ResourceInstallItem>,
        target: InstallTarget,
    },
    ShowToast(String),
}

#[derive(Debug)]
pub enum UpdateCmdOutput {
    Checked {
        request_id: u64,
        instance_id: String,
        result: Result<Vec<UpdateCandidate>, String>,
    },
}

pub struct UpdatePage {
    mgr: Arc<SharedState<InstanceManager>>,
    config: Arc<SharedState<LauncherConfig>>,
    client: reqwest::Client,
    cache_dir: PathBuf,

    instance_id: Option<String>,
    request_id: u64,
    state: LoadState,

    candidates: Vec<UpdateCandidate>,
    /// When set, only these installed files are checked.
    only: Option<Vec<String>>,
    enabled: Vec<bool>,
    rows: Vec<UpdateRow>,

    group: adw::PreferencesGroup,
}

impl UpdatePage {
    fn selected_count(&self) -> usize {
        self.enabled.iter().filter(|enabled| **enabled).count()
    }

    fn can_apply(&self) -> bool {
        self.selected_count() > 0
    }

    fn action_label(&self) -> String {
        t!(
            "updates-apply-button",
            "Update {count}",
            count = self.selected_count()
        )
    }

    fn instance(&self) -> Option<Instance> {
        let id = self.instance_id.as_deref()?;
        self.mgr.read().instance(id).cloned()
    }
}

#[relm4::component(pub)]
impl Component for UpdatePage {
    type Init = UpdateInit;
    type Input = UpdateInput;
    type Output = UpdateOutput;
    type CommandOutput = UpdateCmdOutput;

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
                    set_title: &t!("updates-title", "Updates"),
                },

                pack_start = &gtk::Button {
                    connect_clicked => UpdateInput::Back,
                    adw::ButtonContent {
                        set_icon_name: "go-previous-symbolic",
                        #[watch]
                        set_label: &t!("instances-create-button-back", "Back"),
                    }
                },

                pack_end = &gtk::Button {
                    add_css_class: "suggested-action",
                    #[watch]
                    set_sensitive: model.can_apply(),
                    #[watch]
                    set_label: &model.action_label(),
                    connect_clicked => UpdateInput::Apply,
                }
            },

            #[wrap(Some)]
            set_content = &gtk::Stack {
                set_transition_type: gtk::StackTransitionType::Crossfade,
                set_transition_duration: 150,

                add_named[Some("loading")] = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_spacing: 12,
                    set_halign: gtk::Align::Center,
                    set_valign: gtk::Align::Center,

                    adw::Spinner {
                        set_width_request: 32,
                        set_height_request: 32,
                    },

                    gtk::Label {
                        add_css_class: "dim-label",
                        #[watch]
                        set_label: &t!("updates-checking", "Checking for updates..."),
                    },
                },

                add_named[Some("empty")] = &adw::StatusPage {
                    set_icon_name: Some("object-select-symbolic"),
                    #[watch]
                    set_title: &t!("updates-empty-title", "Everything is Up to Date"),
                    #[watch]
                    set_description: Some(&t!(
                        "updates-empty-description",
                        "No newer versions were found for the installed resources"
                    )),
                },

                add_named[Some("error")] = &adw::StatusPage {
                    set_icon_name: Some("network-error-symbolic"),
                    #[watch]
                    set_title: &t!("updates-error-title", "Failed to Check for Updates"),
                    #[watch]
                    set_description: Some(&gtk::glib::markup_escape_text(model.error_message())),

                    #[wrap(Some)]
                    set_child = &gtk::Button {
                        set_halign: gtk::Align::Center,
                        add_css_class: "pill",
                        add_css_class: "suggested-action",
                        #[watch]
                        set_label: &t!("download-button-retry", "Retry"),
                        connect_clicked => UpdateInput::Retry,
                    },
                },

                // `AdwPreferencesPage` scrolls on its own; wrapping it in a
                // `GtkScrolledWindow` (or a clamp) makes GTK bind scroll
                // properties it does not have.
                add_named[Some("list")] = &adw::PreferencesPage {
                    #[local_ref]
                    group -> adw::PreferencesGroup {
                        #[watch]
                        set_title: &t!("updates-list-title", "Available Updates"),
                    },
                },

                #[watch]
                set_visible_child_name: model.content_page(),
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        init.config
            .subscribe(sender.input_sender(), |_| UpdateInput::Refresh);

        let group = adw::PreferencesGroup::new();

        let model = Self {
            mgr: init.mgr,
            config: init.config,
            client: init.client,
            cache_dir: init.cache_dir,
            instance_id: None,
            request_id: 0,
            state: LoadState::Idle,
            candidates: Vec::new(),
            only: None,
            enabled: Vec::new(),
            rows: Vec::new(),
            group,
        };

        let group = &model.group;
        let widgets = view_output!();

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match msg {
            UpdateInput::Open(instance_id) => {
                self.instance_id = Some(instance_id.clone());
                self.only = None;
                self.spawn_check(&sender, instance_id);
            }
            UpdateInput::OpenSelected { instance_id, files } => {
                self.instance_id = Some(instance_id.clone());
                self.only = Some(files);
                self.spawn_check(&sender, instance_id);
            }
            UpdateInput::Toggle { index, enabled } => {
                if let Some(slot) = self.enabled.get_mut(index) {
                    *slot = enabled;
                }
            }
            UpdateInput::ToggleAll(enabled) => {
                self.enabled.fill(enabled);

                for row in &self.rows {
                    row.switch.set_active(enabled);
                }
            }
            UpdateInput::Apply => {
                let Some(instance) = self.instance() else {
                    return;
                };

                let items: Vec<ResourceInstallItem> = self
                    .candidates
                    .iter()
                    .zip(self.enabled.iter())
                    .filter(|(_, enabled)| **enabled)
                    .map(|(candidate, _)| ResourceInstallItem {
                        item: candidate.installed.item_data(),
                        version: candidate.available.clone(),
                        required_by: Vec::new(),
                        replaces: Some(candidate.installed.filename.clone()),
                    })
                    .collect();

                if items.is_empty() {
                    return;
                }

                let _ = sender.output(UpdateOutput::Install {
                    items,
                    target: InstallTarget::Instance(Box::new(instance)),
                });
            }
            UpdateInput::Back => {
                let _ = sender.output(UpdateOutput::Back);
            }
            UpdateInput::Retry => {
                if let Some(instance_id) = self.instance_id.clone() {
                    self.spawn_check(&sender, instance_id);
                }
            }
            UpdateInput::Refresh => {}
        }
    }

    fn update_cmd(
        &mut self,
        msg: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match msg {
            UpdateCmdOutput::Checked {
                request_id,
                instance_id,
                result,
            } => {
                if request_id != self.request_id
                    || self.instance_id.as_deref() != Some(instance_id.as_str())
                {
                    return;
                }

                match result {
                    Ok(candidates) => {
                        self.state = LoadState::Ready;
                        self.candidates = candidates;
                        self.enabled = vec![true; self.candidates.len()];
                        self.render_rows(&sender);
                    }
                    Err(err) => {
                        error!("Failed to check for updates: {err}");
                        self.state = LoadState::Error(err.clone());
                        let _ = sender.output(UpdateOutput::ShowToast(err));
                    }
                }
            }
        }
    }
}

impl UpdatePage {
    fn content_page(&self) -> &'static str {
        self.state.content_page(self.candidates.is_empty())
    }

    fn error_message(&self) -> &str {
        self.state.error_message()
    }

    fn spawn_check(&mut self, sender: &ComponentSender<Self>, instance_id: String) {
        self.request_id = self.request_id.wrapping_add(1);
        let request_id = self.request_id;
        self.state = LoadState::Loading;
        self.candidates.clear();
        self.enabled.clear();
        self.render_rows(sender);

        let Some(instance) = self.instance() else {
            self.state = LoadState::Error(t!(
                "updates-error-instance-missing",
                "The instance no longer exists"
            ));
            return;
        };

        let game_version = instance.config.game_version.clone();
        let loader = instance.config.mod_loader.as_modrinth_loader();
        let mut installed = resources::installed_metadata(&instance.mods_dir());

        if let Some(only) = &self.only {
            let base = |name: &str| name.strip_suffix(".disabled").unwrap_or(name).to_string();
            let wanted: Vec<String> = only.iter().map(|name| base(name)).collect();
            installed.retain(|metadata| wanted.contains(&base(&metadata.filename)));
        }

        if installed.is_empty() {
            self.state = LoadState::Ready;
            return;
        }

        let client = self.client.clone();
        let cache_dir = self.cache_dir.clone();
        let download_source = self.config.read().download_source;

        sender.oneshot_command(async move {
            let catalog = Catalog::new(&client, &cache_dir, download_source);

            let result = match check_updates(&catalog, &installed, &game_version, loader).await {
                Ok(candidates) => Ok(candidates),
                Err(err) => Err(err.to_i18n()),
            };

            UpdateCmdOutput::Checked {
                request_id,
                instance_id,
                result,
            }
        });
    }

    fn render_rows(&mut self, sender: &ComponentSender<Self>) {
        for row in self.rows.drain(..) {
            self.group.remove(&row.expander);
        }

        for (index, candidate) in self.candidates.iter().enumerate() {
            let expander = adw::ExpanderRow::builder()
                .title(candidate.installed.name.clone())
                .subtitle(format!(
                    "{} → {}",
                    version_label(&candidate.installed),
                    candidate.available.version_number
                ))
                .build();

            let switch = gtk::Switch::new();
            switch.set_valign(gtk::Align::Center);
            switch.set_active(self.enabled.get(index).copied().unwrap_or(true));
            switch.connect_state_set({
                let sender = sender.clone();
                move |_, enabled| {
                    sender.input(UpdateInput::Toggle { index, enabled });
                    gtk::glib::Propagation::Proceed
                }
            });
            expander.add_suffix(&switch);

            let details = gtk::Box::new(gtk::Orientation::Vertical, 6);
            details.set_margin_top(6);
            details.set_margin_bottom(6);
            details.set_margin_start(12);
            details.set_margin_end(12);

            let provider = gtk::Label::new(Some(&format!(
                "{} · {}",
                provider_label(&candidate.installed),
                candidate.available.version_number
            )));
            provider.set_halign(gtk::Align::Start);
            provider.add_css_class("dim-label");
            provider.add_css_class("caption");
            details.append(&provider);

            expander.add_row(&details);

            self.group.add(&expander);
            self.rows.push(UpdateRow { expander, switch });
        }
    }
}

fn version_label(metadata: &ResourceMetadata) -> &str {
    if metadata.version_number.is_empty() {
        metadata.filename.as_str()
    } else {
        metadata.version_number.as_str()
    }
}

fn provider_label(metadata: &ResourceMetadata) -> &'static str {
    metadata.provider.display_name()
}

#[cfg(test)]
mod tests {
    use super::*;
    use craftport_minecraft::{AssetVersion, ProjectHost, ReleaseType};

    fn metadata(version_number: &str, filename: &str) -> ResourceMetadata {
        ResourceMetadata {
            format_version: craftport_minecraft::METADATA_FORMAT_VERSION,
            slug: "Sodium-AAN8mvZF".to_string(),
            name: "Sodium".to_string(),
            filename: filename.to_string(),
            provider: ProjectHost::Modrinth,
            project_id: "AAN8mvZF".to_string(),
            version_id: "old".to_string(),
            file_id: None,
            version_number: version_number.to_string(),
            release_type: ReleaseType::Release,
            loaders: vec!["fabric".to_string()],
            game_versions: vec!["1.20.1".to_string()],
            dependencies: Vec::new(),
            file: None,
            icon_url: None,
        }
    }

    fn candidate(old: &str, new: &str) -> UpdateCandidate {
        UpdateCandidate {
            installed: metadata(old, "sodium-old.jar"),
            available: AssetVersion {
                host: ProjectHost::Modrinth,
                id: "new".to_string(),
                project_id: "AAN8mvZF".to_string(),
                name: "Sodium".to_string(),
                version_number: new.to_string(),
                release_type: ReleaseType::Release,
                game_versions: vec!["1.20.1".to_string()],
                loaders: vec!["fabric".to_string()],
                date_published: "2026-06-01T00:00:00Z".to_string(),
                downloads: 1,
                primary_file: None,
                dependencies: Vec::new(),
            },
        }
    }

    #[test]
    fn test_version_and_provider_labels() {
        let entry = metadata("0.5.11", "sodium.jar");
        assert_eq!(version_label(&entry), "0.5.11");
        assert_eq!(provider_label(&entry), "Modrinth");

        let mut fallback = metadata("", "sodium-fallback.jar");
        fallback.provider = ProjectHost::CurseForge;
        assert_eq!(version_label(&fallback), "sodium-fallback.jar");
        assert_eq!(provider_label(&fallback), "CurseForge");
    }

    #[test]
    fn test_update_row_selection_maps_to_install_items() {
        let candidates = [candidate("0.5.10", "0.5.11")];
        let enabled = [true];

        let items: Vec<(&str, Option<&str>)> = candidates
            .iter()
            .zip(enabled.iter())
            .filter(|(_, enabled)| **enabled)
            .map(|(candidate, _)| {
                (
                    candidate.available.version_number.as_str(),
                    Some(candidate.installed.filename.as_str()),
                )
            })
            .collect();

        assert_eq!(items, vec![("0.5.11", Some("sodium-old.jar"))]);
    }
}
