// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Installed resources: the files on disk joined with their provenance
//! metadata.
//!
//! [`crate::mods`] stays the low-level "file in, file out" layer; this module
//! adds the metadata pairing that update checks, dependency deduplication and
//! the resource pages need.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use craftport_common::fs::is_safe_filename;
use craftport_minecraft::{
    AssetItemData, AssetVersion, DISABLED_SUFFIX, ProjectHost, ResourceMetadata, metadata,
};
use tracing::warn;

use crate::{CoreError, Result};

/// Extensions recognised as installed resources.
const RESOURCE_EXTENSIONS: &[&str] = &["jar", "zip"];

/// A resource file on disk, with its metadata when known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceEntry {
    /// Real file name on disk, including the `.disabled` suffix when disabled.
    pub file_name: String,
    /// Display name: file name without extension and without the disabled suffix.
    pub display_name: String,
    pub path: PathBuf,
    pub enabled: bool,
    pub size: u64,
    pub metadata: Option<ResourceMetadata>,
}

impl ResourceEntry {
    /// Provider and project id, when the provenance is known.
    pub fn project_key(&self) -> Option<(ProjectHost, &str)> {
        self.metadata
            .as_ref()
            .map(|metadata| (metadata.provider, metadata.project_id.as_str()))
    }

    /// Version label for the UI, falling back to an empty string.
    pub fn version_label(&self) -> &str {
        self.metadata
            .as_ref()
            .map_or("", |metadata| metadata.version_number.as_str())
    }
}

/// Result of scanning a resource directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceScan {
    pub entries: Vec<ResourceEntry>,
    /// Metadata slugs removed because their file no longer exists.
    pub orphans_removed: Vec<String>,
    /// Number of files that have no metadata (imported or manually added).
    pub unknown: usize,
}

/// Whether `file_name` looks like a resource file the launcher can manage.
fn is_resource_file(file_name: &str) -> bool {
    if file_name.starts_with('.') || file_name.contains('/') || file_name.contains('\\') {
        return false;
    }

    let without_disabled = file_name.strip_suffix(DISABLED_SUFFIX).unwrap_or(file_name);

    Path::new(without_disabled)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            RESOURCE_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// Strip the resource extension and the disabled suffix from a file name.
fn display_name_of(file_name: &str) -> String {
    let without_disabled = file_name.strip_suffix(DISABLED_SUFFIX).unwrap_or(file_name);

    Path::new(without_disabled)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(without_disabled)
        .to_string()
}

/// Scan `resource_dir` and pair every file with its metadata.
///
/// Metadata whose file disappeared (removed outside the launcher) is cleaned up,
/// which mirrors Prism Launcher's orphan handling.
pub fn scan(resource_dir: &Path) -> Result<ResourceScan> {
    let entries = match fs::read_dir(resource_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ResourceScan::default());
        }
        Err(source) => {
            return Err(CoreError::Io {
                path: resource_dir.to_path_buf(),
                source,
            });
        }
    };

    let by_file_name = metadata_index(resource_dir);

    let mut files: Vec<(String, PathBuf, u64)> = Vec::new();

    for entry in entries {
        let entry = entry.map_err(|source| CoreError::Io {
            path: resource_dir.to_path_buf(),
            source,
        })?;

        let Ok(file_name) = entry.file_name().into_string() else {
            warn!(
                "Skipping resource with non-UTF-8 file name: {:?}",
                entry.path()
            );
            continue;
        };

        if !is_resource_file(&file_name) {
            continue;
        }

        let path = entry.path();

        let Ok(metadata) = entry.metadata() else {
            continue;
        };

        if !metadata.is_file() {
            continue;
        }

        files.push((file_name, path, metadata.len()));
    }

    let present: Vec<String> = files.iter().map(|(name, _, _)| name.clone()).collect();
    let orphans_removed = metadata::cleanup_orphans(resource_dir, &present);

    let mut resources = Vec::with_capacity(files.len());
    let mut unknown = 0;

    for (file_name, path, size) in files {
        let metadata = by_file_name
            .get(&file_name)
            .or_else(|| {
                // The file may have been disabled after it was recorded.
                let stripped = file_name
                    .strip_suffix(DISABLED_SUFFIX)
                    .unwrap_or(&file_name);
                by_file_name.get(stripped)
            })
            .cloned();

        if metadata.is_none() {
            unknown += 1;
        }

        resources.push(ResourceEntry {
            display_name: display_name_of(&file_name),
            enabled: !file_name.ends_with(DISABLED_SUFFIX),
            file_name,
            path,
            size,
            metadata,
        });
    }

    resources.sort_by(|a, b| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
            .then_with(|| a.file_name.cmp(&b.file_name))
    });

    Ok(ResourceScan {
        entries: resources,
        orphans_removed,
        unknown,
    })
}

