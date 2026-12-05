// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    fs,
    path::{Path, PathBuf},
};

use craftport_common::fs::is_safe_filename;
use tracing::warn;

use crate::{CoreError, Result};

const JAR_SUFFIX: &str = ".jar";
const DISABLE_SUFFIX: &str = ".disabled";

struct ModName {
    display_name: String,
    /// Original jar file name without `.disabled` (e.g. `Sodium.JAR`).
    jar_name: String,
    enabled: bool,
}

impl ModName {
    fn parse(file_name: &str) -> Option<Self> {
        if !is_safe_filename(file_name) || file_name.starts_with('.') {
            return None;
        }

        let lower = file_name.to_ascii_lowercase();

        if lower.ends_with(JAR_SUFFIX) {
            let stem_len = file_name.len().checked_sub(JAR_SUFFIX.len())?;
            if stem_len == 0 {
                return None;
            }

            return Some(Self {
                display_name: file_name[..stem_len].to_string(),
                jar_name: file_name.to_string(),
                enabled: true,
            });
        }

        if let Some(jar_lower) = lower.strip_suffix(DISABLE_SUFFIX)
            && jar_lower.ends_with(JAR_SUFFIX)
        {
            let jar_len = file_name.len() - DISABLE_SUFFIX.len();
            let stem_len = jar_len - JAR_SUFFIX.len();
            if stem_len == 0 {
                return None;
            }

            return Some(Self {
                display_name: file_name[..stem_len].to_string(),
                jar_name: file_name[..jar_len].to_string(),
                enabled: false,
            });
        }

        None
    }

