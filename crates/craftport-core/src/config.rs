// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::BTreeMap,
    fs::{self},
    path::{Path, PathBuf},
};

use craftport_common::{
    Language,
    platform::{Libc, is_flatpak},
};
use craftport_minecraft::mirror::DownloadSource;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::{
    error::{CoreError, Result},
    java::{self, JavaInstallation},
};

/// How the launcher reaches the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProxyType {
    /// Do not use a proxy.
    None,
    /// Use the proxy configured in the environment.
    #[default]
    System,
    /// Use an HTTP(S) proxy.
    Http,
    /// Use a SOCKS5 proxy.
    Socks5,
}

impl ProxyType {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::System => "System",
            Self::Http => "HTTP",
            Self::Socks5 => "SOCKS5",
        }
    }

    pub fn to_index(self) -> u32 {
        match self {
            Self::None => 0,
            Self::System => 1,
            Self::Http => 2,
            Self::Socks5 => 3,
        }
    }

    pub fn from_index(index: u32) -> Self {
        match index {
            0 => Self::None,
            2 => Self::Http,
            3 => Self::Socks5,
            _ => Self::System,
        }
    }
}

/// Tab opened first when an instance's settings are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstanceDefaultTab {
    #[default]
    Mods,
    Settings,
    Logs,
    ResourcePacks,
    Worlds,
    ShaderPacks,
    Schematics,
}

impl InstanceDefaultTab {
    pub fn to_index(self) -> u32 {
        match self {
            Self::Settings => 0,
            Self::Logs => 1,
            Self::Mods => 2,
            Self::ResourcePacks => 3,
            Self::Worlds => 4,
            Self::ShaderPacks => 5,
            Self::Schematics => 6,
        }
    }

    pub fn from_index(index: u32) -> Self {
        match index {
            0 => Self::Settings,
            1 => Self::Logs,
            2 => Self::Mods,
            3 => Self::ResourcePacks,
            4 => Self::Worlds,
            5 => Self::ShaderPacks,
            6 => Self::Schematics,
            _ => Self::Mods,
        }
    }
}

/// Global launcher configuration stored in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherConfig {
    /// Minimum JVM memory allocation in megabytes (MB).
    pub min_memory_mb: u32,
    /// Maximum JVM memory allocation in megabytes (MB).
    pub max_memory_mb: u32,
    /// Default Java executable path, resolved against `java_list`.
    #[serde(
        default,
        deserialize_with = "crate::java::deserialize_optional_java_path"
    )]
    pub default_java: Option<PathBuf>,
    /// Discovered or configured Java installations.
    pub java_list: Vec<JavaInstallation>,
    /// Maximum number of concurrent file downloads.
    pub max_concurrent_downloads: usize,
    /// Whether to close the launcher window when the game starts.
    pub close_launcher_on_launch: bool,
    /// The launcher's download source.
    pub download_source: DownloadSource,
    /// Offline feature toggle.
    pub enable_offline: bool,
    /// Current language.
    pub language: Language,
    /// Force SDL to use the native Wayland video driver (Minecraft 26.3+).
    pub prefer_native_wayland: bool,
    /// Prefer running the game on the discrete GPU (PRIME render offload).
    pub use_discrete_gpu: bool,
    /// Extra environment variables passed to the game process.
    pub env_vars: BTreeMap<String, String>,
    /// Launch the game in fullscreen mode
    pub fullscreen: bool,
    /// Set Minecraft language to match the launcher on first launch
    pub auto_game_language: bool,
    /// Automatically set the maximum memory for the game
    pub auto_memory: bool,
    /// Use system native libraries
    pub use_system_native_libs: bool,
    /// Uses the system memory allocator.
    pub use_system_allocator: bool,
    /// How the launcher reaches the network.
    #[serde(default)]
    pub proxy_type: ProxyType,
    /// Proxy host, without scheme or port.
    #[serde(default)]
    pub proxy_host: String,
    /// Proxy port.
    #[serde(default = "default_proxy_port")]
    pub proxy_port: u16,
    /// Proxy user name.
    #[serde(default)]
    pub proxy_username: String,
    /// Proxy password.
    #[serde(default)]
    pub proxy_password: String,
    /// Let pushed pages cover the window buttons in their header bar.
    #[serde(default = "default_true")]
    pub hide_window_buttons_on_subpages: bool,
    /// Wrap long log lines instead of scrolling horizontally.
    #[serde(default)]
    pub log_word_wrap: bool,
    /// Colour log lines by level.
    #[serde(default = "default_true")]
    pub log_colorize: bool,
    /// Always follow the newest log line (Pause/Break pauses it temporarily).
    #[serde(default = "default_true")]
    pub log_always_scroll: bool,
    /// Tab shown first when opening an instance's settings.
    #[serde(default)]
    pub instance_default_tab: InstanceDefaultTab,
    /// Indent wrapped log lines by the timestamp width.
    #[serde(default = "default_true")]
    pub log_wrap_indent: bool,
    /// Use dense rows in resource lists.
    #[serde(default)]
    pub compact_resource_lists: bool,
    /// Number of download results requested per page.
    #[serde(default = "default_download_page_size")]
    pub download_page_size: u32,
    /// Enable file-manager style keyboard shortcuts in resource and instance lists.
    #[serde(default = "default_true")]
    pub keyboard_shortcuts: bool,
}

