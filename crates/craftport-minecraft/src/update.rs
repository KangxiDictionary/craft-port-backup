// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Update checks for installed resources.
//!
//! Two strategies are used, mirroring Prism Launcher:
//!
//! * **Modrinth** is hash-based. The launcher hashes the installed files and
//!   asks `POST /v2/version_files/update` for the version that supersedes each
//!   hash. This works even if the local metadata is stale, and never needs the
//!   project to be re-resolved.
//! * **CurseForge** has no bulk hash endpoint, so the file list of each
//!   installed project is fetched and the newest compatible file is picked.
//!
//! A candidate is only produced when the remote version differs from the
//! installed one, which makes repeated checks idempotent.

use std::{collections::HashMap, future::Future};

use crate::{
    AssetVersion, Catalog, ProjectHost, ProjectType, ResourceMetadata, Result, match_best_version,
};

/// An installed resource with a newer version available.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCandidate {
    pub installed: ResourceMetadata,
    pub available: AssetVersion,
}

impl UpdateCandidate {
    /// Whether the update is stored under a different file name than the
    /// currently installed one.
    pub fn changes_file_name(&self) -> bool {
        let installed_name = self
            .installed
            .file
            .as_ref()
            .map_or(self.installed.filename.as_str(), |file| {
                file.filename.as_str()
            });

        match self.available.primary_file.as_ref() {
            Some(file) => file.filename != installed_name,
            None => false,
        }
    }
}

/// Catalogue operations the update checker needs.
pub trait UpdateSource {
    fn latest_for_hashes(
        &self,
        hashes: Vec<String>,
        algorithm: &'static str,
        game_version: &str,
        loader: Option<&str>,
    ) -> impl Future<Output = Result<HashMap<String, AssetVersion>>> + Send;

    fn project_versions(
        &self,
        host: ProjectHost,
        project_id: &str,
        game_version: &str,
        loader: Option<&str>,
    ) -> impl Future<Output = Result<Vec<AssetVersion>>> + Send;
}

impl UpdateSource for Catalog<'_> {
    async fn latest_for_hashes(
        &self,
        hashes: Vec<String>,
        algorithm: &'static str,
        game_version: &str,
        loader: Option<&str>,
    ) -> Result<HashMap<String, AssetVersion>> {
        let game_versions = [game_version];
        let loaders: Vec<&str> = loader.into_iter().collect();

        let response = crate::modrinth::ProjectVersion::latest_for_hashes(
            self.client(),
            &hashes,
            algorithm,
            &game_versions,
            &loaders,
            self.cache_dir(),
            self.download_source(),
            self.is_forced_refresh(),
        )
        .await?;

        Ok(response
            .into_iter()
            .map(|(hash, version)| (hash, AssetVersion::from(version)))
            .collect())
    }

    async fn project_versions(
        &self,
        host: ProjectHost,
        project_id: &str,
        game_version: &str,
        loader: Option<&str>,
    ) -> Result<Vec<AssetVersion>> {
        Catalog::versions_filtered(self, host, project_id, Some(game_version), loader).await
    }
}

/// Check every installed resource for updates.
///
/// Resources without metadata cannot be checked and are silently skipped; that
/// is what the "identify" flow is for.
pub async fn check_updates<S: UpdateSource>(
    source: &S,
    installed: &[ResourceMetadata],
    game_version: &str,
    loader: Option<&str>,
) -> Result<Vec<UpdateCandidate>> {
    let mut candidates = Vec::new();

    check_modrinth(source, installed, game_version, loader, &mut candidates).await?;
    check_curseforge(source, installed, game_version, loader, &mut candidates).await?;

    candidates.sort_by(|a, b| {
        a.installed
            .name
            .to_lowercase()
            .cmp(&b.installed.name.to_lowercase())
    });

    Ok(candidates)
}

