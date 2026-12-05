// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;
use std::path::{Path, PathBuf};

use craftport_common::arch::Arch;
use craftport_common::fs::{TempDirGuard, is_safe_link_target, is_safe_relative_path};
use craftport_common::platform::Libc;
use flate2::read::GzDecoder;
use serde::Deserialize;
use tar::{Archive, EntryType};

use crate::java::ManagedJavaVersion;

use crate::{CoreError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JavaProvider {
    Temurin,
    Zulu,
    // We don't want to support the Microsoft JDK used by Mojang because their API is terrible.
}

impl JavaProvider {
    pub const ALL: [Self; 2] = [Self::Temurin, Self::Zulu];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Temurin => "temurin",
            Self::Zulu => "zulu",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Temurin => "Temurin",
            Self::Zulu => "Zulu",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaPackage {
    pub provider: JavaProvider,
    pub version: String, // eg "21.0.5+11" / "21.0.5"
    pub url: String,
    pub sha256: Option<String>,
    pub size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TemurinVersion {
    semver: String,
}

#[derive(Debug, Deserialize)]
struct TemurinPackage {
    link: String,
    #[serde(default)]
    checksum: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TemurinBinary {
    package: TemurinPackage,
}

#[derive(Debug, Deserialize)]
struct TemurinAsset {
    release_name: String,
    #[serde(default)]
    version: Option<TemurinVersion>,
    binary: TemurinBinary,
}

impl From<TemurinAsset> for JavaPackage {
    fn from(asset: TemurinAsset) -> Self {
        let version = asset
            .version
            .map(|v| v.semver)
            .filter(|s| !s.is_empty())
            .unwrap_or(asset.release_name);

        Self {
            provider: JavaProvider::Temurin,
            version,
            url: asset.binary.package.link,
            sha256: asset.binary.package.checksum,
            size: asset.binary.package.size,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ZuluPackage {
    package_uuid: String,
    name: String,
    #[serde(default)]
    java_version: Vec<u32>,
    download_url: String,
    #[serde(default)]
    sha256_hash: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct ZuluPackageDetail {
    #[serde(default)]
    sha256_hash: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

impl From<ZuluPackage> for JavaPackage {
    fn from(pkg: ZuluPackage) -> Self {
        let version = if pkg.java_version.is_empty() {
            pkg.name
        } else {
            pkg.java_version
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(".")
        };

        Self {
            provider: JavaProvider::Zulu,
            version,
            url: pkg.download_url,
            sha256: pkg.sha256_hash,
            size: pkg.size,
        }
    }
}

async fn fetch_temurin(
    client: &reqwest::Client,
    version: ManagedJavaVersion,
) -> Result<JavaPackage> {
    let arch = Arch::current().ok_or(CoreError::UnsupportedArchitecture {
        arch: std::env::consts::ARCH.to_string(),
    })?;

    let arch_str = match arch {
        Arch::X64 => "x64",
        Arch::Aarch64 => "aarch64",
    };

    let libc = Libc::current();

    let os = match libc {
        Libc::Glibc => "linux",
        Libc::Musl => "alpine-linux",
    };

    let url = format!(
        "https://api.adoptium.net/v3/assets/latest/{}/hotspot",
        version.major()
    );

    for image_type in ["jre", "jdk"] {
        let resp = client
            .get(&url)
            .query(&[
                ("architecture", arch_str),
                ("image_type", image_type),
                ("os", os),
                ("vendor", "eclipse"),
            ])
            .send()
            .await
            .map_err(|e| CoreError::JavaDownloadFailed {
                reason: format!("Temurin request failed: {e}"),
            })?
            .error_for_status()
            .map_err(|e| CoreError::JavaDownloadFailed {
                reason: format!("Temurin HTTP error: {e}"),
            })?;

        let assets: Vec<TemurinAsset> =
            resp.json()
                .await
                .map_err(|e| CoreError::JavaDownloadFailed {
                    reason: format!("Failed to parse Temurin response: {e}"),
                })?;

        if let Some(asset) = assets.into_iter().next() {
            return Ok(asset.into());
        }
    }

    Err(CoreError::JavaDownloadFailed {
        reason: format!("No Temurin package found for Java {}", version.major()),
    })
}

async fn fetch_zulu(client: &reqwest::Client, version: ManagedJavaVersion) -> Result<JavaPackage> {
    let arch = Arch::current().ok_or(CoreError::UnsupportedArchitecture {
        arch: std::env::consts::ARCH.to_string(),
    })?;

    let arch_str = match arch {
        Arch::X64 => "x64",
        Arch::Aarch64 => "aarch64",
    };

    let libc = Libc::current();

    let os = match libc {
        Libc::Glibc => "linux_glibc",
        Libc::Musl => "linux_musl",
    };
    let major = version.major().to_string();

    for package_type in ["jre", "jdk"] {
        let resp = client
            .get("https://api.azul.com/metadata/v1/zulu/packages/")
            .query(&[
                ("java_version", major.as_str()),
                ("os", os),
                ("arch", arch_str),
                ("archive_type", "tar.gz"),
                ("java_package_type", package_type),
                ("javafx_bundled", "false"),
                ("latest", "true"),
                ("release_status", "ga"),
                ("availability_types", "CA"),
                ("crac_supported", "false"), // CRaC is not required, as Minecraft does not use this feature.
            ])
            .send()
            .await
            .map_err(|e| CoreError::JavaDownloadFailed {
                reason: format!("Zulu request failed: {e}"),
            })?
            .error_for_status()
            .map_err(|e| CoreError::JavaDownloadFailed {
                reason: format!("Zulu HTTP error: {e}"),
            })?;

        let packages: Vec<ZuluPackage> =
            resp.json()
                .await
                .map_err(|e| CoreError::JavaDownloadFailed {
                    reason: format!("Failed to parse Zulu response: {e}"),
                })?;

        if let Some(mut pkg) = packages.into_iter().next() {
            // Fetch package detail if list response omitted sha256_hash.
            if pkg.sha256_hash.is_none() {
                let detail_url = format!(
                    "https://api.azul.com/metadata/v1/zulu/packages/{}",
                    pkg.package_uuid
                );

                if let Ok(detail_resp) = client.get(&detail_url).send().await
                    && let Ok(detail_resp) = detail_resp.error_for_status()
                    && let Ok(detail) = detail_resp.json::<ZuluPackageDetail>().await
                {
                    pkg.sha256_hash = detail.sha256_hash;
                    if pkg.size.is_none() {
                        pkg.size = detail.size;
                    }
                }
            }

            return Ok(pkg.into());
        }
    }

    Err(CoreError::JavaDownloadFailed {
        reason: format!("No Zulu package found for Java {}", version.major()),
    })
}

pub async fn fetch_package(
    client: &reqwest::Client,
    version: ManagedJavaVersion,
    provider: JavaProvider,
) -> Result<JavaPackage> {
    match provider {
        JavaProvider::Temurin => fetch_temurin(client, version).await,
        JavaProvider::Zulu => fetch_zulu(client, version).await,
    }
}

pub fn extract_java(archive_path: &Path, target_dir: &Path) -> Result<PathBuf> {
    let parent = target_dir
        .parent()
        .ok_or_else(|| CoreError::JavaExtractFailed {
            reason: format!(
                "Target directory '{}' has no parent directory",
                target_dir.display()
            ),
        })?;

    let guard = TempDirGuard::create_in(parent, "extract").map_err(|source| CoreError::Io {
        path: parent.to_path_buf(),
        source,
    })?;

    let file = fs::File::open(archive_path).map_err(|source| CoreError::Io {
        path: archive_path.to_path_buf(),
        source,
    })?;
    let mut archive = Archive::new(GzDecoder::new(file));
    archive.set_preserve_permissions(true);

    let entries = archive
        .entries()
        .map_err(|e| CoreError::JavaExtractFailed {
            reason: format!("Failed to read tar entries: {e}"),
        })?;

    for entry in entries {
        let mut entry = entry.map_err(|e| CoreError::JavaExtractFailed {
            reason: format!("Failed to read tar entry: {e}"),
        })?;

        let entry_path = entry
            .path()
            .map_err(|e| CoreError::JavaExtractFailed {
                reason: format!("Invalid tar entry path: {e}"),
            })?
            .into_owned();

        let entry_type = entry.header().entry_type();
        if entry_type == EntryType::Directory && entry_path == Path::new(".") {
            continue;
        }

        if !is_safe_relative_path(&entry_path) {
            return Err(CoreError::JavaExtractFailed {
                reason: format!("Unsafe archive entry path: '{}'", entry_path.display()),
            });
        }

        if matches!(entry_type, EntryType::Symlink | EntryType::Link) {
            let link_target = entry
                .link_name()
                .map_err(|e| CoreError::JavaExtractFailed {
                    reason: format!("Invalid link target in archive: {e}"),
                })?
                .ok_or_else(|| CoreError::JavaExtractFailed {
                    reason: format!("Missing link target for '{}'", entry_path.display()),
                })?;

            let is_hard_link = entry_type == EntryType::Link;
            if !is_safe_link_target(&entry_path, &link_target, is_hard_link) {
                return Err(CoreError::JavaExtractFailed {
                    reason: format!(
                        "Unsafe archive link '{}' -> '{}'",
                        entry_path.display(),
                        link_target.display()
                    ),
                });
            }
        }

        entry
            .unpack_in(guard.path())
            .map_err(|e| CoreError::JavaExtractFailed {
                reason: format!("Failed to unpack '{}': {e}", entry_path.display()),
            })?;
    }

    // Unwrap a single top-level directory (e.g. `jdk-21.0.5+11-jre/`).
    let mut top_entries: Vec<PathBuf> = fs::read_dir(guard.path())
        .map_err(|source| CoreError::Io {
            path: guard.path().to_path_buf(),
            source,
        })?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();

    let src_dir = if top_entries.len() == 1 && top_entries[0].is_dir() {
        top_entries.swap_remove(0)
    } else {
        guard.path().to_path_buf()
    };

    // Verify the Java binary after extraction.
    let java_bin = src_dir.join("bin").join("java");
    if !java_bin.is_file() {
        return Err(CoreError::JavaExtractFailed {
            reason: format!("Extracted runtime is missing '{}'", java_bin.display()),
        });
    }

    if target_dir.exists() {
        fs::remove_dir_all(target_dir).map_err(|source| CoreError::Io {
            path: target_dir.to_path_buf(),
            source,
        })?;
    }

    fs::rename(&src_dir, target_dir).map_err(|source| CoreError::Io {
        path: target_dir.to_path_buf(),
        source,
    })?;

    // Re-verify that the Java binary exists after moving.
    let java_bin = target_dir.join("bin").join("java");
    if !java_bin.is_file() {
        return Err(CoreError::JavaExtractFailed {
            reason: format!("Extracted runtime is missing '{}'", java_bin.display()),
        });
    }

    Ok(java_bin)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use tar::{Builder, Header};

    fn create_tar_gz<F>(path: &Path, build: F)
    where
        F: FnOnce(&mut Builder<GzEncoder<fs::File>>),
    {
        let file = fs::File::create(path).expect("failed to create archive file");
        let encoder = GzEncoder::new(file, Compression::default());
        let mut builder = Builder::new(encoder);
        build(&mut builder);
        let encoder = builder.into_inner().expect("failed to finish tar builder");
        encoder.finish().expect("failed to finish gzip stream");
    }

    fn append_file(builder: &mut Builder<GzEncoder<fs::File>>, path: &str, data: &[u8], mode: u32) {
        let mut header = Header::new_gnu();
        header.set_entry_type(EntryType::Regular);
        header.set_size(data.len() as u64);
        header.set_mode(mode);
        header.set_cksum();
        builder
            .append_data(&mut header, path, data)
            .expect("failed to append file to tar");
    }

    fn append_link(
        builder: &mut Builder<GzEncoder<fs::File>>,
        entry_type: EntryType,
        path: &str,
        target: &str,
    ) {
        let mut header = Header::new_gnu();
        header.set_entry_type(entry_type);
        header.set_size(0);
        header.set_mode(0o777);
        builder
            .append_link(&mut header, path, target)
            .expect("failed to append link to tar");
    }

    fn create_raw_tar_gz_with_entry_path(archive_path: &Path, raw_entry_path: &str, data: &[u8]) {
        let file = fs::File::create(archive_path).expect("failed to create raw archive file");
        let mut encoder = GzEncoder::new(file, Compression::default());

        let mut header = Header::new_gnu();
        header.set_entry_type(EntryType::Regular);
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        let path_bytes = raw_entry_path.as_bytes();
        assert!(path_bytes.len() < 100);
        header.as_mut_bytes()[..path_bytes.len()].copy_from_slice(path_bytes);
        header.set_cksum();

        encoder
            .write_all(header.as_bytes())
            .expect("write raw header");
        encoder.write_all(data).expect("write raw data");
        let rem = data.len() % 512;
        if rem != 0 {
            encoder
                .write_all(&vec![0_u8; 512 - rem])
                .expect("write padding");
        }
        // End-of-archive marker: two 512-byte zero blocks.
        encoder
            .write_all(&[0_u8; 1024])
            .expect("write tar eof blocks");
        encoder.finish().expect("finish raw gzip");
    }

    #[test]
    fn test_java_provider_metadata() {
        assert_eq!(
            JavaProvider::ALL,
            [JavaProvider::Temurin, JavaProvider::Zulu]
        );
        assert_eq!(JavaProvider::Temurin.as_str(), "temurin");
        assert_eq!(JavaProvider::Zulu.as_str(), "zulu");
        assert_eq!(JavaProvider::Temurin.title(), "Temurin");
        assert_eq!(JavaProvider::Zulu.title(), "Zulu");
    }

    #[test]
    fn test_temurin_asset_deserialization_and_conversion() {
        let json = r#"{
            "release_name": "jdk-21.0.5+11",
            "version": { "semver": "21.0.5+11.0.LTS" },
            "binary": {
                "package": {
                    "link": "https://example.com/temurin-21.tar.gz",
                    "checksum": "abc123",
                    "size": 42000
                }
            }
        }"#;
        let asset: TemurinAsset = serde_json::from_str(json).expect("parse temurin asset");
        let pkg: JavaPackage = asset.into();
        assert_eq!(
            pkg,
            JavaPackage {
                provider: JavaProvider::Temurin,
                version: "21.0.5+11.0.LTS".to_string(),
                url: "https://example.com/temurin-21.tar.gz".to_string(),
                sha256: Some("abc123".to_string()),
                size: Some(42000),
            }
        );

        // Empty semver falls back to release_name.
        let empty_semver_json = r#"{
            "release_name": "jdk-17.0.13+11",
            "version": { "semver": "" },
            "binary": { "package": { "link": "https://example.com/17.tar.gz" } }
        }"#;
        let pkg2: JavaPackage = serde_json::from_str::<TemurinAsset>(empty_semver_json)
            .expect("parse empty semver asset")
            .into();
        assert_eq!(pkg2.version, "jdk-17.0.13+11");
        assert_eq!(pkg2.sha256, None);
        assert_eq!(pkg2.size, None);

        // Missing version field also falls back to release_name.
        let no_version_json = r#"{
            "release_name": "jdk8u432-b06",
            "binary": { "package": { "link": "https://example.com/8.tar.gz" } }
        }"#;
        let pkg3: JavaPackage = serde_json::from_str::<TemurinAsset>(no_version_json)
            .expect("parse missing version asset")
            .into();
        assert_eq!(pkg3.version, "jdk8u432-b06");
    }

    #[test]
    fn test_zulu_package_deserialization_and_conversion() {
        let json = r#"{
            "package_uuid": "uuid-1",
            "name": "zulu21.38.21-ca-jre21.0.5-linux_x64.tar.gz",
            "java_version": [21, 0, 5],
            "download_url": "https://example.com/zulu-21.tar.gz",
            "sha256_hash": "def456",
            "size": 55000
        }"#;
        let zulu: ZuluPackage = serde_json::from_str(json).expect("parse zulu package");
        assert_eq!(zulu.package_uuid, "uuid-1");
        let pkg: JavaPackage = zulu.into();
        assert_eq!(
            pkg,
            JavaPackage {
                provider: JavaProvider::Zulu,
                version: "21.0.5".to_string(),
                url: "https://example.com/zulu-21.tar.gz".to_string(),
                sha256: Some("def456".to_string()),
                size: Some(55000),
            }
        );

        // Empty java_version falls back to package name.
        let empty_ver_json = r#"{
            "package_uuid": "uuid-2",
            "name": "zulu8.tar.gz",
            "download_url": "https://example.com/zulu-8.tar.gz"
        }"#;
        let pkg2: JavaPackage = serde_json::from_str::<ZuluPackage>(empty_ver_json)
            .expect("parse zulu fallback")
            .into();
        assert_eq!(pkg2.version, "zulu8.tar.gz");
        assert_eq!(pkg2.sha256, None);
        assert_eq!(pkg2.size, None);

        let detail: ZuluPackageDetail =
            serde_json::from_str(r#"{"sha256_hash":"999","size":123}"#).expect("parse detail");
        assert_eq!(detail.sha256_hash.as_deref(), Some("999"));
        assert_eq!(detail.size, Some(123));
    }

    #[test]
    fn test_extract_java_single_top_dir_permissions_and_safe_symlink() {
        let temp = TempDirGuard::create_in_temp("extract_single_dir").expect("create temp dir");
        let archive = temp.path().join("jdk.tar.gz");
        let target_dir = temp.path().join("runtimes").join("temurin").join("21");

        create_tar_gz(&archive, |builder| {
            append_file(builder, "jdk-21.0.5+11-jre/bin/java", b"#!/bin/sh\n", 0o755);
            append_link(
                builder,
                EntryType::Symlink,
                "jdk-21.0.5+11-jre/bin/javaw",
                "java",
            );
            append_file(
                builder,
                "jdk-21.0.5+11-jre/release",
                b"JAVA_VERSION=\"21.0.5\"\n",
                0o644,
            );
        });

        let java_bin = extract_java(&archive, &target_dir).expect("extract should succeed");
        assert_eq!(java_bin, target_dir.join("bin").join("java"));
        assert!(java_bin.is_file());
        assert!(target_dir.join("release").is_file());
        assert!(
            target_dir
                .join("bin")
                .join("javaw")
                .symlink_metadata()
                .is_ok()
        );

        let mode = fs::metadata(&java_bin)
            .expect("read java metadata")
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "expected executable bit to be preserved");
    }

    #[test]
    fn test_extract_java_flat_archive_with_dot_root() {
        let temp = TempDirGuard::create_in_temp("extract_flat").expect("create temp dir");
        let archive = temp.path().join("flat.tar.gz");
        let target_dir = temp.path().join("runtimes").join("zulu").join("17");

        create_tar_gz(&archive, |builder| {
            let mut dot_header = Header::new_gnu();
            dot_header.set_entry_type(EntryType::Directory);
            dot_header.set_size(0);
            dot_header.set_mode(0o755);
            dot_header.set_cksum();
            builder
                .append_data(&mut dot_header, ".", std::io::empty())
                .expect("append dot dir");

            append_file(builder, "bin/java", b"fake-java", 0o755);
            append_file(builder, "lib/rt.jar", b"jar-bytes", 0o644);
        });

        let java_bin = extract_java(&archive, &target_dir).expect("flat extract should succeed");
        assert_eq!(java_bin, target_dir.join("bin").join("java"));
        assert_eq!(
            fs::read(&java_bin).expect("read extracted java"),
            b"fake-java"
        );
        assert!(target_dir.join("lib").join("rt.jar").is_file());
    }

    #[test]
    fn test_extract_java_replaces_existing_and_preserves_on_missing_binary() {
        let temp = TempDirGuard::create_in_temp("extract_replace").expect("create temp dir");
        let target_dir = temp.path().join("runtimes").join("temurin").join("21");

        // Seed an existing valid installation.
        fs::create_dir_all(target_dir.join("bin")).expect("create existing target dir");
        fs::write(target_dir.join("bin").join("java"), b"old-java").expect("write old java");

        // An archive missing bin/java must fail WITHOUT deleting the existing working target_dir.
        let bad_archive = temp.path().join("missing_bin.tar.gz");
        create_tar_gz(&bad_archive, |builder| {
            append_file(builder, "jdk-21/README.txt", b"no binary", 0o644);
        });
        let err = extract_java(&bad_archive, &target_dir).expect_err("missing bin/java must fail");
        assert!(matches!(err, CoreError::JavaExtractFailed { .. }));
        assert_eq!(
            fs::read(target_dir.join("bin").join("java")).expect("old java should stay intact"),
            b"old-java"
        );

        // A valid archive replaces the old directory cleanly.
        let good_archive = temp.path().join("new_jdk.tar.gz");
        create_tar_gz(&good_archive, |builder| {
            append_file(builder, "jdk-21/bin/java", b"new-java", 0o755);
        });
        let java_bin = extract_java(&good_archive, &target_dir).expect("replace should succeed");
        assert_eq!(fs::read(&java_bin).expect("read new java"), b"new-java");
    }

    #[test]
    fn test_extract_java_rejects_unsafe_paths_and_links() {
        let temp = TempDirGuard::create_in_temp("extract_unsafe").expect("create temp dir");

        // 1. Parent traversal path.
        let traversal_archive = temp.path().join("traversal.tar.gz");
        create_raw_tar_gz_with_entry_path(&traversal_archive, "../escaped.txt", b"evil");
        let err = extract_java(&traversal_archive, &temp.path().join("out_traversal"))
            .expect_err("parent traversal should be rejected");
        assert!(matches!(err, CoreError::JavaExtractFailed { .. }));

        // 2. Absolute entry path.
        let abs_archive = temp.path().join("abs.tar.gz");
        create_raw_tar_gz_with_entry_path(&abs_archive, "/tmp/evil.txt", b"evil");
        let err = extract_java(&abs_archive, &temp.path().join("out_abs"))
            .expect_err("absolute entry path should be rejected");
        assert!(matches!(err, CoreError::JavaExtractFailed { .. }));

        // 3. Escaping symlink target.
        let bad_symlink = temp.path().join("bad_symlink.tar.gz");
        create_tar_gz(&bad_symlink, |builder| {
            append_link(
                builder,
                EntryType::Symlink,
                "jdk-21/bin/escape",
                "../../../etc/passwd",
            );
        });
        let err = extract_java(&bad_symlink, &temp.path().join("out_symlink"))
            .expect_err("escaping symlink should be rejected");
        assert!(matches!(err, CoreError::JavaExtractFailed { .. }));

        // 4. Escaping hardlink target.
        let bad_hardlink = temp.path().join("bad_hardlink.tar.gz");
        create_tar_gz(&bad_hardlink, |builder| {
            append_link(
                builder,
                EntryType::Link,
                "jdk-21/bin/hard_escape",
                "../outside",
            );
        });
        let err = extract_java(&bad_hardlink, &temp.path().join("out_hardlink"))
            .expect_err("escaping hardlink should be rejected");
        assert!(matches!(err, CoreError::JavaExtractFailed { .. }));
    }

    #[test]
    fn test_extract_java_invalid_target_and_corrupt_archive() {
        let temp = TempDirGuard::create_in_temp("extract_invalid").expect("create temp dir");
        let corrupt = temp.path().join("corrupt.tar.gz");
        fs::write(&corrupt, b"not a valid gzip archive").expect("write corrupt file");

        let err =
            extract_java(&corrupt, Path::new("/")).expect_err("target without parent should fail");
        assert!(matches!(err, CoreError::JavaExtractFailed { .. }));

        let err = extract_java(&corrupt, &temp.path().join("out_corrupt"))
            .expect_err("corrupt archive should fail");
        assert!(matches!(err, CoreError::JavaExtractFailed { .. }));
    }
}