/// Page sizes offered in settings. Kept at or below 50 because CurseForge
/// rejects larger pages and to avoid rate limiting on both platforms.
pub const DOWNLOAD_PAGE_SIZES: [u32; 4] = [10, 20, 30, 50];
pub const DOWNLOAD_PAGE_SIZE_DEFAULT: u32 = 20;

fn default_download_page_size() -> u32 {
    DOWNLOAD_PAGE_SIZE_DEFAULT
}

fn default_true() -> bool {
    true
}

fn default_proxy_port() -> u16 {
    8080
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            min_memory_mb: 512,
            max_memory_mb: 4096,
            default_java: None,
            java_list: Vec::new(),
            max_concurrent_downloads: 16,
            close_launcher_on_launch: false,
            download_source: DownloadSource::Official,
            enable_offline: false,
            language: Language::System,
            prefer_native_wayland: true,
            use_discrete_gpu: true,
            env_vars: BTreeMap::new(),
            fullscreen: false,
            auto_game_language: true,
            auto_memory: true,
            use_system_native_libs: false,
            use_system_allocator: false,
            proxy_type: ProxyType::System,
            proxy_host: String::new(),
            proxy_port: default_proxy_port(),
            proxy_username: String::new(),
            proxy_password: String::new(),
            hide_window_buttons_on_subpages: true,
            log_word_wrap: false,
            log_colorize: true,
            log_always_scroll: true,
            instance_default_tab: InstanceDefaultTab::Mods,
            log_wrap_indent: true,
            compact_resource_lists: false,
            download_page_size: DOWNLOAD_PAGE_SIZE_DEFAULT,
            keyboard_shortcuts: true,
        }
    }
}

impl LauncherConfig {
    /// Proxy URL to use for launcher requests, if any.
    pub fn proxy_url(&self) -> Option<String> {
        let host = self.proxy_host.trim();

        if host.is_empty() || !matches!(self.proxy_type, ProxyType::Http | ProxyType::Socks5) {
            return None;
        }

        let scheme = match self.proxy_type {
            ProxyType::Socks5 => "socks5",
            _ => "http",
        };

        let credentials = if self.proxy_username.trim().is_empty() {
            String::new()
        } else {
            format!(
                "{}:{}@",
                self.proxy_username.trim(),
                self.proxy_password.trim()
            )
        };

        Some(format!(
            "{scheme}://{credentials}{host}:{}",
            self.proxy_port
        ))
    }

