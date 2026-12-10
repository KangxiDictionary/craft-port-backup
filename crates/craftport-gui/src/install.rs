// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{path::PathBuf, sync::Arc};

use craftport_common::{
    arch::Arch,
    download::{Checksum, download_file},
    fs::TempDirGuard,
};
use craftport_core::{
    CoreError, Instance, LauncherConfig, LauncherDirs, ModLoader,
    java::{
        JavaInstallation, JavaSource, ManagedJavaVersion,
        download::{JavaProvider, extract_java, fetch_package},
        probe_java_with_source,
    },
    launch,
    manager::InstanceManager,
    task::{ProgressUnit, TaskId, TaskManager},
};
use craftport_minecraft::{
    AssetFile, AssetIndex, AssetItemData, AssetVersion, DownloadSource, MetaLoader,
    MetaLoaderEntry, MinecraftError, ModpackLoader, ModpackManifest, ProjectHost, ProjectType,
    ResourceMetadata, VERSION_MANIFEST_URL, VersionEntry, VersionManifest, VersionMetadata,
    download::{DownloadProgress, DownloadTask, download_file_with_progress},
    forge::{self, ForgeManifest, ModernInstallProfile, NeoForgeManifest},
    metadata,
    native_patch::NativePatchTable,
};

use parking_lot::Mutex;
use relm4::{SharedState, tokio};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::{app::AppMsg, i18n::LocalizeError, t};

/// A file changed by a task, kept so the task can be undone.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum UndoChange {
    /// A file created by the task.
    Added {
        dir: PathBuf,
        filename: String,
        metadata: Option<Box<ResourceMetadata>>,
    },
    /// A file removed (replaced) by the task.
    Removed {
        dir: PathBuf,
        filename: String,
        metadata: Option<Box<ResourceMetadata>>,
    },
}

/// The changes of the most recent task for an instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UndoRecord {
    pub instance_id: String,
    pub changes: Vec<UndoChange>,
    /// Whether applying this record redoes a previously undone task.
    #[serde(default)]
    pub redo: bool,
}

/// Tasks that can be undone, keyed by task id.
pub type UndoRegistry = Arc<Mutex<std::collections::HashMap<TaskId, UndoRecord>>>;

const UNDO_FILE: &str = ".craftport-undo.json";

fn undo_path(instance: &Instance) -> PathBuf {
    instance.dir.join(UNDO_FILE)
}

fn save_undo(instance: &Instance, record: &UndoRecord) {
    match serde_json::to_vec_pretty(record) {
        Ok(bytes) => {
            if let Err(err) = std::fs::write(undo_path(instance), bytes) {
                warn!("Failed to write undo journal: {err}");
            }
        }
        Err(err) => warn!("Failed to serialize undo journal: {err}"),
    }
}

fn clear_undo(instance: &Instance) {
    let _ = std::fs::remove_file(undo_path(instance));
}

/// A resource that was installed successfully into an instance.
#[derive(Debug, Clone)]
pub struct InstalledResource {
    pub instance_id: String,
    pub host: ProjectHost,
    pub project_id: String,
}

pub struct InstallContext {
    pub mgr: Arc<SharedState<InstanceManager>>,
    pub client: reqwest::Client,
    pub bulk_client: reqwest::Client,
    pub dirs: LauncherDirs,
    pub config: Arc<SharedState<LauncherConfig>>,
    pub active_install: Arc<Mutex<Option<String>>>,
    pub installed_events: tokio::sync::broadcast::Sender<InstalledResource>,
    pub undo_registry: UndoRegistry,
}

#[derive(Debug, Clone)]
struct CoreInstallStages {
    metadata: usize,
    asset_index: usize,
    download: usize,
    runtime: usize,
}

struct CoreInstallEnv {
    client: reqwest::Client,
    bulk_client: reqwest::Client,
    dirs: LauncherDirs,
    global_config: LauncherConfig,
    task_id: TaskId,
    task_mgr: Arc<TaskManager>,
}

/// The context used during the installation phase
struct InstallerPostContext {
    installer_path: PathBuf,
    temp_dir: PathBuf,
    modern: Option<ModernInstallProfile>,
}

impl Drop for InstallerPostContext {
    fn drop(&mut self) {
        // Clean up the temporary files generated
        let _ = std::fs::remove_dir_all(&self.temp_dir);
    }
}

#[derive(Debug, Clone)]
pub enum ModpackInstallSource {
    Online(AssetFile),
    Local(PathBuf),
}

/// Install Fabric or Quilt
async fn install_fabric(
    client: &reqwest::Client,
    instance: &Instance,
    download_source: DownloadSource,
    metadata: &mut VersionMetadata,
    entry: &VersionEntry,
    id: &str,
) -> Result<(), String> {
    let mod_loader = instance.config.mod_loader;
    let meta_loader = match mod_loader {
        ModLoader::Quilt => MetaLoader::Quilt,
        _ => MetaLoader::Fabric,
    };

    if let Some(loader_ver) = &instance.config.mod_loader_version {
        let patch = MetaLoaderEntry::fetch_profile(
            meta_loader,
            client,
            &entry.id,
            loader_ver,
            &instance.loader_json(),
            download_source,
        )
        .await
        .map_err(|e| e.to_i18n())?;

        metadata.apply_patch(patch);
    } else {
        warn!(
            "Mod loader {} is configured without loader version for instance {}",
            mod_loader.label(),
            id,
        );
    }

    Ok(())
}