/// Hash-based check for Modrinth resources.
async fn check_modrinth<S: UpdateSource>(
    source: &S,
    installed: &[ResourceMetadata],
    game_version: &str,
    loader: Option<&str>,
    candidates: &mut Vec<UpdateCandidate>,
) -> Result<()> {
    // The API only accepts one algorithm per request, so group by the hash we
    // actually have. SHA-512 is preferred because that is what Modrinth serves.
    let mut by_sha512: HashMap<String, &ResourceMetadata> = HashMap::new();
    let mut by_sha1: HashMap<String, &ResourceMetadata> = HashMap::new();

    for metadata in installed
        .iter()
        .filter(|metadata| metadata.provider == ProjectHost::Modrinth)
    {
        let Some(file) = &metadata.file else {
            continue;
        };

        if let Some(sha512) = file.sha512.as_ref().filter(|hash| !hash.is_empty()) {
            by_sha512.insert(sha512.to_ascii_lowercase(), metadata);
        } else if let Some(sha1) = file.sha1.as_ref().filter(|hash| !hash.is_empty()) {
            by_sha1.insert(sha1.to_ascii_lowercase(), metadata);
        }
    }

    for (algorithm, group) in [("sha512", by_sha512), ("sha1", by_sha1)] {
        if group.is_empty() {
            continue;
        }

        let hashes: Vec<String> = group.keys().cloned().collect();

        let response = source
            .latest_for_hashes(hashes, algorithm, game_version, loader)
            .await?;

        for (hash, available) in response {
            let Some(metadata) = group.get(&hash.to_ascii_lowercase()) else {
                continue;
            };

            push_if_newer(candidates, (*metadata).clone(), available);
        }
    }

    Ok(())
}

/// Project-list based check for CurseForge resources.
async fn check_curseforge<S: UpdateSource>(
    source: &S,
    installed: &[ResourceMetadata],
    game_version: &str,
    loader: Option<&str>,
    candidates: &mut Vec<UpdateCandidate>,
) -> Result<()> {
    for metadata in installed
        .iter()
        .filter(|metadata| metadata.provider == ProjectHost::CurseForge)
    {
        let mut versions = source
            .project_versions(
                ProjectHost::CurseForge,
                &metadata.project_id,
                game_version,
                loader,
            )
            .await?;

        if versions.is_empty() {
            continue;
        }

        versions.sort_by(|a, b| b.date_published.cmp(&a.date_published));

        let Some(available) =
            match_best_version(&versions, ProjectType::Mod, Some(game_version), loader)
        else {
            continue;
        };

        push_if_newer(candidates, metadata.clone(), available);
    }

    Ok(())
}