    /// Export the configured proxy so reqwest (and the JVM) pick it up.
    ///
    /// Must be called before HTTP clients are built; changing the proxy at
    /// runtime only takes effect after a restart.
    pub fn apply_proxy_env(&self) {
        // SAFETY: called during start-up and while handling a settings change,
        // before any thread reads these variables concurrently.
        unsafe {
            match self.proxy_type {
                ProxyType::System => {}
                ProxyType::None => {
                    std::env::remove_var("HTTP_PROXY");
                    std::env::remove_var("HTTPS_PROXY");
                    std::env::remove_var("ALL_PROXY");
                    std::env::remove_var("http_proxy");
                    std::env::remove_var("https_proxy");
                    std::env::remove_var("all_proxy");
                }
                ProxyType::Http | ProxyType::Socks5 => {
                    if let Some(url) = self.proxy_url() {
                        for key in [
                            "HTTP_PROXY",
                            "HTTPS_PROXY",
                            "ALL_PROXY",
                            "http_proxy",
                            "https_proxy",
                            "all_proxy",
                        ] {
                            std::env::set_var(key, &url);
                        }
                    }
                }
            }
        }
    }

    /// Recommended launcher configuration.
    pub fn recommended() -> Self {
        // The official source is the default everywhere; the mirror is opt-in.
        let download_source = DownloadSource::Official;

        let is_musl = Libc::current().is_musl();

        let threads = match std::thread::available_parallelism() {
            Ok(count) => count.get(),
            Err(err) => {
                warn!("Failed to get thread count: {err}");
                1
            }
        };

        let max_concurrent_downloads = threads.saturating_mul(4).clamp(16, 64);

        info!("Set max concurrent downloads {max_concurrent_downloads}");

        Self {
            min_memory_mb: 512,
            max_memory_mb: 4096,
            default_java: None,
            java_list: Vec::new(),
            max_concurrent_downloads,
            close_launcher_on_launch: false,
            download_source,
            enable_offline: false, // Offline login is disabled by default.
            language: Language::System,
            prefer_native_wayland: true,
            use_discrete_gpu: true,
            env_vars: BTreeMap::new(),
            fullscreen: false,
            auto_game_language: true,
            auto_memory: true,
            use_system_native_libs: is_musl && !is_flatpak(),
            use_system_allocator: is_musl,
            proxy_type: ProxyType::System,
            proxy_host: String::new(),
            proxy_port: default_proxy_port(),
            proxy_username: String::new(),
            proxy_password: String::new(),
            hide_window_buttons_on_subpages: true,
            log_word_wrap: false,
            log_colorize: true,
            log_always_scroll: true,
            instance_default_tab: InstanceDefaultTab::Mods,
            log_wrap_indent: true,
            compact_resource_lists: false,
            download_page_size: DOWNLOAD_PAGE_SIZE_DEFAULT,
            keyboard_shortcuts: true,
        }
    }

    pub fn load_or_recommended(path: &Path) -> Result<Self> {
        if !path.exists() {
            info!("Configuration file not found, using recommended settings");
            let config: LauncherConfig = Self::recommended();

            config.save(path)?;
            return Ok(config);
        }

        info!("Loading configuration from {}", path.display());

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

        info!("Launcher configuration saved to {}", path.display());
        Ok(())
    }

    /// Merges the discovered Java with the existing Java, returning `true` if the configuration changed.
    pub fn apply_discovered_java(&mut self, discovered: Vec<JavaInstallation>) -> bool {
        let java_list = java::merge_java_installations(&self.java_list, discovered);

        if java_list.is_empty() {
            warn!("No valid Java installation found during discovery");
        }

        let mut changed = false;

        if let Some(default_java) = &self.default_java
            && !java_list.iter().any(|j| j.path == *default_java)
        {
            self.default_java = None;
            changed = true;
        }

        if self.java_list != java_list {
            self.java_list = java_list;
            changed = true;
        }

        changed
    }