    fn disabled_name(&self) -> String {
        format!("{}{DISABLE_SUFFIX}", self.jar_name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModEntry {
    /// Actual file name on disk
    pub file_name: String,
    /// Name used for display
    pub display_name: String,
    /// Full path to the file
    pub path: PathBuf,
    /// Whether this mod is enabled (`true` = `*.jar`, `false` = `*.jar.disabled`)
    pub enabled: bool,
    /// Size of the file
    pub size: u64,
}

#[derive(Debug)]
pub struct BatchModResult {
    pub succeeded: Vec<String>,
    pub skipped: Vec<String>, // If already in the target state
    pub failed: Vec<(String, CoreError)>,
}

pub fn list_mods(path: &Path) -> Result<Vec<ModEntry>> {
    let mut entries = Vec::new();

    if !path.exists() {
        return Ok(entries);
    }

    for entry in fs::read_dir(path).map_err(|source| CoreError::Io {
        path: path.to_path_buf(),
        source,
    })? {
        let Ok(entry) = entry else {
            continue;
        };

        let Ok(file_name) = entry.file_name().into_string() else {
            warn!(
                "Skipping mod entry with non-UTF-8 file name: {:?}",
                entry.path()
            );
            continue;
        };

        let Some(parsed) = ModName::parse(&file_name) else {
            continue;
        };

        let path = entry.path();

        if !path.is_file() {
            continue;
        }

        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };

        let size = metadata.len();

        entries.push(ModEntry {
            file_name,
            display_name: parsed.display_name,
            path,
            enabled: parsed.enabled,
            size,
        });
    }

    entries.sort_by(|a, b| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
            .then_with(|| a.file_name.cmp(&b.file_name))
    });

    Ok(entries)
}

pub fn set_mod_enabled(mods_dir: &Path, file_name: &str, enabled: bool) -> Result<ModEntry> {
    let Some(parsed) = ModName::parse(file_name) else {
        return Err(CoreError::InvalidFileName {
            name: file_name.to_string(),
        });
    };

    let dist = mods_dir.join(file_name);

    if !dist.is_file() {
        return Err(CoreError::ModNotFound {
            name: file_name.to_string(),
        });
    }

    // Return early if already in the target state.
    if parsed.enabled == enabled {
        let metadata = fs::metadata(&dist).map_err(|source| CoreError::Io {
            path: dist.clone(),
            source,
        })?;
        return Ok(ModEntry {
            file_name: file_name.to_string(),
            display_name: parsed.display_name,
            path: dist,
            enabled,
            size: metadata.len(),
        });
    }

    let target_name = if enabled {
        parsed.jar_name
    } else {
        parsed.disabled_name()
    };

    let target = mods_dir.join(&target_name);

    if target.exists() {
        return Err(CoreError::ModAlreadyExists { path: target });
    }

    fs::rename(&dist, &target).map_err(|source| CoreError::Io {
        path: target.clone(),
        source,
    })?;

    let metadata = fs::metadata(&target).map_err(|source| CoreError::Io {
        path: target.clone(),
        source,
    })?;

    Ok(ModEntry {
        file_name: target_name,
        display_name: parsed.display_name,
        path: target,
        enabled,
        size: metadata.len(),
    })
}

pub fn set_mods_enabled<S: AsRef<str>>(
    mods_dir: &Path,
    file_names: &[S],
    enabled: bool,
) -> BatchModResult {
    let mut result = BatchModResult {
        succeeded: Vec::new(),
        skipped: Vec::new(),
        failed: Vec::new(),
    };

    for file_name in file_names {
        let file_name = file_name.as_ref();

        let already_in_target =
            ModName::parse(file_name).is_some_and(|parsed| parsed.enabled == enabled);

        if already_in_target && mods_dir.join(file_name).is_file() {
            result.skipped.push(file_name.to_string());
            continue;
        }

        match set_mod_enabled(mods_dir, file_name, enabled) {
            Ok(updated) => result.succeeded.push(updated.file_name),
            Err(err) => result.failed.push((file_name.to_string(), err)),
        }
    }

    result
}

pub fn delete_mod(mods_dir: &Path, file_name: &str) -> Result<()> {
    if ModName::parse(file_name).is_none() {
        return Err(CoreError::InvalidFileName {
            name: file_name.to_string(),
        });
    }

    let path = mods_dir.join(file_name);

    if !path.is_file() {
        return Err(CoreError::ModNotFound {
            name: file_name.to_string(),
        });
    }

    fs::remove_file(&path).map_err(|source| CoreError::Io { path, source })?;

    Ok(())
}

pub fn delete_mods<S: AsRef<str>>(mods_dir: &Path, file_names: &[S]) -> BatchModResult {
    let mut result = BatchModResult {
        succeeded: Vec::new(),
        skipped: Vec::new(),
        failed: Vec::new(),
    };

    for file_name in file_names {
        let file_name = file_name.as_ref();

        match delete_mod(mods_dir, file_name) {
            Ok(()) => result.succeeded.push(file_name.to_string()),
            Err(err) => result.failed.push((file_name.to_string(), err)),
        }
    }

    result
}

pub fn import_mod(mods_dir: &Path, source: &Path) -> Result<ModEntry> {
    if !source.is_file() {
        return Err(CoreError::ModNotFound {
            name: source.display().to_string(),
        });
    }

    let file_name =
        source
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| CoreError::InvalidFileName {
                name: source.display().to_string(),
            })?;

    let Some(parsed) = ModName::parse(file_name) else {
        return Err(CoreError::InvalidFileName {
            name: file_name.to_string(),
        });
    };

    fs::create_dir_all(mods_dir).map_err(|source| CoreError::Io {
        path: mods_dir.to_path_buf(),
        source,
    })?;

    let target = mods_dir.join(file_name);
    if target.exists() {
        return Err(CoreError::ModAlreadyExists { path: target });
    }

    let enabled_target = mods_dir.join(&parsed.jar_name);
    if enabled_target.exists() {
        return Err(CoreError::ModAlreadyExists {
            path: enabled_target,
        });
    }

    let disabled_target = mods_dir.join(parsed.disabled_name());
    if disabled_target.exists() {
        return Err(CoreError::ModAlreadyExists {
            path: disabled_target,
        });
    }

    let tmp_path = mods_dir.join(format!(".{file_name}.tmp.{}", std::process::id()));

    // Do not propagate errors directly with `?`, or leftover files will remain.
    let copy_res = fs::copy(source, &tmp_path).map_err(|source| CoreError::Io {
        path: tmp_path.clone(),
        source,
    });

    if let Err(err) = copy_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, &target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CoreError::Io {
            path: target,
            source: err,
        });
    }

    let metadata = fs::metadata(&target).map_err(|source| CoreError::Io {
        path: target.clone(),
        source,
    })?;

    Ok(ModEntry {
        file_name: file_name.to_string(),
        display_name: parsed.display_name,
        path: target,
        enabled: parsed.enabled,
        size: metadata.len(),
    })
}

