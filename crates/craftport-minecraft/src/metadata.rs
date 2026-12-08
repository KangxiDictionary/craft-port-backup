// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Provenance metadata for installed resources.
//!
//! Every resource installed through the launcher keeps a small JSON document in
//! `<resource dir>/.index/<slug>.json`. The document records which project and
//! version the file came from, its download information and its declared
//! dependencies. This is what makes update checks, dependency deduplication and
//! offline re-verification possible; without it a `.jar` is just a file name.
//!
//! The layout mirrors Prism Launcher's packwiz-based `.index` directory, but the
//! format is JSON rather than TOML to stay inside the dependencies Craft Port
//! already has.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use craftport_common::fs::{is_safe_filename, write_atomic};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::{
    AssetDependency, AssetFile, AssetItemData, AssetVersion, MinecraftError, ProjectHost,
    ReleaseType, Result,
};

/// Directory (inside every resource directory) holding the metadata documents.
pub const INDEX_DIR_NAME: &str = ".index";

/// Suffix that marks a resource file as disabled.
pub const DISABLED_SUFFIX: &str = ".disabled";

/// Current metadata schema version.
pub const METADATA_FORMAT_VERSION: u32 = 1;

/// Maximum length of the human-readable part of a slug.
const MAX_SLUG_NAME_LEN: usize = 48;

/// Provenance of a single installed resource file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceMetadata {
    pub format_version: u32,
    /// Stable identifier, also the metadata file name without extension.
    pub slug: String,
    /// Human-readable project name.
    pub name: String,
    /// Real file name on disk, including [`DISABLED_SUFFIX`] when disabled.
    pub filename: String,

    pub provider: ProjectHost,
    pub project_id: String,
    /// Provider-specific version identifier (Modrinth version id or CurseForge
    /// file id rendered as a string).
    pub version_id: String,
    /// CurseForge file id when the provider is CurseForge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,

    #[serde(default)]
    pub version_number: String,
    #[serde(default)]
    pub release_type: ReleaseType,
    #[serde(default)]
    pub loaders: Vec<String>,
    #[serde(default)]
    pub game_versions: Vec<String>,
    #[serde(default)]
    pub dependencies: Vec<AssetDependency>,

    /// Download information of the installed file, used for re-installation and
    /// integrity checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<AssetFile>,

    /// Project icon, so the mod list can show it without another API request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
}

impl ResourceMetadata {
    /// Build metadata from a catalogue selection.
    ///
    /// `filename` is the real name on disk so callers can pass the disabled
    /// variant when re-installing a disabled resource.
    pub fn from_selection(item: &AssetItemData, version: &AssetVersion, filename: &str) -> Self {
        Self {
            format_version: METADATA_FORMAT_VERSION,
            slug: slug_for(&item.title, &item.project_id),
            name: item.title.clone(),
            filename: filename.to_string(),
            provider: item.host,
            project_id: item.project_id.clone(),
            version_id: version.id.clone(),
            file_id: match item.host {
                ProjectHost::CurseForge => Some(version.id.clone()),
                ProjectHost::Modrinth => None,
            },
            version_number: version.version_number.clone(),
            release_type: version.release_type,
            loaders: version.loaders.clone(),
            game_versions: version.game_versions.clone(),
            dependencies: version.dependencies.clone(),
            file: version.primary_file.clone(),
            icon_url: item.icon_url.clone(),
        }
    }

    /// Identifier used for update checks: `(provider, project_id)`.
    pub fn project_key(&self) -> (ProjectHost, &str) {
        (self.provider, self.project_id.as_str())
    }

    /// Catalogue item that represents this resource, for flows that only have
    /// metadata at hand (update checks, re-installation).
    pub fn item_data(&self) -> AssetItemData {
        AssetItemData {
            host: self.provider,
            project_type: crate::ProjectType::Mod,
            project_id: self.project_id.clone(),
            title: self.name.clone(),
            author: String::new(),
            description: String::new(),
            icon_url: None,
            downloads: 0,
            display_categories: Vec::new(),
            latest_version: (!self.version_number.is_empty()).then(|| self.version_number.clone()),
            website_url: None,
        }
    }