/// Install Forge or NeoForge
async fn install_forge(
    client: &reqwest::Client,
    instance: &Instance,
    dirs: &LauncherDirs,
    download_source: DownloadSource,
    metadata: &mut VersionMetadata,
    id: &str,
    installer_context: &mut Option<InstallerPostContext>,
) -> Result<(), String> {
    let loader = instance.config.mod_loader;
    if let Some(loader_ver) = &instance.config.mod_loader_version {
        let raw_url = match loader {
            ModLoader::NeoForge => NeoForgeManifest::download_url(loader_ver),
            _ => ForgeManifest::download_url(loader_ver),
        };

        let url = download_source.rewrite_url(&raw_url);

        let temp_dir = std::env::temp_dir().join(format!(
            "craft-port-{}-{}",
            loader.label().to_ascii_lowercase(),
            id
        ));

        tokio::fs::create_dir_all(&temp_dir)
            .await
            .map_err(|e| format!("Failed to create temp dir: {e}"))?;

        let installer_path = temp_dir.join("installer.jar");

        forge::download_installer(client, &url, &installer_path)
            .await
            .map_err(|e| e.to_i18n())?;

        let installer = forge::extract_installer(&installer_path, &dirs.libraries_dir(), &temp_dir)
            .map_err(|e| e.to_i18n())?;

        // Save as loader.json
        let patch_json =
            serde_json::to_string_pretty(&installer.patch).map_err(|e| e.to_string())?;
        tokio::fs::write(instance.loader_json(), patch_json)
            .await
            .map_err(|e| e.to_string())?;

        metadata.apply_patch(installer.patch);

        // Add processor dependency library
        if let Some(modern) = &installer.modern {
            metadata.libraries.extend(modern.libraries.clone());
        }

        *installer_context = Some(InstallerPostContext {
            installer_path,
            temp_dir,
            modern: installer.modern,
        });
    } else {
        warn!(
            "Mod loader {} is configured without loader version for instance {}",
            loader.label(),
            id
        );
    }

    Ok(())
}

struct InstallGuard {
    active_install: Arc<Mutex<Option<String>>>,
    instance: Instance,
    completed: bool,
}

impl InstallGuard {
    /// Attempt to perform instance installation tasks
    /// Ensures that there will only be one instance installation task at the same time
    fn acquire(
        active_install: &Arc<Mutex<Option<String>>>,
        instance: &Instance,
    ) -> Result<Self, String> {
        let mut active = active_install.lock();
        if active.is_some() {
            return Err(t!(
                "install-error-already-in-progress",
                "Another installation is already in progress"
            ));
        }

        if instance.dir.exists() {
            return Err(CoreError::InstanceAlreadyExists {
                id: instance.id().to_owned(),
            }
            .to_i18n());
        }
        std::fs::create_dir_all(&instance.dir).map_err(|e| e.to_string())?;
        if let Err(err) = instance.mark_installing() {
            let _ = instance.delete();
            return Err(err.to_i18n());
        }
        *active = Some(instance.id().to_owned());
        Ok(Self {
            active_install: Arc::clone(active_install),
            instance: instance.clone(),
            completed: false,
        })
    }
}

/// Automatically release active and clean the file if it fails.
impl Drop for InstallGuard {
    fn drop(&mut self) {
        let mut active = self.active_install.lock();

        // Only release the slot if it still belongs to this install, preventing a
        // rejected or duplicate task from clearing another running installation's lock.
        if active.as_deref() == Some(self.instance.id()) {
            *active = None;
        }

        drop(active);

        if !self.completed && self.instance.has_install_mark() {
            let _ = self.instance.delete();
        }
    }
}

/// Download a batch of tasks concurrently and forward file-count progress to a task stage.
async fn download_tasks_with_progress(
    env: &CoreInstallEnv,
    tasks: Vec<DownloadTask>,
    stage_idx: usize,
) -> Result<(), String> {
    env.task_mgr.start_stage(env.task_id, stage_idx);
    // Create a channel to obtain and asynchronously send download progress.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<DownloadProgress>();

    let mgr_prog = Arc::clone(&env.task_mgr);
    let task_id = env.task_id;

    let forward_handle = tokio::spawn(async move {
        while let Some(prog) = rx.recv().await {
            let done = prog.completed_files as u64;
            let total = prog.total_files as u64;
            mgr_prog.update_stage(task_id, stage_idx, done, total, None);
        }
    });

    let result = craftport_minecraft::download::download_all(
        &env.client,
        &env.bulk_client,
        tasks,
        env.global_config.download_source,
        env.global_config.max_concurrent_downloads,
        Some(tx),
    )
    .await
    .map_err(|e| e.to_i18n());
    // Ownership of tx has already been moved; tx will be dropped once the download completes.
    let _ = forward_handle.await;

    result
}