pub fn import_mods<P: AsRef<Path>>(mods_dir: &Path, sources: &[P]) -> BatchModResult {
    let mut result = BatchModResult {
        succeeded: Vec::new(),
        skipped: Vec::new(),
        failed: Vec::new(),
    };

    for source in sources {
        let source = source.as_ref();
        let label = source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| source.display().to_string());

        // If the user picked a file already inside mods_dir, treat as skipped instead of error.
        if source.is_file()
            && let Some(name) = source.file_name().and_then(|n| n.to_str())
            && ModName::parse(name).is_some()
            && let (Ok(src_canon), Ok(dst_canon)) = (
                fs::canonicalize(source),
                fs::canonicalize(mods_dir.join(name)),
            )
            && src_canon == dst_canon
        {
            result.skipped.push(label);
            continue;
        }

        match import_mod(mods_dir, source) {
            Ok(entry) => result.succeeded.push(entry.file_name),
            Err(err) => result.failed.push((label, err)),
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use craftport_common::fs::TempDirGuard;

    #[test]
    fn test_mod_name_parse() {
        let enabled = ModName::parse("sodium-0.6.0+mc1.21.jar").expect("should parse .jar");
        assert_eq!(enabled.display_name, "sodium-0.6.0+mc1.21");
        assert_eq!(enabled.jar_name, "sodium-0.6.0+mc1.21.jar");
        assert!(enabled.enabled);
        assert_eq!(enabled.disabled_name(), "sodium-0.6.0+mc1.21.jar.disabled");

        let upper_jar = ModName::parse("Sodium.JAR").expect("should parse .JAR");
        assert_eq!(upper_jar.display_name, "Sodium");
        assert_eq!(upper_jar.jar_name, "Sodium.JAR");
        assert!(upper_jar.enabled);
        assert_eq!(upper_jar.disabled_name(), "Sodium.JAR.disabled");

        let disabled = ModName::parse("Iris.jar.disabled").expect("should parse .jar.disabled");
        assert_eq!(disabled.display_name, "Iris");
        assert_eq!(disabled.jar_name, "Iris.jar");
        assert!(!disabled.enabled);
        assert_eq!(disabled.disabled_name(), "Iris.jar.disabled");

        let upper_disabled =
            ModName::parse("Lithium.JAR.DISABLED").expect("should parse .JAR.DISABLED");
        assert_eq!(upper_disabled.display_name, "Lithium");
        assert_eq!(upper_disabled.jar_name, "Lithium.JAR");
        assert!(!upper_disabled.enabled);
        assert_eq!(upper_disabled.disabled_name(), "Lithium.JAR.disabled");

        for invalid in [
            "",
            ".jar",
            ".JAR",
            ".jar.disabled",
            ".JAR.DISABLED",
            ".hidden.jar",
            ".hidden.jar.disabled",
            "readme.txt",
            "archive.zip",
            "mod.jar.bak",
            "../escape.jar",
            "sub/mod.jar",
            r"sub\mod.jar",
            "bad\0name.jar",
        ] {
            assert!(
                ModName::parse(invalid).is_none(),
                "expected '{invalid:?}' to be rejected"
            );
        }
    }

    #[test]
    fn test_list_mods_missing_dir_filtering_and_sorting() {
        let temp = TempDirGuard::create_in_temp("mods_list").expect("failed to create temp dir");
        let missing_dir = temp.path().join("does_not_exist");
        assert!(
            list_mods(&missing_dir)
                .expect("missing mods dir should return empty vec")
                .is_empty()
        );

        let mods_dir = temp.path().join("mods");
        fs::create_dir_all(&mods_dir).expect("failed to create mods dir");

        fs::write(mods_dir.join("zebra.jar"), b"1234").expect("write zebra.jar");
        fs::write(mods_dir.join("Alpha.jar.disabled"), b"12").expect("write Alpha.jar.disabled");
        fs::write(mods_dir.join("alpha.jar"), b"123456").expect("write alpha.jar");
        fs::write(mods_dir.join("Beta.JAR"), b"123").expect("write Beta.JAR");
        fs::write(mods_dir.join(".hidden.jar"), b"ignored").expect("write hidden");
        fs::write(mods_dir.join("notes.txt"), b"ignored").expect("write txt");
        fs::create_dir(mods_dir.join("subdir.jar")).expect("create subdir.jar");

        #[cfg(unix)]
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;
            let non_utf8 = mods_dir.join(OsStr::from_bytes(b"invalid-\xff.jar"));
            fs::write(&non_utf8, b"non-utf8").expect("write non-utf8 filename");
        }

        let entries = list_mods(&mods_dir).expect("list_mods should succeed");
        let summary: Vec<(&str, &str, bool, u64)> = entries
            .iter()
            .map(|e| {
                (
                    e.file_name.as_str(),
                    e.display_name.as_str(),
                    e.enabled,
                    e.size,
                )
            })
            .collect();

        assert_eq!(
            summary,
            vec![
                ("Alpha.jar.disabled", "Alpha", false, 2),
                ("alpha.jar", "alpha", true, 6),
                ("Beta.JAR", "Beta", true, 3),
                ("zebra.jar", "zebra", true, 4),
            ]
        );
        for entry in &entries {
            assert_eq!(entry.path, mods_dir.join(&entry.file_name));
        }
    }

    #[test]
    fn test_set_mod_enabled_toggle_noop_and_errors() {
        let temp = TempDirGuard::create_in_temp("mods_toggle").expect("failed to create temp dir");
        let mods_dir = temp.path();

        fs::write(mods_dir.join("Sodium.JAR"), b"jar-bytes").expect("write Sodium.JAR");

        // No-op when already enabled
        let noop = set_mod_enabled(mods_dir, "Sodium.JAR", true).expect("noop should succeed");
        assert_eq!(noop.file_name, "Sodium.JAR");
        assert_eq!(noop.display_name, "Sodium");
        assert!(noop.enabled);
        assert_eq!(noop.size, 9);

        // Disable preserves original .JAR casing
        let disabled =
            set_mod_enabled(mods_dir, "Sodium.JAR", false).expect("disable should succeed");
        assert_eq!(disabled.file_name, "Sodium.JAR.disabled");
        assert_eq!(disabled.display_name, "Sodium");
        assert!(!disabled.enabled);
        assert_eq!(disabled.path, mods_dir.join("Sodium.JAR.disabled"));
        assert!(!mods_dir.join("Sodium.JAR").exists());
        assert!(mods_dir.join("Sodium.JAR.disabled").is_file());

        // Re-enable restores original .JAR name
        let reenabled = set_mod_enabled(mods_dir, "Sodium.JAR.disabled", true)
            .expect("re-enable should succeed");
        assert_eq!(reenabled.file_name, "Sodium.JAR");
        assert!(reenabled.enabled);
        assert!(mods_dir.join("Sodium.JAR").is_file());
        assert!(!mods_dir.join("Sodium.JAR.disabled").exists());

        // Conflict when target already exists
        fs::write(mods_dir.join("Sodium.JAR.disabled"), b"conflict").expect("write conflict");
        let conflict_err = set_mod_enabled(mods_dir, "Sodium.JAR", false)
            .expect_err("should fail with ModAlreadyExists");
        assert!(matches!(
            conflict_err,
            CoreError::ModAlreadyExists { path } if path == mods_dir.join("Sodium.JAR.disabled")
        ));

        // Missing file and directory return ModNotFound
        let missing_err =
            set_mod_enabled(mods_dir, "ghost.jar", false).expect_err("missing should fail");
        assert!(matches!(
            missing_err,
            CoreError::ModNotFound { name } if name == "ghost.jar"
        ));

        fs::create_dir(mods_dir.join("folder.jar")).expect("create folder.jar");
        let dir_err = set_mod_enabled(mods_dir, "folder.jar", false).expect_err("dir should fail");
        assert!(matches!(
            dir_err,
            CoreError::ModNotFound { name } if name == "folder.jar"
        ));

        // Invalid filenames return InvalidFileName
        for bad in ["../escape.jar", "readme.txt", ".hidden.jar"] {
            let err = set_mod_enabled(mods_dir, bad, false).expect_err("invalid name should fail");
            assert!(matches!(err, CoreError::InvalidFileName { name } if name == bad));
        }
    }

    #[test]
    fn test_set_mods_enabled_batch() {
        let temp =
            TempDirGuard::create_in_temp("mods_batch_toggle").expect("failed to create temp dir");
        let mods_dir = temp.path();

        fs::write(mods_dir.join("a.jar"), b"a").expect("write a.jar");
        fs::write(mods_dir.join("b.jar.disabled"), b"b").expect("write b.jar.disabled");

        let res = set_mods_enabled(
            mods_dir,
            &["a.jar", "b.jar.disabled", "missing.jar", "../bad.jar"],
            false,
        );

        assert_eq!(res.succeeded, vec!["a.jar.disabled"]);
        assert_eq!(res.skipped, vec!["b.jar.disabled"]);
        assert_eq!(res.failed.len(), 2);
        assert_eq!(res.failed[0].0, "missing.jar");
        assert!(matches!(res.failed[0].1, CoreError::ModNotFound { .. }));
        assert_eq!(res.failed[1].0, "../bad.jar");
        assert!(matches!(res.failed[1].1, CoreError::InvalidFileName { .. }));
    }

    #[test]
    fn test_delete_mod_and_delete_mods() {
        let temp = TempDirGuard::create_in_temp("mods_delete").expect("failed to create temp dir");
        let mods_dir = temp.path();

        fs::write(mods_dir.join("one.jar"), b"1").expect("write one.jar");
        fs::write(mods_dir.join("two.jar.disabled"), b"2").expect("write two.jar.disabled");
        fs::create_dir(mods_dir.join("dir.jar")).expect("create dir.jar");

        delete_mod(mods_dir, "one.jar").expect("delete one.jar should succeed");
        assert!(!mods_dir.join("one.jar").exists());

        let dir_err = delete_mod(mods_dir, "dir.jar").expect_err("directory should not be deleted");
        assert!(matches!(dir_err, CoreError::ModNotFound { name } if name == "dir.jar"));

        let bad_err =
            delete_mod(mods_dir, "../escape.jar").expect_err("invalid name should be rejected");
        assert!(matches!(bad_err, CoreError::InvalidFileName { name } if name == "../escape.jar"));

        let batch = delete_mods(mods_dir, &["two.jar.disabled", "missing.jar", "notes.txt"]);
        assert_eq!(batch.succeeded, vec!["two.jar.disabled"]);
        assert!(batch.skipped.is_empty());
        assert_eq!(batch.failed.len(), 2);
        assert_eq!(batch.failed[0].0, "missing.jar");
        assert!(matches!(batch.failed[0].1, CoreError::ModNotFound { .. }));
        assert_eq!(batch.failed[1].0, "notes.txt");
        assert!(matches!(
            batch.failed[1].1,
            CoreError::InvalidFileName { .. }
        ));
    }

    #[test]
    fn test_import_mod_success_and_errors() {
        let temp = TempDirGuard::create_in_temp("mods_import").expect("failed to create temp dir");
        let src_dir = temp.path().join("src");
        let mods_dir = temp.path().join("instance").join("mods");
        fs::create_dir_all(&src_dir).expect("create src dir");

        let jar_src = src_dir.join("sodium.jar");
        fs::write(&jar_src, b"sodium-payload").expect("write sodium.jar");

        // Imports into non-existent mods_dir (creates parent directories)
        let entry = import_mod(&mods_dir, &jar_src).expect("import_mod should succeed");
        assert_eq!(entry.file_name, "sodium.jar");
        assert_eq!(entry.display_name, "sodium");
        assert!(entry.enabled);
        assert_eq!(entry.size, 14);
        assert_eq!(entry.path, mods_dir.join("sodium.jar"));
        assert_eq!(
            fs::read(&entry.path).expect("read imported file"),
            b"sodium-payload"
        );

        // Ensure no leftover temporary files remain
        let leftover_tmp: Vec<_> = fs::read_dir(&mods_dir)
            .expect("read mods_dir")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftover_tmp.is_empty());

        // Importing the same name again fails with ModAlreadyExists
        let dup_err = import_mod(&mods_dir, &jar_src).expect_err("duplicate import should fail");
        assert!(matches!(dup_err, CoreError::ModAlreadyExists { .. }));

        // Importing the disabled counterpart of an existing enabled mod also conflicts
        let disabled_counterpart = src_dir.join("sodium.jar.disabled");
        fs::write(&disabled_counterpart, b"dup").expect("write sodium.jar.disabled");
        let counter_err = import_mod(&mods_dir, &disabled_counterpart)
            .expect_err("disabled counterpart conflict should fail");
        assert!(matches!(counter_err, CoreError::ModAlreadyExists { .. }));

        // Importing a valid disabled mod succeeds, then its enabled counterpart conflicts
        let iris_disabled = src_dir.join("iris.jar.disabled");
        fs::write(&iris_disabled, b"iris").expect("write iris.jar.disabled");
        let iris_entry =
            import_mod(&mods_dir, &iris_disabled).expect("import disabled mod should succeed");
        assert!(!iris_entry.enabled);

        let iris_enabled = src_dir.join("iris.jar");
        fs::write(&iris_enabled, b"iris").expect("write iris.jar");
        let enabled_conflict = import_mod(&mods_dir, &iris_enabled)
            .expect_err("enabled counterpart conflict should fail");
        assert!(matches!(
            enabled_conflict,
            CoreError::ModAlreadyExists { .. }
        ));

        // Missing file and directory return ModNotFound
        let missing_err = import_mod(&mods_dir, &src_dir.join("missing.jar"))
            .expect_err("missing source should fail");
        assert!(matches!(missing_err, CoreError::ModNotFound { .. }));

        let dir_src = src_dir.join("dir.jar");
        fs::create_dir(&dir_src).expect("create dir.jar");
        let dir_err = import_mod(&mods_dir, &dir_src).expect_err("dir source should fail");
        assert!(matches!(dir_err, CoreError::ModNotFound { .. }));

        // Invalid extension and dotfile return InvalidFileName
        let txt_src = src_dir.join("readme.txt");
        fs::write(&txt_src, b"hi").expect("write txt");
        assert!(matches!(
            import_mod(&mods_dir, &txt_src).expect_err("txt should fail"),
            CoreError::InvalidFileName { .. }
        ));

        let dot_src = src_dir.join(".hidden.jar");
        fs::write(&dot_src, b"hi").expect("write dotfile");
        assert!(matches!(
            import_mod(&mods_dir, &dot_src).expect_err("dotfile should fail"),
            CoreError::InvalidFileName { .. }
        ));
    }

    #[test]
    fn test_import_mods_batch_and_skip_in_place() {
        let temp =
            TempDirGuard::create_in_temp("mods_batch_import").expect("failed to create temp dir");
        let src_dir = temp.path().join("src");
        let mods_dir = temp.path().join("mods");
        fs::create_dir_all(&src_dir).expect("create src dir");
        fs::create_dir_all(&mods_dir).expect("create mods dir");

        let new_mod = src_dir.join("fresh.jar");
        fs::write(&new_mod, b"fresh").expect("write fresh.jar");

        let already_in_place = mods_dir.join("existing.jar");
        fs::write(&already_in_place, b"existing").expect("write existing.jar");

        let dir_in_place = mods_dir.join("folder.jar");
        fs::create_dir(&dir_in_place).expect("create folder.jar inside mods_dir");

        let conflict_external = src_dir.join("existing.jar");
        fs::write(&conflict_external, b"external-copy").expect("write external existing.jar");

        let invalid_file = src_dir.join("notes.txt");
        fs::write(&invalid_file, b"notes").expect("write notes.txt");

        let res = import_mods(
            &mods_dir,
            &[
                &new_mod,
                &already_in_place,
                &dir_in_place,
                &conflict_external,
                &invalid_file,
            ],
        );

        assert_eq!(res.succeeded, vec!["fresh.jar"]);
        assert_eq!(res.skipped, vec!["existing.jar"]);
        assert_eq!(res.failed.len(), 3);
        assert_eq!(res.failed[0].0, "folder.jar");
        assert!(matches!(res.failed[0].1, CoreError::ModNotFound { .. }));
        assert_eq!(res.failed[1].0, "existing.jar");
        assert!(matches!(
            res.failed[1].1,
            CoreError::ModAlreadyExists { .. }
        ));
        assert_eq!(res.failed[2].0, "notes.txt");
        assert!(matches!(res.failed[2].1, CoreError::InvalidFileName { .. }));
    }
}