    /// Search for Java installations on the system.
    pub fn search_java(&mut self, runtimes_dir: Option<&Path>) {
        let discovered = java::discover_java_installations(runtimes_dir);

        info!("Discovered {} Java installation(s)", discovered.len());

        self.apply_discovered_java(discovered);
    }

    /// Adds a Java installation if its path is not already present, keeping the list sorted.
    /// Returns `true` if the installation was inserted, or `false` if it already exists.
    pub fn add_java(&mut self, java: JavaInstallation) -> bool {
        if self.java_list.iter().any(|j| j.path == java.path) {
            return false;
        }

        self.java_list.push(java);
        java::sort_java_installations(&mut self.java_list);
        true
    }

    /// Removes a Java installation by path, resetting `default_java` if it matched.
    /// Does not delete files from the local disk.
    /// Returns `true` if the configuration changed.
    pub fn remove_java(&mut self, path: &Path) -> bool {
        let old_len = self.java_list.len();
        self.java_list.retain(|j| j.path != path);
        let mut changed = self.java_list.len() != old_len;

        if self.default_java.as_deref() == Some(path) {
            self.default_java = None;
            changed = true;
        }

        changed
    }

    pub fn find_java(&self, path: &Path) -> Option<&JavaInstallation> {
        self.java_list.iter().find(|j| j.path == path)
    }