/// Map both the recorded and the currently-enabled file name to its metadata.
fn metadata_index(resource_dir: &Path) -> HashMap<String, ResourceMetadata> {
    let mut index = HashMap::new();

    for metadata in metadata::load_all(resource_dir) {
        if is_safe_filename(&metadata.filename) && !metadata.filename.is_empty() {
            index.insert(metadata.filename.clone(), metadata.clone());

            let enabled_name = metadata
                .filename
                .strip_suffix(DISABLED_SUFFIX)
                .unwrap_or(&metadata.filename)
                .to_string();

            index.entry(enabled_name).or_insert(metadata);
        }
    }

    index
}

/// Metadata of every resource in `resource_dir` that has provenance.
pub fn installed_metadata(resource_dir: &Path) -> Vec<ResourceMetadata> {
    metadata::load_all(resource_dir)
}

/// Provider/project pairs already present in `resource_dir`.
pub fn installed_projects(resource_dir: &Path) -> HashSet<(ProjectHost, String)> {
    installed_metadata(resource_dir)
        .into_iter()
        .map(|metadata| (metadata.provider, metadata.project_id))
        .collect()
}

/// Write the metadata document for a freshly installed resource.
pub fn record_install(
    resource_dir: &Path,
    item: &AssetItemData,
    version: &AssetVersion,
    file_name: &str,
) -> Result<ResourceMetadata> {
    let document = ResourceMetadata::from_selection(item, version, file_name);

    metadata::save(resource_dir, &document)
        .map_err(|err| CoreError::ResourceMetadata(err.to_string()))?;

    Ok(document)
}

/// Remove the metadata document of a resource that is being deleted.
pub fn forget_install(resource_dir: &Path, slug: &str) -> Result<()> {
    metadata::remove(resource_dir, slug).map_err(|err| CoreError::ResourceMetadata(err.to_string()))
}

/// Update the recorded file name after a resource was renamed (for example when
/// it is enabled or disabled).
pub fn rename_install(resource_dir: &Path, slug: &str, file_name: &str) -> Result<()> {
    let Some(mut document) = metadata::load(resource_dir, slug)
        .map_err(|err| CoreError::ResourceMetadata(err.to_string()))?
    else {
        return Ok(());
    };

    document.filename = file_name.to_string();

    metadata::save(resource_dir, &document)
        .map_err(|err| CoreError::ResourceMetadata(err.to_string()))
}