    /// Whether the recorded file name is the disabled variant.
    pub fn is_disabled_on_disk(&self) -> bool {
        self.filename.ends_with(DISABLED_SUFFIX)
    }
}

/// Directory holding the metadata documents for a resource directory.
pub fn index_dir(resource_dir: &Path) -> PathBuf {
    resource_dir.join(INDEX_DIR_NAME)
}

/// Full path of the metadata document for `slug`.
pub fn metadata_path(resource_dir: &Path, slug: &str) -> PathBuf {
    index_dir(resource_dir).join(format!("{slug}.json"))
}

/// Build a filesystem-safe, collision-free slug for a project.
///
/// The project identifier is always appended, so two different projects that
/// share a display name still get distinct metadata files.
pub fn slug_for(name: &str, project_id: &str) -> String {
    let mut cleaned = String::with_capacity(MAX_SLUG_NAME_LEN);
    let mut last_was_separator = false;

    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            cleaned.push(ch);
            last_was_separator = false;
        } else if !last_was_separator {
            cleaned.push('-');
            last_was_separator = true;
        }

        if cleaned.len() >= MAX_SLUG_NAME_LEN {
            break;
        }
    }

    let cleaned = cleaned.trim_matches(['-', '.', '_']);

    let project = sanitize_identifier(project_id);

    if cleaned.is_empty() {
        project
    } else if project.is_empty() {
        cleaned.to_string()
    } else {
        format!("{cleaned}-{project}")
    }
}

fn sanitize_identifier(raw: &str) -> String {
    raw.chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        .take(MAX_SLUG_NAME_LEN)
        .collect()
}

/// Save (create or replace) a metadata document.
pub fn save(resource_dir: &Path, metadata: &ResourceMetadata) -> Result<()> {
    if !is_safe_filename(&metadata.slug) {
        return Err(MinecraftError::ResourceMetadataInvalid {
            slug: metadata.slug.clone(),
            reason: "slug is not a safe file name".to_string(),
        });
    }

    if !is_safe_filename(&metadata.filename) && !metadata.filename.is_empty() {
        return Err(MinecraftError::ResourceMetadataInvalid {
            slug: metadata.slug.clone(),
            reason: "recorded file name is not a safe file name".to_string(),
        });
    }

    let payload = serde_json::to_vec_pretty(metadata).map_err(|source| {
        MinecraftError::ResourceMetadataInvalid {
            slug: metadata.slug.clone(),
            reason: source.to_string(),
        }
    })?;

    write_atomic(metadata_path(resource_dir, &metadata.slug), &payload).map_err(|source| {
        MinecraftError::Io {
            path: metadata_path(resource_dir, &metadata.slug),
            source,
        }
    })
}

/// Load a single metadata document, if present.
pub fn load(resource_dir: &Path, slug: &str) -> Result<Option<ResourceMetadata>> {
    let path = metadata_path(resource_dir, slug);

    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(MinecraftError::Io { path, source }),
    };

    let parsed: ResourceMetadata = serde_json::from_slice(&bytes).map_err(|source| {
        MinecraftError::ResourceMetadataInvalid {
            slug: slug.to_string(),
            reason: source.to_string(),
        }
    })?;

    Ok(Some(parsed))
}

/// Load every metadata document in `resource_dir`, tolerating broken documents.
pub fn load_all(resource_dir: &Path) -> Vec<ResourceMetadata> {
    let dir = index_dir(resource_dir);

    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(err) => {
            warn!(
                "Failed to read resource metadata directory {}: {err}",
                dir.display()
            );
            return Vec::new();
        }
    };

    let mut documents = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();

        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }

        let Some(slug) = path.file_stem().and_then(|stem| stem.to_str()) else {
            warn!("Skipping metadata file with non-UTF-8 name: {:?}", path);
            continue;
        };

        match load(resource_dir, slug) {
            Ok(Some(metadata)) => documents.push(metadata),
            Ok(None) => {}
            Err(err) => warn!(
                "Skipping unreadable resource metadata {}: {err}",
                path.display()
            ),
        }
    }

    documents
}

