// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{path::Path, time::Duration};

use crate::{
    cache::{Cached, DEFAULT_MANIFEST_TTL, cache_key_for_url, fetch_cached_json},
    error::Result,
    mirror::DownloadSource,
};
use serde::{Deserialize, Serialize};
use tracing::warn;
pub const VERSION_MANIFEST_URL: &str =
    "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatestVersions {
    pub release: String,
    pub snapshot: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionType {
    Release,
    Snapshot,
    OldBeta,
    OldAlpha,
}

impl VersionType {
    pub fn label(&self) -> &'static str {
        match self {
            VersionType::Release => "Release",
            VersionType::Snapshot => "Snapshot",
            VersionType::OldBeta => "Old Beta",
            VersionType::OldAlpha => "Old Alpha",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionEntry {
    // Minecraft version number, not instance id
    pub id: String,

    #[serde(rename = "type")]
    pub version_type: VersionType,

    pub url: String,
    pub time: String,

    #[serde(rename = "releaseTime")]
    pub release_time: String,

    pub sha1: String,
    #[serde(rename = "complianceLevel")]
    pub compliance_level: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionManifest {
    pub latest: LatestVersions,
    pub versions: Vec<VersionEntry>,
}

impl VersionManifest {
    pub async fn fetch_from_url(client: &reqwest::Client, url: &str) -> Result<Self> {
        let response = client.get(url).send().await?.error_for_status()?;
        let manifest: VersionManifest = response.json().await?;
        Ok(manifest)
    }

    /// Fetch version manifest with caching using default TTL.
    pub async fn fetch_with_cache(
        client: &reqwest::Client,
        url: &str,
        cache_dir: &Path,
        download_source: DownloadSource,
        force_refresh: bool,
    ) -> Result<Self> {
        fetch_cached_json(
            client,
            url,
            cache_dir,
            DEFAULT_MANIFEST_TTL,
            download_source,
            force_refresh,
        )
        .await
    }

    /// Cache the manifest at the default TTL.
    pub fn cache_from_url(&self, cache_dir: &Path, url: &str) {
        self.save_cache(cache_dir, url, DEFAULT_MANIFEST_TTL);
    }

    /// Manually cache the manifest.
    pub fn save_cache(&self, cache_dir: &Path, url: &str, ttl: Duration) {
        let file_name = cache_key_for_url(url);
        let cache_path = cache_dir.join(file_name);
        if let Err(err) =
            Cached::new(self.clone(), ttl).and_then(|entry| entry.save_to_file(&cache_path))
        {
            warn!("Failed to save version manifest cache: {err}");
        }
    }

    pub fn find_version(&self, id: &str) -> Option<&VersionEntry> {
        self.versions.iter().find(|version| version.id == id)
    }

    pub fn filter_by_type(&self, version_type: VersionType) -> Vec<&VersionEntry> {
        self.versions
            .iter()
            .filter(|version| version.version_type == version_type)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acl_common::fs::TempDirGuard;

    fn sample_manifest() -> VersionManifest {
        let json_str = r#"{
            "latest": {
                "release": "1.20.4",
                "snapshot": "24w03a"
            },
            "versions": [
                {
                    "id": "1.20.4",
                    "type": "release",
                    "url": "https://example.com/1.20.4.json",
                    "time": "2023-12-07T12:00:00+00:00",
                    "releaseTime": "2023-12-07T12:00:00+00:00",
                    "sha1": "abcdef1234567890",
                    "complianceLevel": 1
                },
                {
                    "id": "24w03a",
                    "type": "snapshot",
                    "url": "https://example.com/24w03a.json",
                    "time": "2024-01-17T12:00:00+00:00",
                    "releaseTime": "2024-01-17T12:00:00+00:00",
                    "sha1": "1234567890abcdef",
                    "complianceLevel": 1
                },
                {
                    "id": "b1.8.1",
                    "type": "old_beta",
                    "url": "https://example.com/b1.8.1.json",
                    "time": "2011-09-19T12:00:00+00:00",
                    "releaseTime": "2011-09-19T12:00:00+00:00",
                    "sha1": "fedcba0987654321",
                    "complianceLevel": 0
                },
                {
                    "id": "a1.2.6",
                    "type": "old_alpha",
                    "url": "https://example.com/a1.2.6.json",
                    "time": "2010-12-03T12:00:00+00:00",
                    "releaseTime": "2010-12-03T12:00:00+00:00",
                    "sha1": "0987654321fedcba",
                    "complianceLevel": 0
                }
            ]
        }"#;
        serde_json::from_str(json_str).expect("failed to deserialize sample manifest")
    }

    #[test]
    fn test_manifest_deserialization() {
        let manifest = sample_manifest();
        assert_eq!(manifest.latest.release, "1.20.4");
        assert_eq!(manifest.latest.snapshot, "24w03a");
        assert_eq!(manifest.versions.len(), 4);

        let v1 = &manifest.versions[0];
        assert_eq!(v1.id, "1.20.4");
        assert_eq!(v1.version_type, VersionType::Release);
        assert_eq!(v1.compliance_level, 1);
        assert_eq!(v1.sha1, "abcdef1234567890");

        let beta = &manifest.versions[2];
        assert_eq!(beta.version_type, VersionType::OldBeta);

        let alpha = &manifest.versions[3];
        assert_eq!(alpha.version_type, VersionType::OldAlpha);
    }

    #[test]
    fn test_manifest_find_version() {
        let manifest = sample_manifest();

        let found = manifest.find_version("1.20.4");
        assert!(found.is_some());
        assert_eq!(
            found.map(|v| v.url.as_str()),
            Some("https://example.com/1.20.4.json")
        );

        let not_found = manifest.find_version("9.99.9");
        assert!(not_found.is_none());
    }

    #[test]
    fn test_manifest_filter_by_type() {
        let manifest = sample_manifest();

        let releases = manifest.filter_by_type(VersionType::Release);
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].id, "1.20.4");

        let snapshots = manifest.filter_by_type(VersionType::Snapshot);
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].id, "24w03a");