    pub fn default_java(&self) -> Option<&JavaInstallation> {
        self.default_java.as_deref().and_then(|p| self.find_java(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craftport_common::fs::TempDirGuard;
    use std::path::PathBuf;

    #[test]
    fn test_default_config() {
        let config = LauncherConfig::default();
        assert_eq!(config.min_memory_mb, 512);
        assert_eq!(config.max_memory_mb, 4096);
        assert_eq!(config.default_java, None);
        assert!(config.java_list.is_empty());
        assert_eq!(config.max_concurrent_downloads, 16);
        assert!(!config.close_launcher_on_launch);
        assert_eq!(config.download_source, DownloadSource::Official);
        assert!(!config.enable_offline);
        assert!(config.prefer_native_wayland);
        assert!(config.use_discrete_gpu);
        assert!(config.env_vars.is_empty());
        assert!(!config.fullscreen);
        assert!(config.auto_game_language);
        assert!(config.auto_memory);
        assert!(!config.use_system_native_libs);
        assert!(!config.use_system_allocator);
    }

    #[test]
    fn test_toml_serialization_roundtrip() {
        let java = JavaInstallation {
            path: PathBuf::from("/usr/bin/java"),
            info: crate::java::JavaInfo {
                version: "21.0.2".to_string(),
                major_version: 21,
                vendor: Some("Eclipse Adoptium".to_string()),
                is_64bit: true,
                arch: None,
            },
            source: java::JavaSource::Discovered,
        };
        let env_vars = BTreeMap::from([
            ("FOO".to_string(), "bar baz".to_string()),
            ("MESA_GL_VERSION_OVERRIDE".to_string(), "4.6".to_string()),
        ]);
        for enable_offline in [false, true] {
            for language in [
                Language::System,
                Language::English,
                Language::SimplifiedChinese,
            ] {
                let config = LauncherConfig {
                    min_memory_mb: 2048,
                    max_memory_mb: 8192,
                    default_java: Some(java.path.clone()),
                    java_list: vec![java.clone()],
                    max_concurrent_downloads: 8,
                    close_launcher_on_launch: true,
                    download_source: DownloadSource::Official,
                    enable_offline,
                    language,
                    prefer_native_wayland: enable_offline,
                    use_discrete_gpu: !enable_offline,
                    env_vars: env_vars.clone(),
                    fullscreen: enable_offline,
                    auto_game_language: !enable_offline,
                    auto_memory: !enable_offline,
                    use_system_native_libs: enable_offline,
                    use_system_allocator: enable_offline,
                    proxy_type: ProxyType::Http,
                    proxy_host: "127.0.0.1".to_string(),
                    proxy_port: 7890,
                    proxy_username: "user".to_string(),
                    proxy_password: "secret".to_string(),
                    hide_window_buttons_on_subpages: false,
                    log_word_wrap: enable_offline,
                    log_colorize: !enable_offline,
                    log_always_scroll: enable_offline,
                    instance_default_tab: InstanceDefaultTab::Mods,
                    log_wrap_indent: true,
                    compact_resource_lists: false,
                    download_page_size: DOWNLOAD_PAGE_SIZE_DEFAULT,
                    keyboard_shortcuts: true,
                };

                let toml_str = toml::to_string_pretty(&config).expect("failed to serialize config");
                assert!(toml_str.contains("default_java = \"/usr/bin/java\""));
                let deserialized: LauncherConfig =
                    toml::from_str(&toml_str).expect("failed to deserialize config");
                assert_eq!(config, deserialized);
            }
        }
    }

    #[test]
    fn test_partial_toml_deserialization_uses_defaults() {
        let partial_toml = r#"
            max_memory_mb = 8192
            close_launcher_on_launch = true
        "#;
        let config: LauncherConfig =
            toml::from_str(partial_toml).expect("failed to parse partial toml");
        assert_eq!(config.max_memory_mb, 8192);
        assert!(config.close_launcher_on_launch);
        assert_eq!(config.min_memory_mb, 512);
        assert_eq!(config.max_concurrent_downloads, 16);
        assert_eq!(config.default_java, None);
        assert!(config.java_list.is_empty());
        assert_eq!(config.download_source, DownloadSource::Official);
        assert!(!config.enable_offline);
        assert_eq!(config.language, Language::System);
        assert!(config.prefer_native_wayland);
        assert!(config.use_discrete_gpu);
        assert!(config.env_vars.is_empty());
        assert!(!config.fullscreen);
        assert!(config.auto_game_language);
        assert!(config.auto_memory);
        assert!(!config.use_system_native_libs);
        assert!(!config.use_system_allocator);
    }

    #[test]
    fn test_recommended_config_bounds_and_defaults() {
        let config = LauncherConfig::recommended();
        assert_eq!(config.min_memory_mb, 512);
        assert_eq!(config.max_memory_mb, 4096);
        assert_eq!(config.default_java, None);
        assert!(config.java_list.is_empty());
        assert!(!config.close_launcher_on_launch);
        assert!(!config.enable_offline);
        assert_eq!(config.language, Language::System);
        assert!(config.prefer_native_wayland);
        assert!(config.use_discrete_gpu);
        assert!(config.env_vars.is_empty());
        assert!(!config.fullscreen);
        assert!(config.auto_game_language);
        assert!(config.auto_memory);
        let is_musl = Libc::current().is_musl();
        assert_eq!(config.use_system_native_libs, is_musl && !is_flatpak());
        assert_eq!(config.use_system_allocator, is_musl);
        assert!((16..=64).contains(&config.max_concurrent_downloads));
        assert_eq!(config.download_source, DownloadSource::Official);
    }

    #[test]
    fn test_load_or_recommended_creates_file_when_missing() {
        let temp = TempDirGuard::create_in_temp("missing").expect("failed to create temp test dir");
        let config_path = temp.path().join("config.toml");
        assert!(!config_path.exists());

        let loaded = LauncherConfig::load_or_recommended(&config_path)
            .expect("failed to load or recommended");
        assert!(config_path.exists());

        let expected = LauncherConfig::recommended();

        assert_eq!(loaded, expected);

        let content = fs::read_to_string(&config_path).expect("failed to read created config");
        let parsed: LauncherConfig =
            toml::from_str(&content).expect("failed to parse config from disk");
        assert_eq!(parsed, loaded);
    }

    #[test]
    fn test_load_or_recommended_loads_existing_file() {
        let temp =
            TempDirGuard::create_in_temp("existing").expect("failed to create temp test dir");
        let config_path = temp.path().join("config.toml");

        let initial = LauncherConfig {
            max_memory_mb: 6144,
            ..Default::default()
        };
        initial.save(&config_path).expect("failed to save config");

        let loaded =
            LauncherConfig::load_or_recommended(&config_path).expect("failed to load config");
        assert_eq!(loaded.max_memory_mb, 6144);
        assert_eq!(loaded, initial);
    }

    #[test]
    fn test_load_or_recommended_invalid_toml_returns_error() {
        let temp = TempDirGuard::create_in_temp("invalid").expect("failed to create temp test dir");
        let config_path = temp.path().join("config.toml");
        fs::write(&config_path, "invalid [ toml [[[ syntax").expect("failed to write invalid toml");

        let result = LauncherConfig::load_or_recommended(&config_path);
        assert!(matches!(result, Err(CoreError::ConfigParse(_))));
    }

    #[test]
    fn test_save_atomic_creates_parent_dirs() {
        let temp =
            TempDirGuard::create_in_temp("nested_save").expect("failed to create temp test dir");
        let config_path = temp.path().join("sub").join("nested").join("config.toml");

        let config = LauncherConfig {
            min_memory_mb: 2048,
            ..Default::default()
        };
        config
            .save(&config_path)
            .expect("failed to save in nested dir");

        assert!(config_path.exists());
        let tmp_path = config_path.with_extension("toml.tmp");
        assert!(!tmp_path.exists());

        let loaded =
            LauncherConfig::load_or_recommended(&config_path).expect("failed to load saved config");
        assert_eq!(loaded.min_memory_mb, 2048);
    }

    #[test]
    fn test_search_java_preserves_default_java_none() {
        let mut config = LauncherConfig {
            default_java: None,
            ..Default::default()
        };

        config.search_java(None);
        assert_eq!(config.default_java, None);
    }

    #[test]
    fn test_legacy_default_java_table_deserialization() {
        let legacy_toml = r#"
            [default_java]
            path = "/usr/lib/jvm/java-21/bin/java"
            source = "discovered"

            [default_java.info]
            version = "21.0.2"
            major_version = 21
            vendor = "Eclipse Adoptium"
            is_64bit = true
        "#;

        let config: LauncherConfig =
            toml::from_str(legacy_toml).expect("failed to parse legacy default_java table");
        assert_eq!(
            config.default_java,
            Some(PathBuf::from("/usr/lib/jvm/java-21/bin/java"))
        );

        // Re-serializing upgrades the config to the new path-only string format.
        let serialized = toml::to_string_pretty(&config).expect("failed to serialize config");
        assert!(serialized.contains("default_java = \"/usr/lib/jvm/java-21/bin/java\""));
        assert!(!serialized.contains("[default_java]"));

        // Minimal legacy table without optional `source`/`arch` fields still parses.
        let minimal_legacy_toml = r#"
            [default_java]
            path = "/opt/jdk17/bin/java"
        "#;
        let minimal: LauncherConfig = toml::from_str(minimal_legacy_toml)
            .expect("failed to parse minimal legacy default_java table");
        assert_eq!(
            minimal.default_java,
            Some(PathBuf::from("/opt/jdk17/bin/java"))
        );
    }

    #[test]
    fn test_find_java_and_default_java_lookup() {
        let java17 = mock_java_entry(
            PathBuf::from("/jvm/java17/bin/java"),
            17,
            "17.0.12",
            java::JavaSource::Imported,
        );
        let java21 = mock_java_entry(
            PathBuf::from("/jvm/java21/bin/java"),
            21,
            "21.0.5",
            java::JavaSource::Discovered,
        );

        let mut config = LauncherConfig {
            java_list: vec![java21.clone(), java17.clone()],
            default_java: None,
            ..Default::default()
        };

        assert_eq!(config.find_java(&java17.path), Some(&java17));
        assert_eq!(config.find_java(&java21.path), Some(&java21));
        assert_eq!(config.find_java(Path::new("/jvm/missing/bin/java")), None);
        assert_eq!(config.default_java(), None);

        config.default_java = Some(java21.path.clone());
        assert_eq!(config.default_java(), Some(&java21));

        // Dangling path not present in java_list resolves to None.
        config.default_java = Some(PathBuf::from("/jvm/dangling/bin/java"));
        assert_eq!(config.default_java(), None);
    }

    #[test]
    fn test_search_java_preserves_existing_default_java() {
        let temp = TempDirGuard::create_in_temp("preserve_default_java")
            .expect("failed to create temp test dir");
        let fake_java = temp.path().join("java");
        fs::write(&fake_java, b"").expect("failed to create mock java file");

        let mock_java = JavaInstallation {
            path: fake_java.clone(),
            info: crate::java::JavaInfo {
                version: "17.0.1".to_string(),
                major_version: 17,
                vendor: Some("CustomVendor".to_string()),
                is_64bit: true,
                arch: None,
            },
            source: java::JavaSource::Imported,
        };
        let mut config = LauncherConfig {
            java_list: vec![mock_java.clone()],
            default_java: Some(fake_java.clone()),
            ..Default::default()
        };

        config.search_java(None);
        assert_eq!(config.default_java, Some(fake_java));
        assert_eq!(config.default_java(), Some(&mock_java));
    }

    #[test]
    fn test_search_java_clears_missing_default_java() {
        let mut config = LauncherConfig {
            default_java: Some(PathBuf::from("/mock/nonexistent/custom/java")),
            ..Default::default()
        };

        config.search_java(None);
        assert_eq!(config.default_java, None);
    }

    fn mock_java_entry(
        path: PathBuf,
        major: u32,
        version: &str,
        source: java::JavaSource,
    ) -> JavaInstallation {
        JavaInstallation {
            path,
            info: crate::java::JavaInfo {
                version: version.to_string(),
                major_version: major,
                vendor: Some("MockVendor".to_string()),
                is_64bit: true,
                arch: None,
            },
            source,
        }
    }

    #[test]
    fn test_apply_discovered_java_updates_list_and_tracks_changes() {
        let temp = TempDirGuard::create_in_temp("apply_discovered_java")
            .expect("failed to create temp test dir");
        let imported_path = temp.path().join("imported_java");
        let discovered_path = temp.path().join("discovered_java");
        let orphan_existing_path = temp.path().join("orphan_existing_java");
        fs::write(&imported_path, b"").expect("create imported java file");
        fs::write(&discovered_path, b"").expect("create discovered java file");
        fs::write(&orphan_existing_path, b"").expect("create orphan java file");

        let imported = mock_java_entry(
            imported_path.clone(),
            17,
            "17.0.10",
            java::JavaSource::Imported,
        );
        let discovered =
            mock_java_entry(discovered_path, 21, "21.0.5", java::JavaSource::Discovered);

        let mut config = LauncherConfig {
            java_list: vec![imported.clone()],
            default_java: Some(imported_path.clone()),
            ..Default::default()
        };

        // First apply merges discovered Java and persists it into self.java_list.
        assert!(config.apply_discovered_java(vec![discovered.clone()]));
        assert_eq!(config.java_list, vec![discovered.clone(), imported.clone()]);
        assert_eq!(config.default_java, Some(imported_path));
        assert_eq!(config.default_java(), Some(&imported));

        // Re-applying identical discovered list reports no change.
        assert!(!config.apply_discovered_java(vec![discovered.clone()]));

        // Missing default_java is cleared and reported as a change.
        config.default_java = Some(temp.path().join("deleted_java"));
        assert!(config.apply_discovered_java(vec![discovered.clone()]));
        assert_eq!(config.default_java, None);

        // Existing file that is not present in merged java_list is also cleared.
        config.default_java = Some(orphan_existing_path);
        assert!(config.apply_discovered_java(vec![discovered]));
        assert_eq!(config.default_java, None);
    }

    #[test]
    fn test_apply_discovered_java_refreshes_default_java_info() {
        use craftport_common::arch::Arch;

        let temp = TempDirGuard::create_in_temp("refresh_default_java")
            .expect("failed to create temp test dir");
        let java_path = temp.path().join("java21");
        fs::write(&java_path, b"").expect("create java file");

        let old_default = mock_java_entry(
            java_path.clone(),
            21,
            "21.0.2",
            java::JavaSource::Discovered,
        );
        let mut refreshed = mock_java_entry(
            java_path.clone(),
            21,
            "21.0.2",
            java::JavaSource::Discovered,
        );
        refreshed.info.arch = Some(Arch::Aarch64);

        let mut config = LauncherConfig {
            java_list: vec![old_default],
            default_java: Some(java_path.clone()),
            ..Default::default()
        };

        assert!(config.apply_discovered_java(vec![refreshed.clone()]));
        assert_eq!(config.default_java, Some(java_path));
        assert_eq!(config.default_java(), Some(&refreshed));
        assert_eq!(config.java_list, vec![refreshed.clone()]);

        // Applying the same refreshed discovery again reports no change.
        assert!(!config.apply_discovered_java(vec![refreshed]));
    }

    #[test]
    fn test_add_java_inserts_sorted_and_rejects_duplicates() {
        let java8 = mock_java_entry(
            PathBuf::from("/jvm/java8/bin/java"),
            8,
            "1.8.0_402",
            java::JavaSource::Imported,
        );
        let java21 = mock_java_entry(
            PathBuf::from("/jvm/java21/bin/java"),
            21,
            "21.0.5",
            java::JavaSource::Managed,
        );
        let java17 = mock_java_entry(
            PathBuf::from("/jvm/java17/bin/java"),
            17,
            "17.0.12",
            java::JavaSource::Imported,
        );

        let mut config = LauncherConfig::default();
        assert!(config.add_java(java8.clone()));
        assert!(config.add_java(java21.clone()));
        assert!(config.add_java(java17.clone()));

        // Duplicate path must return false and not be inserted again.
        assert!(!config.add_java(java17.clone()));
        assert_eq!(config.java_list, vec![java21, java17, java8]);
    }

    #[test]
    fn test_remove_java_updates_list_and_default_java() {
        let java17 = mock_java_entry(
            PathBuf::from("/jvm/java17/bin/java"),
            17,
            "17.0.12",
            java::JavaSource::Imported,
        );
        let java21 = mock_java_entry(
            PathBuf::from("/jvm/java21/bin/java"),
            21,
            "21.0.5",
            java::JavaSource::Managed,
        );
        let orphan_default_path = PathBuf::from("/jvm/orphan/bin/java");

        let mut config = LauncherConfig {
            java_list: vec![java21.clone(), java17.clone()],
            default_java: Some(java21.path.clone()),
            ..Default::default()
        };

        // Removing a non-default entry preserves default_java and remaining list entries.
        assert!(config.remove_java(&java17.path));
        assert_eq!(config.java_list, vec![java21.clone()]);
        assert_eq!(config.default_java, Some(java21.path.clone()));

        // Removing the current default_java removes it from java_list and resets default_java.
        assert!(config.remove_java(&java21.path));
        assert!(config.java_list.is_empty());
        assert_eq!(config.default_java, None);

        // Removing a path that only exists in default_java still reports a change and clears it.
        config.default_java = Some(orphan_default_path.clone());
        assert!(config.remove_java(&orphan_default_path));
        assert_eq!(config.default_java, None);

        // Removing an absent path returns false and leaves state untouched.
        config.java_list = vec![java17.clone()];
        config.default_java = Some(java17.path.clone());
        assert!(!config.remove_java(Path::new("/jvm/nonexistent/bin/java")));
        assert_eq!(config.java_list, vec![java17.clone()]);
        assert_eq!(config.default_java, Some(java17.path));
    }
}
