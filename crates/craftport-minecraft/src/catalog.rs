// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Provider-independent entry point for everything the UI needs from a
//! resource platform.
//!
//! This is the only module that switches on [`ProjectHost`] for catalogue
//! operations. Pages and tasks talk to [`Catalog`], which keeps the Modrinth
//! and CurseForge quirks (facet arrays vs. numeric class ids, manual API key,
//! pagination caps) out of the UI layer.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use crate::{
    AssetDependency, AssetFilterState, AssetItemData, AssetVersion, DownloadSource, ProjectHost,
    ProjectType, Result, curseforge, match_best_version, modrinth,
};

/// Upper bound of results CurseForge will page through.
pub const CURSEFORGE_MAX_RESULTS: u32 = 10_000;

/// CurseForge batch endpoint limit.
const BATCH_CHUNK_SIZE: usize = 200;

/// A catalogue bound to one HTTP client, cache directory and download source.
pub struct Catalog<'a> {
    client: &'a reqwest::Client,
    cache_dir: &'a Path,
    download_source: DownloadSource,
    force_refresh: bool,
}

impl<'a> Catalog<'a> {
    pub fn new(
        client: &'a reqwest::Client,
        cache_dir: &'a Path,
        download_source: DownloadSource,
    ) -> Self {
        Self {
            client,
            cache_dir,
            download_source,
            force_refresh: false,
        }
    }

