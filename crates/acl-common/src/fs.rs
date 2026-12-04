// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    io::Write,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub fn write_atomic(path: impl AsRef<Path>, bytes: &[u8]) -> std::io::Result<()> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);

    let mut tmp_os_str = path.as_os_str().to_os_string();

    // Prevent interference caused by multiple processes or concurrent writes.
    tmp_os_str.push(format!(".tmp.{}.{seq}", std::process::id()));
    let tmp_path = std::path::PathBuf::from(tmp_os_str);

    let res = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

/// RAII guard that removes a temporary directory when dropped.
#[derive(Debug)]
pub struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    /// Takes ownership of an existing path so it is cleaned up on drop.
    pub fn from_path(path: PathBuf) -> Self {
        Self { path }
    }

    /// Creates a unique temporary directory under `parent`.
    pub fn create_in(parent: &Path, prefix: &str) -> std::io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);

        std::fs::create_dir_all(parent)?;
        let path = parent.join(format!(".{prefix}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path)?;

        Ok(Self { path })
    }

    /// Creates a unique temporary directory under the system temp directory.
    pub fn create_in_temp(prefix: &str) -> std::io::Result<Self> {
        Self::create_in(&std::env::temp_dir(), prefix)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Validates that `path` is a non-empty relative path without `..`, root, or prefix components.
/// Performs purely lexical path-component inspection without touching the filesystem or resolving symlinks.
pub fn is_safe_relative_path(path: &Path) -> bool {
    let mut has_normal = false;
    for comp in path.components() {
        match comp {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    has_normal
}

// Packing symlinks into an archive is a bold move, and by bold I mean terrible.
/// Validates that a symlink or hardlink target inside an archive cannot escape the extraction root.
pub fn is_safe_link_target(entry_path: &Path, target: &Path, is_hard_link: bool) -> bool {
    if target.is_absolute() {
        return false;
    }

    let mut depth: usize = if is_hard_link {
        0
    } else {
        entry_path
            .parent()
            .map(|p| {
                p.components()
                    .filter(|c| matches!(c, Component::Normal(_)))
                    .count()
            })
            .unwrap_or(0)
    };

    for comp in target.components() {
        match comp {
            Component::Normal(_) => depth = depth.saturating_add(1),
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }

    true
}

/// Validates that `name` is a safe single-component file name without path separators,
/// traversal segments, or control characters.
pub fn is_safe_filename(name: &str) -> bool {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return false;
    }

    let mut components = Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_write_atomic_basic() {
        let temp = TempDirGuard::create_in_temp("basic").expect("failed to create temp test dir");
        let file_path = temp.path().join("test.txt");

        write_atomic(&file_path, b"hello atomic").expect("failed to write atomic");

        let content = fs::read(&file_path).expect("failed to read written file");
        assert_eq!(content, b"hello atomic");

        let leftover_tmp: Vec<_> = fs::read_dir(temp.path())
            .expect("failed to read temp dir")
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            leftover_tmp.is_empty(),
            "unexpected leftover temp files: {leftover_tmp:?}"
        );
    }

    #[test]
    fn test_write_atomic_concurrent_same_path() {
        let temp =
            TempDirGuard::create_in_temp("concurrent").expect("failed to create temp test dir");
        let file_path = temp.path().join("shared.bin");

        let payloads: Vec<String> = (0..8)
            .map(|t| format!("worker-{t}-{}", "a".repeat(2048)))
            .collect();

        std::thread::scope(|scope| {
            for payload in &payloads {
                let path = file_path.clone();
                scope.spawn(move || {
                    for _ in 0..10 {
                        write_atomic(&path, payload.as_bytes())
                            .expect("concurrent write_atomic should succeed");
                    }
                });
            }
        });

        let final_content = fs::read_to_string(&file_path).expect("failed to read final file");
        assert!(
            payloads.contains(&final_content),
            "final content should match one complete payload without corruption"
        );

        let leftover_tmp: Vec<_> = fs::read_dir(temp.path())
            .expect("failed to read temp dir")
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            leftover_tmp.is_empty(),
            "unexpected leftover temp files after concurrent writes: {leftover_tmp:?}"
        );
    }

    #[test]
    fn test_write_atomic_overwrite() {
        let temp =
            TempDirGuard::create_in_temp("overwrite").expect("failed to create temp test dir");
        let file_path = temp.path().join("test.txt");

        write_atomic(&file_path, b"initial").expect("failed initial write");
        write_atomic(&file_path, b"updated").expect("failed overwrite");

        let content = fs::read_to_string(&file_path).expect("failed to read");
        assert_eq!(content, "updated");
    }

    #[test]
    fn test_write_atomic_creates_parent_dirs() {
        let temp = TempDirGuard::create_in_temp("nested").expect("failed to create temp test dir");
        let file_path = temp.path().join("a").join("b").join("c").join("nested.txt");

        write_atomic(&file_path, b"nested content").expect("failed nested write");
        assert!(file_path.exists());
        let content = fs::read_to_string(&file_path).expect("failed to read");
        assert_eq!(content, "nested content");
    }

    #[test]
    fn test_write_atomic_when_target_has_tmp_extension() {
        let temp = TempDirGuard::create_in_temp("tmp_ext").expect("failed to create temp test dir");
        let file_path = temp.path().join("file.tmp");

        write_atomic(&file_path, b"temp data").expect("failed write to .tmp file");
        assert!(file_path.exists());
        let content = fs::read_to_string(&file_path).expect("failed to read");
        assert_eq!(content, "temp data");
    }

    #[test]
    fn test_temp_dir_guard_lifecycle_and_uniqueness() {
        let root = TempDirGuard::create_in_temp("guard_root").expect("failed to create root dir");
        let child_a = TempDirGuard::create_in(root.path(), "sub").expect("failed to create sub a");
        let child_b = TempDirGuard::create_in(root.path(), "sub").expect("failed to create sub b");

        assert_ne!(child_a.path(), child_b.path());
        assert!(child_a.path().is_dir());
        assert!(child_b.path().is_dir());

        let path_a = child_a.path().to_path_buf();
        fs::write(path_a.join("file.txt"), b"data").expect("failed to write inside temp dir");
        drop(child_a);
        assert!(!path_a.exists());

        let manual_path = root.path().join("manual_dir");
        fs::create_dir_all(&manual_path).expect("failed to create manual dir");
        let manual_guard = TempDirGuard::from_path(manual_path.clone());
        assert_eq!(manual_guard.path(), manual_path.as_path());
        drop(manual_guard);
        assert!(!manual_path.exists());
    }

    #[test]
    fn test_is_safe_relative_path() {
        for valid in [
            "file.txt",
            "a/b/c.jar",
            "./bin/java",
            "jdk-21/./lib/server/libjvm.so",
        ] {
            assert!(
                is_safe_relative_path(Path::new(valid)),
                "expected '{valid}' to be safe"
            );
        }

        for invalid in [
            "",
            ".",
            "./",
            "..",
            "../escape",
            "a/../b",
            "a/b/../../c",
            "/etc/passwd",
            "/bin/java",
        ] {
            assert!(
                !is_safe_relative_path(Path::new(invalid)),
                "expected '{invalid}' to be unsafe"
            );
        }
    }

    #[test]
    fn test_is_safe_link_target_symlink() {
        for (entry, target) in [
            ("bin/javaw", "java"),
            ("a/b/link", "../c"),
            ("a/b/link", "../.."),
            ("a/link", "./sibling"),
            ("a/link", "."),
            ("a/b/c/link", "../../d/e"),
        ] {
            assert!(
                is_safe_link_target(Path::new(entry), Path::new(target), false),
                "expected symlink '{entry}' -> '{target}' to be safe"
            );
        }

        for (entry, target) in [
            ("link", "../outside"),
            ("a/link", "../../outside"),
            ("a/b/link", "../../../outside"),
            ("a/link", "../sub/../../outside"),
            ("a/link", "/etc/passwd"),
            ("link", "/bin/sh"),
        ] {
            assert!(
                !is_safe_link_target(Path::new(entry), Path::new(target), false),
                "expected symlink '{entry}' -> '{target}' to be unsafe"
            );
        }
    }

    #[test]
    fn test_is_safe_link_target_hardlink() {
        for (entry, target) in [
            ("a/b/hard", "bin/java"),
            ("a/b/hard", "./bin/java"),
            ("a/b/hard", "bin/sub/../java"),
        ] {
            assert!(
                is_safe_link_target(Path::new(entry), Path::new(target), true),
                "expected hardlink '{entry}' -> '{target}' to be safe"
            );
        }

        for (entry, target) in [
            ("a/b/hard", "../bin/java"),
            ("a/b/hard", "bin/../../outside"),
            ("a/b/hard", "/etc/passwd"),
        ] {
            assert!(
                !is_safe_link_target(Path::new(entry), Path::new(target), true),
                "expected hardlink '{entry}' -> '{target}' to be unsafe"
            );
        }
    }

    #[test]
    fn test_is_safe_filename() {
        for valid in [
            "sodium.jar",
            "mod-1.0.0+mc1.21.jar.disabled",
            "mod with spaces.jar",
            ".hidden",
            "模组.jar",
        ] {
            assert!(
                is_safe_filename(valid),
                "expected filename '{valid}' to be safe"
            );
        }

        for invalid in [
            "",
            ".",
            "..",
            "a/b.jar",
            r"a\b.jar",
            "/etc/passwd",
            "../escape.jar",
            "bad\0name.jar",
            "bad\nname.jar",
            "bad\rname.jar",
            "bad\tname.jar",
            "bad\x1fname.jar",
            "bad\x7fname.jar",
        ] {
            assert!(
                !is_safe_filename(invalid),
                "expected filename '{invalid:?}' to be unsafe"
            );
        }
    }
}