/// Run the shared core installation pipeline:
/// metadata + mod loader -> asset index -> game file downloads -> runtime & processors.
async fn install_game_core(
    env: &CoreInstallEnv,
    instance: &Instance,
    entry: &VersionEntry,
    stages: CoreInstallStages,
) -> Result<(), String> {
    let download_source = env.global_config.download_source;

    // Fetch metadata
    env.task_mgr.start_stage(env.task_id, stages.metadata);

    let mut metadata = instance
        .fetch_metadata(&env.client, entry, &env.dirs, download_source)
        .await
        .map_err(|e| e.to_i18n())?;

    let mut installer_context = None;

    // Handle mod loader
    match instance.config.mod_loader {
        ModLoader::Vanilla => {}
        ModLoader::Fabric | ModLoader::Quilt => {
            install_fabric(
                &env.client,
                instance,
                download_source,
                &mut metadata,
                entry,
                instance.id(),
            )
            .await?
        }
        ModLoader::Forge | ModLoader::NeoForge => {
            install_forge(
                &env.bulk_client,
                instance,
                &env.dirs,
                download_source,
                &mut metadata,
                instance.id(),
                &mut installer_context,
            )
            .await?
        }
    }

    let target_arch = launch::select_java(instance, &env.global_config, &metadata)
        .ok()
        .and_then(|selection| selection.into_java().info.arch)
        .or_else(Arch::current);

    if let Some(arch) = target_arch
        && let Some(table) = NativePatchTable::for_arch(arch).map_err(|e| e.to_i18n())?
    {
        info!(
            "Applying native library patch for {}",
            arch.linux_platform_id()
        );
        metadata.apply_native_patch(table);
    }

    // Fetch asset index
    env.task_mgr.start_stage(env.task_id, stages.asset_index);

    let asset_index = AssetIndex::fetch_and_verify(
        &env.client,
        &metadata.asset_index,
        &env.dirs.assets_dir(),
        download_source,
    )
    .await
    .map_err(|e| e.to_i18n())?;

    // Collect download tasks
    let tasks = instance.download_tasks(&metadata, &asset_index, &env.dirs);
    download_tasks_with_progress(env, tasks, stages.download).await?;

    env.task_mgr.start_stage(env.task_id, stages.runtime);

    let inst_c = instance.clone();
    let dirs_c = env.dirs.clone();

    let metadata_c = metadata.clone();

    // Prepare runtime

    // Don't put it in spawn_blocking, otherwise InstallGuard::drop and prepare_runtime will race.
    inst_c
        .prepare_runtime(&metadata_c, Some(&asset_index), &dirs_c)
        .map_err(|e| e.to_i18n())?;

    // handle.abort() will only take effect in the next .await
    // If click Cancel in Prepare runtime, without this line,
    // the configuration file will be written directly.
    tokio::task::yield_now().await;

    // Run the forge processors (1.13+)
    if let Some(ctx) = installer_context
        && let Some(modern) = &ctx.modern
    {
        let java = launch::select_java(instance, &env.global_config, &metadata)
            .map_err(|e| e.to_i18n())?
            .into_java();

        modern
            .run_processors(
                &java.path,
                &ctx.installer_path,
                &instance.client_jar(),
                &env.dirs.libraries_dir(),
                &ctx.temp_dir,
            )
            .await
            .map_err(|e| e.to_i18n())?;
    }

    Ok(())
}

/// Persist config, clear the install mark, release the guard, and refresh the instance list.
fn finalize_install(
    mut guard: InstallGuard,
    instance: &Instance,
    instance_mgr: &Arc<SharedState<InstanceManager>>,
) -> Result<(), String> {
    // Successfully installed, write craftport.toml and refresh the list
    instance.save_config().map_err(|e| e.to_i18n())?;
    instance.clear_installing().map_err(|e| e.to_i18n())?;
    guard.completed = true;
    // Release immediately installing = false (completed, directory will not be deleted)
    drop(guard);
    instance_mgr
        .write()
        .refresh(false)
        .map_err(|e| e.to_i18n())?;
    Ok(())
}

pub fn spawn_install(
    tasks: &Arc<TaskManager>,
    instance: Instance,
    entry: VersionEntry,
    ctx: InstallContext,
) {
    let stage_labels = vec![
        t!("install-stage-fetching-metadata", "Fetching metadata"),
        t!("install-stage-fetching-asset-index", "Fetching asset index"),
        t!("install-stage-downloading-files", "Downloading files"),
        t!("install-stage-preparing-runtime", "Preparing runtime"),
    ];
    const STAGES: CoreInstallStages = CoreInstallStages {
        metadata: 0,
        asset_index: 1,
        download: 2,
        runtime: 3,
    };

    tasks.submit(
        t!(
            "tasks-install-instance",
            "Install {version}",
            version = instance.id()
        ),
        stage_labels,
        move |task_id, task_mgr| {
            let instance = instance.clone();
            let entry = entry.clone();
            let instance_mgr = Arc::clone(&ctx.mgr);
            let active_install = Arc::clone(&ctx.active_install);
            // Each retry task uses the latest configuration file
            // If the player switches the download source, it can also ensure that the latest download source is used.
            let env = CoreInstallEnv {
                client: ctx.client.clone(),
                bulk_client: ctx.bulk_client.clone(),
                dirs: ctx.dirs.clone(),
                global_config: ctx.config.read().clone(),
                task_id,
                task_mgr,
            };

            async move {
                let guard = InstallGuard::acquire(&active_install, &instance)?;
                install_game_core(&env, &instance, &entry, STAGES).await?;
                finalize_install(guard, &instance, &instance_mgr)
            }
        },
    );
}

async fn prepare_modpack_source(
    env: &CoreInstallEnv,
    source: &ModpackInstallSource,
    instance_id: &str,
) -> Result<(PathBuf, ModpackManifest, Option<TempDirGuard>), String> {
    match source {
        ModpackInstallSource::Local(path) => {
            let manifest = ModpackManifest::parse_from_zip(path).map_err(|e| e.to_i18n())?;
            Ok((path.clone(), manifest, None))
        }
        ModpackInstallSource::Online(file) => {
            const STAGE_DOWNLOAD_MODPACK: usize = 0;

            env.task_mgr
                .set_stage_unit(env.task_id, STAGE_DOWNLOAD_MODPACK, ProgressUnit::Bytes);
            env.task_mgr
                .start_stage(env.task_id, STAGE_DOWNLOAD_MODPACK);

            // Wrap immediately so any subsequent download/parse failure or cancellation cleans up temp_dir.
            let prefix = format!("craft-port-modpack-{instance_id}");
            let guard = TempDirGuard::create_in_temp(&prefix).map_err(|source| {
                craftport_minecraft::MinecraftError::Io {
                    path: PathBuf::from(prefix),
                    source,
                }
                .to_i18n()
            })?;

            let temp_dir = guard.path();

            tokio::fs::create_dir_all(temp_dir)
                .await
                .map_err(|source| {
                    craftport_minecraft::MinecraftError::Io {
                        path: temp_dir.to_path_buf(),
                        source,
                    }
                    .to_i18n()
                })?;

            let archive_path = temp_dir.join("pack.zip");
            let task = DownloadTask {
                name: file.filename.clone(),
                url: file.url.clone(),
                destination: archive_path.clone(),
                sha1: file.sha1.clone().unwrap_or_default(),
                size: file.size,
            };

            download_file_with_progress(
                &env.bulk_client,
                &task,
                env.global_config.download_source,
                |done, total| {
                    env.task_mgr.update_stage(
                        env.task_id,
                        STAGE_DOWNLOAD_MODPACK,
                        done,
                        total,
                        None,
                    );
                },
            )
            .await
            .map_err(|e| e.to_i18n())?;

            let manifest =
                ModpackManifest::parse_from_zip(&archive_path).map_err(|e| e.to_i18n())?;

            Ok((archive_path, manifest, Some(guard)))
        }
    }
}

