// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{CoreError, LauncherDirs, Result};
use craftport_common::Language;
use craftport_minecraft::{
    AssetIndex, DownloadSource, ProjectType, VERSION_MANIFEST_URL, VersionEntry, VersionManifest,
    VersionMetadata, VersionType, download::DownloadTask, version::VersionPatch,
};
use serde::{Deserialize, Serialize};
use tracing::{error, info, warn};
use walkdir::WalkDir;

const CONFIG_NAME: &str = "craftport.toml";
const ABNORMAL_MARK: &str = ".abnormal";
pub const INSTALL_MARK: &str = ".installing";
pub const FORBIDDEN_CHARS: &[char] = &['/', '\\', '<', '>', ':', '"', '|', '?', '*', '\0'];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModLoader {
    #[default]
    Vanilla,
    Fabric,
    Quilt,
    Forge,
    NeoForge,
}

impl ModLoader {
    pub fn label(&self) -> &'static str {
        match self {
            ModLoader::Vanilla => "Vanilla",
            ModLoader::Fabric => "Fabric",
            ModLoader::Quilt => "Quilt",
            ModLoader::Forge => "Forge",
            ModLoader::NeoForge => "NeoForge",
        }
    }
    pub const fn as_modrinth_loader(self) -> Option<&'static str> {
        match self {
            Self::Vanilla => None,
            Self::Fabric => Some("fabric"),
            Self::Quilt => Some("quilt"),
            Self::Forge => Some("forge"),
            Self::NeoForge => Some("neoforge"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct InstanceConfig {
    /// Unique directory identifier for the instance (prevent path traversal)
    pub id: String,
    /// Display name of the instance
    pub name: String,
    /// Minecraft version name (e.g., 1.21)
    pub game_version: String,
    /// Whether instance-specific settings are enabled
    #[serde(default)]
    pub custom_settings: bool,
    /// Type of mod loader
    #[serde(default)]
    pub mod_loader: ModLoader,
    /// Version of the mod loader; None if vanilla
    #[serde(default)]
    pub mod_loader_version: Option<String>,
    /// Instance-level Java executable path; falls back to the global configuration if absent.
    #[serde(
        default,
        deserialize_with = "crate::java::deserialize_optional_java_path"
    )]
    pub java: Option<PathBuf>,
    /// Instance-level minimum memory; falls back to the global configuration if absent
    #[serde(default)]
    pub min_memory_mb: Option<u32>,
    /// Instance-level maximum memory; falls back to the global configuration if absent
    #[serde(default)]
    pub max_memory_mb: Option<u32>,
    /// Additional JVM arguments
    #[serde(default)]
    pub extra_jvm_args: Vec<String>,
    /// Timestamp when the instance was created
    #[serde(default)]
    pub created_at: u64,
    /// Timestamp of the last launch
    #[serde(default)]
    pub last_play_at: u64,
    #[serde(default)]
    pub prefer_native_wayland: Option<bool>,
    #[serde(default)]
    pub use_discrete_gpu: Option<bool>,
    #[serde(default)]
    pub env_vars: BTreeMap<String, String>,
    #[serde(default)]
    pub fullscreen: Option<bool>,
    #[serde(default)]
    pub auto_game_language: Option<bool>,
    #[serde(default)]
    pub auto_memory: Option<bool>,
    #[serde(default)]
    pub version_type: Option<VersionType>,
    /// Skip game file/asset integrity checks before launching
    #[serde(default)]
    pub skip_integrity_check: bool,
    /// Skip Java version compatibility checks when selecting a runtime
    #[serde(default)]
    pub skip_java_compatibility_check: bool,
    #[serde(default)]
    pub use_system_native_libs: Option<bool>,
    #[serde(default)]
    pub use_system_allocator: Option<bool>,

    /// Exclude Mojang's default LWJGL libraries from classpath and native extraction
    #[serde(default)]
    pub disable_default_lwjgl: bool,
    /// Custom classpath prefix prepended before the generated classpath
    #[serde(default)]
    pub custom_classpath: Option<String>,
    /// Custom LWJGL native library directory passed via `-Dorg.lwjgl.librarypath`
    #[serde(default)]
    pub custom_lwjgl_library_path: Option<String>,
}

impl InstanceConfig {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        game_version: impl Into<String>,
    ) -> Result<Self> {
        let id = id.into();

        Self::validate_instance_id(&id)?;

        Ok(Self {
            id,
            name: name.into(),
            game_version: game_version.into(),
            created_at: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
            ..Default::default()
        })
    }

    /// Use an instance override only when instance-specific settings are enabled.
    pub(crate) fn effective_setting<T: Copy>(&self, local: Option<T>, global: T) -> T {
        if self.custom_settings {
            local.unwrap_or(global)
        } else {
            global
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        info!("Loading instance config from {}", path.display());

        let content = fs::read_to_string(path).map_err(|source| CoreError::Io {
            path: path.to_path_buf(),
            source,
        })?;

        let config = toml::from_str(&content)?;

        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let content = toml::to_string_pretty(self)?;

        craftport_common::fs::write_atomic(path, content.as_bytes()).map_err(|source| {
            CoreError::Io {
                path: path.to_path_buf(),
                source,
            }
        })?;

        info!("Instance config saved to {}", path.display());
        Ok(())
    }

    pub fn validate_instance_id(id: &str) -> Result<()> {
        if id.trim().is_empty() {
            return Err(CoreError::InvalidInstanceId {
                id: id.to_string(),
                reason: "Instance ID cannot be empty".to_string(),
            });
        }

        if id != id.trim() {
            return Err(CoreError::InvalidInstanceId {
                id: id.to_string(),
                reason: "Instance ID cannot have leading or trailing whitespace".to_string(),
            });
        }

        if id == "." || id == ".." {
            return Err(CoreError::InvalidInstanceId {
                id: id.to_string(),
                reason: "Instance ID cannot be '.' or '..'".to_string(),
            });
        }

        if id
            .chars()
            .any(|c| FORBIDDEN_CHARS.contains(&c) || c.is_control())
        {
            return Err(CoreError::InvalidInstanceId {
                id: id.to_string(),
                reason: "Instance ID contains invalid path characters".to_string(),
            });
        }

        let mut components = Path::new(id).components();
        match (components.next(), components.next()) {
            (Some(std::path::Component::Normal(_)), None) => Ok(()),
            _ => Err(CoreError::InvalidInstanceId {
                id: id.to_string(),
                reason: "Instance ID must be a single normal directory name".to_string(),
            }),
        }
    }

    /// Removes characters forbidden in an instance ID and trims surrounding whitespace.
    /// Returns an empty string if the sanitized result is still not a valid instance ID
    pub fn sanitize_instance_id(raw: &str) -> String {
        let cleaned: String = raw
            .chars()
            .filter(|c| !FORBIDDEN_CHARS.contains(c) && !c.is_control())
            .collect();

        let trimmed = cleaned.trim();

        if Self::validate_instance_id(trimmed).is_ok() {
            trimmed.to_string()
        } else {
            String::new()
        }
    }
}

#[derive(Debug, Clone)]
pub struct Instance {
    /// The root directory of this instance (e.g., <versions_dir>/<id>).
    pub dir: PathBuf,
    pub config: InstanceConfig,
}