    pub fn client(&self) -> &'a reqwest::Client {
        self.client
    }

    pub fn cache_dir(&self) -> &'a Path {
        self.cache_dir
    }

    pub fn download_source(&self) -> DownloadSource {
        self.download_source
    }

    pub fn is_forced_refresh(&self) -> bool {
        self.force_refresh
    }

    /// Bypass the on-disk response cache.
    pub fn force_refresh(mut self, force: bool) -> Self {
        self.force_refresh = force;
        self
    }

    /// Search a platform. Returns the page of hits and the total hit count
    /// clamped to what the platform is willing to page through.
    pub async fn search(&self, filter: &AssetFilterState) -> Result<(Vec<AssetItemData>, u32)> {
        match filter.host {
            ProjectHost::Modrinth => {
                let params = modrinth::SearchParams::from(filter);
                let response = modrinth::SearchResponse::fetch_with_cache(
                    self.client,
                    &params,
                    self.cache_dir,
                    self.download_source,
                    self.force_refresh,
                )
                .await?;

                let items = response.hits.into_iter().map(AssetItemData::from).collect();

                Ok((items, response.total_hits))
            }
            ProjectHost::CurseForge => {
                let params = curseforge::SearchParams::from(filter);
                let response = curseforge::SearchResponse::fetch_with_cache(
                    self.client,
                    &params,
                    self.cache_dir,
                    self.force_refresh,
                )
                .await?;

                let items = response.data.into_iter().map(AssetItemData::from).collect();

                Ok((
                    items,
                    response.pagination.total_count.min(CURSEFORGE_MAX_RESULTS),
                ))
            }
        }
    }

    /// Every version of a project, newest first.
    pub async fn versions(&self, host: ProjectHost, project_id: &str) -> Result<Vec<AssetVersion>> {
        self.versions_filtered(host, project_id, None, None).await
    }

    /// Versions of a project, optionally filtered server-side by game version
    /// and mod loader.
    pub async fn versions_filtered(
        &self,
        host: ProjectHost,
        project_id: &str,
        game_version: Option<&str>,
        loader: Option<&str>,
    ) -> Result<Vec<AssetVersion>> {
        match host {
            ProjectHost::Modrinth => {
                let loaders: Vec<&str> = loader.into_iter().collect();
                let game_versions: Vec<&str> = game_version.into_iter().collect();

                let list = modrinth::ProjectVersion::fetch_list_with_cache(
                    self.client,
                    project_id,
                    &loaders,
                    &game_versions,
                    self.cache_dir,
                    self.download_source,
                    self.force_refresh,
                )
                .await?;

                Ok(list.into_iter().map(AssetVersion::from).collect())
            }
            ProjectHost::CurseForge => {
                let mod_id = curseforge::parse_project_id(project_id)?;

                let list = curseforge::ModFile::fetch_list_with_cache(
                    self.client,
                    mod_id,
                    game_version,
                    loader,
                    self.cache_dir,
                    self.force_refresh,
                )
                .await?;

                Ok(list.into_iter().map(AssetVersion::from).collect())
            }
        }
    }

    /// Fetch a single version by its provider-specific identifier.
    pub async fn version(
        &self,
        host: ProjectHost,
        project_id: &str,
        version_id: &str,
    ) -> Result<Option<AssetVersion>> {
        match host {
            ProjectHost::Modrinth => {
                let version = modrinth::ProjectVersion::fetch_by_id_with_cache(
                    self.client,
                    version_id,
                    self.cache_dir,
                    self.download_source,
                    self.force_refresh,
                )
                .await?;

                Ok(version.map(AssetVersion::from))
            }
            ProjectHost::CurseForge => {
                let mod_id = curseforge::parse_project_id(project_id)?;
                let file_id = curseforge::parse_project_id(version_id)?;

                let files = curseforge::fetch_files_batch_with_cache(
                    self.client,
                    &[file_id],
                    self.cache_dir,
                    self.force_refresh,
                )
                .await?;

                Ok(files
                    .into_iter()
                    .find(|file| file.mod_id == mod_id)
                    .map(AssetVersion::from))
            }
        }
    }

    /// Fetch several projects at once, keyed by project id.
    pub async fn projects(
        &self,
        host: ProjectHost,
        ids: &[String],
    ) -> Result<HashMap<String, AssetItemData>> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }

        let unique: Vec<String> = {
            let mut seen = HashSet::new();
            ids.iter()
                .filter(|id| seen.insert((*id).clone()))
                .cloned()
                .collect()
        };

        match host {
            ProjectHost::Modrinth => {
                let details = modrinth::ProjectDetail::fetch_batch_with_cache(
                    self.client,
                    &unique,
                    self.cache_dir,
                    self.download_source,
                    self.force_refresh,
                )
                .await?;

                Ok(details
                    .into_iter()
                    .map(|detail| {
                        let id = detail.id.clone();
                        (id, AssetItemData::from(detail))
                    })
                    .collect())
            }
            ProjectHost::CurseForge => {
                let mod_ids: Vec<u64> = unique
                    .iter()
                    .map(|id| curseforge::parse_project_id(id))
                    .collect::<Result<Vec<_>>>()?;

                let mut items = HashMap::new();

                for chunk in mod_ids.chunks(BATCH_CHUNK_SIZE) {
                    let infos = curseforge::fetch_projects_batch_with_cache(
                        self.client,
                        chunk,
                        self.cache_dir,
                        self.force_refresh,
                    )
                    .await?;

                    for info in infos {
                        items.insert(info.id.to_string(), AssetItemData::from(info));
                    }
                }

                Ok(items)
            }
        }
    }

    /// Fetch a single project's display data.
    pub async fn project(
        &self,
        host: ProjectHost,
        project_id: &str,
    ) -> Result<Option<AssetItemData>> {
        let ids = [project_id.to_string()];
        Ok(self.projects(host, &ids).await?.remove(project_id))
    }

    /// Pick the version of a dependency that fits the target instance.
    ///
    /// A pinned version id wins; otherwise the newest version matching the game
    /// version and loader (preferring releases) is used.
    pub async fn dependency_version(
        &self,
        dependency: &AssetDependency,
        game_version: &str,
        loader: Option<&str>,
    ) -> Result<Option<AssetVersion>> {
        if let Some(version_id) = &dependency.version_id
            && let Some(version) = self
                .version(dependency.host, &dependency.project_id, version_id)
                .await?
        {
            return Ok(Some(version));
        }

        let mut versions = self
            .versions_filtered(
                dependency.host,
                &dependency.project_id,
                Some(game_version),
                loader,
            )
            .await?;

        if versions.is_empty() {
            return Ok(None);
        }

        // The platform APIs return versions newest first, but do not rely on it.
        versions.sort_by(|a, b| b.date_published.cmp(&a.date_published));

        Ok(match_best_version(
            &versions,
            ProjectType::Mod,
            Some(game_version),
            loader,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog<'a>(client: &'a reqwest::Client, cache: &'a std::path::Path) -> Catalog<'a> {
        Catalog::new(client, cache, DownloadSource::Official)
    }

    #[tokio::test]
    async fn test_projects_empty_input_returns_empty_map() {
        let client = reqwest::Client::new();
        let cache = std::env::temp_dir();

        for host in [ProjectHost::Modrinth, ProjectHost::CurseForge] {
            let result = catalog(&client, &cache)
                .projects(host, &[])
                .await
                .expect("empty batch must not touch the network");
            assert!(result.is_empty());
        }
    }

    #[tokio::test]
    async fn test_projects_rejects_invalid_curseforge_id() {
        let client = reqwest::Client::new();
        let cache = std::env::temp_dir();
        let ids = vec!["12345".to_string(), "not-a-number".to_string()];

        let err = catalog(&client, &cache)
            .projects(ProjectHost::CurseForge, &ids)
            .await
            .expect_err("invalid CurseForge id must fail before any request");

        assert!(matches!(
            err,
            crate::MinecraftError::CurseForgeInvalidId { .. }
        ));
    }
}
