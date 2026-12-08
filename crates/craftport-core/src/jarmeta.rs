// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Read the display name and icon out of a mod jar.
//!
//! Mods installed through the launcher already know their project name from the
//! provenance metadata, but jars that were dropped into `mods/` by hand do not.
//! Most loaders embed a human-readable name and an icon in the jar, so read them
//! from there instead of showing the file name.

use std::{
    io::Read,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use tracing::warn;
use zip::ZipArchive;

use crate::{CoreError, Result};

/// Largest icon we are willing to load from a jar.
const MAX_ICON_BYTES: u64 = 512 * 1024;

/// Display information read from a jar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JarModInfo {
    pub name: Option<String>,
    /// Raw image bytes of the mod icon, when the jar embeds one.
    pub icon: Option<Vec<u8>>,
}

#[derive(Deserialize)]
struct FabricMod {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    icon: Option<FabricIcon>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum FabricIcon {
    Path(String),
    Sizes(std::collections::HashMap<String, String>),
}

#[derive(Deserialize)]
struct ModsToml {
    #[serde(default)]
    mods: Vec<TomlMod>,
}

#[derive(Deserialize)]
struct TomlMod {
    #[serde(default, rename = "displayName")]
    display_name: Option<String>,
    #[serde(default, rename = "modId")]
    mod_id: Option<String>,
    #[serde(default, rename = "logoFile")]
    logo_file: Option<String>,
}

/// Read the display name and icon of a mod jar.
///
/// Never fails for jars that simply have no metadata: those return `Ok(None)`.
pub fn read_mod_info(path: &Path) -> Result<Option<JarModInfo>> {
    let file = std::fs::File::open(path).map_err(|source| CoreError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    let mut archive = match ZipArchive::new(file) {
        Ok(archive) => archive,
        Err(err) => {
            warn!("Failed to read mod archive {}: {err}", path.display());
            return Ok(None);
        }
    };

    let mut info = JarModInfo::default();
    let mut explicit_icon: Option<String> = None;
    let mut mod_id: Option<String> = None;

    if let Some(fabric) = read_entry_json::<FabricMod>(&mut archive, "fabric.mod.json") {
        info.name = fabric.name.filter(|name| !name.trim().is_empty());
        mod_id = fabric.id.clone();
        explicit_icon = fabric.icon.and_then(|icon| match icon {
            FabricIcon::Path(path) => Some(path),
            FabricIcon::Sizes(sizes) => sizes
                .into_iter()
                .max_by_key(|(size, _)| size.parse::<u32>().unwrap_or(0))
                .map(|(_, path)| path),
        });
    } else if let Some(quilt) = read_entry_json::<QuiltMod>(&mut archive, "quilt.mod.json") {
        let loader = quilt.quilt_loader;
        info.name = loader
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.name.clone())
            .filter(|name| !name.trim().is_empty());
        mod_id = loader.id.clone();
        explicit_icon = loader
            .metadata
            .and_then(|metadata| metadata.icon)
            .and_then(|icon| match icon {
                FabricIcon::Path(path) => Some(path),
                FabricIcon::Sizes(sizes) => sizes
                    .into_iter()
                    .max_by_key(|(size, _)| size.parse::<u32>().unwrap_or(0))
                    .map(|(_, path)| path),
            });
    }

    // Forge and NeoForge keep their metadata in TOML.
    if info.name.is_none()
        && let Some(toml) = read_entry_string(&mut archive, "META-INF/mods.toml")
            .and_then(|text| toml::from_str::<ModsToml>(&text).ok())
            .or_else(|| {
                read_entry_string(&mut archive, "META-INF/neoforge.mods.toml")
                    .and_then(|text| toml::from_str::<ModsToml>(&text).ok())
            })
        && let Some(first) = toml.mods.into_iter().next()
    {
        info.name = first
            .display_name
            .filter(|name| !name.trim().is_empty() && name != "${file.jarVersion}");
        mod_id = mod_id.or(first.mod_id);
        explicit_icon = explicit_icon.or(first.logo_file);
    }

    info.name = info.name.and_then(|name| normalize_name(&name));

    info.icon = explicit_icon
        .and_then(|path| read_entry_bytes(&mut archive, &path))
        .or_else(|| {
            mod_id
                .as_deref()
                .and_then(|id| read_entry_bytes(&mut archive, &format!("assets/{id}/icon.png")))
        })
        .or_else(|| read_entry_bytes(&mut archive, "icon.png"))
        .or_else(|| read_entry_bytes(&mut archive, "logo.png"))
        .filter(|bytes| is_supported_image(bytes));

    if info.name.is_none() && info.icon.is_none() {
        return Ok(None);
    }

    Ok(Some(info))
}

fn normalize_name(raw: &str) -> Option<String> {
    let name = raw.trim();

    if name.is_empty() || name.starts_with("${") {
        return None;
    }

    Some(name.to_string())
}

/// Image formats GDK can decode.
fn is_supported_image(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"GIF8")
        || (bytes.len() > 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP")
}

fn read_entry_string(archive: &mut ZipArchive<std::fs::File>, name: &str) -> Option<String> {
    let bytes = read_entry_bytes(archive, name)?;
    String::from_utf8(bytes).ok()
}

fn read_entry_json<T: for<'de> Deserialize<'de>>(
    archive: &mut ZipArchive<std::fs::File>,
    name: &str,
) -> Option<T> {
    let text = read_entry_string(archive, name)?;

    match serde_json::from_str(&text) {
        Ok(value) => Some(value),
        Err(err) => {
            warn!("Failed to parse {name} in mod archive: {err}");
            None
        }
    }
}

fn read_entry_bytes(archive: &mut ZipArchive<std::fs::File>, name: &str) -> Option<Vec<u8>> {
    let mut entry = archive.by_name(name).ok()?;

    if entry.size() > MAX_ICON_BYTES && name.contains("icon") {
        return None;
    }

    let mut bytes = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0).min(1 << 20));

    if entry.read_to_end(&mut bytes).is_err() {
        return None;
    }

    Some(bytes)
}