/// Directory that stores the metadata documents of `resource_dir`.
pub fn index_dir(resource_dir: &Path) -> PathBuf {
    metadata::index_dir(resource_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use craftport_common::fs::TempDirGuard;
    use craftport_minecraft::{
        AssetFile, AssetItemData, AssetVersion, ProjectType, ReleaseType, ResourceMetadata,
    };

    fn item() -> AssetItemData {
        AssetItemData {
            host: ProjectHost::Modrinth,
            project_type: ProjectType::Mod,
            project_id: "AAN8mvZF".to_string(),
            title: "Sodium".to_string(),
            author: "author".to_string(),
            description: String::new(),
            icon_url: None,
            downloads: 1,
            display_categories: Vec::new(),
            latest_version: None,
            website_url: None,
        }
    }

    fn version() -> AssetVersion {
        AssetVersion {
            host: ProjectHost::Modrinth,
            id: "hvqBIM5n".to_string(),
            project_id: "AAN8mvZF".to_string(),
            name: "Sodium 0.5.11".to_string(),
            version_number: "0.5.11".to_string(),
            release_type: ReleaseType::Release,
            game_versions: vec!["1.20.1".to_string()],
            loaders: vec!["fabric".to_string()],
            date_published: "2026-01-01T00:00:00Z".to_string(),
            downloads: 1,
            primary_file: Some(AssetFile {
                url: "https://example.com/sodium.jar".to_string(),
                filename: "sodium.jar".to_string(),
                size: 4,
                sha1: Some("a".repeat(40)),
                sha512: None,
            }),
            dependencies: Vec::new(),
        }
    }

    fn write(dir: &Path, name: &str, content: &[u8]) {
        fs::write(dir.join(name), content).expect("write resource file");
    }

    #[test]
    fn test_is_resource_file() {
        assert!(is_resource_file("sodium.jar"));
        assert!(is_resource_file("sodium.jar.disabled"));
        assert!(is_resource_file("pack.ZIP"));
        assert!(!is_resource_file(".hidden.jar"));
        assert!(!is_resource_file("notes.txt"));
        assert!(!is_resource_file("folder"));
        assert!(!is_resource_file("nested/sodium.jar"));
    }

    #[test]
    fn test_display_name_of() {
        assert_eq!(
            display_name_of("sodium-fabric-0.5.11.jar"),
            "sodium-fabric-0.5.11"
        );
        assert_eq!(display_name_of("sodium.jar.disabled"), "sodium");
        assert_eq!(display_name_of("no-extension"), "no-extension");
    }

    #[test]
    fn test_scan_pairs_files_with_metadata() {
        let temp = TempDirGuard::create_in_temp("resource_scan").expect("temp dir");
        let dir = temp.path();

        write(dir, "sodium.jar", b"data");
        write(dir, "manual.jar", b"data");
        write(dir, "jei.jar.disabled", b"data");
        write(dir, ".index-placeholder", b"");

        let sodium = record_install(dir, &item(), &version(), "sodium.jar").expect("record");
        let mut jei = ResourceMetadata::from_selection(&item(), &version(), "jei.jar.disabled");
        jei.slug = "JEI-238222".to_string();
        jei.name = "JEI".to_string();
        jei.filename = "jei.jar.disabled".to_string();
        jei.provider = ProjectHost::CurseForge;
        metadata::save(dir, &jei).expect("save jei");

        let scan = scan(dir).expect("scan");

        assert_eq!(scan.entries.len(), 3);
        assert_eq!(scan.unknown, 1);
        assert!(scan.orphans_removed.is_empty());

        let sodium_entry = scan
            .entries
            .iter()
            .find(|entry| entry.file_name == "sodium.jar")
            .expect("sodium entry");
        assert!(sodium_entry.enabled);
        assert_eq!(sodium_entry.display_name, "sodium");
        assert_eq!(
            sodium_entry.metadata.as_ref().map(|m| m.slug.as_str()),
            Some(sodium.slug.as_str())
        );

        let jei_entry = scan
            .entries
            .iter()
            .find(|entry| entry.file_name == "jei.jar.disabled")
            .expect("jei entry");
        assert!(!jei_entry.enabled);
        assert_eq!(jei_entry.display_name, "jei");
        assert!(jei_entry.metadata.is_some());

        let manual = scan
            .entries
            .iter()
            .find(|entry| entry.file_name == "manual.jar")
            .expect("manual entry");
        assert!(manual.metadata.is_none());
    }

    #[test]
    fn test_scan_removes_orphan_metadata() {
        let temp = TempDirGuard::create_in_temp("resource_orphan").expect("temp dir");
        let dir = temp.path();

        let document = record_install(dir, &item(), &version(), "sodium.jar").expect("record");
        assert!(metadata::load(dir, &document.slug).expect("load").is_some());

        // No file was written for it.
        let scan = scan(dir).expect("scan");

        assert!(scan.entries.is_empty());
        assert_eq!(scan.orphans_removed, vec![document.slug.clone()]);
        assert!(metadata::load(dir, &document.slug).expect("load").is_none());
    }

    #[test]
    fn test_scan_missing_directory_is_empty() {
        let temp = TempDirGuard::create_in_temp("resource_missing_dir").expect("temp dir");
        let scan = scan(&temp.path().join("mods")).expect("scan");

        assert!(scan.entries.is_empty());
        assert_eq!(scan.unknown, 0);
    }

    #[test]
    fn test_installed_projects_and_rename() {
        let temp = TempDirGuard::create_in_temp("resource_projects").expect("temp dir");
        let dir = temp.path();
        write(dir, "sodium.jar", b"data");

        let document = record_install(dir, &item(), &version(), "sodium.jar").expect("record");

        let projects = installed_projects(dir);
        assert!(projects.contains(&(ProjectHost::Modrinth, "AAN8mvZF".to_string())));

        rename_install(dir, &document.slug, "sodium.jar.disabled").expect("rename");
        let reloaded = metadata::load(dir, &document.slug)
            .expect("load")
            .expect("metadata exists");
        assert_eq!(reloaded.filename, "sodium.jar.disabled");

        forget_install(dir, &document.slug).expect("forget");
        assert!(installed_metadata(dir).is_empty());
    }
}
