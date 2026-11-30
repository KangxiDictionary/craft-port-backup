// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;
use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;
use tracing::info;

use crate::CoreError;
use crate::Instance;
use crate::Result;

const CONFIG_NAME: &str = "instances.toml";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct InstancesConfig {
    /// ID of the currently selected instance
    pub active_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct InstanceManager {
    /// Root directory path where instances are located
    pub versions_dir: PathBuf,
    /// List of currently scanned instances (sorted by last_play_at in descending order)
    pub instances: Vec<Instance>,
    /// The directory where the configuration file is located.
    pub config_dir: PathBuf,
    /// Configuration file for instance management.
    pub config: InstancesConfig,
}

impl InstanceManager {
    /// Update the instance list and save it.
    pub fn refresh(&mut self, cleanup: bool) -> Result<()> {
        self.instances = Instance::discover_all(&self.versions_dir, cleanup)?;

        info!(
            "Find {} versions in {}",
            self.instances.len(),
            self.versions_dir.display()
        );

        if self.config.active_id.is_none() {
            self.config.active_id = self.instances.first().map(|ins| ins.id().to_string());
        }

        self.save()?;

        Ok(())
    }

    pub fn load(versions_dir: PathBuf, config_dir: PathBuf) -> Result<Self> {
        let mut mgr = Self {
            versions_dir,
            instances: Vec::new(),
            config_dir,
            config: Default::default(),
        };

        let path = mgr.config_file();

        if path.exists() {
            info!("Loading instances configuration from {}", path.display());

            let content = fs::read_to_string(path.clone())
                .map_err(|source| CoreError::Io { path, source })?;

            if let Ok(config) = toml::from_str(&content) {
                mgr.config = config;
            }
        }

        // Load the instance during initialization and delete the instance that failed to install.
        mgr.refresh(true)?;

        Ok(mgr)
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join(CONFIG_NAME)
    }

    pub fn save(&self) -> Result<()> {
        let content = toml::to_string_pretty(&self.config)?;
        let path = self.config_file();
        acl_common::fs::write_atomic(path.clone(), content.as_bytes()).map_err(|source| {
            CoreError::Io {
                path: path.clone(),
                source,
            }
        })?;

        info!("Instances configuration saved to {}", path.display());
        Ok(())
    }

    /// Set the currently selected instance.
    pub fn set_active_instance(&mut self, id: &str) -> Result<&Instance> {
        self.instances
            .iter()
            .position(|instance| instance.id() == id)
            .map(|i| {
                self.config.active_id = Some(id.to_string());
                &self.instances[i]
            })
            .ok_or(CoreError::InstanceNotFound { id: id.to_owned() })
    }

    /// Delete the instance and its local files
    /// If the instance is the currently selected one, switch to the first instance by most recent play time.
    pub fn remove_instance(&mut self, id: &str) -> Result<()> {
        let instance = self
            .instances
            .iter()
            .position(|instance| instance.id() == id)
            .map(|i| self.instances.remove(i))
            .ok_or(CoreError::InstanceNotFound { id: id.to_owned() })?;

        if self.config.active_id == Some(id.to_string()) {
            if let Some(first) = self.instances.first() {
                self.config.active_id = Some(first.id().to_owned());
            } else {
                self.config.active_id = None;
            }
        }
        instance.delete()
    }

    pub fn active_instance(&self) -> Option<&Instance> {
        let active_id = self.config.active_id.as_deref()?;
        self.instances.iter().find(|ins| ins.id() == active_id)
    }

    pub fn active_instance_mut(&mut self) -> Option<&mut Instance> {
        let active_id = self.config.active_id.as_deref()?;
        self.instances.iter_mut().find(|ins| ins.id() == active_id)
    }

    pub fn instance(&self, id: &str) -> Option<&Instance> {
        self.instances.iter().find(|ins| ins.id() == id)
    }

    pub fn instance_mut(&mut self, id: &str) -> Option<&mut Instance> {
        self.instances.iter_mut().find(|ins| ins.id() == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acl_common::fs::TempDirGuard;

    fn save_test_instance(
        id: &str,
        name: &str,
        game_version: &str,
        versions_dir: &std::path::Path,
    ) {
        let instance = Instance::new(id, name, game_version, versions_dir).unwrap();
        instance.save_config().unwrap();
    }

    #[test]
    fn test_manager_config_file_path() {
        let guard =
            TempDirGuard::create_in_temp("config_path").expect("failed to create temp test dir");
        let mgr = InstanceManager {
            config_dir: guard.path().to_path_buf(),
            ..Default::default()
        };
        assert_eq!(mgr.config_file(), guard.path().join("instances.toml"));
    }

    #[test]
    fn test_manager_load_creates_default_when_missing() {
        let temp =
            TempDirGuard::create_in_temp("load_missing").expect("failed to create temp test dir");
        let versions_dir = temp.path().join("versions");
        let config_dir = temp.path().join("config");
        fs::create_dir_all(&versions_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();

        let mgr = InstanceManager::load(versions_dir.clone(), config_dir.clone()).unwrap();
        assert_eq!(mgr.versions_dir, versions_dir);
        assert_eq!(mgr.config_dir, config_dir);
        assert!(mgr.instances.is_empty());
        assert_eq!(mgr.config.active_id, None);
        assert!(mgr.config_file().exists());
    }

    #[test]
    fn test_manager_load_existing_config() {
        let temp =
            TempDirGuard::create_in_temp("load_existing").expect("failed to create temp test dir");
        let versions_dir = temp.path().join("versions");
        let config_dir = temp.path().join("config");
        fs::create_dir_all(&versions_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();

        let config_content = "active_id = \"preset-id\"\n";
        fs::write(config_dir.join("instances.toml"), config_content).unwrap();

        let mgr = InstanceManager::load(versions_dir, config_dir).unwrap();
        assert_eq!(mgr.config.active_id, Some("preset-id".to_string()));
    }

    #[test]
    fn test_manager_refresh_auto_selects_first_instance() {
        let temp =
            TempDirGuard::create_in_temp("refresh_select").expect("failed to create temp test dir");
        let versions_dir = temp.path().join("versions");
        let config_dir = temp.path().join("config");
        fs::create_dir_all(&versions_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();

        save_test_instance("inst1", "Instance One", "1.20.4", &versions_dir);
        save_test_instance("inst2", "Instance Two", "1.21", &versions_dir);

        let mgr = InstanceManager::load(versions_dir, config_dir).unwrap();
        assert_eq!(mgr.instances.len(), 2);
        assert!(mgr.config.active_id.is_some());
        let active = mgr.config.active_id.as_deref().unwrap();
        assert!(active == "inst1" || active == "inst2");
    }

    #[test]
    fn test_manager_set_active_instance_success_and_not_found() {
        let temp =
            TempDirGuard::create_in_temp("set_active").expect("failed to create temp test dir");
        let versions_dir = temp.path().join("versions");
        let config_dir = temp.path().join("config");
        fs::create_dir_all(&versions_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();

        save_test_instance("inst1", "Instance One", "1.20.4", &versions_dir);
        save_test_instance("inst2", "Instance Two", "1.21", &versions_dir);

        let mut mgr = InstanceManager::load(versions_dir, config_dir).unwrap();
        let selected = mgr.set_active_instance("inst2").unwrap();
        assert_eq!(selected.id(), "inst2");
        assert_eq!(mgr.config.active_id, Some("inst2".to_string()));

        let err = mgr.set_active_instance("nonexistent").unwrap_err();
        match err {
            CoreError::InstanceNotFound { id } => assert_eq!(id, "nonexistent"),
            other => panic!("Unexpected error: {other:?}"),
        }
    }

    #[test]
    fn test_manager_remove_active_instance_fallback() {
        let temp = TempDirGuard::create_in_temp("remove_fallback")
            .expect("failed to create temp test dir");
        let versions_dir = temp.path().join("versions");
        let config_dir = temp.path().join("config");
        fs::create_dir_all(&versions_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();

        save_test_instance("inst1", "Instance One", "1.20.4", &versions_dir);
        save_test_instance("inst2", "Instance Two", "1.21", &versions_dir);

        let mut mgr = InstanceManager::load(versions_dir.clone(), config_dir).unwrap();
        mgr.set_active_instance("inst1").unwrap();
        assert_eq!(mgr.config.active_id, Some("inst1".to_string()));

        mgr.remove_instance("inst1").unwrap();
        assert_eq!(mgr.instances.len(), 1);
        assert_eq!(mgr.instances[0].id(), "inst2");
        assert_eq!(mgr.config.active_id, Some("inst2".to_string()));
        assert!(!versions_dir.join("inst1").exists());
        assert!(versions_dir.join("inst2").exists());
    }

    #[test]
    fn test_manager_remove_last_instance_clears_active() {
        let temp =
            TempDirGuard::create_in_temp("remove_last").expect("failed to create temp test dir");
        let versions_dir = temp.path().join("versions");
        let config_dir = temp.path().join("config");
        fs::create_dir_all(&versions_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();

        save_test_instance("inst1", "Instance One", "1.20.4", &versions_dir);

        let mut mgr = InstanceManager::load(versions_dir.clone(), config_dir).unwrap();
        assert_eq!(mgr.config.active_id, Some("inst1".to_string()));

        mgr.remove_instance("inst1").unwrap();
        assert!(mgr.instances.is_empty());
        assert_eq!(mgr.config.active_id, None);
        assert!(!versions_dir.join("inst1").exists());
    }

    #[test]
    fn test_manager_remove_non_active_instance_preserves_active() {
        let temp = TempDirGuard::create_in_temp("remove_non_active")
            .expect("failed to create temp test dir");
        let versions_dir = temp.path().join("versions");
        let config_dir = temp.path().join("config");
        fs::create_dir_all(&versions_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();

        save_test_instance("inst1", "Instance One", "1.20.4", &versions_dir);
        save_test_instance("inst2", "Instance Two", "1.21", &versions_dir);

        let mut mgr = InstanceManager::load(versions_dir.clone(), config_dir).unwrap();
        mgr.set_active_instance("inst1").unwrap();

        mgr.remove_instance("inst2").unwrap();
        assert_eq!(mgr.instances.len(), 1);
        assert_eq!(mgr.config.active_id, Some("inst1".to_string()));
        assert!(!versions_dir.join("inst2").exists());
    }

    #[test]
    fn test_manager_remove_nonexistent_instance_fails() {
        let temp = TempDirGuard::create_in_temp("remove_nonexistent")
            .expect("failed to create temp test dir");
        let versions_dir = temp.path().join("versions");
        let config_dir = temp.path().join("config");
        fs::create_dir_all(&versions_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();

        let mut mgr = InstanceManager::load(versions_dir, config_dir).unwrap();
        let err = mgr.remove_instance("missing").unwrap_err();
        match err {
            CoreError::InstanceNotFound { id } => assert_eq!(id, "missing"),
            other => panic!("Unexpected error: {other:?}"),
        }
    }

    #[test]
    fn test_manager_save_atomic_persists_config() {
        let temp =
            TempDirGuard::create_in_temp("save_atomic").expect("failed to create temp test dir");
        let versions_dir = temp.path().join("versions");
        let config_dir = temp.path().join("config");
        fs::create_dir_all(&versions_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();

        let mut mgr = InstanceManager::load(versions_dir, config_dir.clone()).unwrap();
        mgr.config.active_id = Some("saved-instance".to_string());
        mgr.save().unwrap();

        let loaded_content = fs::read_to_string(config_dir.join("instances.toml")).unwrap();
        let parsed: InstancesConfig = toml::from_str(&loaded_content).unwrap();
        assert_eq!(parsed.active_id, Some("saved-instance".to_string()));
    }

    #[test]
    fn test_manager_active_instance_and_mut() {
        let temp = TempDirGuard::create_in_temp("active_instance")
            .expect("failed to create temp test dir");
        let versions_dir = temp.path().join("versions");
        let config_dir = temp.path().join("config");
        fs::create_dir_all(&versions_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();

        save_test_instance("inst_a", "Instance A", "1.20.1", &versions_dir);
        save_test_instance("inst_b", "Instance B", "1.21.1", &versions_dir);

        let mut mgr = InstanceManager::load(versions_dir, config_dir).unwrap();

        // 1. Initial state has an active instance matching config.active_id
        let initial_active_id = mgr.config.active_id.clone();
        assert_eq!(
            mgr.active_instance().map(|i| i.id().to_string()),
            initial_active_id
        );

        // 2. Set active to inst_a and mutate via active_instance_mut
        mgr.set_active_instance("inst_a").unwrap();
        assert_eq!(mgr.active_instance().map(|i| i.id()), Some("inst_a"));

        if let Some(active_mut) = mgr.active_instance_mut() {
            active_mut.config.name = "Instance A Modified".to_string();
        }
        assert_eq!(
            mgr.active_instance().map(|i| i.config.name.as_str()),
            Some("Instance A Modified")
        );

        // 3. Switch active instance to inst_b
        mgr.set_active_instance("inst_b").unwrap();
        assert_eq!(mgr.active_instance().map(|i| i.id()), Some("inst_b"));

        // 4. Nonexistent active_id returns None
        mgr.config.active_id = Some("missing_id".to_string());
        assert!(mgr.active_instance().is_none());
        assert!(mgr.active_instance_mut().is_none());

        // 5. None active_id returns None
        mgr.config.active_id = None;
        assert!(mgr.active_instance().is_none());
        assert!(mgr.active_instance_mut().is_none());
    }

    #[test]
    fn test_manager_instance_and_instance_mut() {
        let temp = TempDirGuard::create_in_temp("instance_lookup")
            .expect("failed to create temp test dir");
        let versions_dir = temp.path().join("versions");
        let config_dir = temp.path().join("config");
        fs::create_dir_all(&versions_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();

        save_test_instance("inst_1", "Instance One", "1.20.1", &versions_dir);
        save_test_instance("inst_2", "Instance Two", "1.21.1", &versions_dir);

        let mut mgr = InstanceManager::load(versions_dir, config_dir).unwrap();

        // 1. Existing instance lookup
        let inst1 = mgr.instance("inst_1");
        assert!(inst1.is_some());
        assert_eq!(inst1.map(|i| i.config.name.as_str()), Some("Instance One"));

        // 2. Mutable instance lookup and modification
        if let Some(inst_mut) = mgr.instance_mut("inst_1") {
            inst_mut.config.name = "Instance One Renamed".to_string();
        }
        assert_eq!(
            mgr.instance("inst_1").map(|i| i.config.name.as_str()),
            Some("Instance One Renamed")
        );

        // 3. Nonexistent instance lookup returns None
        assert!(mgr.instance("nonexistent").is_none());
        assert!(mgr.instance_mut("nonexistent").is_none());
    }

    #[test]
    fn test_manager_load_cleans_up_installing_and_refresh_preserves() {
        let temp = TempDirGuard::create_in_temp("cleanup_installing")
            .expect("failed to create temp test dir");
        let versions_dir = temp.path().join("versions");
        let config_dir = temp.path().join("config");
        fs::create_dir_all(&versions_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();

        save_test_instance("ready_inst", "Ready Instance", "1.21.1", &versions_dir);

        let stale = Instance::new("stale_inst", "Stale Instance", "1.21.1", &versions_dir).unwrap();
        fs::create_dir_all(&stale.dir).unwrap();
        stale.mark_installing().unwrap();

        // Initial load enables cleanup = true and removes incomplete installing directories
        let mut mgr = InstanceManager::load(versions_dir.clone(), config_dir).unwrap();
        assert_eq!(mgr.instances.len(), 1);
        assert_eq!(mgr.instances[0].id(), "ready_inst");
        assert!(!stale.dir.exists());
        assert!(versions_dir.join("ready_inst").exists());

        // Subsequent refresh(false) leaves currently installing directories intact
        let in_progress =
            Instance::new("active_inst", "Active Instance", "1.21.1", &versions_dir).unwrap();
        fs::create_dir_all(&in_progress.dir).unwrap();
        in_progress.mark_installing().unwrap();

        mgr.refresh(false).unwrap();
        assert_eq!(mgr.instances.len(), 1);
        assert_eq!(mgr.instances[0].id(), "ready_inst");
        assert!(in_progress.dir.exists());
    }
}