#[derive(Deserialize)]
struct QuiltMod {
    quilt_loader: QuiltLoader,
}

#[derive(Deserialize)]
struct QuiltLoader {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    metadata: Option<QuiltMetadata>,
}

#[derive(Deserialize)]
struct QuiltMetadata {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    icon: Option<FabricIcon>,
}

/// Directory-agnostic helper used by tests and callers that already have the
/// path as a `PathBuf`.
pub fn read_mod_info_path(path: PathBuf) -> Result<Option<JarModInfo>> {
    read_mod_info(&path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use craftport_common::fs::TempDirGuard;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfakepngdata";

    fn build_jar(dir: &Path, files: &[(&str, &[u8])]) -> PathBuf {
        let path = dir.join("mod.jar");
        let file = std::fs::File::create(&path).expect("create jar");
        let mut zip = zip::ZipWriter::new(file);
        let options = SimpleFileOptions::default();

        for (name, bytes) in files {
            zip.start_file(*name, options).expect("start entry");
            zip.write_all(bytes).expect("write entry");
        }

        zip.finish().expect("finish jar");
        path
    }

    #[test]
    fn test_fabric_mod_name_and_icon() {
        let temp = TempDirGuard::create_in_temp("jarmeta_fabric").expect("temp dir");
        let jar = build_jar(
            temp.path(),
            &[
                (
                    "fabric.mod.json",
                    br#"{"id":"sodium","name":"Sodium","icon":"assets/sodium/icon.png"}"#,
                ),
                ("assets/sodium/icon.png", PNG),
            ],
        );

        let info = read_mod_info(&jar).expect("read").expect("info");
        assert_eq!(info.name.as_deref(), Some("Sodium"));
        assert_eq!(info.icon.as_deref(), Some(PNG));
    }

    #[test]
    fn test_fabric_icon_size_map_picks_largest() {
        let temp = TempDirGuard::create_in_temp("jarmeta_sizes").expect("temp dir");
        let jar = build_jar(
            temp.path(),
            &[
                (
                    "fabric.mod.json",
                    br#"{"id":"mod","name":"Mod","icon":{"32":"small.png","128":"big.png"}}"#,
                ),
                ("small.png", b"\x89PNG\r\n\x1a\nsmall"),
                ("big.png", PNG),
            ],
        );

        let info = read_mod_info(&jar).expect("read").expect("info");
        assert_eq!(info.icon.as_deref(), Some(PNG));
    }

    #[test]
    fn test_forge_mods_toml_display_name_and_logo() {
        let temp = TempDirGuard::create_in_temp("jarmeta_forge").expect("temp dir");
        let toml = br#"
modLoader="javafml"
[[mods]]
modId="jei"
displayName="Just Enough Items"
logoFile="logo.png"
"#;
        let jar = build_jar(
            temp.path(),
            &[("META-INF/mods.toml", toml), ("logo.png", PNG)],
        );

        let info = read_mod_info(&jar).expect("read").expect("info");
        assert_eq!(info.name.as_deref(), Some("Just Enough Items"));
        assert_eq!(info.icon.as_deref(), Some(PNG));
    }

    #[test]
    fn test_falls_back_to_assets_icon() {
        let temp = TempDirGuard::create_in_temp("jarmeta_assets").expect("temp dir");
        let jar = build_jar(
            temp.path(),
            &[
                ("fabric.mod.json", br#"{"id":"lithium","name":"Lithium"}"#),
                ("assets/lithium/icon.png", PNG),
            ],
        );

        let info = read_mod_info(&jar).expect("read").expect("info");
        assert_eq!(info.name.as_deref(), Some("Lithium"));
        assert_eq!(info.icon.as_deref(), Some(PNG));
    }

    #[test]
    fn test_ignores_non_image_icon() {
        let temp = TempDirGuard::create_in_temp("jarmeta_badicon").expect("temp dir");
        let jar = build_jar(
            temp.path(),
            &[
                (
                    "fabric.mod.json",
                    br#"{"id":"x","name":"X","icon":"readme.txt"}"#,
                ),
                ("readme.txt", b"not an image"),
            ],
        );

        let info = read_mod_info(&jar).expect("read").expect("info");
        assert_eq!(info.name.as_deref(), Some("X"));
        assert!(info.icon.is_none());
    }

    #[test]
    fn test_jar_without_metadata_returns_none() {
        let temp = TempDirGuard::create_in_temp("jarmeta_empty").expect("temp dir");
        let jar = build_jar(temp.path(), &[("some/class.class", b"data")]);

        assert!(read_mod_info(&jar).expect("read").is_none());
    }

    #[test]
    fn test_unreadable_jar_is_not_fatal() {
        let temp = TempDirGuard::create_in_temp("jarmeta_broken").expect("temp dir");
        let path = temp.path().join("broken.jar");
        std::fs::write(&path, b"not a zip").expect("write");

        assert!(read_mod_info(&path).expect("read").is_none());
    }
}