async fn resolve_modpack_metadata(
    env: &CoreInstallEnv,
    manifest: &ModpackManifest,
    instance: &mut Instance,
    metadata_stage: usize,
) -> Result<VersionEntry, String> {
    env.task_mgr.start_stage(env.task_id, metadata_stage);
    let download_source = env.global_config.download_source;
    let version_manifest = VersionManifest::fetch_with_cache(
        &env.client,
        VERSION_MANIFEST_URL,
        env.dirs.cache_dir(),
        download_source,
        false,
    )
    .await
    .map_err(|e| e.to_i18n())?;

    let entry = version_manifest
        .find_version(&manifest.game_version)
        .ok_or(
            MinecraftError::VersionNotFound {
                version_id: manifest.game_version.clone(),
            }
            .to_i18n(),
        )?;

    instance.config.game_version = manifest.game_version.clone();

    let (loader, loader_ver) = match &manifest.loader {
        None => (ModLoader::Vanilla, None),
        Some(ModpackLoader::Fabric(v)) => (ModLoader::Fabric, Some(v.clone())),
        Some(ModpackLoader::Quilt(v)) => (ModLoader::Quilt, Some(v.clone())),
        Some(ModpackLoader::Forge(raw)) => {
            let forge_manifest = ForgeManifest::fetch_with_cache(
                &env.client,
                env.dirs.cache_dir(),
                download_source,
                false,
            )
            .await
            .map_err(|e| e.to_i18n())?;

            let v = forge_manifest
                .resolve_version(&manifest.game_version, raw)
                .ok_or_else(|| {
                    t!(
                        "install-error-resolve-forge-version",
                        "Failed to resolve forge version {raw}",
                        raw = raw
                    )
                })?;

            (ModLoader::Forge, Some(v))
        }
        Some(ModpackLoader::NeoForge(raw)) => {
            let neoforge_manifest = NeoForgeManifest::fetch_with_cache(
                &env.client,
                &manifest.game_version,
                env.dirs.cache_dir(),
                download_source,
                false,
            )
            .await
            .map_err(|e| e.to_i18n())?;

            let v = neoforge_manifest
                .resolve_version(&manifest.game_version, raw)
                .ok_or_else(|| {
                    t!(
                        "install-error-resolve-neoforge-version",
                        "Failed to resolve neoforge version {raw}",
                        raw = raw,
                    )
                })?;

            (ModLoader::NeoForge, Some(v))
        }
    };

    instance.config.version_type = Some(entry.version_type);
    instance.config.mod_loader = loader;
    instance.config.mod_loader_version = loader_ver;

    Ok(entry.clone())
}