impl Instance {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        game_version: impl Into<String>,
        version_dir: &Path,
    ) -> Result<Self> {
        let config = InstanceConfig::new(id, name, game_version)?;

        Ok(Self {
            dir: version_dir.join(&config.id),
            config,
        })
    }

    pub fn from_config(config: InstanceConfig, version_dir: &Path) -> Self {
        Self {
            dir: version_dir.join(&config.id),
            config,
        }
    }

    pub fn load_from_dir(instance_dir: &Path) -> Result<Self> {
        let config_path = instance_dir.join(CONFIG_NAME);
        let config = InstanceConfig::load(&config_path)?;

        Ok(Self {
            dir: instance_dir.to_path_buf(),
            config,
        })
    }

    pub fn save_config(&self) -> Result<()> {
        self.config.save(&self.config_file())
    }

    pub fn game_dir(&self) -> &Path {
        &self.dir
    }

    pub fn config_file(&self) -> PathBuf {
        self.dir.join(CONFIG_NAME)
    }

    pub fn client_jar(&self) -> PathBuf {
        self.dir.join(format!("{}.jar", self.config.id))
    }

    pub fn version_json(&self) -> PathBuf {
        self.dir.join(format!("{}.json", self.config.id))
    }

    pub fn natives_dir(&self) -> PathBuf {
        self.dir.join(format!(
            "natives-{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
    }

    pub fn saves_dir(&self) -> PathBuf {
        self.dir.join("saves")
    }

    pub fn mods_dir(&self) -> PathBuf {
        self.dir.join("mods")
    }

    pub fn resourcepacks_dir(&self) -> PathBuf {
        self.dir.join("resourcepacks")
    }

    pub fn shaderpacks_dir(&self) -> PathBuf {
        self.dir.join("shaderpacks")
    }

    pub fn schematics_dir(&self) -> PathBuf {
        self.dir.join("schematics")
    }

    pub fn screenshots_dir(&self) -> PathBuf {
        self.dir.join("screenshots")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.dir.join("logs")
    }

    pub fn id(&self) -> &str {
        &self.config.id
    }

    pub fn loader_json(&self) -> PathBuf {
        self.dir.join("loader.json")
    }

    pub fn install_mark_path(&self) -> PathBuf {
        self.dir.join(INSTALL_MARK)
    }

    pub fn mark_installing(&self) -> Result<()> {
        let mark = self.install_mark_path();
        fs::File::create(&mark).map_err(|source| CoreError::Io { path: mark, source })?;
        Ok(())
    }

    pub fn clear_installing(&self) -> Result<()> {
        let install_mark = self.install_mark_path();

        match fs::remove_file(&install_mark) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(CoreError::Io {
                path: install_mark,
                source: e,
            }),
        }
    }

    pub fn has_install_mark(&self) -> bool {
        fs::exists(self.install_mark_path()).unwrap_or(false)
    }

    pub fn discover_all(versions_dir: &Path, cleanup: bool) -> Result<Vec<Self>> {
        let mut instances = Vec::new();

        if !versions_dir.exists() {
            return Ok(instances);
        }

        let read_dir = fs::read_dir(versions_dir).map_err(|source| CoreError::Io {
            path: versions_dir.to_path_buf(),
            source,
        })?;

        for entry in read_dir {
            let entry = entry.map_err(|source| CoreError::Io {
                path: versions_dir.to_path_buf(),
                source,
            })?;

            let path = entry.path();

            if !path.is_dir() {
                continue;
            }

            // Clean up the directory where the download failed
            if cleanup && path.join(INSTALL_MARK).exists() {
                if let Err(err) = fs::remove_dir_all(&path) {
                    error!("Failed to cleanup dir {}: {err}", path.display());
                }
                continue;
            }

            let config = path.join(CONFIG_NAME);
            if !config.exists() {
                continue;
            }

            if let Ok(instance) = Instance::load_from_dir(&path) {
                instances.push(instance);
            }
        }

        instances.sort_by_key(|a| std::cmp::Reverse(a.config.last_play_at));

        Ok(instances)
    }

    pub fn delete(&self) -> Result<()> {
        // If the directory does not exist, return directly.
        if !self.dir.exists() {
            return Ok(());
        }

        fs::remove_dir_all(&self.dir).map_err(|source| CoreError::Io {
            path: self.dir.clone(),
            source,
        })
    }

    pub fn update_last_play(&mut self) -> Result<()> {
        self.config.last_play_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        self.save_config()?;
        Ok(())
    }

    /// Get the metadata for the current instance version.
    pub async fn fetch_metadata(
        &self,
        client: &reqwest::Client,
        entry: &VersionEntry,
        dirs: &LauncherDirs,
        download_source: DownloadSource,
    ) -> Result<VersionMetadata> {
        Ok(VersionMetadata::fetch_and_verify(
            client,
            entry,
            self.id(),
            &dirs.versions_dir(),
            download_source,
        )
        .await?)
    }

    /// Get the download tasks required for the current instance version.
    pub fn download_tasks(
        &self,
        metadata: &VersionMetadata,
        asset_index: &AssetIndex,
        dirs: &LauncherDirs,
    ) -> Vec<DownloadTask> {
        let mut tasks = Vec::new();
        tasks.push(metadata.client_download_task(self.id(), &dirs.versions_dir()));
        tasks.extend(metadata.library_download_tasks(&dirs.libraries_dir()));
        tasks.extend(asset_index.asset_download_tasks(&dirs.assets_dir()));
        tasks
    }

    /// Map resource files and extract native libraries.
    pub fn prepare_runtime(
        &self,
        metadata: &VersionMetadata,
        asset_index: Option<&AssetIndex>,
        dirs: &LauncherDirs,
    ) -> Result<()> {
        if let Some(asset_index) = asset_index {
            asset_index.reconstruct_legacy_assets(
                &metadata.asset_index.id,
                &dirs.assets_dir(),
                self.game_dir(),
            )?;
        }

        if self.natives_dir().exists() {
            // Delete the previous natives folder to prevent dynamic library conflicts that could cause the game to crash.
            let _ = fs::remove_dir_all(self.natives_dir());
        }

        fs::create_dir_all(self.natives_dir()).map_err(|source| CoreError::Io {
            path: self.natives_dir(),
            source,
        })?;

        metadata.extract_natives(
            &dirs.libraries_dir(),
            &self.natives_dir(),
            self.config.disable_default_lwjgl,
        )?;

        // Clear the abnormal mark.
        self.clear_game_abnormal();

        Ok(())
    }

    pub fn exist(&self) -> bool {
        if !self.dir.exists() {
            return false;
        }

        if !self.config_file().exists() {
            return false;
        }

        true
    }

    /// Apply `loader.json` patch onto vanilla metadata if present.
    fn apply_loader_patch(&self, metadata: &mut VersionMetadata) -> Result<()> {
        let loader_path = self.loader_json();
        if loader_path.exists() {
            let loader_content =
                fs::read_to_string(&loader_path).map_err(|source| CoreError::Io {
                    path: loader_path,
                    source,
                })?;
            let patch: VersionPatch = serde_json::from_str(&loader_content)?;
            metadata.apply_patch(patch);
        } else if self.config.mod_loader != ModLoader::Vanilla {
            warn!(
                "Instance {} mod loader is {}, but loader.json does not exist",
                self.id(),
                self.config.mod_loader.label()
            );
        }
        Ok(())
    }

    /// Load the cached version metadata from `<id>.json`.
    /// Automatically load loader.json and patch metadata
    pub fn load_metadata(&self) -> Result<VersionMetadata> {
        let path = self.version_json();
        let content = fs::read_to_string(&path).map_err(|source| CoreError::Io { path, source })?;
        let mut metadata: VersionMetadata = serde_json::from_str(&content)?;

        self.apply_loader_patch(&mut metadata)?;

        Ok(metadata)
    }

    /// Best-effort refresh vanilla `<id>.json` against the latest version manifest before launching.
    /// Falls back to the local cached `<id>.json` on network error or unknown version.
    pub async fn refresh_and_load_metadata(
        &self,
        client: &reqwest::Client,
        dirs: &LauncherDirs,
        download_source: DownloadSource,
    ) -> Result<VersionMetadata> {
        self.refresh_and_load_metadata_from_url(client, VERSION_MANIFEST_URL, dirs, download_source)
            .await
    }

    pub async fn refresh_and_load_metadata_from_url(
        &self,
        client: &reqwest::Client,
        manifest_url: &str,
        dirs: &LauncherDirs,
        download_source: DownloadSource,
    ) -> Result<VersionMetadata> {
        let result = async {
            let manifest = VersionManifest::fetch_with_cache(
                client,
                manifest_url,
                dirs.cache_dir(),
                download_source,
                false,
            )
            .await?;

            let Some(entry) = manifest.find_version(&self.config.game_version) else {
                warn!(
                    "Game version '{}' not found in version manifest, using local metadata",
                    self.config.game_version
                );
                return Ok(None);
            };

            // Check SHA-1 first and skip the network request if unchanged
            let metadata = self
                .fetch_metadata(client, entry, dirs, download_source)
                .await?;
            Ok::<_, CoreError>(Some(metadata))
        }
        .await;

        match result {
            Ok(Some(mut metadata)) => {
                self.apply_loader_patch(&mut metadata)?;
                Ok(metadata)
            }
            Ok(None) => self.load_metadata(),
            Err(err) => {
                warn!(
                    "Failed to refresh metadata for '{}', falling back to local cache: {err}",
                    self.id()
                );
                self.load_metadata()
            }
        }
    }

    pub fn mark_game_abnormal(&self) {
        let file_path = self.game_dir().join(ABNORMAL_MARK);
        if let Err(err) = File::create(file_path) {
            warn!("Failed to mark game as abnormal: {err}");
        }
    }

    pub fn clear_game_abnormal(&self) {
        let file_path = self.game_dir().join(ABNORMAL_MARK);
        if file_path.exists()
            && let Err(err) = fs::remove_file(file_path)
        {
            warn!("Failed to clear abnormal mark: {err}");
        }
    }

    /// Check game integrity by filtering download tasks.
    /// By default, only check whether files exist and whether their sizes match.
    /// If the game crashes, perform a full SHA1 check.
    pub fn check_integrity(&self, tasks: Vec<DownloadTask>) -> Vec<DownloadTask> {
        if self.config.skip_integrity_check {
            return Vec::new();
        }

        let abnormal_mark = self.game_dir().join(ABNORMAL_MARK);
        if abnormal_mark.exists() {
            return tasks;
        }

        tasks
            .into_iter()
            .filter(|task| match fs::metadata(&task.destination) {
                Ok(meta) => {
                    // The mod loader may not have a size field
                    // For example, fabric-loader does not provide size
                    if task.size == 0 {
                        meta.len() == 0
                    } else {
                        meta.len() != task.size
                    }
                }
                Err(_) => true,
            })
            .collect()
    }

    pub fn asset_dir(&self, project_type: craftport_minecraft::ProjectType) -> Option<PathBuf> {
        match project_type {
            ProjectType::Mod => Some(self.mods_dir()),
            ProjectType::ResourcePack => Some(self.resourcepacks_dir()),
            ProjectType::Shader => Some(self.shaderpacks_dir()),
            ProjectType::Modpack => None, // Modpack is to create a new instance
        }
    }

    pub fn has_options_file(&self) -> bool {
        let game_dir = self.game_dir();
        if game_dir.join("options.txt").exists() {
            return true;
        }

        let config_dir = game_dir.join("config");
        WalkDir::new(config_dir)
            .max_depth(2)
            .into_iter()
            .filter_map(|entry| entry.ok())
            .any(|entry| entry.file_type().is_file() && entry.file_name() == "options.txt")
    }

    /// Automatically set the game language. If options exist, they will not be automatically set.
    pub fn ensure_language(&self, language: Language, asset_index: &AssetIndex) {
        if self.has_options_file() {
            return;
        }
        let Some(base_code) = language.to_mojang_code() else {
            return;
        };
        let Some(mc_lang) = asset_index.resolve_language(&base_code) else {
            return;
        };

        if let Err(err) = fs::create_dir_all(self.game_dir()) {
            warn!("Failed to create game directory for options.txt: {err}");
            return;
        }

        let options_path = self.game_dir().join("options.txt");

        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&options_path)
            .and_then(|mut f| io::Write::write_all(&mut f, format!("lang:{mc_lang}\n").as_bytes()))
        {
            Ok(()) => info!(
                "Initialized game language to '{mc_lang}' in {}",
                options_path.display()
            ),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => warn!(
                "Failed to write default game language to {}: {err}",
                options_path.display()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use craftport_common::fs::TempDirGuard;
    use craftport_common::hash::sha1_hex;

    use super::*;

    #[test]
    fn test_validate_instance_id_valid() {
        assert!(InstanceConfig::validate_instance_id("vanilla-1.21").is_ok());
        assert!(InstanceConfig::validate_instance_id("my_instance").is_ok());
        assert!(InstanceConfig::validate_instance_id("1.20.4-fabric").is_ok());
        assert!(InstanceConfig::validate_instance_id("modpack.v1").is_ok());
        assert!(InstanceConfig::validate_instance_id("NormalName123").is_ok());
    }

    #[test]
    fn test_validate_instance_id_invalid() {
        assert!(InstanceConfig::validate_instance_id("").is_err());
        assert!(InstanceConfig::validate_instance_id("   ").is_err());
        assert!(InstanceConfig::validate_instance_id(" leading").is_err());
        assert!(InstanceConfig::validate_instance_id("trailing ").is_err());
        assert!(InstanceConfig::validate_instance_id(".").is_err());
        assert!(InstanceConfig::validate_instance_id("..").is_err());
        assert!(InstanceConfig::validate_instance_id("foo/bar").is_err());
        assert!(InstanceConfig::validate_instance_id("foo\\bar").is_err());
        assert!(InstanceConfig::validate_instance_id("foo:bar").is_err());
        assert!(InstanceConfig::validate_instance_id("foo*bar").is_err());
        assert!(InstanceConfig::validate_instance_id("foo?bar").is_err());
        assert!(InstanceConfig::validate_instance_id("foo\"bar").is_err());
        assert!(InstanceConfig::validate_instance_id("foo<bar").is_err());
        assert!(InstanceConfig::validate_instance_id("foo>bar").is_err());
        assert!(InstanceConfig::validate_instance_id("foo|bar").is_err());
        assert!(InstanceConfig::validate_instance_id("foo\0bar").is_err());
        assert!(InstanceConfig::validate_instance_id("foo\nbar").is_err());
    }

    #[test]
    fn test_sanitize_instance_id() {
        // Valid names are preserved
        assert_eq!(
            InstanceConfig::sanitize_instance_id("Fabulously Optimized"),
            "Fabulously Optimized"
        );
        assert_eq!(
            InstanceConfig::sanitize_instance_id("1.20.1-fabric_pack"),
            "1.20.1-fabric_pack"
        );

        // Surrounding whitespace is trimmed (including whitespace exposed after removing forbidden chars)
        assert_eq!(
            InstanceConfig::sanitize_instance_id("  My Pack  "),
            "My Pack"
        );
        assert_eq!(
            InstanceConfig::sanitize_instance_id(" / : My Pack * ? "),
            "My Pack"
        );

        // Forbidden characters and control characters are stripped
        assert_eq!(
            InstanceConfig::sanitize_instance_id("Pack/\\<>:\"|?*\0\n\t\x07v1"),
            "Packv1"
        );

        // Inputs that remain invalid after sanitization return an empty string
        assert_eq!(InstanceConfig::sanitize_instance_id(""), "");
        assert_eq!(InstanceConfig::sanitize_instance_id("   "), "");
        assert_eq!(InstanceConfig::sanitize_instance_id("/*?<>|\"\\:\0\n"), "");
        assert_eq!(InstanceConfig::sanitize_instance_id("."), "");
        assert_eq!(InstanceConfig::sanitize_instance_id(".."), "");
        assert_eq!(InstanceConfig::sanitize_instance_id(" .? "), "");
        assert_eq!(InstanceConfig::sanitize_instance_id("*..*"), "");
    }

    #[test]
    fn test_mod_loader_serde_and_default() {
        assert_eq!(ModLoader::default(), ModLoader::Vanilla);

        #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
        struct Wrapper {
            loader: ModLoader,
        }

        let loaders = [
            (ModLoader::Vanilla, "loader = \"vanilla\"\n"),
            (ModLoader::Fabric, "loader = \"fabric\"\n"),
            (ModLoader::Quilt, "loader = \"quilt\"\n"),
            (ModLoader::Forge, "loader = \"forge\"\n"),
            (ModLoader::NeoForge, "loader = \"neoforge\"\n"),
        ];

        for (loader, expected_toml) in loaders {
            let wrapped = Wrapper { loader };
            let serialized = toml::to_string(&wrapped).expect("failed to serialize ModLoader");
            assert_eq!(serialized, expected_toml);

            let deserialized: Wrapper =
                toml::from_str(&serialized).expect("failed to deserialize ModLoader");
            assert_eq!(deserialized, wrapped);
        }

        let invalid_toml = "loader = \"unknown_loader\"\n";
        assert!(toml::from_str::<Wrapper>(invalid_toml).is_err());
    }

    #[test]
    fn test_instance_config_new_and_defaults() {
        let config = InstanceConfig::new("test-inst", "Test Instance", "1.21")
            .expect("should create instance config");
        assert_eq!(config.id, "test-inst");
        assert_eq!(config.name, "Test Instance");
        assert_eq!(config.game_version, "1.21");
        assert!(!config.custom_settings);
        assert_eq!(config.mod_loader, ModLoader::Vanilla);
        assert_eq!(config.mod_loader_version, None);
        assert_eq!(config.java, None);
        assert_eq!(config.min_memory_mb, None);
        assert_eq!(config.max_memory_mb, None);
        assert!(config.extra_jvm_args.is_empty());
        assert!(config.created_at > 0);
        assert_eq!(config.last_play_at, 0);
        assert_eq!(config.prefer_native_wayland, None);
        assert_eq!(config.use_discrete_gpu, None);
        assert!(config.env_vars.is_empty());
        assert_eq!(config.version_type, None);
        assert_eq!(config.use_system_native_libs, None);
        assert_eq!(config.use_system_allocator, None);
        assert!(!config.disable_default_lwjgl);
        assert_eq!(config.custom_classpath, None);
        assert_eq!(config.custom_lwjgl_library_path, None);

        let err = InstanceConfig::new("../invalid", "Invalid", "1.21");
        assert!(matches!(err, Err(CoreError::InvalidInstanceId { .. })));
    }

    #[test]
    fn test_instance_config_java_path_toml_serde_and_legacy_compat() {
        // New path-only format roundtrips as a string.
        let mut config = InstanceConfig::new("java-inst", "Java Instance", "1.21.4")
            .expect("should create config");
        config.java = Some(PathBuf::from("/usr/lib/jvm/java-21/bin/java"));

        let serialized = toml::to_string_pretty(&config).expect("should serialize config");
        assert!(serialized.contains("java = \"/usr/lib/jvm/java-21/bin/java\""));
        assert!(!serialized.contains("[java]"));

        let deserialized: InstanceConfig =
            toml::from_str(&serialized).expect("should deserialize config");
        assert_eq!(
            deserialized.java,
            Some(PathBuf::from("/usr/lib/jvm/java-21/bin/java"))
        );

        // Missing `java` field defaults to None.
        let without_java = r#"
id = "no-java-inst"
name = "No Java"
game_version = "1.21.4"
"#;
        let parsed_none: InstanceConfig =
            toml::from_str(without_java).expect("config without java should parse");
        assert_eq!(parsed_none.java, None);

        // Legacy `[java]` table with full JavaInstallation fields extracts only `path`.
        let legacy_toml = r#"
id = "legacy-java-inst"
name = "Legacy Java"
game_version = "1.21.4"
custom_settings = true

[java]
path = "/opt/jdk21/bin/java"
source = "imported"

[java.info]
version = "21.0.5"
major_version = 21
vendor = "Eclipse Adoptium"
is_64bit = true
"#;
        let legacy: InstanceConfig =
            toml::from_str(legacy_toml).expect("legacy java table should parse");
        assert_eq!(legacy.java, Some(PathBuf::from("/opt/jdk21/bin/java")));

        // Re-serializing upgrades legacy table to the string path format.
        let upgraded = toml::to_string_pretty(&legacy).expect("should serialize upgraded config");
        assert!(upgraded.contains("java = \"/opt/jdk21/bin/java\""));
        assert!(!upgraded.contains("[java]"));
    }

    #[test]
    fn test_instance_config_version_type_toml_serde() {
        for version_type in [
            None,
            Some(VersionType::Release),
            Some(VersionType::Snapshot),
            Some(VersionType::OldBeta),
            Some(VersionType::OldAlpha),
        ] {
            let mut config = InstanceConfig::new("vt-inst", "Version Type Instance", "1.21.1")
                .expect("should create config");
            config.version_type = version_type;

            let serialized = toml::to_string_pretty(&config).expect("should serialize config");
            let deserialized: InstanceConfig =
                toml::from_str(&serialized).expect("should deserialize config");
            assert_eq!(deserialized.version_type, version_type);
        }

        // Legacy configs without `version_type` should default to `None`.
        let legacy_toml = r#"
id = "legacy-inst"
name = "Legacy Instance"
game_version = "1.20.1"
"#;
        let legacy: InstanceConfig =
            toml::from_str(legacy_toml).expect("legacy config without version_type should parse");
        assert_eq!(legacy.version_type, None);

        // Unknown `version_type` values should be rejected.
        let invalid_toml = r#"
id = "bad-inst"
name = "Bad Instance"
game_version = "1.20.1"
version_type = "invalid"
"#;
        assert!(toml::from_str::<InstanceConfig>(invalid_toml).is_err());
    }

    #[test]
    fn test_instance_config_use_system_native_libs_toml_serde() {
        for value in [None, Some(true), Some(false)] {
            let mut config = InstanceConfig::new("native-inst", "Native Instance", "1.21.4")
                .expect("should create config");
            config.use_system_native_libs = value;

            let serialized = toml::to_string_pretty(&config).expect("should serialize config");
            let deserialized: InstanceConfig =
                toml::from_str(&serialized).expect("should deserialize config");
            assert_eq!(deserialized.use_system_native_libs, value);
        }

        // Legacy configs without `use_system_native_libs` should default to `None`.
        let legacy_toml = r#"
id = "legacy-inst"
name = "Legacy Instance"
game_version = "1.20.1"
"#;
        let legacy: InstanceConfig = toml::from_str(legacy_toml)
            .expect("legacy config without use_system_native_libs should parse");
        assert_eq!(legacy.use_system_native_libs, None);
    }

    #[test]
    fn test_instance_config_use_system_allocator_toml_serde() {
        for value in [None, Some(true), Some(false)] {
            let mut config = InstanceConfig::new("allocator-inst", "Allocator Instance", "1.21.4")
                .expect("should create config");
            config.use_system_allocator = value;

            let serialized = toml::to_string_pretty(&config).expect("should serialize config");
            let deserialized: InstanceConfig =
                toml::from_str(&serialized).expect("should deserialize config");
            assert_eq!(deserialized.use_system_allocator, value);
        }

        // Legacy configs without `use_system_allocator` should default to `None`.
        let legacy_toml = r#"
id = "legacy-inst"
name = "Legacy Instance"
game_version = "1.20.1"
"#;
        let legacy: InstanceConfig = toml::from_str(legacy_toml)
            .expect("legacy config without use_system_allocator should parse");
        assert_eq!(legacy.use_system_allocator, None);
    }

    #[test]
    fn test_instance_config_custom_lwjgl_and_classpath_toml_serde() {
        for (disable_default_lwjgl, custom_classpath, custom_lwjgl_library_path) in [
            (false, None, None),
            (
                true,
                Some("/opt/lwjgl/*:/opt/extra/a.jar".to_string()),
                Some("/opt/lwjgl/natives".to_string()),
            ),
            (true, None, Some("/usr/local/lib/lwjgl".to_string())),
            (false, Some("/custom/patch.jar".to_string()), None),
        ] {
            let mut config = InstanceConfig::new("lwjgl-inst", "LWJGL Instance", "1.21.4")
                .expect("should create config");
            config.disable_default_lwjgl = disable_default_lwjgl;
            config.custom_classpath = custom_classpath.clone();
            config.custom_lwjgl_library_path = custom_lwjgl_library_path.clone();

            let serialized = toml::to_string_pretty(&config).expect("should serialize config");
            let deserialized: InstanceConfig =
                toml::from_str(&serialized).expect("should deserialize config");
            assert_eq!(deserialized.disable_default_lwjgl, disable_default_lwjgl);
            assert_eq!(deserialized.custom_classpath, custom_classpath);
            assert_eq!(
                deserialized.custom_lwjgl_library_path,
                custom_lwjgl_library_path
            );
        }

        // Legacy configs without custom LWJGL/classpath fields should default cleanly.
        let legacy_toml = r#"
id = "legacy-inst"
name = "Legacy Instance"
game_version = "1.20.1"
"#;
        let legacy: InstanceConfig = toml::from_str(legacy_toml)
            .expect("legacy config without custom LWJGL/classpath fields should parse");
        assert!(!legacy.disable_default_lwjgl);
        assert_eq!(legacy.custom_classpath, None);
        assert_eq!(legacy.custom_lwjgl_library_path, None);
    }

    #[test]
    fn test_instance_config_save_and_load() {
        let temp = TempDirGuard::create_in_temp("save_load_config")
            .expect("failed to create temp test dir");
        let cfg_path = temp.path().join(CONFIG_NAME);

        let mut config = InstanceConfig::new("save-load-id", "Save Load Instance", "1.21.1")
            .expect("should create config");
        config.mod_loader = ModLoader::Fabric;
        config.mod_loader_version = Some("0.16.0".to_string());
        config.custom_settings = true;
        config.min_memory_mb = Some(2048);
        config.max_memory_mb = Some(8192);
        config.extra_jvm_args = vec!["-Xmx8G".to_string(), "-Dfoo=bar".to_string()];
        config.prefer_native_wayland = Some(true);
        config.use_discrete_gpu = Some(false);
        config
            .env_vars
            .insert("MESA_GL_VERSION_OVERRIDE".to_string(), "4.6".to_string());

        config.save(&cfg_path).expect("failed to save config");
        assert!(cfg_path.exists());

        let loaded = InstanceConfig::load(&cfg_path).expect("failed to load config");
        assert_eq!(loaded.id, "save-load-id");
        assert_eq!(loaded.name, "Save Load Instance");
        assert_eq!(loaded.game_version, "1.21.1");
        assert_eq!(loaded.mod_loader, ModLoader::Fabric);
        assert_eq!(loaded.mod_loader_version.as_deref(), Some("0.16.0"));
        assert!(loaded.custom_settings);
        assert_eq!(loaded.min_memory_mb, Some(2048));
        assert_eq!(loaded.max_memory_mb, Some(8192));
        assert_eq!(loaded.extra_jvm_args, vec!["-Xmx8G", "-Dfoo=bar"]);
        assert_eq!(loaded.prefer_native_wayland, Some(true));
        assert_eq!(loaded.use_discrete_gpu, Some(false));
        assert_eq!(
            loaded.env_vars,
            BTreeMap::from([("MESA_GL_VERSION_OVERRIDE".to_string(), "4.6".to_string())])
        );

        let non_existent = temp.path().join("missing.toml");
        assert!(matches!(
            InstanceConfig::load(&non_existent),
            Err(CoreError::Io { .. })
        ));
    }

    #[test]
    fn test_instance_new_and_from_config() {
        let base_dir = Path::new("/custom/versions");
        let instance = Instance::new("inst-1", "Instance One", "1.21", base_dir)
            .expect("should create instance");

        assert_eq!(instance.dir, base_dir.join("inst-1"));
        assert_eq!(instance.game_dir(), base_dir.join("inst-1"));
        assert_eq!(
            instance.config_file(),
            base_dir.join("inst-1").join(CONFIG_NAME)
        );
        assert_eq!(
            instance.client_jar(),
            base_dir.join("inst-1").join("inst-1.jar")
        );
        assert_eq!(
            instance.version_json(),
            base_dir.join("inst-1").join("inst-1.json")
        );
        assert_eq!(instance.saves_dir(), base_dir.join("inst-1").join("saves"));
        assert_eq!(instance.mods_dir(), base_dir.join("inst-1").join("mods"));
        assert_eq!(
            instance.resourcepacks_dir(),
            base_dir.join("inst-1").join("resourcepacks")
        );
        assert_eq!(
            instance.shaderpacks_dir(),
            base_dir.join("inst-1").join("shaderpacks")
        );
        assert_eq!(
            instance.schematics_dir(),
            base_dir.join("inst-1").join("schematics")
        );
        assert_eq!(
            instance.screenshots_dir(),
            base_dir.join("inst-1").join("screenshots")
        );
        assert_eq!(instance.logs_dir(), base_dir.join("inst-1").join("logs"));
        let expected_natives = format!(
            "natives-{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        assert_eq!(
            instance.natives_dir(),
            base_dir.join("inst-1").join(expected_natives)
        );

        let from_cfg = Instance::from_config(instance.config.clone(), base_dir);
        assert_eq!(from_cfg.dir, instance.dir);
        assert_eq!(from_cfg.config.id, instance.config.id);
    }

    #[test]
    fn test_instance_load_from_dir_and_save() {
        let temp = TempDirGuard::create_in_temp("instance_load_save")
            .expect("failed to create temp test dir");
        let version_dir = temp.path();

        let instance = Instance::new("my_inst", "My Instance", "1.21", version_dir)
            .expect("should create instance");
        instance.save_config().expect("should save instance config");

        let loaded = Instance::load_from_dir(&instance.dir).expect("should load from dir");
        assert_eq!(loaded.dir, instance.dir);
        assert_eq!(loaded.config.id, "my_inst");
        assert_eq!(loaded.config.name, "My Instance");
        assert_eq!(loaded.client_jar(), instance.dir.join("my_inst.jar"));
        assert_eq!(loaded.version_json(), instance.dir.join("my_inst.json"));
    }

    #[test]
    fn test_instance_renamed_folder_compatibility() {
        let temp =
            TempDirGuard::create_in_temp("renamed_folder").expect("failed to create temp test dir");
        let original_dir = temp.path().join("original_folder_name");

        let config = InstanceConfig::new("fabric-1.21", "Renamed Test Instance", "1.21")
            .expect("should create config");
        let instance = Instance {
            dir: original_dir.clone(),
            config,
        };
        instance
            .save_config()
            .expect("should save config in original dir");

        let renamed_dir = temp.path().join("player_renamed_pack");
        fs::rename(&original_dir, &renamed_dir).expect("should rename directory");

        let loaded = Instance::load_from_dir(&renamed_dir)
            .expect("should load successfully from renamed folder");
        assert_eq!(loaded.dir, renamed_dir);
        assert_eq!(loaded.config.id, "fabric-1.21");
        assert_eq!(loaded.client_jar(), renamed_dir.join("fabric-1.21.jar"));
        assert_eq!(loaded.version_json(), renamed_dir.join("fabric-1.21.json"));
        assert_eq!(loaded.saves_dir(), renamed_dir.join("saves"));
    }

    fn save_test_instance(
        id: &str,
        name: &str,
        game_version: &str,
        version_dir: &Path,
    ) -> Instance {
        let instance =
            Instance::new(id, name, game_version, version_dir).expect("should create instance");
        instance.save_config().expect("should save instance config");
        instance
    }

    #[test]
    fn test_instance_new_is_in_memory_until_saved() {
        let temp = TempDirGuard::create_in_temp("instance_in_memory")
            .expect("failed to create temp test dir");
        let version_dir = temp.path();

        let instance = Instance::new("inst_mem", "In-Memory Instance", "1.21.1", version_dir)
            .expect("should construct instance in memory");
        assert_eq!(instance.id(), "inst_mem");
        assert!(!instance.dir.exists());
        assert!(!instance.config_file().exists());
        assert!(
            Instance::discover_all(version_dir, false)
                .expect("discover_all should succeed")
                .is_empty()
        );

        instance
            .save_config()
            .expect("should save instance config to disk");
        assert!(instance.dir.exists());
        assert!(instance.config_file().exists());

        let loaded =
            Instance::load_from_dir(&instance.dir).expect("should load saved instance from disk");
        assert_eq!(loaded.id(), "inst_mem");
        assert_eq!(loaded.config.name, "In-Memory Instance");
        assert_eq!(loaded.config.game_version, "1.21.1");
    }

    #[test]
    fn test_instance_install_mark_lifecycle() {
        let temp = TempDirGuard::create_in_temp("instance_install_mark")
            .expect("failed to create temp test dir");
        let version_dir = temp.path();

        let instance = Instance::new("install_inst", "Install Test", "1.21.1", version_dir)
            .expect("should construct instance");
        assert!(!instance.has_install_mark());

        // Clearing when neither directory nor marker exists should be a no-op
        instance
            .clear_installing()
            .expect("clearing absent install mark should succeed");

        fs::create_dir_all(&instance.dir).expect("failed to create instance dir");
        instance
            .mark_installing()
            .expect("should create install mark");
        assert!(instance.has_install_mark());
        assert!(instance.install_mark_path().exists());

        instance
            .clear_installing()
            .expect("should remove install mark");
        assert!(!instance.has_install_mark());
        assert!(!instance.install_mark_path().exists());

        // Clearing again when absent should remain a no-op
        instance
            .clear_installing()
            .expect("clearing missing install mark again should succeed");
    }

    #[test]
    fn test_instance_discover_all_install_cleanup() {
        let temp = TempDirGuard::create_in_temp("instance_discover_cleanup")
            .expect("failed to create temp test dir");
        let version_dir = temp.path();

        let ready = save_test_instance("ready_inst", "Ready Instance", "1.21.1", version_dir);

        let partial = Instance::new("partial_inst", "Partial Instance", "1.21.1", version_dir)
            .expect("should construct partial instance");
        fs::create_dir_all(&partial.dir).expect("failed to create partial dir");
        partial
            .mark_installing()
            .expect("should mark partial instance as installing");
        fs::write(partial.version_json(), b"{}").expect("failed to write partial artifact");

        // cleanup = false leaves in-progress directories untouched while excluding them from results
        let without_cleanup =
            Instance::discover_all(version_dir, false).expect("discover_all should succeed");
        assert_eq!(without_cleanup.len(), 1);
        assert_eq!(without_cleanup[0].id(), ready.id());
        assert!(partial.dir.exists());

        // cleanup = true removes directories marked as installing while keeping complete instances
        let with_cleanup =
            Instance::discover_all(version_dir, true).expect("discover_all should succeed");
        assert_eq!(with_cleanup.len(), 1);
        assert_eq!(with_cleanup[0].id(), ready.id());
        assert!(!partial.dir.exists());
        assert!(ready.dir.exists());
    }

    #[test]
    fn test_instance_discover_all() {
        let temp = TempDirGuard::create_in_temp("instance_discover")
            .expect("failed to create temp test dir");
        let non_existent = temp.path().join("non_existent_versions");

        let empty = Instance::discover_all(&non_existent, false)
            .expect("non-existent dir should return empty");
        assert!(empty.is_empty());

        let version_dir = temp.path().join("versions");
        fs::create_dir_all(&version_dir).expect("failed to create versions dir");

        // Regular file in versions_dir should be ignored
        fs::write(version_dir.join("README.txt"), b"ignore me").expect("failed to write file");

        // Directory without craftport.toml should be ignored
        fs::create_dir_all(version_dir.join("unconfigured_dir"))
            .expect("failed to create unconfigured dir");

        // Directory with corrupted craftport.toml should be skipped gracefully
        let broken_dir = version_dir.join("broken_inst");
        fs::create_dir_all(&broken_dir).expect("failed to create broken dir");
        fs::write(broken_dir.join(CONFIG_NAME), b"invalid = [toml")
            .expect("failed to write broken config");

        // Valid instances with different last_play_at timestamps
        let mut inst_older = Instance::new("older_inst", "Older", "1.20.1", &version_dir)
            .expect("failed to create older_inst");
        inst_older.config.last_play_at = 100;
        inst_older
            .save_config()
            .expect("failed to save older_inst config");

        let mut inst_newer = Instance::new("newer_inst", "Newer", "1.21.1", &version_dir)
            .expect("failed to create newer_inst");
        inst_newer.config.last_play_at = 500;
        inst_newer
            .save_config()
            .expect("failed to save newer_inst config");

        let discovered =
            Instance::discover_all(&version_dir, false).expect("discover_all should succeed");
        assert_eq!(discovered.len(), 2);
        assert_eq!(discovered[0].id(), "newer_inst");
        assert_eq!(discovered[1].id(), "older_inst");
    }

    #[test]
    fn test_instance_delete() {
        let temp = TempDirGuard::create_in_temp("instance_delete")
            .expect("failed to create temp test dir");
        let version_dir = temp.path();

        let instance = save_test_instance("to_delete", "Delete Me", "1.21", version_dir);
        assert!(instance.dir.exists());

        instance.delete().expect("should delete existing instance");
        assert!(!instance.dir.exists());

        // Deleting again when directory does not exist should be a no-op
        instance
            .delete()
            .expect("deleting non-existent instance should succeed");
    }

    #[test]
    fn test_instance_update_last_play() {
        let temp = TempDirGuard::create_in_temp("instance_update_last_play")
            .expect("failed to create temp test dir");
        let version_dir = temp.path();

        let mut instance = save_test_instance("play_inst", "Play Instance", "1.21", version_dir);
        assert_eq!(instance.config.last_play_at, 0);

        instance
            .update_last_play()
            .expect("should update last_play_at");
        assert!(instance.config.last_play_at > 0);

        let reloaded =
            Instance::load_from_dir(&instance.dir).expect("should reload instance config");
        assert_eq!(reloaded.config.last_play_at, instance.config.last_play_at);
    }

    fn sample_version_metadata() -> VersionMetadata {
        use craftport_minecraft::{
            AssetIndexInfo, DownloadFile, Library, LibraryArtifact, LibraryDownloads,
            VersionDownloads, VersionType,
        };

        let lib = Library {
            name: "com.mojang:authlib:6.0.55".to_string(),
            downloads: Some(LibraryDownloads {
                artifact: Some(LibraryArtifact {
                    path: Some("com/mojang/authlib/6.0.55/authlib-6.0.55.jar".to_string()),
                    sha1: "1111222233334444555566667777888899990000".to_string(),
                    size: 1024,
                    url: "https://libraries.minecraft.net/authlib.jar".to_string(),
                }),
                classifiers: None,
            }),
            natives: None,
            rules: None,
            extract: None,
            url: None,
            sha1: None,
            size: None,
        };

        VersionMetadata {
            id: "1.21.1".to_string(),
            version_type: VersionType::Release,
            main_class: "net.minecraft.client.main.Main".to_string(),
            minecraft_arguments: None,
            arguments: None,
            assets: Some("17".to_string()),
            asset_index: AssetIndexInfo {
                id: "17".to_string(),
                sha1: "0123456789abcdef0123456789abcdef01234567".to_string(),
                size: 100,
                total_size: 200,
                url: "https://example.com/assets/17.json".to_string(),
            },
            downloads: VersionDownloads {
                client: DownloadFile {
                    sha1: "abcdef0123456789abcdef0123456789abcdef01".to_string(),
                    size: 4096,
                    url: "https://example.com/client.jar".to_string(),
                },
                server: None,
            },
            java_version: None,
            libraries: vec![lib],
        }
    }

    #[tokio::test]
    async fn test_instance_fetch_metadata_from_cache() {
        use craftport_minecraft::VersionType;

        let temp = TempDirGuard::create_in_temp("instance_fetch_metadata")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );

        let instance = save_test_instance("cached_inst", "Cached", "1.21.1", &dirs.versions_dir());

        let json_payload = r#"{
            "id": "1.21.1",
            "type": "release",
            "mainClass": "net.minecraft.client.main.Main",
            "assetIndex": {
                "id": "17",
                "sha1": "0123456789abcdef0123456789abcdef01234567",
                "size": 100,
                "totalSize": 200,
                "url": "https://example.com/assets/17.json"
            },
            "downloads": {
                "client": {
                    "sha1": "abcdef0123456789abcdef0123456789abcdef01",
                    "size": 4096,
                    "url": "https://example.com/client.jar"
                }
            },
            "libraries": []
        }"#;

        fs::write(instance.version_json(), json_payload).expect("failed to write cached metadata");
        let sha1 = sha1_hex(json_payload.as_bytes());

        let entry = VersionEntry {
            id: "1.21.1".to_string(),
            version_type: VersionType::Release,
            url: "http://127.0.0.1:9/unused".to_string(),
            time: "2024-08-08T00:00:00+00:00".to_string(),
            release_time: "2024-08-08T00:00:00+00:00".to_string(),
            sha1,
            compliance_level: 1,
        };

        let client = reqwest::Client::new();
        let metadata = instance
            .fetch_metadata(&client, &entry, &dirs, DownloadSource::Official)
            .await
            .expect("should load metadata from local cache");

        assert_eq!(metadata.id, "1.21.1");
        assert_eq!(metadata.main_class, "net.minecraft.client.main.Main");
        assert_eq!(metadata.downloads.client.size, 4096);
    }

    #[test]
    fn test_instance_download_tasks() {
        use craftport_minecraft::AssetObject;
        use std::collections::HashMap;

        let dirs = LauncherDirs::with_paths(
            PathBuf::from("/mock/config"),
            PathBuf::from("/mock/data"),
            PathBuf::from("/mock/cache"),
        );
        let instance = Instance::new(
            "dl_inst",
            "Download Instance",
            "1.21.1",
            &dirs.versions_dir(),
        )
        .expect("should create instance");

        let metadata = sample_version_metadata();
        let mut objects = HashMap::new();
        objects.insert(
            "icons/icon_16x16.png".to_string(),
            AssetObject {
                hash: "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598".to_string(),
                size: 512,
            },
        );
        let asset_index = AssetIndex {
            objects,
            map_to_resources: false,
            is_virtual: false,
        };

        let tasks = instance.download_tasks(&metadata, &asset_index, &dirs);
        // 1 client jar + 1 library + 1 asset object
        assert_eq!(tasks.len(), 3);

        assert_eq!(tasks[0].name, "dl_inst.jar");
        assert_eq!(tasks[0].destination, instance.client_jar());
        assert_eq!(tasks[0].size, 4096);

        assert_eq!(tasks[1].name, "com.mojang:authlib:6.0.55");
        assert_eq!(
            tasks[1].destination,
            dirs.libraries_dir()
                .join("com/mojang/authlib/6.0.55/authlib-6.0.55.jar")
        );

        assert_eq!(tasks[2].name, "icons/icon_16x16.png");
        assert_eq!(
            tasks[2].destination,
            dirs.assets_dir()
                .join("objects/bd/bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598")
        );
    }

    fn build_stored_zip(entry_name: &str, content: &[u8], crc32: u32) -> Vec<u8> {
        let name_bytes = entry_name.as_bytes();
        let name_len = name_bytes.len() as u16;
        let data_len = content.len() as u32;

        let mut buf = Vec::new();
        // Local file header
        buf.extend_from_slice(b"PK\x03\x04");
        buf.extend_from_slice(&20u16.to_le_bytes()); // version needed
        buf.extend_from_slice(&0u16.to_le_bytes()); // flags
        buf.extend_from_slice(&0u16.to_le_bytes()); // compression method: stored
        buf.extend_from_slice(&0u16.to_le_bytes()); // mod time
        buf.extend_from_slice(&0u16.to_le_bytes()); // mod date
        buf.extend_from_slice(&crc32.to_le_bytes());
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.extend_from_slice(&name_len.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
        buf.extend_from_slice(name_bytes);
        buf.extend_from_slice(content);

        let cd_offset = buf.len() as u32;
        // Central directory header
        buf.extend_from_slice(b"PK\x01\x02");
        buf.extend_from_slice(&20u16.to_le_bytes()); // version made by
        buf.extend_from_slice(&20u16.to_le_bytes()); // version needed
        buf.extend_from_slice(&0u16.to_le_bytes()); // flags
        buf.extend_from_slice(&0u16.to_le_bytes()); // method: stored
        buf.extend_from_slice(&0u16.to_le_bytes()); // time
        buf.extend_from_slice(&0u16.to_le_bytes()); // date
        buf.extend_from_slice(&crc32.to_le_bytes());
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.extend_from_slice(&name_len.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
        buf.extend_from_slice(&0u16.to_le_bytes()); // comment len
        buf.extend_from_slice(&0u16.to_le_bytes()); // disk number
        buf.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        buf.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        buf.extend_from_slice(&0u32.to_le_bytes()); // local header offset
        buf.extend_from_slice(name_bytes);

        let cd_size = (buf.len() as u32) - cd_offset;
        // End of central directory
        buf.extend_from_slice(b"PK\x05\x06");
        buf.extend_from_slice(&0u16.to_le_bytes()); // disk num
        buf.extend_from_slice(&0u16.to_le_bytes()); // start disk
        buf.extend_from_slice(&1u16.to_le_bytes()); // entries on disk
        buf.extend_from_slice(&1u16.to_le_bytes()); // total entries
        buf.extend_from_slice(&cd_size.to_le_bytes());
        buf.extend_from_slice(&cd_offset.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // comment len
        buf
    }

    #[test]
    fn test_instance_prepare_runtime() {
        use craftport_minecraft::{AssetObject, Library, LibraryArtifact, LibraryDownloads};
        use std::collections::HashMap;

        let temp = TempDirGuard::create_in_temp("instance_prepare_runtime")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );

        let instance =
            save_test_instance("runtime_inst", "Runtime", "1.21.1", &dirs.versions_dir());

        // Prepare a mock asset object for legacy resource mapping
        let object_hash = "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598";
        let object_path = dirs
            .assets_dir()
            .join("objects")
            .join(&object_hash[..2])
            .join(object_hash);
        fs::create_dir_all(object_path.parent().expect("parent should exist"))
            .expect("failed to create asset object dir");
        fs::write(&object_path, b"legacy-asset-bytes").expect("failed to write asset object");

        let mut objects = HashMap::new();
        objects.insert(
            "sounds/click.ogg".to_string(),
            AssetObject {
                hash: object_hash.to_string(),
                size: 18,
            },
        );
        let asset_index = AssetIndex {
            objects,
            map_to_resources: true,
            is_virtual: false,
        };

        // Prepare a mock native library jar containing an empty .so file (CRC32 of b"" is 0)
        let rel_native_jar = "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-linux.jar";
        let native_jar_path = dirs.libraries_dir().join(rel_native_jar);
        fs::create_dir_all(native_jar_path.parent().expect("parent should exist"))
            .expect("failed to create native jar parent dir");
        let zip_bytes = build_stored_zip("liblwjgl.so", b"", 0);
        fs::write(&native_jar_path, zip_bytes).expect("failed to write native jar");

        let mut metadata = sample_version_metadata();
        metadata.libraries = vec![Library {
            name: "org.lwjgl:lwjgl:3.3.3:natives-linux".to_string(),
            downloads: Some(LibraryDownloads {
                artifact: Some(LibraryArtifact {
                    path: Some(rel_native_jar.to_string()),
                    sha1: "0000000000000000000000000000000000000000".to_string(),
                    size: 100,
                    url: "https://example.com/native.jar".to_string(),
                }),
                classifiers: None,
            }),
            natives: None,
            rules: None,
            extract: None,
            url: None,
            sha1: None,
            size: None,
        }];

        // Pre-create an old native file and abnormal mark to verify cleanup
        fs::create_dir_all(instance.natives_dir()).expect("failed to create natives dir");
        let stale_lib = instance.natives_dir().join("stale_lib.so");
        fs::write(&stale_lib, b"stale").expect("failed to write stale native");
        instance.mark_game_abnormal();
        assert!(instance.game_dir().join(".abnormal").exists());

        instance
            .prepare_runtime(&metadata, Some(&asset_index), &dirs)
            .expect("prepare_runtime should succeed");

        let mapped_resource = instance.game_dir().join("resources/sounds/click.ogg");
        assert!(mapped_resource.exists());
        assert_eq!(
            fs::read(&mapped_resource).expect("should read mapped resource"),
            b"legacy-asset-bytes"
        );

        let extracted_so = instance.natives_dir().join("liblwjgl.so");
        assert!(extracted_so.exists());
        assert!(!stale_lib.exists());
        assert!(!instance.game_dir().join(".abnormal").exists());
    }

    #[test]
    fn test_instance_prepare_runtime_without_asset_index() {
        use craftport_minecraft::{Library, LibraryArtifact, LibraryDownloads};

        let temp = TempDirGuard::create_in_temp("instance_prepare_runtime_no_assets")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );

        let instance = save_test_instance(
            "runtime_no_assets",
            "Runtime No Assets",
            "1.21.1",
            &dirs.versions_dir(),
        );

        let rel_native_jar = "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-linux.jar";
        let native_jar_path = dirs.libraries_dir().join(rel_native_jar);
        fs::create_dir_all(native_jar_path.parent().expect("parent should exist"))
            .expect("failed to create native jar parent dir");
        let zip_bytes = build_stored_zip("liblwjgl.so", b"", 0);
        fs::write(&native_jar_path, zip_bytes).expect("failed to write native jar");

        let mut metadata = sample_version_metadata();
        metadata.libraries = vec![Library {
            name: "org.lwjgl:lwjgl:3.3.3:natives-linux".to_string(),
            downloads: Some(LibraryDownloads {
                artifact: Some(LibraryArtifact {
                    path: Some(rel_native_jar.to_string()),
                    sha1: "0000000000000000000000000000000000000000".to_string(),
                    size: 100,
                    url: "https://example.com/native.jar".to_string(),
                }),
                classifiers: None,
            }),
            natives: None,
            rules: None,
            extract: None,
            url: None,
            sha1: None,
            size: None,
        }];

        fs::create_dir_all(instance.natives_dir()).expect("failed to create natives dir");
        let stale_lib = instance.natives_dir().join("stale_lib.so");
        fs::write(&stale_lib, b"stale").expect("failed to write stale native");
        instance.mark_game_abnormal();
        assert!(instance.game_dir().join(".abnormal").exists());

        instance
            .prepare_runtime(&metadata, None, &dirs)
            .expect("prepare_runtime without asset_index should succeed");

        assert!(!instance.game_dir().join("resources").exists());
        assert!(!dirs.assets_dir().join("virtual").exists());
        assert!(instance.natives_dir().join("liblwjgl.so").exists());
        assert!(!stale_lib.exists());
        assert!(!instance.game_dir().join(".abnormal").exists());
    }

    #[test]
    fn test_instance_prepare_runtime_disable_default_lwjgl() {
        use craftport_minecraft::{Library, LibraryArtifact, LibraryDownloads};
        use std::collections::HashMap;

        let temp = TempDirGuard::create_in_temp("instance_prepare_runtime_no_lwjgl")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );

        let mut instance = save_test_instance(
            "runtime_no_lwjgl",
            "Runtime No LWJGL",
            "1.21.1",
            &dirs.versions_dir(),
        );
        instance.config.disable_default_lwjgl = true;

        let lwjgl_rel = "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-linux.jar";
        let lwjgl_jar = dirs.libraries_dir().join(lwjgl_rel);
        fs::create_dir_all(lwjgl_jar.parent().expect("parent should exist"))
            .expect("failed to create lwjgl jar parent dir");
        fs::write(&lwjgl_jar, build_stored_zip("liblwjgl.so", b"", 0))
            .expect("failed to write lwjgl native jar");

        let jinput_rel =
            "net/java/jinput/jinput-platform/2.0.5/jinput-platform-2.0.5-natives-linux.jar";
        let jinput_jar = dirs.libraries_dir().join(jinput_rel);
        fs::create_dir_all(jinput_jar.parent().expect("parent should exist"))
            .expect("failed to create jinput jar parent dir");
        fs::write(
            &jinput_jar,
            build_stored_zip("libjinput-linux64.so", b"", 0),
        )
        .expect("failed to write jinput native jar");

        let mut metadata = sample_version_metadata();
        metadata.libraries = vec![
            Library {
                name: "org.lwjgl:lwjgl:3.3.3:natives-linux".to_string(),
                downloads: Some(LibraryDownloads {
                    artifact: Some(LibraryArtifact {
                        path: Some(lwjgl_rel.to_string()),
                        sha1: "0000000000000000000000000000000000000000".to_string(),
                        size: 100,
                        url: "https://example.com/lwjgl.jar".to_string(),
                    }),
                    classifiers: None,
                }),
                natives: None,
                rules: None,
                extract: None,
                url: None,
                sha1: None,
                size: None,
            },
            Library {
                name: "net.java.jinput:jinput-platform:2.0.5".to_string(),
                downloads: Some(LibraryDownloads {
                    artifact: None,
                    classifiers: Some(HashMap::from([(
                        "natives-linux".to_string(),
                        LibraryArtifact {
                            path: Some(jinput_rel.to_string()),
                            sha1: "0000000000000000000000000000000000000000".to_string(),
                            size: 100,
                            url: "https://example.com/jinput.jar".to_string(),
                        },
                    )])),
                }),
                natives: Some(HashMap::from([(
                    "linux".to_string(),
                    "natives-linux".to_string(),
                )])),
                rules: None,
                extract: None,
                url: None,
                sha1: None,
                size: None,
            },
        ];

        // Pre-create a stale LWJGL native file to verify cleanup still happens
        fs::create_dir_all(instance.natives_dir()).expect("failed to create natives dir");
        let stale_lwjgl = instance.natives_dir().join("liblwjgl_stale.so");
        fs::write(&stale_lwjgl, b"stale").expect("failed to write stale native");

        instance
            .prepare_runtime(&metadata, None, &dirs)
            .expect("prepare_runtime with disable_default_lwjgl should succeed");

        assert!(instance.natives_dir().exists());
        assert!(!stale_lwjgl.exists());
        assert!(!instance.natives_dir().join("liblwjgl.so").exists());
        assert!(instance.natives_dir().join("libjinput-linux64.so").exists());
    }

    #[test]
    fn test_instance_load_metadata() {
        let temp = TempDirGuard::create_in_temp("instance_load_metadata")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );

        let instance = save_test_instance("test_meta", "Meta Test", "1.21.1", &dirs.versions_dir());

        // 1. Missing metadata file returns CoreError::Io
        let err_missing = instance.load_metadata().unwrap_err();
        assert!(matches!(err_missing, CoreError::Io { .. }));

        // 2. Corrupted metadata file returns CoreError::Json
        fs::write(instance.version_json(), b"invalid json content")
            .expect("failed to write corrupted json");
        let err_json = instance.load_metadata().unwrap_err();
        assert!(matches!(err_json, CoreError::Json(_)));

        // 3. Valid metadata file succeeds
        let sample_meta = sample_version_metadata();
        let valid_json =
            serde_json::to_string(&sample_meta).expect("should serialize sample metadata");
        fs::write(instance.version_json(), valid_json).expect("failed to write valid json");

        let loaded = instance
            .load_metadata()
            .expect("should load valid metadata");
        assert_eq!(loaded.id, sample_meta.id);
        assert_eq!(loaded.main_class, sample_meta.main_class);
    }

    #[test]
    fn test_instance_abnormal_mark_lifecycle() {
        let temp = TempDirGuard::create_in_temp("instance_abnormal")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );

        let instance = save_test_instance(
            "test_abnormal",
            "Abnormal Test",
            "1.21.1",
            &dirs.versions_dir(),
        );
        let mark_path = instance.game_dir().join(ABNORMAL_MARK);

        assert!(!mark_path.exists());

        // Mark abnormal
        instance.mark_game_abnormal();
        assert!(mark_path.exists());

        // Clear abnormal
        instance.clear_game_abnormal();
        assert!(!mark_path.exists());

        // Clearing again when not present should be a no-op
        instance.clear_game_abnormal();
        assert!(!mark_path.exists());
    }

    #[test]
    fn test_instance_check_integrity() {
        let temp = TempDirGuard::create_in_temp("instance_integrity")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );

        let instance = save_test_instance(
            "test_integrity",
            "Integrity Test",
            "1.21.1",
            &dirs.versions_dir(),
        );

        let files_dir = temp.path().join("files");
        fs::create_dir_all(&files_dir).expect("failed to create files dir");

        let path_matching = files_dir.join("matching.jar");
        fs::write(&path_matching, b"12345").expect("failed to write matching file");

        let path_mismatch = files_dir.join("mismatch.jar");
        fs::write(&path_mismatch, b"abc").expect("failed to write mismatch file");

        let path_missing = files_dir.join("missing.jar");

        let task_matching = DownloadTask {
            name: "matching.jar".to_string(),
            url: "https://example.com/matching.jar".to_string(),
            destination: path_matching,
            sha1: "dummy".to_string(),
            size: 5,
        };
        let task_mismatch = DownloadTask {
            name: "mismatch.jar".to_string(),
            url: "https://example.com/mismatch.jar".to_string(),
            destination: path_mismatch,
            sha1: "dummy".to_string(),
            size: 100, // Size differs from actual (3)
        };
        let task_missing = DownloadTask {
            name: "missing.jar".to_string(),
            url: "https://example.com/missing.jar".to_string(),
            destination: path_missing,
            sha1: "dummy".to_string(),
            size: 10,
        };

        let tasks = vec![
            task_matching.clone(),
            task_mismatch.clone(),
            task_missing.clone(),
        ];

        // 1. Without abnormal mark: only missing or mismatched files are kept
        let filtered = instance.check_integrity(tasks.clone());
        assert_eq!(filtered.len(), 2);
        assert!(filtered.iter().any(|t| t.name == "mismatch.jar"));
        assert!(filtered.iter().any(|t| t.name == "missing.jar"));
        assert!(!filtered.iter().any(|t| t.name == "matching.jar"));

        // 2. With abnormal mark: all tasks are returned for SHA1 verification
        instance.mark_game_abnormal();
        let filtered_abnormal = instance.check_integrity(tasks);
        assert_eq!(filtered_abnormal.len(), 3);

        // 3. Size 0 handling (mod loaders like Fabric without size field)
        instance.clear_game_abnormal();
        let path_zero_non_empty = files_dir.join("zero_non_empty.jar");
        fs::write(&path_zero_non_empty, b"fabric-loader-bytes").expect("failed to write file");
        let path_zero_empty = files_dir.join("zero_empty.jar");
        fs::write(&path_zero_empty, b"").expect("failed to write empty file");
        let path_zero_missing = files_dir.join("zero_missing.jar");

        let task_zero_non_empty = DownloadTask {
            name: "zero_non_empty.jar".to_string(),
            url: "https://example.com/zero1.jar".to_string(),
            destination: path_zero_non_empty,
            sha1: "".to_string(),
            size: 0,
        };
        let task_zero_empty = DownloadTask {
            name: "zero_empty.jar".to_string(),
            url: "https://example.com/zero2.jar".to_string(),
            destination: path_zero_empty,
            sha1: "".to_string(),
            size: 0,
        };
        let task_zero_missing = DownloadTask {
            name: "zero_missing.jar".to_string(),
            url: "https://example.com/zero3.jar".to_string(),
            destination: path_zero_missing,
            sha1: "".to_string(),
            size: 0,
        };

        let zero_tasks = vec![task_zero_non_empty, task_zero_empty, task_zero_missing];
        let filtered_zero = instance.check_integrity(zero_tasks);
        assert_eq!(filtered_zero.len(), 2);
        assert!(filtered_zero.iter().any(|t| t.name == "zero_empty.jar"));
        assert!(filtered_zero.iter().any(|t| t.name == "zero_missing.jar"));
        assert!(!filtered_zero.iter().any(|t| t.name == "zero_non_empty.jar"));
    }

    #[test]
    fn test_instance_config_skip_options_serde_default_and_roundtrip() {
        let legacy_toml = r#"
id = "legacy-inst"
name = "Legacy Instance"
game_version = "1.20.4"
"#;
        let parsed: InstanceConfig =
            toml::from_str(legacy_toml).expect("legacy config without skip options should parse");
        assert!(!parsed.skip_integrity_check);
        assert!(!parsed.skip_java_compatibility_check);

        let temp = TempDirGuard::create_in_temp("instance_skip_options_roundtrip")
            .expect("failed to create temp test dir");
        let config_path = temp.path().join("craftport.toml");

        let mut cfg = InstanceConfig::new("skip-inst", "Skip Options", "1.21.1")
            .expect("valid instance config");
        cfg.skip_integrity_check = true;
        cfg.skip_java_compatibility_check = true;

        cfg.save(&config_path).expect("failed to save config");
        let loaded = InstanceConfig::load(&config_path).expect("failed to reload config");
        assert!(loaded.skip_integrity_check);
        assert!(loaded.skip_java_compatibility_check);
    }

    #[test]
    fn test_instance_check_integrity_skipped() {
        let temp = TempDirGuard::create_in_temp("instance_integrity_skipped")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );

        let mut instance = save_test_instance(
            "test_integrity_skip",
            "Skip Integrity Test",
            "1.21.1",
            &dirs.versions_dir(),
        );
        instance.config.skip_integrity_check = true;

        let files_dir = temp.path().join("files");
        fs::create_dir_all(&files_dir).expect("failed to create files dir");

        let path_mismatch = files_dir.join("mismatch.jar");
        fs::write(&path_mismatch, b"abc").expect("failed to write mismatch file");
        let path_missing = files_dir.join("missing.jar");

        let tasks = vec![
            DownloadTask {
                name: "mismatch.jar".to_string(),
                url: "https://example.com/mismatch.jar".to_string(),
                destination: path_mismatch,
                sha1: "dummy".to_string(),
                size: 100,
            },
            DownloadTask {
                name: "missing.jar".to_string(),
                url: "https://example.com/missing.jar".to_string(),
                destination: path_missing,
                sha1: "dummy".to_string(),
                size: 10,
            },
        ];

        assert!(instance.check_integrity(tasks.clone()).is_empty());

        // Even when marked abnormal, skip_integrity_check bypasses all download tasks.
        instance.mark_game_abnormal();
        assert!(instance.check_integrity(tasks).is_empty());
    }

    #[test]
    fn test_instance_load_metadata_with_and_without_loader() {
        let temp = TempDirGuard::create_in_temp("instance_load_metadata")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );

        let instance = save_test_instance(
            "test_load_meta",
            "Load Meta Test",
            "1.21.1",
            &dirs.versions_dir(),
        );

        let base_meta = sample_version_metadata();
        fs::write(
            instance.version_json(),
            serde_json::to_string(&base_meta).expect("serialize base_meta"),
        )
        .expect("write version json");

        // 1. Without loader.json
        let loaded = instance
            .load_metadata()
            .expect("load_metadata without loader.json");
        assert_eq!(loaded.main_class, "net.minecraft.client.main.Main");
        assert_eq!(loaded.libraries.len(), 1);

        // 2. With loader.json
        let patch = craftport_minecraft::VersionPatch {
            id: "fabric-loader-test".to_string(),
            inherits_from: Some("1.21.1".to_string()),
            main_class: Some("net.fabricmc.loader.impl.launch.knot.KnotClient".to_string()),
            minecraft_arguments: None,
            arguments: None,
            libraries: vec![craftport_minecraft::Library {
                name: "net.fabricmc:fabric-loader:0.16.10".to_string(),
                downloads: None,
                natives: None,
                rules: None,
                extract: None,
                url: Some("https://maven.fabricmc.net/".to_string()),
                sha1: None,
                size: None,
            }],
        };
        fs::write(
            instance.loader_json(),
            serde_json::to_string(&patch).expect("serialize patch"),
        )
        .expect("write loader json");

        let loaded_patched = instance
            .load_metadata()
            .expect("load_metadata with loader.json");
        assert_eq!(
            loaded_patched.main_class,
            "net.fabricmc.loader.impl.launch.knot.KnotClient"
        );
        assert_eq!(loaded_patched.libraries.len(), 2);
        assert_eq!(
            loaded_patched.libraries[1].name,
            "net.fabricmc:fabric-loader:0.16.10"
        );
    }

    #[test]
    fn test_instance_resolve_metadata_mod_loader_without_loader_json() {
        let temp = TempDirGuard::create_in_temp("metadata_no_loader_json")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );

        let mut instance = save_test_instance(
            "modded_missing_loader",
            "Modded Missing Loader",
            "1.21.1",
            &dirs.versions_dir(),
        );

        instance.config.mod_loader = ModLoader::Fabric;
        instance.config.mod_loader_version = Some("0.16.10".to_string());

        let base_meta = sample_version_metadata();
        fs::write(
            instance.version_json(),
            serde_json::to_string(&base_meta).expect("serialize base_meta"),
        )
        .expect("write version json");

        // loader.json does not exist, but mod_loader != Vanilla
        // should log warning and return base metadata successfully without error
        let loaded = instance
            .load_metadata()
            .expect("load_metadata should succeed even if loader.json is missing");
        assert_eq!(loaded.main_class, "net.minecraft.client.main.Main");
        assert_eq!(loaded.libraries.len(), 1);
    }

    #[test]
    fn test_mod_loader_as_modrinth_loader_and_instance_asset_dir() {
        assert_eq!(ModLoader::Vanilla.as_modrinth_loader(), None);
        assert_eq!(ModLoader::Fabric.as_modrinth_loader(), Some("fabric"));
        assert_eq!(ModLoader::Quilt.as_modrinth_loader(), Some("quilt"));
        assert_eq!(ModLoader::Forge.as_modrinth_loader(), Some("forge"));
        assert_eq!(ModLoader::NeoForge.as_modrinth_loader(), Some("neoforge"));

        let instance = Instance::new(
            "inst-asset",
            "Asset Inst",
            "1.21.1",
            Path::new("/tmp/versions"),
        )
        .expect("should construct instance");

        assert_eq!(
            instance.asset_dir(ProjectType::Mod),
            Some(instance.mods_dir())
        );
        assert_eq!(
            instance.asset_dir(ProjectType::ResourcePack),
            Some(instance.resourcepacks_dir())
        );
        assert_eq!(
            instance.asset_dir(ProjectType::Shader),
            Some(instance.shaderpacks_dir())
        );
        assert_eq!(instance.asset_dir(ProjectType::Modpack), None);
    }

    #[test]
    fn test_instance_config_game_settings_defaults_and_roundtrip() {
        let config = InstanceConfig::new("game-settings", "Game Settings", "1.21.1")
            .expect("should create instance config");
        assert_eq!(config.fullscreen, None);
        assert_eq!(config.auto_game_language, None);
        assert_eq!(config.auto_memory, None);

        let mut custom_config = config;
        custom_config.custom_settings = true;
        custom_config.fullscreen = Some(true);
        custom_config.auto_game_language = Some(false);
        custom_config.auto_memory = Some(false);

        let serialized = toml::to_string_pretty(&custom_config).expect("serialize instance config");
        let deserialized: InstanceConfig =
            toml::from_str(&serialized).expect("deserialize instance config");
        assert_eq!(deserialized.fullscreen, Some(true));
        assert_eq!(deserialized.auto_game_language, Some(false));
        assert_eq!(deserialized.auto_memory, Some(false));

        // Legacy TOML without the new fields defaults them to None
        let minimal_toml = r#"
            id = "legacy"
            name = "Legacy"
            game_version = "1.20.4"
        "#;
        let parsed: InstanceConfig = toml::from_str(minimal_toml).expect("parse minimal toml");
        assert_eq!(parsed.fullscreen, None);
        assert_eq!(parsed.auto_game_language, None);
        assert_eq!(parsed.auto_memory, None);
    }

    #[test]
    fn test_instance_has_options_file() {
        let temp = TempDirGuard::create_in_temp("has_options_file")
            .expect("failed to create temp test dir");

        // 1. Fresh instance without options.txt
        let inst_empty = Instance::new("inst_empty", "Empty", "1.21.1", temp.path())
            .expect("create empty instance");
        assert!(!inst_empty.has_options_file());

        // 2. Root game_dir/options.txt
        let inst_root = Instance::new("inst_root", "Root", "1.21.1", temp.path())
            .expect("create root instance");
        fs::create_dir_all(inst_root.game_dir()).expect("create game dir");
        fs::write(inst_root.game_dir().join("options.txt"), "lang:en_us\n")
            .expect("write root options.txt");
        assert!(inst_root.has_options_file());

        // 3. config/options.txt (depth 1 under config/)
        let inst_cfg_d1 = Instance::new("inst_cfg_d1", "CfgD1", "1.21.1", temp.path())
            .expect("create cfg depth 1 instance");
        let cfg_dir_1 = inst_cfg_d1.game_dir().join("config");
        fs::create_dir_all(&cfg_dir_1).expect("create config dir");
        fs::write(cfg_dir_1.join("options.txt"), "lang:zh_cn\n").expect("write config/options.txt");
        assert!(inst_cfg_d1.has_options_file());

        // 4. config/defaultoptions/options.txt (depth 2 under config/)
        let inst_cfg_d2 = Instance::new("inst_cfg_d2", "CfgD2", "1.21.1", temp.path())
            .expect("create cfg depth 2 instance");
        let cfg_dir_2 = inst_cfg_d2.game_dir().join("config").join("defaultoptions");
        fs::create_dir_all(&cfg_dir_2).expect("create nested config dir");
        fs::write(cfg_dir_2.join("options.txt"), "lang:zh_cn\n").expect("write nested options.txt");
        assert!(inst_cfg_d2.has_options_file());

        // 5. Deeper than max_depth(2) under config/ is ignored
        let inst_cfg_d3 = Instance::new("inst_cfg_d3", "CfgD3", "1.21.1", temp.path())
            .expect("create cfg depth 3 instance");
        let cfg_dir_3 = inst_cfg_d3.game_dir().join("config").join("a").join("b");
        fs::create_dir_all(&cfg_dir_3).expect("create deep config dir");
        fs::write(cfg_dir_3.join("options.txt"), "lang:zh_cn\n").expect("write deep options.txt");
        assert!(!inst_cfg_d3.has_options_file());

        // 6. A directory named options.txt under config/ does not count as a file
        let inst_cfg_dir = Instance::new("inst_cfg_dir", "CfgDir", "1.21.1", temp.path())
            .expect("create cfg dir-named instance");
        fs::create_dir_all(inst_cfg_dir.game_dir().join("config").join("options.txt"))
            .expect("create options.txt dir");
        assert!(!inst_cfg_dir.has_options_file());
    }

    #[test]
    fn test_instance_ensure_language() {
        use craftport_minecraft::AssetObject;
        use std::collections::HashMap;

        let temp = TempDirGuard::create_in_temp("ensure_language")
            .expect("failed to create temp test dir");

        let make_asset_index = |lang_key: Option<&str>| {
            let mut objects = HashMap::new();
            if let Some(key) = lang_key {
                objects.insert(
                    key.to_string(),
                    AssetObject {
                        hash: "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598".to_string(),
                        size: 10,
                    },
                );
            }
            AssetIndex {
                objects,
                map_to_resources: false,
                is_virtual: false,
            }
        };

        // 1. Initializes options.txt with exact casing from AssetIndex (modern lowercase .json)
        let inst_modern = Instance::new("lang_modern", "Modern", "1.21.1", temp.path())
            .expect("create modern instance");
        let modern_assets = make_asset_index(Some("minecraft/lang/zh_cn.json"));
        inst_modern.ensure_language(Language::SimplifiedChinese, &modern_assets);
        let content = fs::read_to_string(inst_modern.game_dir().join("options.txt"))
            .expect("options.txt should be created");
        assert_eq!(content, "lang:zh_cn\n");

        // 2. Initializes options.txt with exact casing for legacy .lang
        let inst_legacy = Instance::new("lang_legacy", "Legacy", "1.12.2", temp.path())
            .expect("create legacy instance");
        let legacy_assets = make_asset_index(Some("minecraft/lang/zh_CN.lang"));
        inst_legacy.ensure_language(Language::SimplifiedChinese, &legacy_assets);
        let content = fs::read_to_string(inst_legacy.game_dir().join("options.txt"))
            .expect("legacy options.txt should be created");
        assert_eq!(content, "lang:zh_CN\n");

        // 3. Does not overwrite existing root options.txt
        let inst_existing = Instance::new("lang_existing", "Existing", "1.21.1", temp.path())
            .expect("create existing instance");
        fs::create_dir_all(inst_existing.game_dir()).expect("create game dir");
        fs::write(
            inst_existing.game_dir().join("options.txt"),
            "lang:ja_jp\nfov:0.5\n",
        )
        .expect("write existing options.txt");
        inst_existing.ensure_language(Language::SimplifiedChinese, &modern_assets);
        let content = fs::read_to_string(inst_existing.game_dir().join("options.txt"))
            .expect("read existing options.txt");
        assert_eq!(content, "lang:ja_jp\nfov:0.5\n");

        // 4. Skips writing when config/*/options.txt exists
        let inst_preset = Instance::new("lang_preset", "Preset", "1.21.1", temp.path())
            .expect("create preset instance");
        let preset_dir = inst_preset.game_dir().join("config").join("defaultoptions");
        fs::create_dir_all(&preset_dir).expect("create preset dir");
        fs::write(preset_dir.join("options.txt"), "lang:en_us\n")
            .expect("write preset options.txt");
        inst_preset.ensure_language(Language::SimplifiedChinese, &modern_assets);
        assert!(!inst_preset.game_dir().join("options.txt").exists());

        // 5. Skips writing for English (uses Minecraft default en_us)
        let inst_en = Instance::new("lang_en", "English", "1.21.1", temp.path())
            .expect("create english instance");
        inst_en.ensure_language(Language::English, &modern_assets);
        assert!(!inst_en.game_dir().join("options.txt").exists());

        // 6. Skips writing when AssetIndex does not contain the language
        let inst_missing = Instance::new("lang_missing", "Missing", "1.21.1", temp.path())
            .expect("create missing-lang instance");
        let empty_assets = make_asset_index(None);
        inst_missing.ensure_language(Language::SimplifiedChinese, &empty_assets);
        assert!(!inst_missing.game_dir().join("options.txt").exists());
    }

    fn write_sample_loader_patch(instance: &Instance) {
        let patch = craftport_minecraft::VersionPatch {
            id: "fabric-loader-test".to_string(),
            inherits_from: Some("1.21.1".to_string()),
            main_class: Some("net.fabricmc.loader.impl.launch.knot.KnotClient".to_string()),
            minecraft_arguments: None,
            arguments: None,
            libraries: vec![craftport_minecraft::Library {
                name: "net.fabricmc:fabric-loader:0.16.10".to_string(),
                downloads: None,
                natives: None,
                rules: None,
                extract: None,
                url: Some("https://maven.fabricmc.net/".to_string()),
                sha1: None,
                size: None,
            }],
        };
        fs::write(
            instance.loader_json(),
            serde_json::to_string(&patch).expect("serialize loader patch"),
        )
        .expect("write loader.json");
    }

    async fn serve_mock_http_requests(
        listener: tokio::net::TcpListener,
        routes: Vec<(String, u16, Vec<u8>)>,
        expected_requests: usize,
    ) -> Vec<String> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let mut requested_paths = Vec::with_capacity(expected_requests);
        for _ in 0..expected_requests {
            let (mut stream, _) = listener.accept().await.expect("accept mock connection");
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("")
                .to_string();
            requested_paths.push(path.clone());

            let (status, body) = routes
                .iter()
                .find(|(route, _, _)| route == &path)
                .map(|(_, status, body)| (*status, body.as_slice()))
                .unwrap_or((404, b"not found"));
            let reason = if status == 200 { "OK" } else { "Error" };
            let header = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes()).await;
            let _ = stream.write_all(body).await;
            let _ = stream.flush().await;
        }
        requested_paths
    }

    #[tokio::test]
    async fn test_refresh_and_load_metadata_updates_when_sha1_changes_and_applies_loader_patch() {
        let temp = TempDirGuard::create_in_temp("refresh_meta_update")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );
        let instance = save_test_instance(
            "inst_refresh",
            "Refresh Inst",
            "1.21.1",
            &dirs.versions_dir(),
        );

        let old_meta = sample_version_metadata();
        fs::write(
            instance.version_json(),
            serde_json::to_vec(&old_meta).expect("serialize old metadata"),
        )
        .expect("write old metadata");
        write_sample_loader_patch(&instance);

        let mut new_meta = sample_version_metadata();
        new_meta.assets = Some("24".to_string());
        let new_meta_bytes = serde_json::to_vec(&new_meta).expect("serialize new metadata");
        let new_meta_sha1 = sha1_hex(&new_meta_bytes);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let addr = listener.local_addr().expect("get local addr");
        let manifest_url = format!("http://{addr}/manifest.json");
        let metadata_url = format!("http://{addr}/1.21.1.json");

        let manifest_bytes = serde_json::to_vec(&serde_json::json!({
            "latest": { "release": "1.21.1", "snapshot": "1.21.1" },
            "versions": [{
                "id": "1.21.1",
                "type": "release",
                "url": metadata_url,
                "time": "2026-01-01T00:00:00+00:00",
                "releaseTime": "2026-01-01T00:00:00+00:00",
                "sha1": new_meta_sha1,
                "complianceLevel": 1
            }]
        }))
        .expect("serialize manifest");

        let server = tokio::spawn(serve_mock_http_requests(
            listener,
            vec![
                ("/manifest.json".to_string(), 200, manifest_bytes),
                ("/1.21.1.json".to_string(), 200, new_meta_bytes.clone()),
            ],
            2,
        ));

        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("build test client");
        let loaded = instance
            .refresh_and_load_metadata_from_url(
                &client,
                &manifest_url,
                &dirs,
                DownloadSource::Official,
            )
            .await
            .expect("refresh_and_load_metadata should succeed");

        let requested = server.await.expect("join mock server");
        assert_eq!(requested, vec!["/manifest.json", "/1.21.1.json"]);

        // Returned metadata should contain both the refreshed vanilla field and the loader patch
        assert_eq!(loaded.assets.as_deref(), Some("24"));
        assert_eq!(
            loaded.main_class,
            "net.fabricmc.loader.impl.launch.knot.KnotClient"
        );
        assert_eq!(loaded.libraries.len(), 2);

        // Disk <id>.json should be updated to the refreshed vanilla metadata
        let persisted: VersionMetadata = serde_json::from_slice(
            &fs::read(instance.version_json()).expect("read updated version json"),
        )
        .expect("parse updated version json");
        assert_eq!(persisted.assets.as_deref(), Some("24"));
    }

    #[tokio::test]
    async fn test_refresh_and_load_metadata_skips_download_when_sha1_matches() {
        let temp = TempDirGuard::create_in_temp("refresh_meta_sha1_match")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );
        let instance =
            save_test_instance("inst_cached", "Cached Inst", "1.21.1", &dirs.versions_dir());

        let local_meta = sample_version_metadata();
        let local_bytes = serde_json::to_vec(&local_meta).expect("serialize local metadata");
        let local_sha1 = sha1_hex(&local_bytes);
        fs::write(instance.version_json(), &local_bytes).expect("write local metadata");
        write_sample_loader_patch(&instance);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let addr = listener.local_addr().expect("get local addr");
        let manifest_url = format!("http://{addr}/manifest.json");

        let manifest_bytes = serde_json::to_vec(&serde_json::json!({
            "latest": { "release": "1.21.1", "snapshot": "1.21.1" },
            "versions": [{
                "id": "1.21.1",
                "type": "release",
                "url": "http://127.0.0.1:9/unused-metadata.json",
                "time": "2026-01-01T00:00:00+00:00",
                "releaseTime": "2026-01-01T00:00:00+00:00",
                "sha1": local_sha1,
                "complianceLevel": 1
            }]
        }))
        .expect("serialize manifest");

        let server = tokio::spawn(serve_mock_http_requests(
            listener,
            vec![("/manifest.json".to_string(), 200, manifest_bytes)],
            1,
        ));

        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("build test client");
        let loaded = instance
            .refresh_and_load_metadata_from_url(
                &client,
                &manifest_url,
                &dirs,
                DownloadSource::Official,
            )
            .await
            .expect("should load local verified metadata without fetching remote metadata");

        let requested = server.await.expect("join mock server");
        assert_eq!(requested, vec!["/manifest.json"]);
        assert_eq!(
            loaded.main_class,
            "net.fabricmc.loader.impl.launch.knot.KnotClient"
        );
        assert_eq!(loaded.libraries.len(), 2);
    }

    #[tokio::test]
    async fn test_refresh_and_load_metadata_falls_back_when_version_missing_from_manifest() {
        let temp = TempDirGuard::create_in_temp("refresh_meta_missing_ver")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );
        let instance = save_test_instance(
            "inst_custom_ver",
            "Custom Version Inst",
            "1.21.1-custom",
            &dirs.versions_dir(),
        );

        let local_meta = sample_version_metadata();
        fs::write(
            instance.version_json(),
            serde_json::to_vec(&local_meta).expect("serialize local metadata"),
        )
        .expect("write local metadata");
        write_sample_loader_patch(&instance);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let addr = listener.local_addr().expect("get local addr");
        let manifest_url = format!("http://{addr}/manifest.json");

        let manifest_bytes = serde_json::to_vec(&serde_json::json!({
            "latest": { "release": "1.21.4", "snapshot": "1.21.4" },
            "versions": [{
                "id": "1.21.4",
                "type": "release",
                "url": "http://127.0.0.1:9/1.21.4.json",
                "time": "2026-01-01T00:00:00+00:00",
                "releaseTime": "2026-01-01T00:00:00+00:00",
                "sha1": "0000000000000000000000000000000000000000",
                "complianceLevel": 1
            }]
        }))
        .expect("serialize manifest");

        let server = tokio::spawn(serve_mock_http_requests(
            listener,
            vec![("/manifest.json".to_string(), 200, manifest_bytes)],
            1,
        ));

        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("build test client");
        let loaded = instance
            .refresh_and_load_metadata_from_url(
                &client,
                &manifest_url,
                &dirs,
                DownloadSource::Official,
            )
            .await
            .expect("should fall back to local metadata when version is not in manifest");

        let requested = server.await.expect("join mock server");
        assert_eq!(requested, vec!["/manifest.json"]);
        assert_eq!(loaded.id, local_meta.id);
        assert_eq!(
            loaded.main_class,
            "net.fabricmc.loader.impl.launch.knot.KnotClient"
        );
    }

    #[tokio::test]
    async fn test_refresh_and_load_metadata_falls_back_on_network_error() {
        let temp = TempDirGuard::create_in_temp("refresh_meta_net_err")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );
        let instance = save_test_instance(
            "inst_offline",
            "Offline Inst",
            "1.21.1",
            &dirs.versions_dir(),
        );

        let local_meta = sample_version_metadata();
        fs::write(
            instance.version_json(),
            serde_json::to_vec(&local_meta).expect("serialize local metadata"),
        )
        .expect("write local metadata");
        write_sample_loader_patch(&instance);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let addr = listener.local_addr().expect("get local addr");
        let manifest_url = format!("http://{addr}/manifest.json");

        let server = tokio::spawn(serve_mock_http_requests(
            listener,
            vec![("/manifest.json".to_string(), 500, b"server error".to_vec())],
            1,
        ));

        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("build test client");
        let loaded = instance
            .refresh_and_load_metadata_from_url(
                &client,
                &manifest_url,
                &dirs,
                DownloadSource::Official,
            )
            .await
            .expect("should fall back to local metadata on HTTP error");

        let requested = server.await.expect("join mock server");
        assert_eq!(requested, vec!["/manifest.json"]);
        assert_eq!(loaded.id, local_meta.id);
        assert_eq!(
            loaded.main_class,
            "net.fabricmc.loader.impl.launch.knot.KnotClient"
        );
    }

    #[tokio::test]
    async fn test_refresh_and_load_metadata_propagates_loader_patch_error() {
        let temp = TempDirGuard::create_in_temp("refresh_meta_bad_loader")
            .expect("failed to create temp test dir");
        let dirs = LauncherDirs::with_paths(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );
        let instance = save_test_instance(
            "inst_bad_loader",
            "Bad Loader Inst",
            "1.21.1",
            &dirs.versions_dir(),
        );

        let local_meta = sample_version_metadata();
        let local_bytes = serde_json::to_vec(&local_meta).expect("serialize local metadata");
        let local_sha1 = sha1_hex(&local_bytes);
        fs::write(instance.version_json(), &local_bytes).expect("write local metadata");
        fs::write(instance.loader_json(), b"{ invalid loader json").expect("write invalid loader");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let addr = listener.local_addr().expect("get local addr");
        let manifest_url = format!("http://{addr}/manifest.json");

        let manifest_bytes = serde_json::to_vec(&serde_json::json!({
            "latest": { "release": "1.21.1", "snapshot": "1.21.1" },
            "versions": [{
                "id": "1.21.1",
                "type": "release",
                "url": "http://127.0.0.1:9/unused.json",
                "time": "2026-01-01T00:00:00+00:00",
                "releaseTime": "2026-01-01T00:00:00+00:00",
                "sha1": local_sha1,
                "complianceLevel": 1
            }]
        }))
        .expect("serialize manifest");

        let server = tokio::spawn(serve_mock_http_requests(
            listener,
            vec![("/manifest.json".to_string(), 200, manifest_bytes)],
            1,
        ));

        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("build test client");
        let err = instance
            .refresh_and_load_metadata_from_url(
                &client,
                &manifest_url,
                &dirs,
                DownloadSource::Official,
            )
            .await
            .expect_err("corrupted loader.json should return error");

        let _ = server.await.expect("join mock server");
        assert!(matches!(err, CoreError::Json(_)));
    }
}