/// Load every metadata document keyed by slug.
pub fn load_all_by_slug(resource_dir: &Path) -> HashMap<String, ResourceMetadata> {
    load_all(resource_dir)
        .into_iter()
        .map(|metadata| (metadata.slug.clone(), metadata))
        .collect()
}

/// Delete a metadata document. Missing documents are not an error.
pub fn remove(resource_dir: &Path, slug: &str) -> Result<()> {
    let path = metadata_path(resource_dir, slug);

    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(MinecraftError::Io { path, source }),
    }
}

/// Remove every metadata document that does not correspond to a file present in
/// `resource_dir`.
///
/// Returns the slugs that were removed.
pub fn cleanup_orphans(resource_dir: &Path, present_files: &[String]) -> Vec<String> {
    let mut removed = Vec::new();

    for metadata in load_all(resource_dir) {
        let enabled_name = metadata
            .filename
            .strip_suffix(DISABLED_SUFFIX)
            .unwrap_or(&metadata.filename)
            .to_string();

        let known = present_files.iter().any(|file| {
            file == &metadata.filename
                || file == &enabled_name
                || file == &format!("{enabled_name}{DISABLED_SUFFIX}")
        });

        if known {
            continue;
        }

        match remove(resource_dir, &metadata.slug) {
            Ok(()) => removed.push(metadata.slug),
            Err(err) => warn!(
                "Failed to remove orphaned metadata for '{}': {err}",
                metadata.slug
            ),
        }
    }

    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{sample_item, sample_version};
    use craftport_common::fs::TempDirGuard;

    #[test]
    fn test_slug_for_is_safe_and_unique() {
        assert_eq!(slug_for("Sodium", "AAN8mvZF"), "Sodium-AAN8mvZF");
        assert_eq!(slug_for("Fabric API", "P7dR8mSH"), "Fabric-API-P7dR8mSH");
        // Non-ASCII and punctuation collapse into separators.
        assert_eq!(slug_for("锂 · 电池", "abc123"), "abc123");
        assert_eq!(slug_for("", "abc123"), "abc123");
        assert_eq!(slug_for("Sodium", ""), "Sodium");

        for (name, id) in [
            ("../../etc/passwd", "x"),
            ("a/b\\c", "y"),
            (".", "z"),
            ("..", "w"),
        ] {
            let slug = slug_for(name, id);
            assert!(is_safe_filename(&slug), "unsafe slug produced: {slug}");
        }

        // Long names are truncated but still safe.
        let slug = slug_for(&"a".repeat(200), "project");
        assert!(slug.len() <= MAX_SLUG_NAME_LEN + 1 + "project".len());
        assert!(is_safe_filename(&slug));
    }

    #[test]
    fn test_from_selection_maps_both_providers() {
        let modrinth_item = sample_item(ProjectHost::Modrinth);
        let modrinth_version = sample_version(ProjectHost::Modrinth, true);
        let metadata =
            ResourceMetadata::from_selection(&modrinth_item, &modrinth_version, "sodium.jar");

        assert_eq!(metadata.provider, ProjectHost::Modrinth);
        assert_eq!(metadata.file_id, None);
        assert_eq!(metadata.version_id, modrinth_version.id);
        assert_eq!(metadata.dependencies, modrinth_version.dependencies);
        assert!(!metadata.is_disabled_on_disk());

        let curseforge_item = sample_item(ProjectHost::CurseForge);
        let curseforge_version = sample_version(ProjectHost::CurseForge, true);
        let metadata = ResourceMetadata::from_selection(
            &curseforge_item,
            &curseforge_version,
            "jei.jar.disabled",
        );

        assert_eq!(metadata.file_id, Some(curseforge_version.id.clone()));
        assert!(metadata.is_disabled_on_disk());
    }

    #[test]
    fn test_save_load_remove_roundtrip() {
        let temp = TempDirGuard::create_in_temp("metadata_roundtrip").expect("temp dir");
        let dir = temp.path();

        let metadata = ResourceMetadata::from_selection(
            &sample_item(ProjectHost::Modrinth),
            &sample_version(ProjectHost::Modrinth, true),
            "sodium.jar",
        );

        save(dir, &metadata).expect("save metadata");

        let loaded = load(dir, &metadata.slug)
            .expect("load metadata")
            .expect("metadata exists");
        assert_eq!(loaded, metadata);

        let all = load_all(dir);
        assert_eq!(all.len(), 1);

        remove(dir, &metadata.slug).expect("remove metadata");
        assert!(
            load(dir, &metadata.slug)
                .expect("load after remove")
                .is_none()
        );
        // Removing twice is not an error.
        remove(dir, &metadata.slug).expect("remove missing metadata");
    }

    #[test]
    fn test_save_rejects_unsafe_slug() {
        let temp = TempDirGuard::create_in_temp("metadata_unsafe").expect("temp dir");
        let mut metadata = ResourceMetadata::from_selection(
            &sample_item(ProjectHost::Modrinth),
            &sample_version(ProjectHost::Modrinth, true),
            "sodium.jar",
        );
        metadata.slug = "../escape".to_string();

        let err = save(temp.path(), &metadata).expect_err("unsafe slug must fail");
        assert!(matches!(
            err,
            MinecraftError::ResourceMetadataInvalid { .. }
        ));
    }

    #[test]
    fn test_load_all_skips_broken_documents() {
        let temp = TempDirGuard::create_in_temp("metadata_broken").expect("temp dir");
        let dir = temp.path();

        let metadata = ResourceMetadata::from_selection(
            &sample_item(ProjectHost::Modrinth),
            &sample_version(ProjectHost::Modrinth, true),
            "sodium.jar",
        );
        save(dir, &metadata).expect("save metadata");

        fs::write(index_dir(dir).join("broken.json"), b"{ not json").expect("write broken");

        let all = load_all(dir);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].slug, metadata.slug);
    }

    #[test]
    fn test_cleanup_orphans_keeps_matching_entries() {
        let temp = TempDirGuard::create_in_temp("metadata_orphans").expect("temp dir");
        let dir = temp.path();

        let kept = ResourceMetadata::from_selection(
            &sample_item(ProjectHost::Modrinth),
            &sample_version(ProjectHost::Modrinth, true),
            "sodium.jar",
        );
        let disabled = ResourceMetadata {
            filename: "jei.jar.disabled".to_string(),
            ..ResourceMetadata::from_selection(
                &sample_item(ProjectHost::CurseForge),
                &sample_version(ProjectHost::CurseForge, true),
                "jei.jar.disabled",
            )
        };
        let orphan = ResourceMetadata {
            name: "Gone".to_string(),
            slug: "Gone-1234".to_string(),
            filename: "gone.jar".to_string(),
            ..kept.clone()
        };

        save(dir, &kept).expect("save kept");
        save(dir, &disabled).expect("save disabled");
        save(dir, &orphan).expect("save orphan");

        let removed = cleanup_orphans(
            dir,
            &["sodium.jar".to_string(), "jei.jar.disabled".to_string()],
        );

        assert_eq!(removed, vec![orphan.slug.clone()]);
        assert!(load(dir, &orphan.slug).expect("load orphan").is_none());
        assert!(load(dir, &kept.slug).expect("load kept").is_some());
        assert!(load(dir, &disabled.slug).expect("load disabled").is_some());
    }

    #[test]
    fn test_metadata_json_is_forward_compatible() {
        let json = r#"{
            "format_version": 1,
            "slug": "Sodium-AAN8mvZF",
            "name": "Sodium",
            "filename": "sodium.jar",
            "provider": "modrinth",
            "project_id": "AAN8mvZF",
            "version_id": "hvqBIM5n",
            "unknown_future_field": true
        }"#;

        let parsed: ResourceMetadata = serde_json::from_str(json).expect("parse metadata");
        assert_eq!(parsed.version_number, "");
        assert_eq!(parsed.release_type, ReleaseType::Release);
        assert!(parsed.dependencies.is_empty());
        assert!(parsed.file.is_none());
    }
}