pub fn spawn_modpack_install(
    tasks: &Arc<TaskManager>,
    instance_name: String,
    source: ModpackInstallSource,
    ctx: InstallContext,
    sender: relm4::Sender<AppMsg>,
) {
    let mut stage_labels = Vec::with_capacity(8);
    let (core_stages, stage_resolve_modpack, stage_modpack_files, stage_overrides) = {
        let mut add_stage = |label: String| -> usize {
            let idx = stage_labels.len();
            stage_labels.push(label);
            idx
        };

        if matches!(source, ModpackInstallSource::Online(_)) {
            add_stage(t!(
                "install-stage-downloading-modpack",
                "Downloading modpack"
            ));
        }

        let metadata = add_stage(t!("install-stage-fetching-metadata", "Fetching metadata"));
        let asset_index = add_stage(t!(
            "install-stage-fetching-asset-index",
            "Fetching asset index"
        ));
        let download = add_stage(t!("install-stage-downloading-files", "Downloading files"));
        let runtime = add_stage(t!("install-stage-preparing-runtime", "Preparing runtime"));
        let core_stages = CoreInstallStages {
            metadata,
            asset_index,
            download,
            runtime,
        };
        let stage_resolve_modpack = add_stage(t!(
            "install-stage-resolving-modpack-files",
            "Resolving modpack files"
        ));
        let stage_modpack_files = add_stage(t!(
            "install-stage-downloading-modpack-files",
            "Downloading modpack files"
        ));
        let stage_overrides =
            add_stage(t!("install-stage-applying-overrides", "Applying overrides"));

        (
            core_stages,
            stage_resolve_modpack,
            stage_modpack_files,
            stage_overrides,
        )
    };

    tasks.submit(
        t!(
            "tasks-install-instance",
            "Install {version}",
            version = instance_name
        ),
        stage_labels,
        move |task_id, task_mgr| {
            let core_stages = core_stages.clone();
            let instance_name = instance_name.clone();
            let source = source.clone();
            let instance_mgr = Arc::clone(&ctx.mgr);
            let active_install = Arc::clone(&ctx.active_install);
            let sender = sender.clone();
            let env = CoreInstallEnv {
                client: ctx.client.clone(),
                bulk_client: ctx.bulk_client.clone(),
                dirs: ctx.dirs.clone(),
                global_config: ctx.config.read().clone(),
                task_id,
                task_mgr,
            };

            async move {
                let mut instance =
                    Instance::new(&instance_name, &instance_name, "", &env.dirs.versions_dir())
                        .map_err(|e| e.to_i18n())?;

                let guard = InstallGuard::acquire(&active_install, &instance)?;

                let (modpack_path, manifest, _temp_guard) =
                    prepare_modpack_source(&env, &source, instance.id()).await?;

                let entry =
                    resolve_modpack_metadata(&env, &manifest, &mut instance, core_stages.metadata)
                        .await?;

                install_game_core(&env, &instance, &entry, core_stages).await?;

                env.task_mgr.start_stage(env.task_id, stage_resolve_modpack);

                let resolution = manifest
                    .resolve_files(&env.client, env.dirs.cache_dir(), true)
                    .await
                    .map_err(|e| e.to_i18n())?;

                // Per CurseForge API guidelines, third-party automated downloads are disabled
                // for these files. Yielding to manual browser redirection to ensure users
                // properly visit the official web portal for each individual dependency.
                if resolution.has_manual_files() {
                    warn!(
                        "Modpack '{}' has {} file(s) requiring manual download",
                        instance.id(),
                        resolution.manual_files.len(),
                    );

                    for file in &resolution.manual_files {
                        let name = file
                            .file_name
                            .as_deref()
                            .or(file.project_name.as_deref())
                            .unwrap_or("unknown");
                        warn!(
                            project_id = file.project_id,
                            file_id = file.file_id,
                            target_dir = %file.target_dir,
                            url = %file.page_url,
                            "Manual download required for '{name}'",
                        );
                    }
                }

                let modpack_tasks = resolution.download_tasks(instance.game_dir());

                download_tasks_with_progress(&env, modpack_tasks, stage_modpack_files).await?;

                // Apply overrides last so pack customizations take precedence over downloaded files.
                env.task_mgr.start_stage(env.task_id, stage_overrides);
                manifest
                    .extract_overrides(&modpack_path, instance.game_dir())
                    .map_err(|e| e.to_i18n())?;

                // Ensure cancellation takes effect before persisting config and marking complete.
                tokio::task::yield_now().await;

                // Scan first to check whether `overrides` already includes files that need manual download
                let remaining_manual = if resolution.has_manual_files() {
                    let game_dir = instance.game_dir().to_path_buf();
                    let missing = relm4::tokio::task::spawn_blocking(move || {
                        craftport_core::manual::find_missing(&game_dir, &resolution.manual_files)
                            .map_err(|e| e.to_i18n())
                    })
                    .await
                    .map_err(|e| e.to_string())??;

                    if !missing.is_empty() {
                        craftport_core::manual::save(instance.game_dir(), &missing)
                            .map_err(|e| e.to_i18n())?;
                    }
                    missing
                } else {
                    Vec::new()
                };

                finalize_install(guard, &instance, &instance_mgr)?;

                if !remaining_manual.is_empty() {
                    let _ = sender.send(AppMsg::OpenManualDownloads {
                        instance_id: instance.id().to_string(),
                        launch_after: false,
                    });
                }

                Ok(())
            }
        },
    );
}

pub fn spawn_java_install(
    tasks: &Arc<TaskManager>,
    version: ManagedJavaVersion,
    provider: JavaProvider,
    ctx: InstallContext,
    sender: relm4::Sender<AppMsg>,
) {
    const STAGE_METADATA: usize = 0;
    const STAGE_DOWNLOAD: usize = 1;
    const STAGE_EXTRACT: usize = 2;

    let stage_labels = vec![
        t!("install-stage-fetching-metadata", "Fetching metadata"),
        t!("install-stage-downloading-java", "Downloading Java runtime"),
        t!("install-stage-extracting-java", "Extracting Java runtime"),
    ];

    let title = t!(
        "tasks-install-java",
        "Install Java {major} ({provider})",
        major = version.major(),
        provider = provider.title()
    );

    let InstallContext {
        client,
        bulk_client,
        dirs,
        config,
        ..
    } = ctx;

    tasks.submit(title, stage_labels, move |task_id, task_mgr| {
        let client = client.clone();
        let bulk_client = bulk_client.clone();
        let dirs = dirs.clone();
        let config = Arc::clone(&config);
        let sender = sender.clone();

        async move {
            task_mgr.start_stage(task_id, STAGE_METADATA);
            let pkg = fetch_package(&client, version, provider)
                .await
                .map_err(|e| e.to_i18n())?;

            let target_dir = dirs
                .runtimes_dir()
                .join(provider.as_str())
                .join(version.major().to_string());

            task_mgr.start_stage(task_id, STAGE_DOWNLOAD);
            let temp =
                TempDirGuard::create_in_temp(&format!("craft-port-java-{}", version.major()))
                    .map_err(|e| e.to_string())?;
            let archive_path = temp.path().join("runtime.tar.gz");
            let reporter = task_mgr.stage_reporter(task_id, STAGE_DOWNLOAD);

            download_file(
                &bulk_client,
                &pkg.url,
                &archive_path,
                pkg.size,
                pkg.sha256.map(Checksum::Sha256),
                Some(&reporter),
            )
            .await
            .map_err(|e| e.to_i18n())?;

            task_mgr.start_stage(task_id, STAGE_EXTRACT);
            let java =
                tokio::task::spawn_blocking(move || -> craftport_core::Result<JavaInstallation> {
                    let _temp = temp;
                    let java_bin = extract_java(&archive_path, &target_dir)?;
                    let java_bin = std::fs::canonicalize(&java_bin).unwrap_or(java_bin);
                    probe_java_with_source(&java_bin, JavaSource::Managed)
                })
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_i18n())?;

            let mut cfg = config.write();
            cfg.add_java(java);
            if let Err(err) = cfg.save(&dirs.config_file()) {
                warn!("Failed to save config after Java install: {err}");
            }
            drop(cfg);

            let _ = sender.send(AppMsg::ShowToast(t!(
                "java-install-success",
                "Java {major} installed",
                major = version.major()
            )));

            Ok(())
        }
    });
}

