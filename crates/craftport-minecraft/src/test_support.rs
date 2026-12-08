// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Small in-memory fixtures shared by unit tests.

use crate::{
    AssetDependency, AssetFile, AssetItemData, AssetVersion, DependencyType, ProjectHost,
    ProjectType, ReleaseType,
};

/// A catalogue item for the given provider.
pub fn sample_item(host: ProjectHost) -> AssetItemData {
    AssetItemData {
        host,
        project_type: ProjectType::Mod,
        project_id: project_id(host),
        title: match host {
            ProjectHost::Modrinth => "Sodium".to_string(),
            ProjectHost::CurseForge => "JEI".to_string(),
        },
        author: "author".to_string(),
        description: "A sample resource".to_string(),
        icon_url: None,
        downloads: 42,
        display_categories: vec!["optimization".to_string()],
        latest_version: None,
        website_url: None,
    }
}

/// A catalogue item for an arbitrary project id.
pub fn sample_item_with(host: ProjectHost, project_id: &str, title: &str) -> AssetItemData {
    AssetItemData {
        project_id: project_id.to_string(),
        title: title.to_string(),
        ..sample_item(host)
    }
}

/// Project id matching [`sample_item`].
pub fn project_id(host: ProjectHost) -> String {
    match host {
        ProjectHost::Modrinth => "AAN8mvZF".to_string(),
        ProjectHost::CurseForge => "238222".to_string(),
    }
}

/// A version of [`sample_item`].
pub fn sample_version(host: ProjectHost, with_file: bool) -> AssetVersion {
    AssetVersion {
        host,
        id: version_id(host),
        project_id: project_id(host),
        name: "Sample 1.0.0".to_string(),
        version_number: "1.0.0".to_string(),
        release_type: ReleaseType::Release,
        game_versions: vec!["1.20.1".to_string()],
        loaders: vec!["fabric".to_string()],
        date_published: "2026-01-01T00:00:00Z".to_string(),
        downloads: 10,
        primary_file: with_file.then(|| sample_file("sample.jar")),
        dependencies: Vec::new(),
    }
}

/// Version id matching [`sample_version`].
pub fn version_id(host: ProjectHost) -> String {
    match host {
        ProjectHost::Modrinth => "hvqBIM5n".to_string(),
        ProjectHost::CurseForge => "4861234".to_string(),
    }
}

/// A downloadable file with a deterministic SHA-1.
pub fn sample_file(filename: &str) -> AssetFile {
    AssetFile {
        url: format!("https://example.com/{filename}"),
        filename: filename.to_string(),
        size: 1024,
        sha1: Some("a".repeat(40)),
        sha512: None,
    }
}

/// A required dependency edge pointing at `project_id`.
pub fn required_dependency(host: ProjectHost, dependency_project_id: &str) -> AssetDependency {
    AssetDependency {
        host,
        project_id: dependency_project_id.to_string(),
        version_id: None,
        dependency_type: DependencyType::Required,
    }
}
