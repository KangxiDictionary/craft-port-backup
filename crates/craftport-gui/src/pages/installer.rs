// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

pub mod configure;
pub mod loader_select;
pub mod manual;
pub mod modpack_config;
pub mod review;
pub mod version_select;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use craftport_core::{
    CoreError, Instance, InstanceConfig, LauncherConfig, ModLoader, manager::InstanceManager,
};
use craftport_minecraft::{
    AssetItemData, AssetVersion, DownloadSource, ModpackManifest, ProjectHost, ProjectType,
    VersionEntry, curseforge, modrinth,
};

use parking_lot::Mutex;
use relm4::{
    Component, ComponentController, ComponentParts, ComponentSender, Controller, SharedState,
};
use tracing::{error, info};

use crate::{
    i18n::LocalizeError,
    install::{InstallTarget, ModpackInstallSource, ResourceInstallItem},
    pages::installer::{
        configure::{ConfigureInit, ConfigureInput, ConfigureOutput, ConfigurePage},
        loader_select::{
            LoaderSelectInit, LoaderSelectInput, LoaderSelectOutput, LoaderSelectPage,
        },
        manual::{ManualInit, ManualInput, ManualOutput, ManualPage},
        modpack_config::{ModpackInit, ModpackInput, ModpackOutput, ModpackPage, ModpackSource},
        review::{ReviewInit, ReviewInput, ReviewOutput, ReviewPage},
        version_select::{
            VersionSelectInit, VersionSelectInput, VersionSelectOutput, VersionSelectPage,
        },
    },
    t,
};

async fn fetch_asset_versions(
    client: &reqwest::Client,
    host: ProjectHost,
    project_id: &str,
    cache_dir: &Path,
    download_source: DownloadSource,
    force_refresh: bool,
) -> Result<Vec<AssetVersion>, String> {
    match host {
        ProjectHost::Modrinth => modrinth::ProjectVersion::fetch_list_with_cache(
            client,
            project_id,
            &[],
            &[],
            cache_dir,
            download_source,
            force_refresh,
        )
        .await
        .map(|list| list.into_iter().map(AssetVersion::from).collect())
        .map_err(|e| e.to_i18n()),
        ProjectHost::CurseForge => {
            let mod_id = curseforge::parse_project_id(project_id).map_err(|e| e.to_i18n())?;

            curseforge::ModFile::fetch_list_with_cache(
                client,
                mod_id,
                None,
                None,
                cache_dir,
                force_refresh,
            )
            .await
            .map(|list| list.into_iter().map(AssetVersion::from).collect())
            .map_err(|e| e.to_i18n())
        }
    }
}