        let old_betas = manifest.filter_by_type(VersionType::OldBeta);
        assert_eq!(old_betas.len(), 1);
        assert_eq!(old_betas[0].id, "b1.8.1");
    }

    #[test]
    fn test_version_type_serde_roundtrip() {
        let release_json = serde_json::to_string(&VersionType::Release).expect("serialize");
        assert_eq!(release_json, "\"release\"");
        let parsed: VersionType = serde_json::from_str(&release_json).expect("deserialize");
        assert_eq!(parsed, VersionType::Release);

        let beta_json = serde_json::to_string(&VersionType::OldBeta).expect("serialize");
        assert_eq!(beta_json, "\"old_beta\"");
        let parsed_beta: VersionType = serde_json::from_str(&beta_json).expect("deserialize");
        assert_eq!(parsed_beta, VersionType::OldBeta);
    }

    #[tokio::test]
    async fn test_fetch_with_cache_uses_cache() {
        let temp =
            TempDirGuard::create_in_temp("cached_fetch").expect("failed to create temp test dir");
        let manifest = sample_manifest();
        let dummy_url = "https://example.com/mock_manifest.json";

        let cache_key = cache_key_for_url(dummy_url);
        let cache_path = temp.path().join(cache_key);

        let cached = Cached::new(manifest.clone(), Duration::from_secs(3600))
            .expect("failed to create cached");
        cached
            .save_to_file(&cache_path)
            .expect("failed to save cache");

        let client = reqwest::Client::new();
        let loaded = VersionManifest::fetch_with_cache(
            &client,
            dummy_url,
            temp.path(),
            DownloadSource::Official,
            false,
        )
        .await
        .expect("should load from fresh cache without network");

        assert_eq!(loaded, manifest);
    }

    #[tokio::test]
    async fn test_fetch_with_cache_isolated_per_download_source() {
        let temp = TempDirGuard::create_in_temp("cached_fetch_isolated")
            .expect("failed to create temp test dir");
        let mut manifest_official = sample_manifest();
        manifest_official.latest.release = "1.20.4".to_string();

        let mut manifest_bmclapi = sample_manifest();
        manifest_bmclapi.latest.release = "1.20.2".to_string();

        let official_url = VERSION_MANIFEST_URL;
        let bmclapi_url = DownloadSource::Bmclapi.rewrite_url(official_url);

        let official_cache_key = cache_key_for_url(official_url);
        let official_cache_path = temp.path().join(official_cache_key);
        let cached_official = Cached::new(manifest_official.clone(), Duration::from_secs(3600))
            .expect("failed to create official cached");
        cached_official
            .save_to_file(&official_cache_path)
            .expect("failed to save official cache");

        let bmclapi_cache_key = cache_key_for_url(&bmclapi_url);
        let bmclapi_cache_path = temp.path().join(bmclapi_cache_key);
        let cached_bmclapi = Cached::new(manifest_bmclapi.clone(), Duration::from_secs(3600))
            .expect("failed to create bmclapi cached");
        cached_bmclapi
            .save_to_file(&bmclapi_cache_path)
            .expect("failed to save bmclapi cache");

        let client = reqwest::Client::new();
        let loaded_official = VersionManifest::fetch_with_cache(
            &client,
            official_url,
            temp.path(),
            DownloadSource::Official,
            false,
        )
        .await
        .expect("should load from official cache");

        let loaded_bmclapi = VersionManifest::fetch_with_cache(
            &client,
            official_url,
            temp.path(),
            DownloadSource::Bmclapi,
            false,
        )
        .await
        .expect("should load from bmclapi cache");

        assert_eq!(loaded_official, manifest_official);
        assert_eq!(loaded_bmclapi, manifest_bmclapi);
        assert_ne!(loaded_official, loaded_bmclapi);
    }

    #[test]
    fn test_version_type_label() {
        assert_eq!(VersionType::Release.label(), "Release");
        assert_eq!(VersionType::Snapshot.label(), "Snapshot");
        assert_eq!(VersionType::OldBeta.label(), "Old Beta");
        assert_eq!(VersionType::OldAlpha.label(), "Old Alpha");
    }

    #[test]
    fn test_version_manifest_save_cache_and_cache() {
        let temp =
            TempDirGuard::create_in_temp("save_cache").expect("failed to create temp test dir");
        let manifest = sample_manifest();
        let dummy_url = "https://example.com/custom_manifest.json";

        let custom_cache_key = cache_key_for_url(dummy_url);
        let custom_cache_path = temp.path().join(custom_cache_key);
        assert!(!custom_cache_path.exists());

        manifest.save_cache(temp.path(), dummy_url, Duration::from_secs(3600));
        assert!(custom_cache_path.exists());

        let cached = Cached::<VersionManifest>::load_from_file(&custom_cache_path)
            .expect("should load saved cache");
        assert_eq!(cached.data, manifest);

        let default_cache_key = cache_key_for_url(VERSION_MANIFEST_URL);
        let default_cache_path = temp.path().join(default_cache_key);
        assert!(!default_cache_path.exists());

        manifest.cache_from_url(temp.path(), VERSION_MANIFEST_URL);
        assert!(default_cache_path.exists());

        let default_cached = Cached::<VersionManifest>::load_from_file(&default_cache_path)
            .expect("should load default saved cache");
        assert_eq!(default_cached.data, manifest);
    }
}