fn push_if_newer(
    candidates: &mut Vec<UpdateCandidate>,
    installed: ResourceMetadata,
    available: AssetVersion,
) {
    if available.id == installed.version_id {
        return;
    }

    candidates.push(UpdateCandidate {
        installed,
        available,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{project_id, sample_item, sample_version};
    use crate::{AssetFile, ReleaseType};

    #[derive(Default)]
    struct FakeUpdateSource {
        hashes: HashMap<String, AssetVersion>,
        versions: HashMap<(ProjectHost, String), Vec<AssetVersion>>,
    }

    impl FakeUpdateSource {
        fn with_hash(mut self, hash: &str, version: AssetVersion) -> Self {
            self.hashes.insert(hash.to_string(), version);
            self
        }

        fn with_versions(
            mut self,
            host: ProjectHost,
            id: &str,
            versions: Vec<AssetVersion>,
        ) -> Self {
            self.versions.insert((host, id.to_string()), versions);
            self
        }
    }

    impl UpdateSource for FakeUpdateSource {
        fn latest_for_hashes(
            &self,
            hashes: Vec<String>,
            _algorithm: &'static str,
            _game_version: &str,
            _loader: Option<&str>,
        ) -> impl Future<Output = Result<HashMap<String, AssetVersion>>> + Send {
            let result: HashMap<String, AssetVersion> = hashes
                .into_iter()
                .filter_map(|hash| self.hashes.get(&hash).map(|v| (hash, v.clone())))
                .collect();
            async move { Ok(result) }
        }

        fn project_versions(
            &self,
            host: ProjectHost,
            id: &str,
            _game_version: &str,
            _loader: Option<&str>,
        ) -> impl Future<Output = Result<Vec<AssetVersion>>> + Send {
            let versions = self
                .versions
                .get(&(host, id.to_string()))
                .cloned()
                .unwrap_or_default();
            async move { Ok(versions) }
        }
    }

    fn installed_metadata(
        host: ProjectHost,
        sha512: Option<&str>,
        sha1: Option<&str>,
    ) -> ResourceMetadata {
        let mut metadata = ResourceMetadata::from_selection(
            &sample_item(host),
            &sample_version(host, true),
            "installed.jar",
        );
        metadata.file = Some(AssetFile {
            url: "https://example.com/installed.jar".to_string(),
            filename: "installed.jar".to_string(),
            size: 1,
            sha1: sha1.map(str::to_string),
            sha512: sha512.map(str::to_string),
        });
        metadata
    }

    fn newer_version(host: ProjectHost, id: &str, date: &str) -> AssetVersion {
        let mut version = sample_version(host, true);
        version.id = id.to_string();
        version.date_published = date.to_string();
        version
    }

    #[tokio::test]
    async fn test_modrinth_hash_match_produces_candidate() {
        let host = ProjectHost::Modrinth;
        let metadata = installed_metadata(host, Some("ABC123"), None);
        let available = newer_version(host, "new-version", "2026-06-01T00:00:00Z");

        let source = FakeUpdateSource::default().with_hash("abc123", available.clone());

        let candidates = check_updates(
            &source,
            std::slice::from_ref(&metadata),
            "1.20.1",
            Some("fabric"),
        )
        .await
        .expect("check updates");

        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].installed.slug, metadata.slug);
        assert_eq!(candidates[0].available.id, available.id);
    }

    #[tokio::test]
    async fn test_identical_version_is_not_an_update() {
        let host = ProjectHost::Modrinth;
        let metadata = installed_metadata(host, Some("ABC123"), None);
        let mut same = newer_version(host, "same", "2026-06-01T00:00:00Z");
        same.id = metadata.version_id.clone();

        let source = FakeUpdateSource::default().with_hash("abc123", same);

        let candidates = check_updates(&source, &[metadata], "1.20.1", None)
            .await
            .expect("check updates");

        assert!(candidates.is_empty());
    }

    #[tokio::test]
    async fn test_falls_back_to_sha1_hashes() {
        let host = ProjectHost::Modrinth;
        let metadata = installed_metadata(host, None, Some("deadbeef"));
        let available = newer_version(host, "new", "2026-06-01T00:00:00Z");

        let source = FakeUpdateSource::default().with_hash("deadbeef", available);

        let candidates = check_updates(&source, &[metadata], "1.20.1", None)
            .await
            .expect("check updates");

        assert_eq!(candidates.len(), 1);
    }

    #[tokio::test]
    async fn test_curseforge_picks_newest_release() {
        let host = ProjectHost::CurseForge;
        let metadata = installed_metadata(host, None, Some("aa"));
        let id = project_id(host);

        let beta = {
            let mut version = newer_version(host, "beta-1", "2026-06-02T00:00:00Z");
            version.release_type = ReleaseType::Beta;
            version
        };
        let release = newer_version(host, "release-1", "2026-05-01T00:00:00Z");

        let source =
            FakeUpdateSource::default().with_versions(host, &id, vec![beta, release.clone()]);

        let candidates = check_updates(&source, &[metadata], "1.20.1", Some("fabric"))
            .await
            .expect("check updates");

        assert_eq!(candidates.len(), 1);
        // Releases win over newer betas.
        assert_eq!(candidates[0].available.id, release.id);
    }

    #[tokio::test]
    async fn test_resources_without_metadata_are_skipped() {
        let source = FakeUpdateSource::default();
        let mut metadata = installed_metadata(ProjectHost::Modrinth, None, None);
        metadata.file = None;

        let candidates = check_updates(&source, &[metadata], "1.20.1", None)
            .await
            .expect("check updates");

        assert!(candidates.is_empty());
    }

    #[test]
    fn test_changes_file_name() {
        let host = ProjectHost::Modrinth;
        let metadata = installed_metadata(host, Some("x"), None);
        let mut available = newer_version(host, "new", "2026-06-01T00:00:00Z");
        available.primary_file = Some(AssetFile {
            url: "https://example.com/new.jar".to_string(),
            filename: "new.jar".to_string(),
            size: 1,
            sha1: None,
            sha512: None,
        });

        let candidate = UpdateCandidate {
            installed: metadata,
            available,
        };

        assert!(candidate.changes_file_name());
    }
}
