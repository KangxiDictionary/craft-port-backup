// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::{HashMap, HashSet},
    fs,
    os::unix::fs::symlink,
    path::Path,
};

use crate::{
    AssetIndexInfo, MinecraftError, Result, download::DownloadTask, mirror::DownloadSource,
};

use serde::{Deserialize, Serialize};
use tracing::warn;

pub const RESOURCES_BASE_URL: &str = "https://resources.download.minecraft.net";

fn link_asset_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    if dst.symlink_metadata().is_ok() {
        return Ok(());
    }

    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }

    let abs_src = src.canonicalize()?;

    // Prefer hard links; if crossing mount points (EXDEV), automatically fall back to symbolic links.
    fs::hard_link(&abs_src, dst).or_else(|_| symlink(abs_src, dst))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetObject {
    pub hash: String,
    pub size: u64,
}

impl AssetObject {
    /// "<hash[..2]>/<hash>"
    pub fn relative_path(&self) -> Option<String> {
        let prefix = self.hash.get(..2)?;

        if !self.hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }

        Some(format!("{prefix}/{}", self.hash))
    }

    pub fn download_url(&self) -> Option<String> {
        Some(format!("{RESOURCES_BASE_URL}/{}", self.relative_path()?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetIndex {
    pub objects: HashMap<String, AssetObject>,
    #[serde(default)]
    pub map_to_resources: bool,
    #[serde(default, rename = "virtual")]
    pub is_virtual: bool,
}

impl AssetIndex {
    pub async fn fetch_and_verify(
        client: &reqwest::Client,
        info: &AssetIndexInfo,
        assets_dir: &Path,
        download_source: DownloadSource,
    ) -> Result<Self> {
        let path = assets_dir.join("indexes").join(format!("{}.json", info.id));
        crate::cache::fetch_verified_json(
            client,
            &download_source.rewrite_url(&info.url),
            &info.sha1,
            &info.id,
            &path,
        )
        .await
    }

    /// Load from local only, without network access or SHA1 verification.
    pub fn load_local(index_id: &str, assets_dir: &Path) -> Result<Self> {
        let path = assets_dir
            .join("indexes")
            .join(format!("{}.json", index_id));

        let bytes = fs::read(&path).map_err(|source| MinecraftError::Io { path, source })?;

        let assets = serde_json::from_slice::<Self>(&bytes)?;

        Ok(assets)
    }

    /// Reconstruct virtual or resource-mapped assets for legacy Minecraft versions using links.
    pub fn reconstruct_legacy_assets(
        &self,
        index_id: &str,
        assets_dir: &Path,
        game_dir: &Path,
    ) -> Result<()> {
        let target_root = if self.map_to_resources {
            game_dir.join("resources")
        } else if self.is_virtual {
            assets_dir.join("virtual").join(index_id)
        } else {
            return Ok(());
        };

        for (logical_path, obj) in &self.objects {
            let rel_dest = Path::new(logical_path);
            // Prevent path traversal.
            if !acl_common::fs::is_safe_relative_path(rel_dest) {
                warn!("Skipping unsafe legacy asset path: {logical_path}");
                continue;
            }
            let Some(rel_obj) = obj.relative_path() else {
                warn!(
                    "Skipping asset '{logical_path}' with invalid hash '{}'",
                    obj.hash
                );
                continue;
            };

            let src = assets_dir.join("objects").join(rel_obj);
            let dst = target_root.join(rel_dest);

            link_asset_file(&src, &dst)
                .map_err(|source| MinecraftError::Io { path: dst, source })?;
        }

        Ok(())
    }

    pub fn asset_download_tasks(&self, assets_dir: &Path) -> Vec<DownloadTask> {
        let mut seen_hashed = HashSet::new();
        let mut tasks = Vec::new();

        for (logical_path, obj) in &self.objects {
            if !seen_hashed.insert(&obj.hash) {
                continue;
            }

            let (Some(rel_path), Some(url)) = (obj.relative_path(), obj.download_url()) else {
                warn!(
                    "Skipping asset '{logical_path}' with invalid hash '{}'",
                    obj.hash
                );
                continue;
            };

            tasks.push(DownloadTask {
                name: logical_path.clone(),
                url,
                destination: assets_dir.join("objects").join(rel_path),
                sha1: obj.hash.clone(),
                size: obj.size,
            });
        }

        tasks
    }

    /// Searches the `AssetIndex` for the given language code (case-insensitive),
    /// returning the exact casing required by this version if found.
    pub fn resolve_language(&self, code: &str) -> Option<String> {
        self.objects
            .keys()
            .filter_map(|k| k.strip_prefix("minecraft/lang/"))
            .filter_map(|name| {
                name.strip_suffix(".json")
                    .or_else(|| name.strip_suffix(".lang"))
            })
            .find(|lang| lang.eq_ignore_ascii_case(code))
            .map(str::to_string)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_asset_object_relative_path_and_download_url_valid() {
        let object = AssetObject {
            hash: "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598".to_string(),
            size: 3665,
        };

        assert_eq!(
            object.relative_path().as_deref(),
            Some("bd/bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598")
        );
        assert_eq!(
            object.download_url().as_deref(),
            Some(
                "https://resources.download.minecraft.net/bd/bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598"
            )
        );
    }

    #[test]
    fn test_asset_object_relative_path_invalid() {
        let empty = AssetObject {
            hash: "".to_string(),
            size: 0,
        };
        assert_eq!(empty.relative_path(), None);
        assert_eq!(empty.download_url(), None);

        let single_char = AssetObject {
            hash: "a".to_string(),
            size: 0,
        };
        assert_eq!(single_char.relative_path(), None);
        assert_eq!(single_char.download_url(), None);

        let non_hex = AssetObject {
            hash: "zz00000000000000000000000000000000000000".to_string(),
            size: 0,
        };
        assert_eq!(non_hex.relative_path(), None);
        assert_eq!(non_hex.download_url(), None);
    }

    #[test]
    fn test_asset_index_deserialization() {
        let json_data = r#"{
            "objects": {
                "icons/icon_16x16.png": {
                    "hash": "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598",
                    "size": 3665
                },
                "minecraft/sounds/ambient/cave/cave1.ogg": {
                    "hash": "88523c0612c62c96c4664da6929a8a3a79d0bcf3",
                    "size": 24976
                }
            },
            "map_to_resources": true,
            "virtual": true
        }"#;

        let index: AssetIndex =
            serde_json::from_str(json_data).expect("failed to deserialize asset index");
        assert!(index.map_to_resources);
        assert!(index.is_virtual);
        assert_eq!(index.objects.len(), 2);

        let icon = index
            .objects
            .get("icons/icon_16x16.png")
            .expect("icon object should exist");
        assert_eq!(icon.hash, "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598");
        assert_eq!(icon.size, 3665);
    }

    #[test]
    fn test_asset_index_deserialization_defaults() {
        let json_data = r#"{
            "objects": {}
        }"#;

        let index: AssetIndex =
            serde_json::from_str(json_data).expect("failed to deserialize minimal asset index");
        assert!(!index.map_to_resources);
        assert!(!index.is_virtual);
        assert!(index.objects.is_empty());
    }

    use acl_common::fs::TempDirGuard;

    #[tokio::test]
    async fn test_asset_index_fetch_and_verify_from_cache() {
        use sha1::{Digest, Sha1};

        let temp = TempDirGuard::create_in_temp("fetch_and_verify")
            .expect("failed to create temp test dir");
        let indexes_dir = temp.path().join("indexes");
        std::fs::create_dir_all(&indexes_dir).expect("failed to create indexes dir");

        let index_path = indexes_dir.join("test_index.json");
        let json_data = r#"{"objects":{}}"#;
        std::fs::write(&index_path, json_data).expect("failed to write index json");

        let mut hasher = Sha1::new();
        hasher.update(json_data.as_bytes());
        let sha1 = hex::encode(hasher.finalize());

        let info = AssetIndexInfo {
            id: "test_index".to_string(),
            sha1,
            size: json_data.len() as u64,
            url: "http://127.0.0.1:9/unused".to_string(),
            total_size: json_data.len() as u64,
        };

        let client = reqwest::Client::new();
        let result =
            AssetIndex::fetch_and_verify(&client, &info, temp.path(), DownloadSource::Official)
                .await;

        let index = result.expect("fetch_and_verify should read from cached file");
        assert!(index.objects.is_empty());
    }

    #[test]
    fn test_asset_index_load_local_success_and_errors() {
        let temp = TempDirGuard::create_in_temp("asset_index_load_local")
            .expect("failed to create temp test dir");
        let indexes_dir = temp.path().join("indexes");
        std::fs::create_dir_all(&indexes_dir).expect("failed to create indexes dir");

        // 1. Valid local index JSON loads successfully
        let valid_json = r#"{
            "objects": {
                "icons/icon_16x16.png": {
                    "hash": "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598",
                    "size": 3665
                }
            },
            "map_to_resources": true,
            "virtual": true
        }"#;
        std::fs::write(indexes_dir.join("1.21.json"), valid_json)
            .expect("failed to write valid index json");

        let loaded = AssetIndex::load_local("1.21", temp.path())
            .expect("load_local should read valid cached asset index");
        assert!(loaded.map_to_resources);
        assert!(loaded.is_virtual);
        assert_eq!(loaded.objects.len(), 1);
        let icon = loaded
            .objects
            .get("icons/icon_16x16.png")
            .expect("icon object should exist");
        assert_eq!(icon.hash, "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598");
        assert_eq!(icon.size, 3665);

        // 2. Missing index file returns MinecraftError::Io
        let missing_err = AssetIndex::load_local("missing", temp.path())
            .expect_err("missing index file should fail");
        assert!(matches!(missing_err, MinecraftError::Io { .. }));

        // 3. Corrupted index JSON returns MinecraftError::Json
        std::fs::write(indexes_dir.join("corrupt.json"), "{ invalid json")
            .expect("failed to write corrupt index json");
        let parse_err = AssetIndex::load_local("corrupt", temp.path())
            .expect_err("corrupt index json should fail");
        assert!(matches!(parse_err, MinecraftError::Json(_)));
    }

    #[test]
    fn test_reconstruct_legacy_assets_virtual() {
        let temp = TempDirGuard::create_in_temp("reconstruct_virtual")
            .expect("failed to create temp test dir");
        let assets_dir = temp.path().join("assets");
        let game_dir = temp.path().join("game");

        let object_hash = "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598";
        let object_dir = assets_dir.join("objects").join(&object_hash[..2]);
        std::fs::create_dir_all(&object_dir).expect("failed to create object dir");
        let object_file = object_dir.join(object_hash);
        std::fs::write(&object_file, b"sound-content").expect("failed to write object file");

        let mut objects = HashMap::new();
        objects.insert(
            "minecraft/sounds/cave.ogg".to_string(),
            AssetObject {
                hash: object_hash.to_string(),
                size: 13,
            },
        );

        let index = AssetIndex {
            objects,
            map_to_resources: false,
            is_virtual: true,
        };

        index
            .reconstruct_legacy_assets("1.7.2", &assets_dir, &game_dir)
            .expect("should reconstruct virtual assets");

        let reconstructed = assets_dir.join("virtual/1.7.2/minecraft/sounds/cave.ogg");
        assert!(reconstructed.exists());
        let content = std::fs::read(&reconstructed).expect("failed to read reconstructed file");
        assert_eq!(content, b"sound-content");
    }

    #[test]
    fn test_reconstruct_legacy_assets_map_to_resources() {
        let temp = TempDirGuard::create_in_temp("reconstruct_resources")
            .expect("failed to create temp test dir");
        let assets_dir = temp.path().join("assets");
        let game_dir = temp.path().join("game");

        let object_hash = "88523c0612c62c96c4664da6929a8a3a79d0bcf3";
        let object_dir = assets_dir.join("objects").join(&object_hash[..2]);
        std::fs::create_dir_all(&object_dir).expect("failed to create object dir");
        let object_file = object_dir.join(object_hash);
        std::fs::write(&object_file, b"music-content").expect("failed to write object file");

        let mut objects = HashMap::new();
        objects.insert(
            "music/game/calm1.ogg".to_string(),
            AssetObject {
                hash: object_hash.to_string(),
                size: 13,
            },
        );

        let index = AssetIndex {
            objects,
            map_to_resources: true,
            is_virtual: false,
        };

        index
            .reconstruct_legacy_assets("pre-1.6", &assets_dir, &game_dir)
            .expect("should reconstruct resource-mapped assets");

        let reconstructed = game_dir.join("resources/music/game/calm1.ogg");
        assert!(reconstructed.exists());
        let content = std::fs::read(&reconstructed).expect("failed to read reconstructed file");
        assert_eq!(content, b"music-content");
    }

    #[test]
    fn test_reconstruct_legacy_assets_modern_noop() {
        let temp =
            TempDirGuard::create_in_temp("modern_noop").expect("failed to create temp test dir");
        let assets_dir = temp.path().join("assets");
        let game_dir = temp.path().join("game");

        let mut objects = HashMap::new();
        objects.insert(
            "icons/icon_16x16.png".to_string(),
            AssetObject {
                hash: "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598".to_string(),
                size: 3665,
            },
        );

        let index = AssetIndex {
            objects,
            map_to_resources: false,
            is_virtual: false,
        };

        index
            .reconstruct_legacy_assets("1.20", &assets_dir, &game_dir)
            .expect("modern asset index should be a no-op");

        assert!(!assets_dir.join("virtual").exists());
        assert!(!game_dir.join("resources").exists());
    }

    #[test]
    fn test_reconstruct_legacy_assets_unsafe_and_invalid_paths_skipped() {
        let temp =
            TempDirGuard::create_in_temp("unsafe_paths").expect("failed to create temp test dir");
        let assets_dir = temp.path().join("assets");
        let game_dir = temp.path().join("game");

        let mut objects = HashMap::new();
        objects.insert(
            "../outside.txt".to_string(),
            AssetObject {
                hash: "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598".to_string(),
                size: 10,
            },
        );
        objects.insert(
            "/etc/passwd".to_string(),
            AssetObject {
                hash: "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598".to_string(),
                size: 10,
            },
        );
        objects.insert(
            "invalid_hash.txt".to_string(),
            AssetObject {
                hash: "not_a_valid_hex".to_string(),
                size: 10,
            },
        );

        let index = AssetIndex {
            objects,
            map_to_resources: false,
            is_virtual: true,
        };

        index
            .reconstruct_legacy_assets("legacy", &assets_dir, &game_dir)
            .expect("unsafe paths should be skipped without returning error");

        assert!(!temp.path().join("outside.txt").exists());
    }

    #[test]
    fn test_reconstruct_legacy_assets_idempotency() {
        let temp =
            TempDirGuard::create_in_temp("idempotency").expect("failed to create temp test dir");
        let assets_dir = temp.path().join("assets");
        let game_dir = temp.path().join("game");

        let object_hash = "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598";
        let object_dir = assets_dir.join("objects").join(&object_hash[..2]);
        std::fs::create_dir_all(&object_dir).expect("failed to create object dir");
        let object_file = object_dir.join(object_hash);
        std::fs::write(&object_file, b"sample").expect("failed to write object file");

        let mut objects = HashMap::new();
        objects.insert(
            "test/sample.txt".to_string(),
            AssetObject {
                hash: object_hash.to_string(),
                size: 6,
            },
        );

        let index = AssetIndex {
            objects,
            map_to_resources: false,
            is_virtual: true,
        };

        index
            .reconstruct_legacy_assets("idemp", &assets_dir, &game_dir)
            .expect("first run should succeed");
        index
            .reconstruct_legacy_assets("idemp", &assets_dir, &game_dir)
            .expect("second run should be idempotent and succeed");

        let target_file = assets_dir.join("virtual/idemp/test/sample.txt");
        assert!(target_file.exists());
    }

    #[test]
    fn test_asset_download_tasks() {
        let mut objects = HashMap::new();
        // Two objects with duplicate hashes should be deduplicated
        objects.insert(
            "icons/icon_1.png".to_string(),
            AssetObject {
                hash: "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598".to_string(),
                size: 100,
            },
        );
        objects.insert(
            "icons/icon_2.png".to_string(),
            AssetObject {
                hash: "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598".to_string(),
                size: 100,
            },
        );
        // Valid unique hash
        objects.insert(
            "sounds/cave.ogg".to_string(),
            AssetObject {
                hash: "88523c0612c62c96c4664da6929a8a3a79d0bcf3".to_string(),
                size: 200,
            },
        );
        // Invalid hash (non-hex / too short) should be skipped
        objects.insert(
            "bad/asset.png".to_string(),
            AssetObject {
                hash: "invalid_hash".to_string(),
                size: 50,
            },
        );

        let index = AssetIndex {
            objects,
            map_to_resources: false,
            is_virtual: false,
        };

        let assets_dir = Path::new("/mock/assets");
        let tasks = index.asset_download_tasks(assets_dir);

        // Deduplication and invalid hash skipping should leave exactly 2 tasks
        assert_eq!(tasks.len(), 2);

        for task in &tasks {
            if task.sha1 == "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598" {
                assert_eq!(
                    task.destination,
                    assets_dir
                        .join("objects")
                        .join("bd")
                        .join("bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598")
                );
                assert_eq!(task.size, 100);
            } else if task.sha1 == "88523c0612c62c96c4664da6929a8a3a79d0bcf3" {
                assert_eq!(
                    task.destination,
                    assets_dir
                        .join("objects")
                        .join("88")
                        .join("88523c0612c62c96c4664da6929a8a3a79d0bcf3")
                );
                assert_eq!(task.size, 200);
            } else {
                panic!("unexpected task sha1: {}", task.sha1);
            }
        }
    }

    #[test]
    fn test_asset_index_resolve_language() {
        let mut objects = HashMap::new();
        let dummy_obj = || AssetObject {
            hash: "bdf48ef6b5d0d23ebb4f8a6179d4a1bfab1a9598".to_string(),
            size: 10,
        };

        // Modern JSON language entry (lowercase)
        objects.insert("minecraft/lang/zh_cn.json".to_string(), dummy_obj());
        // Legacy .lang language entry (mixed case)
        objects.insert("minecraft/lang/zh_TW.lang".to_string(), dummy_obj());
        // Non-language or unsupported suffix entries that must be ignored
        objects.insert("minecraft/lang/ja_jp.txt".to_string(), dummy_obj());
        objects.insert("other/lang/fr_fr.json".to_string(), dummy_obj());
        objects.insert("minecraft/sounds/zh_cn.json".to_string(), dummy_obj());

        let index = AssetIndex {
            objects,
            map_to_resources: false,
            is_virtual: false,
        };

        // Preserves exact casing from the asset index regardless of input casing
        assert_eq!(index.resolve_language("zh_CN").as_deref(), Some("zh_cn"));
        assert_eq!(index.resolve_language("ZH_CN").as_deref(), Some("zh_cn"));
        assert_eq!(index.resolve_language("zh_tw").as_deref(), Some("zh_TW"));
        assert_eq!(index.resolve_language("zh_TW").as_deref(), Some("zh_TW"));

        // Unsupported extensions, wrong prefixes, or missing languages return None
        assert_eq!(index.resolve_language("ja_jp"), None);
        assert_eq!(index.resolve_language("fr_fr"), None);
        assert_eq!(index.resolve_language("de_de"), None);
    }
}