/// Where a resource installation writes to.
#[derive(Debug, Clone)]
pub enum InstallTarget {
    Instance(Box<Instance>),
    CustomDir(PathBuf),
}

impl InstallTarget {
    /// Directory that receives resources of `project_type`.
    ///
    /// Modpacks are not installable into a target: they create a new instance.
    pub fn resource_dir(&self, project_type: ProjectType) -> Option<PathBuf> {
        match self {
            Self::CustomDir(dir) => Some(dir.clone()),
            Self::Instance(instance) => instance.asset_dir(project_type),
        }
    }

    pub fn instance_id(&self) -> Option<&str> {
        match self {
            Self::Instance(instance) => Some(instance.id()),
            Self::CustomDir(_) => None,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Instance(instance) => instance.config.name.clone(),
            Self::CustomDir(dir) => dir.display().to_string(),
        }
    }
}

/// One resource queued for installation.
#[derive(Debug, Clone)]
pub struct ResourceInstallItem {
    pub item: AssetItemData,
    pub version: AssetVersion,
    /// Resources that pulled this item in, empty for a direct user selection.
    pub required_by: Vec<String>,
    /// File of the previous version that should be removed once the new file is
    /// installed (used by the update flow).
    pub replaces: Option<String>,
}

/// A resource that passed validation and can be downloaded.
struct PlannedResource {
    item: AssetItemData,
    version: AssetVersion,
    dir: PathBuf,
    file: AssetFile,
    /// Previous file name to delete after a successful install.
    replaces: Option<String>,
    /// Metadata of the previous file, so an undo can restore it.
    old_metadata: Option<ResourceMetadata>,
}

/// Install a batch of resources into an instance or a folder.
///
/// Every file is downloaded with checksum verification, then its provenance
/// metadata is written next to it so later update checks and dependency
/// deduplication can find it. Resources whose provider forbids third-party
/// downloads are reported instead of failing the whole batch.
pub fn spawn_resource_install(
    tasks: &Arc<TaskManager>,
    items: Vec<ResourceInstallItem>,
    target: InstallTarget,
    ctx: InstallContext,
    sender: relm4::Sender<AppMsg>,
) -> Option<TaskId> {
    if items.is_empty() {
        return None;
    }

    let total = items.len();
    let title = t!(
        "tasks-install-resources",
        "Install {count} resources",
        count = total
    );
    let stage_labels = vec![t!("install-stage-downloading-files", "Downloading files")];

    let installed_events = ctx.installed_events.clone();
    let undo_registry = ctx.undo_registry.clone();
    let instance = match &target {
        InstallTarget::Instance(instance) => Some((**instance).clone()),
        InstallTarget::CustomDir(_) => None,
    };

    if let Some(instance) = &instance {
        undo_registry
            .lock()
            .retain(|_, record| record.instance_id != instance.id());
    }

    let task_id = tasks.submit(title, stage_labels, move |task_id, task_mgr| {
        let client = ctx.bulk_client.clone();
        let config = Arc::clone(&ctx.config);
        let installed_events = installed_events.clone();
        let undo_registry = undo_registry.clone();
        let instance = instance.clone();
        let target = target.clone();
        let sender = sender.clone();
        // The task closure is `Fn` (it may be re-run on retry), so the plan has
        // to be cloned per attempt instead of being moved out of the capture.
        let items = items.clone();

        async move {
            task_mgr.set_stage_unit(task_id, 0, ProgressUnit::Count);
            task_mgr.start_stage(task_id, 0);

            let download_source = config.read().download_source;
            let concurrency = config.read().max_concurrent_downloads.max(1);

            let mut planned = Vec::new();
            let mut manual = Vec::new();
            let mut unsupported = Vec::new();

            for entry in &items {
                let Some(dir) = target.resource_dir(entry.item.project_type) else {
                    unsupported.push(entry.item.title.clone());
                    continue;
                };

                match entry.version.primary_file.clone() {
                    Some(file) => {
                        // Reinstalling an existing project must replace the old
                        // file, otherwise two versions would be loaded.
                        let existing = craftport_core::resources::installed_metadata(&dir)
                            .into_iter()
                            .find(|metadata| {
                                metadata.provider == entry.item.host
                                    && metadata.project_id == entry.item.project_id
                            });

                        let replaces = entry
                            .replaces
                            .clone()
                            .or_else(|| existing.as_ref().map(|metadata| metadata.filename.clone()))
                            .filter(|name| name != &file.filename);

                        planned.push(PlannedResource {
                            item: entry.item.clone(),
                            version: entry.version.clone(),
                            dir,
                            file,
                            replaces,
                            old_metadata: existing,
                        });
                    }
                    None => manual.push(entry.item.title.clone()),
                }
            }

            if planned.is_empty() {
                return Err(t!(
                    "install-error-nothing-downloadable",
                    "None of the selected resources can be downloaded automatically"
                ));
            }

            let planned_total = planned.len() as u64;
            let semaphore = Arc::new(tokio::sync::Semaphore::new(concurrency));
            let mut join_set = tokio::task::JoinSet::new();

            for resource in planned {
                let permit_source = Arc::clone(&semaphore);
                let client = client.clone();

                join_set.spawn(async move {
                    let _permit = permit_source
                        .acquire_owned()
                        .await
                        .map_err(|err| format!("Download queue was closed: {err}"))?;

                    let task = DownloadTask {
                        name: resource.file.filename.clone(),
                        url: resource.file.url.clone(),
                        destination: resource.dir.join(&resource.file.filename),
                        sha1: resource.file.sha1.clone().unwrap_or_default(),
                        size: resource.file.size,
                    };

                    let mut ignore = |_: u64, _: u64| {};
                    download_file_with_progress(&client, &task, download_source, &mut ignore)
                        .await
                        .map_err(|err| format!("{}: {err}", resource.item.title))?;

                    Ok::<PlannedResource, String>(resource)
                });
            }

            let mut installed = 0u64;
            let mut failures = Vec::new();
            let mut recorded = Vec::new();
            let mut undo_changes = Vec::new();

            while let Some(joined) = join_set.join_next().await {
                installed = installed.saturating_add(1);
                task_mgr.update_stage(task_id, 0, installed, planned_total, None);

                match joined {
                    Ok(Ok(resource)) => {
                        if let Some(instance_id) = target.instance_id() {
                            let _ = installed_events.send(InstalledResource {
                                instance_id: instance_id.to_string(),
                                host: resource.item.host,
                                project_id: resource.item.project_id.clone(),
                            });
                        }

                        match craftport_core::resources::record_install(
                            &resource.dir,
                            &resource.item,
                            &resource.version,
                            &resource.file.filename,
                        ) {
                            Ok(metadata) => {
                                // Only remove the previous file once the new one
                                // is on disk and recorded, so a failed update
                                // never leaves the instance without the resource.
                                if let Some(previous) = &resource.replaces
                                    && previous != &resource.file.filename
                                {
                                    let old_path = resource.dir.join(previous);
                                    if let Err(err) = std::fs::remove_file(&old_path) {
                                        warn!(
                                            "Failed to remove previous file {}: {err}",
                                            old_path.display()
                                        );
                                    }

                                    undo_changes.push(UndoChange::Removed {
                                        dir: resource.dir.clone(),
                                        filename: previous.clone(),
                                        metadata: resource.old_metadata.clone().map(Box::new),
                                    });
                                }

                                undo_changes.push(UndoChange::Added {
                                    dir: resource.dir.clone(),
                                    filename: resource.file.filename.clone(),
                                    metadata: Some(Box::new(metadata.clone())),
                                });

                                recorded.push(metadata);
                            }
                            Err(err) => warn!(
                                "Failed to record metadata for '{}': {err}",
                                resource.item.title
                            ),
                        }
                    }
                    Ok(Err(reason)) => failures.push(reason),
                    Err(err) => failures.push(format!("Download task panicked: {err}")),
                }
            }

            if let Some(instance) = &instance
                && !undo_changes.is_empty()
            {
                let record = UndoRecord {
                    instance_id: instance.id().to_string(),
                    changes: undo_changes,
                    redo: false,
                };
                save_undo(instance, &record);
                undo_registry.lock().insert(task_id, record);
            }

            if !failures.is_empty() {
                return Err(failures.join("; "));
            }

            if !manual.is_empty() {
                warn!(
                    "{} resource(s) require a manual download: {}",
                    manual.len(),
                    manual.join(", ")
                );
            }

            let message = if manual.is_empty() {
                t!(
                    "tasks-install-resources-done",
                    "Installed {count} resources",
                    count = recorded.len()
                )
            } else {
                t!(
                    "tasks-install-resources-partial",
                    "Installed {count} resources, {manual} require a manual download",
                    count = recorded.len(),
                    manual = manual.len()
                )
            };

            let _ = sender.send(AppMsg::ShowToast(message));

            if let Some(instance_id) = target.instance_id() {
                let _ = sender.send(AppMsg::ResourcesChanged(instance_id.to_string()));
            }

            if !unsupported.is_empty() {
                warn!(
                    "Skipped {} resource(s) that cannot be installed into this target",
                    unsupported.len()
                );
            }

            Ok(())
        }
    });

    Some(task_id)
}