fn manual_download_url(item: &AssetItemData, version: &AssetVersion) -> Option<String> {
    if version.primary_file.is_some() {
        return None;
    }

    match version.host {
        ProjectHost::CurseForge => {
            if let Some(base) = item
                .website_url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
            {
                Some(format!(
                    "{}/files/{}",
                    base.trim_end_matches('/'),
                    version.id
                ))
            } else {
                Some(format!(
                    "https://www.curseforge.com/projects/{}",
                    version.project_id
                ))
            }
        }
        ProjectHost::Modrinth => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InstallerStep {
    #[default]
    Configure,
    SelectLoader,
    Review,
    SelectVersion,
    ModpackConfig,
    ManualDownloads,
}

impl InstallerStep {
    fn as_str(self) -> &'static str {
        match self {
            Self::Configure => "configure",
            Self::SelectLoader => "select_loader",
            Self::Review => "review",
            Self::SelectVersion => "select_version",
            Self::ModpackConfig => "modpack_config",
            Self::ManualDownloads => "manual_downloads",
        }
    }
}

pub struct InstallerInit {
    pub mgr: Arc<SharedState<InstanceManager>>,
    pub config: Arc<SharedState<LauncherConfig>>,
    pub client: reqwest::Client,
    pub cache_dir: PathBuf,
    pub active_install: Arc<Mutex<Option<String>>>,
}

#[derive(Debug)]
pub enum InstallerInput {
    ShowToast(String),
    CancelClicked,
    BackTo(InstallerStep),
    OpenLoader(ModLoader),
    Create {
        name: String,
        loader: ModLoader,
        loader_version: Option<String>,
    },
    Refresh,
    SetLoader(ModLoader, Option<String>),
    OpenVanilla(VersionEntry),

    /// Open the review page with the resources chosen in the browser.
    OpenReview {
        items: Vec<AssetItemData>,
        /// Instance the user preselected in the browser, if any.
        instance: Option<String>,
    },
    OpenVersionSelect {
        title: String,
        target_mc_version: Option<String>,
        versions: Vec<AssetVersion>,
        return_to: InstallerStep,
        /// Index of the review item the choice belongs to, if any.
        item_index: Option<usize>,
    },
    OpenLocalModpack {
        path: PathBuf,
        manifest: Box<ModpackManifest>,
    },
    VersionSelectBack,
    VersionSelectFinish(Box<AssetVersion>),

    InstallResources {
        items: Vec<ResourceInstallItem>,
        target: InstallTarget,
    },

    InstallModpack {
        name: String,
        source: ModpackInstallSource,
    },

    OpenManualDownloads {
        instance_id: String,
        launch_after: bool,
    },
    LaunchBypass(String),
}

#[derive(Debug, Clone)]
pub enum InstallerOutput {
    Cancel,
    Created(Box<Instance>, VersionEntry),
    ShowToast(String),
    InstallResources {
        items: Vec<ResourceInstallItem>,
        target: InstallTarget,
    },

    InstallModpack {
        name: String,
        source: ModpackInstallSource,
    },
    LaunchBypass(String),
}

pub struct InstallerPage {
    mgr: Arc<SharedState<InstanceManager>>,
    step: InstallerStep,
    selected_version: Option<VersionEntry>,

    configure: Controller<ConfigurePage>,
    loader_select: Controller<LoaderSelectPage>,
    review: Controller<ReviewPage>,
    modpack_config: Controller<ModpackPage>,
    version_select: Controller<VersionSelectPage>,
    version_select_return_to: InstallerStep,
    version_select_item: Option<usize>,
    manual: Controller<ManualPage>,

    active_install: Arc<Mutex<Option<String>>>,
}

impl InstallerPage {
    pub(crate) fn is_manual_downloads(&self) -> bool {
        self.step == InstallerStep::ManualDownloads
    }

    fn validate_new_instance(&self, name: &str) -> Result<(), String> {
        if self.active_install.lock().is_some() {
            return Err(t!(
                "instances-create-error-active-install",
                "Another installation is already in progress"
            ));
        }

        if let Err(err) = InstanceConfig::validate_instance_id(name) {
            error!("Failed to create instance: {err}");
            return Err(t!(
                "instances-create-error-create-instance",
                "Failed to create instance: {err}",
                err = err
            ));
        }

        let mgr = self.mgr.read();
        let already_exists =
            mgr.versions_dir.join(name).exists() || mgr.instances.iter().any(|i| i.id() == name);
        if already_exists {
            return Err(CoreError::InstanceAlreadyExists {
                id: name.to_string(),
            }
            .to_i18n());
        }

        Ok(())
    }
}

#[relm4::component(pub)]
impl Component for InstallerPage {
    type Init = InstallerInit;
    type Input = InstallerInput;
    type Output = InstallerOutput;
    type CommandOutput = ();

    view! {
        #[root]
        gtk::Stack {
            set_transition_type: gtk::StackTransitionType::Crossfade,
            set_transition_duration: 150,

            add_named[Some(InstallerStep::Configure.as_str())] = model.configure.widget(),
            add_named[Some(InstallerStep::SelectLoader.as_str())] = model.loader_select.widget(),
            add_named[Some(InstallerStep::Review.as_str())] = model.review.widget(),
            add_named[Some(InstallerStep::SelectVersion.as_str())] = model.version_select.widget(),
            add_named[Some(InstallerStep::ModpackConfig.as_str())] = model.modpack_config.widget(),
            add_named[Some(InstallerStep::ManualDownloads.as_str())] = model.manual.widget(),

            #[watch]
            set_visible_child_name: model.step.as_str(),
        }

    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let configure = ConfigurePage::builder()
            .launch(ConfigureInit {
                config: Arc::clone(&init.config),
            })
            .forward(sender.input_sender(), |msg| match msg {
                ConfigureOutput::Back => InstallerInput::CancelClicked,
                ConfigureOutput::Create {
                    name,
                    loader,
                    loader_version,
                } => InstallerInput::Create {
                    name,
                    loader,
                    loader_version,
                },
                ConfigureOutput::OpenLoader(loader) => InstallerInput::OpenLoader(loader),
            });

        let loader_select = LoaderSelectPage::builder()
            .launch(LoaderSelectInit {
                config: Arc::clone(&init.config),
                client: init.client.clone(),
                cache_dir: init.cache_dir.clone(),
            })
            .forward(sender.input_sender(), |msg| match msg {
                LoaderSelectOutput::Back => InstallerInput::BackTo(InstallerStep::Configure),
                LoaderSelectOutput::Selected { loader, version } => {
                    InstallerInput::SetLoader(loader, version)
                }
                LoaderSelectOutput::ShowToast(message) => InstallerInput::ShowToast(message),
            });

        let review = ReviewPage::builder()
            .launch(ReviewInit {
                mgr: Arc::clone(&init.mgr),
                config: Arc::clone(&init.config),
                client: init.client.clone(),
                cache_dir: init.cache_dir.clone(),
            })
            .forward(sender.input_sender(), |msg| match msg {
                ReviewOutput::Back => InstallerInput::CancelClicked,
                ReviewOutput::Install { items, target } => {
                    InstallerInput::InstallResources { items, target }
                }
                ReviewOutput::OpenVersionSelect {
                    index,
                    title,
                    target_mc_version,
                    versions,
                } => InstallerInput::OpenVersionSelect {
                    title,
                    target_mc_version,
                    versions,
                    return_to: InstallerStep::Review,
                    item_index: Some(index),
                },
                ReviewOutput::ShowToast(message) => InstallerInput::ShowToast(message),
            });

        let modpack_config = ModpackPage::builder()
            .launch(ModpackInit {
                config: Arc::clone(&init.config),
                client: init.client.clone(),
                cache_dir: init.cache_dir.clone(),
            })
            .forward(sender.input_sender(), |msg| match msg {
                ModpackOutput::Back => InstallerInput::CancelClicked,
                ModpackOutput::Install { name, source } => {
                    InstallerInput::InstallModpack { name, source }
                }
                ModpackOutput::OpenVersionSelect { title, versions } => {
                    InstallerInput::OpenVersionSelect {
                        title,
                        target_mc_version: None,
                        versions,
                        return_to: InstallerStep::ModpackConfig,
                        item_index: None,
                    }
                }
                ModpackOutput::ShowToast(m) => InstallerInput::ShowToast(m),
            });

        let version_select = VersionSelectPage::builder()
            .launch(VersionSelectInit {
                config: Arc::clone(&init.config),
            })
            .forward(sender.input_sender(), |msg| match msg {
                VersionSelectOutput::Back => InstallerInput::VersionSelectBack,
                VersionSelectOutput::Selected(ver) => InstallerInput::VersionSelectFinish(ver),
            });

        let manual = ManualPage::builder()
            .launch(ManualInit {
                mgr: Arc::clone(&init.mgr),
                config: Arc::clone(&init.config),
            })
            .forward(sender.input_sender(), |msg| match msg {
                ManualOutput::Back => InstallerInput::CancelClicked,
                ManualOutput::LaunchBypass(id) => InstallerInput::LaunchBypass(id),
                ManualOutput::ShowToast(m) => InstallerInput::ShowToast(m),
            });

        init.config
            .subscribe(sender.input_sender(), |_| InstallerInput::Refresh);

        let model = Self {
            mgr: init.mgr,
            selected_version: None,
            step: InstallerStep::Configure,

            configure,
            loader_select,
            review,
            modpack_config,
            version_select,
            version_select_return_to: InstallerStep::Review,
            version_select_item: None,
            manual,

            active_install: init.active_install,
        };

        let widgets = view_output!();

        ComponentParts { model, widgets }
    }

    fn update(&mut self, msg: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match msg {
            InstallerInput::CancelClicked => {
                self.loader_select.emit(LoaderSelectInput::Abort);
                let _ = sender.output(InstallerOutput::Cancel);
            }

            // Create version metadata without downloading resource files, file downloads are handled upstream.
            InstallerInput::Create {
                name,
                loader,
                loader_version,
            } => {
                if let Err(msg) = self.validate_new_instance(&name) {
                    let _ = sender.output(InstallerOutput::ShowToast(msg));
                    return;
                }

                let Some(version_entry) = self.selected_version.clone() else {
                    let _ = sender.output(InstallerOutput::ShowToast(t!(
                        "instances-create-error-empty-version",
                        "Please select a Minecraft version"
                    )));
                    return;
                };

                let versions_dir = self.mgr.read().versions_dir.clone();
                // Only create in memory, do not save, wait until successful installation.
                let mut instance =
                    match Instance::new(&name, &name, &version_entry.id, &versions_dir) {
                        Ok(instance) => instance,
                        Err(err) => {
                            error!("Failed to create instance: {err}");
                            let msg = t!(
                                "instances-create-error-create-instance",
                                "Failed to create instance: {err}",
                                err = err
                            );
                            let _ = sender.output(InstallerOutput::ShowToast(msg));
                            return;
                        }
                    };

                if loader != ModLoader::Vanilla {
                    instance.config.mod_loader = loader;
                    instance.config.mod_loader_version = loader_version;
                }

                info!(
                    "Queued installation for instance '{}' with version '{}'",
                    name, version_entry.id
                );

                instance.config.version_type = Some(version_entry.version_type);

                self.selected_version = None;
                self.step = InstallerStep::Configure;
                let _ = sender.output(InstallerOutput::Created(Box::new(instance), version_entry));
            }
            InstallerInput::ShowToast(message) => {
                let _ = sender.output(InstallerOutput::ShowToast(message));
            }

            InstallerInput::Refresh => {}
            InstallerInput::BackTo(step) => {
                self.step = step;
            }
            InstallerInput::OpenLoader(loader) => {
                if let Some(entry) = &self.selected_version {
                    self.loader_select.emit(LoaderSelectInput::Load {
                        loader,
                        game_version: entry.id.clone(),
                    });
                    self.step = InstallerStep::SelectLoader;
                }
            }
            InstallerInput::SetLoader(loader, version) => {
                self.configure
                    .emit(ConfigureInput::SetLoader(loader, version));
                self.step = InstallerStep::Configure;
            }
            InstallerInput::OpenVanilla(version) => {
                self.selected_version = Some(version.clone());
                self.configure
                    .emit(ConfigureInput::SetGameVersion(version.id));
                self.step = InstallerStep::Configure;
            }
            InstallerInput::InstallResources { items, target } => {
                let _ = sender.output(InstallerOutput::InstallResources { items, target });
            }
            InstallerInput::OpenReview { items, instance } => {
                // Modpacks create a new instance, so they never go through the
                // resource review page.
                if let [only] = items.as_slice()
                    && only.project_type == ProjectType::Modpack
                {
                    self.modpack_config
                        .emit(ModpackInput::Open(Box::new(ModpackSource::Online(
                            only.clone(),
                        ))));
                    self.step = InstallerStep::ModpackConfig;
                    return;
                }

                self.review.emit(ReviewInput::Open { items, instance });
                self.step = InstallerStep::Review;
            }
            InstallerInput::OpenVersionSelect {
                title,
                target_mc_version,
                versions,
                return_to,
                item_index,
            } => {
                self.version_select_return_to = return_to;
                self.version_select_item = item_index;
                self.version_select.emit(VersionSelectInput::Load {
                    title,
                    target_mc_version,
                    versions,
                });
                self.step = InstallerStep::SelectVersion;
            }
            InstallerInput::VersionSelectFinish(ver) => match self.version_select_return_to {
                InstallerStep::ModpackConfig => {
                    self.modpack_config
                        .emit(ModpackInput::SetManualVersion(ver));
                    self.step = InstallerStep::ModpackConfig;
                }
                _ => {
                    if let Some(index) = self.version_select_item.take() {
                        self.review.emit(ReviewInput::SetManualVersion {
                            index,
                            version: ver,
                        });
                    }
                    self.step = InstallerStep::Review;
                }
            },
            InstallerInput::VersionSelectBack => match self.version_select_return_to {
                InstallerStep::ModpackConfig => {
                    self.step = InstallerStep::ModpackConfig;
                }
                _ => {
                    self.step = InstallerStep::Review;
                }
            },
            InstallerInput::InstallModpack { name, source } => {
                if let Err(msg) = self.validate_new_instance(&name) {
                    let _ = sender.output(InstallerOutput::ShowToast(msg));
                    return;
                }

                info!("Queued modpack installation for instance '{name}'");

                self.step = InstallerStep::Configure;
                let _ = sender.output(InstallerOutput::InstallModpack { name, source });
            }
            InstallerInput::OpenLocalModpack { path, manifest } => {
                self.modpack_config
                    .emit(ModpackInput::Open(Box::new(ModpackSource::Local {
                        path,
                        manifest: *manifest,
                    })));
                self.step = InstallerStep::ModpackConfig;
            }

            InstallerInput::OpenManualDownloads {
                instance_id,
                launch_after,
            } => {
                self.manual.emit(ManualInput::Open {
                    instance_id,
                    launch_after,
                });
                self.step = InstallerStep::ManualDownloads;
            }

            InstallerInput::LaunchBypass(id) => {
                let _ = sender.output(InstallerOutput::LaunchBypass(id));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craftport_minecraft::{AssetFile, ReleaseType};

    fn sample_asset_version(host: ProjectHost, with_file: bool) -> AssetVersion {
        AssetVersion {
            host,
            id: "54321".to_string(),
            project_id: "12345".to_string(),
            name: "Sample 1.0.0".to_string(),
            version_number: "1.0.0".to_string(),
            release_type: ReleaseType::Release,
            game_versions: vec!["1.21.1".to_string()],
            loaders: vec!["fabric".to_string()],
            date_published: "2026-01-01T00:00:00Z".to_string(),
            downloads: 42,
            primary_file: with_file.then(|| AssetFile {
                url: "https://example.com/sample.jar".to_string(),
                filename: "sample.jar".to_string(),
                size: 1024,
                sha1: None,
                sha512: None,
            }),
            dependencies: Vec::new(),
        }
    }

    #[test]
    fn test_installer_step_default_and_as_str() {
        assert_eq!(InstallerStep::default(), InstallerStep::Configure);
        assert_eq!(InstallerStep::Configure.as_str(), "configure");
        assert_eq!(InstallerStep::SelectLoader.as_str(), "select_loader");
        assert_eq!(InstallerStep::Review.as_str(), "review");
        assert_eq!(InstallerStep::SelectVersion.as_str(), "select_version");
        assert_eq!(InstallerStep::ModpackConfig.as_str(), "modpack_config");
        assert_eq!(InstallerStep::ManualDownloads.as_str(), "manual_downloads");
    }

    fn sample_asset_item(host: ProjectHost, website_url: Option<&str>) -> AssetItemData {
        AssetItemData {
            host,
            project_type: ProjectType::Mod,
            project_id: "12345".to_string(),
            title: "Sample Mod".to_string(),
            author: "Tester".to_string(),
            description: "Desc".to_string(),
            icon_url: None,
            downloads: 100,
            display_categories: Vec::new(),
            latest_version: None,
            website_url: website_url.map(str::to_string),
        }
    }

    #[test]
    fn test_manual_download_url() {
        let cf_manual = sample_asset_version(ProjectHost::CurseForge, false);
        let cf_item_with_url = sample_asset_item(
            ProjectHost::CurseForge,
            Some(
                "  https://www.curseforge.com/minecraft/mc-mods/mirabilis-vanilla-biome-overhaul/  ",
            ),
        );
        assert_eq!(
            manual_download_url(&cf_item_with_url, &cf_manual).as_deref(),
            Some(
                "https://www.curseforge.com/minecraft/mc-mods/mirabilis-vanilla-biome-overhaul/files/54321"
            )
        );

        let cf_item_no_url = sample_asset_item(ProjectHost::CurseForge, None);
        assert_eq!(
            manual_download_url(&cf_item_no_url, &cf_manual).as_deref(),
            Some("https://www.curseforge.com/projects/12345")
        );

        let cf_item_blank_url = sample_asset_item(ProjectHost::CurseForge, Some("   "));
        assert_eq!(
            manual_download_url(&cf_item_blank_url, &cf_manual).as_deref(),
            Some("https://www.curseforge.com/projects/12345")
        );

        let cf_auto = sample_asset_version(ProjectHost::CurseForge, true);
        assert_eq!(manual_download_url(&cf_item_with_url, &cf_auto), None);

        let mr_item = sample_asset_item(
            ProjectHost::Modrinth,
            Some("https://modrinth.com/mod/sample"),
        );
        let mr_no_file = sample_asset_version(ProjectHost::Modrinth, false);
        assert_eq!(manual_download_url(&mr_item, &mr_no_file), None);

        let mr_with_file = sample_asset_version(ProjectHost::Modrinth, true);
        assert_eq!(manual_download_url(&mr_item, &mr_with_file), None);
    }

    #[test]
    fn test_fetch_helpers_hermetic_paths() {
        let rt = relm4::tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("failed to build current-thread tokio runtime");
        let client = reqwest::Client::new();
        let cache_dir = Path::new("/tmp/craftport-unused-cache");

        rt.block_on(async {
            // Invalid CurseForge project IDs fail during ID parsing before any I/O.
            for invalid_id in ["", "   ", "not-a-number", "-1"] {
                let err = fetch_asset_versions(
                    &client,
                    ProjectHost::CurseForge,
                    invalid_id,
                    cache_dir,
                    DownloadSource::Official,
                    false,
                )
                .await
                .expect_err("invalid CurseForge project ID should fail");
                assert!(!err.is_empty());
            }
        });
    }
}