/// Undo the changes recorded for the most recent resource task of an instance.
pub fn spawn_undo_task(
    tasks: &Arc<TaskManager>,
    record: UndoRecord,
    ctx: InstallContext,
    sender: relm4::Sender<AppMsg>,
) -> TaskId {
    let title = if record.redo {
        t!("tasks-redo-title", "Redo last install")
    } else {
        t!("tasks-undo-title", "Undo last install")
    };
    let stage_labels = vec![t!("tasks-undo-stage", "Restoring files")];
    let registry = ctx.undo_registry.clone();

    tasks.submit(title, stage_labels, move |task_id, task_mgr| {
        let client = ctx.bulk_client.clone();
        let config = Arc::clone(&ctx.config);
        let mgr = Arc::clone(&ctx.mgr);
        let registry = registry.clone();
        let record = record.clone();
        let sender = sender.clone();

        async move {
            task_mgr.set_stage_unit(task_id, 0, ProgressUnit::Count);
            task_mgr.start_stage(task_id, 0);

            let download_source = config.read().download_source;

            // Restore removed files first: if any of them cannot be restored,
            // abort before deleting the files the task added.
            let mut restored: Vec<(PathBuf, String, ResourceMetadata)> = Vec::new();
            let mut removed_added: Vec<(PathBuf, String, Option<ResourceMetadata>)> = Vec::new();

            for change in &record.changes {
                let UndoChange::Removed {
                    dir,
                    filename,
                    metadata,
                } = change
                else {
                    continue;
                };

                let Some(metadata) = metadata else {
                    return Err(t!(
                        "tasks-undo-error-unknown-source",
                        "Cannot restore {name}: its source is unknown",
                        name = filename
                    ));
                };

                let Some(file) = metadata.file.clone() else {
                    return Err(t!(
                        "tasks-undo-error-missing-file",
                        "Cannot restore {name}: no download information was recorded",
                        name = metadata.name
                    ));
                };

                let download = DownloadTask {
                    name: file.filename.clone(),
                    url: file.url.clone(),
                    destination: dir.join(&file.filename),
                    sha1: file.sha1.clone().unwrap_or_default(),
                    size: file.size,
                };

                let mut ignore = |_: u64, _: u64| {};
                download_file_with_progress(&client, &download, download_source, &mut ignore)
                    .await
                    .map_err(|err| format!("{}: {err}", metadata.name))?;

                metadata::save(dir, metadata).map_err(|err| {
                    t!(
                        "tasks-undo-error-save-metadata",
                        "Failed to restore metadata for {name}: {err}",
                        name = metadata.name,
                        err = err
                    )
                })?;

                restored.push((dir.clone(), file.filename.clone(), (**metadata).clone()));
            }

            for change in &record.changes {
                let UndoChange::Added {
                    dir,
                    filename,
                    metadata,
                } = change
                else {
                    continue;
                };

                // Files without a known source are always kept.
                let Some(metadata) = metadata else {
                    continue;
                };

                let path = dir.join(filename);

                // A restored file with the same name is the desired end state.
                if restored.iter().any(|(restored_dir, restored_name, _)| {
                    restored_dir == dir && restored_name == filename
                }) {
                    continue;
                }

                if path.exists() {
                    std::fs::remove_file(&path).map_err(|err| {
                        t!(
                            "tasks-undo-error-remove",
                            "Failed to remove {name}: {err}",
                            name = filename,
                            err = err
                        )
                    })?;
                }

                // Keep the restored metadata if it belongs to the same project.
                if !restored.iter().any(|(restored_dir, _, restored)| {
                    restored_dir == dir && restored.slug == metadata.slug
                }) {
                    let _ = metadata::remove(dir, &metadata.slug);
                }

                removed_added.push((dir.clone(), filename.clone(), Some((**metadata).clone())));
            }

            let mut reverse = Vec::new();

            for (dir, filename, metadata) in &restored {
                reverse.push(UndoChange::Added {
                    dir: dir.clone(),
                    filename: filename.clone(),
                    metadata: Some(Box::new(metadata.clone())),
                });
            }

            for (dir, filename, metadata) in &removed_added {
                reverse.push(UndoChange::Removed {
                    dir: dir.clone(),
                    filename: filename.clone(),
                    metadata: metadata.clone().map(Box::new),
                });
            }

            let reverse_record = UndoRecord {
                instance_id: record.instance_id.clone(),
                changes: reverse,
                redo: !record.redo,
            };

            if let Some(instance) = mgr.read().instance(&record.instance_id) {
                if reverse_record.changes.is_empty() {
                    clear_undo(instance);
                } else {
                    save_undo(instance, &reverse_record);
                }
            }

            {
                let mut registry = registry.lock();
                registry.retain(|_, entry| entry.instance_id != record.instance_id);

                if !reverse_record.changes.is_empty() {
                    registry.insert(task_id, reverse_record);
                }
            }

            let message = if record.redo {
                t!("tasks-redo-done", "Redid the last install")
            } else {
                t!("tasks-undo-done", "Undid the last install")
            };
            let _ = sender.send(AppMsg::ShowToast(message));
            let _ = sender.send(AppMsg::ResourcesChanged(record.instance_id.clone()));

            Ok(())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use craftport_common::fs::TempDirGuard;

    #[test]
    fn test_install_guard_acquire_concurrency_and_cleanup() {
        let temp = TempDirGuard::create_in_temp("guard_lifecycle")
            .expect("failed to create temp test dir");
        let active_install: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

        let inst_a = Instance::new("inst_a", "Inst A", "1.21.1", temp.path())
            .expect("should construct inst_a");
        let inst_b = Instance::new("inst_b", "Inst B", "1.21.1", temp.path())
            .expect("should construct inst_b");

        let guard = InstallGuard::acquire(&active_install, &inst_a)
            .expect("first install guard should succeed");
        assert!(inst_a.dir.exists());
        assert!(inst_a.has_install_mark());
        assert_eq!(active_install.lock().as_deref(), Some("inst_a"));

        // Concurrent install while inst_a is active should fail without clearing inst_a's lock.
        let concurrent = InstallGuard::acquire(&active_install, &inst_b);
        assert!(concurrent.is_err());
        assert!(!inst_b.dir.exists());
        assert_eq!(active_install.lock().as_deref(), Some("inst_a"));

        // Dropping an uncompleted guard removes the marked directory and clears active_install.
        drop(guard);
        assert!(!inst_a.dir.exists());
        assert_eq!(*active_install.lock(), None);
    }

    #[test]
    fn test_install_guard_preserves_existing_dir_and_completed_install() {
        let temp = TempDirGuard::create_in_temp("guard_existing_and_completed")
            .expect("failed to create temp test dir");
        let active_install: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

        let existing = Instance::new("existing", "Existing", "1.21.1", temp.path())
            .expect("should construct existing");
        existing
            .save_config()
            .expect("should save existing instance config");

        // Acquiring over an existing directory fails and leaves the existing directory untouched.
        let err = InstallGuard::acquire(&active_install, &existing);
        assert!(err.is_err());
        assert!(existing.dir.exists());
        assert!(existing.config_file().exists());
        assert_eq!(*active_install.lock(), None);

        // Completed install clears the mark and preserves the instance directory on drop.
        let completed = Instance::new("completed", "Completed", "1.21.1", temp.path())
            .expect("should construct completed");
        let mut guard = InstallGuard::acquire(&active_install, &completed)
            .expect("guard should acquire for new instance");
        completed.save_config().expect("should save config");
        completed
            .clear_installing()
            .expect("should clear install mark");
        guard.completed = true;
        drop(guard);

        assert!(completed.dir.exists());
        assert!(completed.config_file().exists());
        assert!(!completed.has_install_mark());
        assert_eq!(*active_install.lock(), None);
    }
}
