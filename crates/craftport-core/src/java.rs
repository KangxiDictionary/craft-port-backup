// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

pub mod download;

use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use craftport_common::arch::Arch;
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::{
    error::{CoreError, Result},
    java::download::JavaProvider,
};

/// Deserializes an optional Java path while remaining backward-compatible with
/// legacy TOML tables (`[default_java]` / `[java]`) that stored a full
/// `JavaInstallation`.
pub(crate) fn deserialize_optional_java_path<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<PathBuf>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum JavaPathCompat {
        Path(PathBuf),
        Legacy { path: PathBuf },
    }

    Ok(
        Option::<JavaPathCompat>::deserialize(deserializer)?.map(|v| match v {
            JavaPathCompat::Path(path) | JavaPathCompat::Legacy { path } => path,
        }),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ManagedJavaVersion {
    Java8 = 8,
    Java17 = 17,
    Java21 = 21,
    Java25 = 25,
}

impl ManagedJavaVersion {
    pub const ALL: [Self; 4] = [Self::Java8, Self::Java17, Self::Java21, Self::Java25];

    pub const fn major(self) -> u32 {
        self as u32
    }

    /// Maps the Java major version required by the game metadata to the managed LTS version to be provided.
    pub const fn from_required_major(required: u32) -> Option<Self> {
        match required {
            0..=8 => Some(Self::Java8),
            9..=17 => Some(Self::Java17),
            18..=21 => Some(Self::Java21),
            22..=25 => Some(Self::Java25),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JavaSource {
    #[default]
    Discovered,
    Imported,
    Managed,
}

impl JavaSource {
    const fn priority(self) -> u8 {
        match self {
            Self::Discovered => 0,
            Self::Imported => 1,
            Self::Managed => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaInfo {
    /// Full version string (e.g., "17.0.10", "1.8.0_402", "21.0.2").
    pub version: String,
    /// Parsed major version (e.g., 8 for "1.8.x", 17 for "17.x", 21 for "21.x").
    pub major_version: u32,
    /// Optional vendor or runtime name (e.g., "OpenJDK", "Java(TM)").
    pub vendor: Option<String>,
    /// Whether this is a 64-bit JVM.
    pub is_64bit: bool,
    #[serde(default)]
    pub arch: Option<Arch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaInstallation {
    /// Path to the `java` executable binary.
    pub path: PathBuf,
    pub info: JavaInfo,
    #[serde(default)]
    pub source: JavaSource,
}

impl JavaInfo {
    /// The input is `java -XshowSettings:properties -version`
    pub fn parse_from_output(path: &Path, output: &str) -> Result<Self> {
        let mut java_version = None;
        let mut spec_version = None;
        let mut vendor = None;
        let mut bitness = None;
        let mut arch = None;

        for line in output.lines() {
            let trimmed = line.trim();
            if let Some((key, value)) = trimmed.split_once('=') {
                let k = key.trim();
                let v = value.trim();

                match k {
                    "java.version" => java_version = Some(v),
                    "java.specification.version" => spec_version = Some(v),
                    "java.vendor" => vendor = Some(v),
                    "sun.arch.data.model" => bitness = Some(v),
                    "os.arch" => arch = Arch::from_java_arch(v),
                    _ => {}
                }
            }
        }

        let version = java_version.ok_or_else(|| CoreError::JavaProbeFailed {
            path: path.to_path_buf(),
            reason: "Missing java.version property".into(),
        })?;
        let spec = spec_version.ok_or_else(|| CoreError::JavaProbeFailed {
            path: path.to_path_buf(),
            reason: "Missing java.specification.version property".into(),
        })?;

        let major_version = if let Some(stripped) = spec.strip_prefix("1.") {
            stripped.parse::<u32>()
        } else {
            spec.parse::<u32>()
        }
        .map_err(|_| CoreError::JavaProbeFailed {
            path: path.to_path_buf(),
            reason: format!("Failed to parse major version from '{spec}'"),
        })?;

        let is_64bit = bitness == Some("64");

        Ok(Self {
            version: version.to_string(),

            major_version,

            vendor: vendor.map(|s| s.to_string()),

            is_64bit,

            arch,
        })
    }
}

pub fn probe_java(java_path: &Path) -> Result<JavaInstallation> {
    probe_java_with_source(java_path, JavaSource::Discovered)
}

pub fn probe_java_with_source(java_path: &Path, source: JavaSource) -> Result<JavaInstallation> {
    let output = Command::new(java_path)
        .args(["-XshowSettings:properties", "-version"])
        .output()
        .map_err(|e| CoreError::Io {
            path: java_path.to_path_buf(),
            source: e,
        })?;

    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let info = JavaInfo::parse_from_output(java_path, &combined)?;

    debug!(
        "Probed Java runtime {} ({}) at {}",
        info.major_version,
        info.vendor.as_ref().map_or("Unknown", |v| v),
        java_path.display()
    );

    Ok(JavaInstallation {
        path: java_path.to_path_buf(),
        info,
        source,
    })
}

fn try_add(
    path: &Path,
    seen: &mut HashSet<PathBuf>,
    source: JavaSource,
) -> Option<JavaInstallation> {
    if !path.is_file() {
        return None;
    }

    let path = fs::canonicalize(path).ok()?;

    if !seen.insert(path.clone()) {
        return None;
    }

    probe_java_with_source(&path, source).ok()
}

fn java_from_dir(
    seen: &mut HashSet<PathBuf>,
    dir: &Path,
    source: JavaSource,
) -> Vec<JavaInstallation> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut javas = Vec::new();
    for entry in entries.flatten() {
        let java_path = entry.path().join("bin").join("java");
        if let Some(java) = try_add(&java_path, seen, source) {
            javas.push(java);
        }
    }
    javas
}

fn java_from_pattern(seen: &mut HashSet<PathBuf>) -> Vec<JavaInstallation> {
    let mut dirs = vec![
        PathBuf::from("/usr/lib/jvm"),
        PathBuf::from("/usr/java"),
        PathBuf::from("/usr/lib64/jvm"),
        PathBuf::from("/opt/java"),
        PathBuf::from("/opt/jdk"),
    ];

    if let Some(home) = env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join(".jdks"));
        dirs.push(home.join(".sdkman/candidates/java"));
        dirs.push(home.join(".local/share/mise/installs/java"));
    }

    let mut javas = Vec::new();
    for dir in dirs {
        javas.extend(java_from_dir(seen, &dir, JavaSource::Discovered));
    }
    javas
}

fn java_from_home(seen: &mut HashSet<PathBuf>) -> Option<JavaInstallation> {
    let raw = env::var_os("JAVA_HOME")?;
    let home = PathBuf::from(raw);

    let java_path = home.join("bin").join("java");
    try_add(&java_path, seen, JavaSource::Discovered)
}

fn java_from_path(seen: &mut HashSet<PathBuf>) -> Vec<JavaInstallation> {
    let mut vec = Vec::new();

    if let Some(path) = env::var_os("PATH") {
        for p in env::split_paths(&path) {
            let path = p.join("java");

            if let Some(java) = try_add(&path, seen, JavaSource::Discovered) {
                vec.push(java);
            }
        }
    }

    vec
}

/// Search for Java by scanning common system directories and checking JAVA_HOME and PATH.
pub fn discover_java_installations(runtimes_dir: Option<&Path>) -> Vec<JavaInstallation> {
    let mut seen = HashSet::new();
    let mut javas = Vec::new();

    if let Some(runtimes_dir) = runtimes_dir {
        for provider in JavaProvider::ALL {
            let scan_dir = runtimes_dir.join(provider.as_str());
            javas.extend(java_from_dir(&mut seen, &scan_dir, JavaSource::Managed));
        }
    }

    javas.append(&mut java_from_pattern(&mut seen));

    if let Some(java) = java_from_home(&mut seen) {
        javas.push(java);
    }

    javas.append(&mut java_from_path(&mut seen));

    javas
}

/// Sort Java installations by major version (desc), full version (desc), then path (asc).
pub fn sort_java_installations(javas: &mut [JavaInstallation]) {
    javas.sort_by(|a, b| {
        b.info
            .major_version
            .cmp(&a.info.major_version)
            .then_with(|| b.info.version.cmp(&a.info.version))
            .then_with(|| a.path.cmp(&b.path))
    });
}

/// Merge newly discovered Java installations with existing entries, preserving
/// valid imported/managed runtimes and deduplicating by path.
pub fn merge_java_installations(
    existing: &[JavaInstallation],
    discovered: Vec<JavaInstallation>,
) -> Vec<JavaInstallation> {
    let mut seen: HashMap<PathBuf, JavaInstallation> = HashMap::new();

    // Insert freshly discovered entries first so their probed JavaInfo is preferred.
    for java in discovered {
        seen.entry(java.path.clone())
            .and_modify(|cur| {
                if java.source.priority() > cur.source.priority() {
                    cur.source = java.source;
                }
            })
            .or_insert(java);
    }

    // Preserve existing imported/managed entries that still exist on disk.
    for java in existing {
        if matches!(java.source, JavaSource::Imported | JavaSource::Managed) {
            // Simply check whether the Java binary exists here.
            if java.path.is_file() {
                seen.entry(java.path.clone())
                    .and_modify(|cur| {
                        if java.source.priority() > cur.source.priority() {
                            cur.source = java.source;
                        }
                    })
                    .or_insert_with(|| java.clone());
            }
        }
    }

    let mut result: Vec<JavaInstallation> = seen.into_values().collect();

    sort_java_installations(&mut result);

    result
}

/// Imports a Java installation manually.
pub fn import_java(input_path: &Path) -> Result<JavaInstallation> {
    let input_path = if input_path.is_dir() {
        input_path.join("bin").join("java")
    } else {
        input_path.to_path_buf()
    };

    let normal = fs::canonicalize(&input_path).map_err(|source| CoreError::Io {
        path: input_path,
        source,
    })?;

    probe_java_with_source(&normal, JavaSource::Imported)
}

/// Resolves the managed runtime root (`<runtimes_dir>/<provider>/<dir>`)
/// from a `.../bin/java` executable path, rejecting anything outside `runtimes_dir`.
pub fn managed_java_root_dir(java_path: &Path, runtimes_dir: &Path) -> Option<PathBuf> {
    let base = fs::canonicalize(runtimes_dir).unwrap_or_else(|_| runtimes_dir.to_path_buf());
    let candidate = fs::canonicalize(java_path).unwrap_or_else(|_| java_path.to_path_buf());

    let rel = candidate.strip_prefix(&base).ok()?;
    let mut comps = rel.components();

    let provider = comps.next()?.as_os_str().to_str()?;
    let version_dir = comps.next()?;
    let bin = comps.next()?;
    let exe = comps.next()?;
    if comps.next().is_some() {
        return None;
    }

    let valid_provider = JavaProvider::ALL.iter().any(|p| p.as_str() == provider);
    if !valid_provider
        || !matches!(version_dir, std::path::Component::Normal(_))
        || bin.as_os_str() != "bin"
        || exe.as_os_str() != "java"
    {
        return None;
    }

    Some(base.join(provider).join(version_dir))
}

/// Deletes the directory of a launcher-managed Java runtime from disk.
pub fn remove_managed_java_dir(java_path: &Path, runtimes_dir: &Path) -> Result<()> {
    let root_dir = managed_java_root_dir(java_path, runtimes_dir).ok_or_else(|| CoreError::Io {
        path: java_path.to_path_buf(),
        source: std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Java path is not inside managed runtimes directory",
        ),
    })?;

    match fs::remove_dir_all(&root_dir) {
        Ok(()) => Ok(()),
        // Directory already gone: treat as removed so config can still be cleaned up.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(CoreError::Io {
            path: root_dir,
            source,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_modern_java_output() {
        let output = r#"
Property settings:
    java.specification.version = 21
    java.vendor = Eclipse Adoptium
    java.version = 21.0.2
    sun.arch.data.model = 64
"#;
        let path = Path::new("/mock/jvm/java-21/bin/java");
        let info = JavaInfo::parse_from_output(path, output).expect("should parse successfully");

        assert_eq!(info.version, "21.0.2");
        assert_eq!(info.major_version, 21);
        assert_eq!(info.vendor.as_deref(), Some("Eclipse Adoptium"));
        assert!(info.is_64bit);
    }

    #[test]
    fn test_parse_legacy_java8_output() {
        let output = r#"
Property settings:
    java.specification.version = 1.8
    java.vendor = Oracle Corporation
    java.version = 1.8.0_402
    sun.arch.data.model = 64
"#;
        let path = Path::new("/mock/jvm/java-8/bin/java");
        let info = JavaInfo::parse_from_output(path, output).expect("should parse legacy Java 8");

        assert_eq!(info.version, "1.8.0_402");
        assert_eq!(info.major_version, 8);
        assert_eq!(info.vendor.as_deref(), Some("Oracle Corporation"));
        assert!(info.is_64bit);
    }

    #[test]
    fn test_parse_32bit_and_missing_vendor() {
        let output = r#"
    java.specification.version = 17
    java.version = 17.0.1
    sun.arch.data.model = 32
"#;
        let path = Path::new("/mock/jvm/java-32bit/bin/java");
        let info = JavaInfo::parse_from_output(path, output).expect("should parse 32-bit java");

        assert_eq!(info.version, "17.0.1");
        assert_eq!(info.major_version, 17);
        assert_eq!(info.vendor, None);
        assert!(!info.is_64bit);
    }

    #[test]
    fn test_parse_missing_java_version_fails() {
        let output = r#"
    java.specification.version = 21
    sun.arch.data.model = 64
"#;
        let path = Path::new("/mock/jvm/invalid/bin/java");
        let err = JavaInfo::parse_from_output(path, output)
            .expect_err("should fail without java.version");
        match err {
            CoreError::JavaProbeFailed {
                path: err_path,
                reason,
            } => {
                assert_eq!(err_path, path);
                assert!(reason.contains("Missing java.version property"));
            }
            _ => panic!("Unexpected error variant: {err:?}"),
        }
    }

    #[test]
    fn test_parse_missing_spec_version_fails() {
        let output = r#"
    java.version = 21.0.2
    sun.arch.data.model = 64
"#;
        let path = Path::new("/mock/jvm/invalid/bin/java");
        let err = JavaInfo::parse_from_output(path, output)
            .expect_err("should fail without java.specification.version");
        match err {
            CoreError::JavaProbeFailed {
                path: err_path,
                reason,
            } => {
                assert_eq!(err_path, path);
                assert!(reason.contains("Missing java.specification.version property"));
            }
            _ => panic!("Unexpected error variant: {err:?}"),
        }
    }

    #[test]
    fn test_parse_invalid_major_version_fails() {
        let output = r#"
    java.version = 21.0.2
    java.specification.version = invalid_version
    sun.arch.data.model = 64
"#;
        let path = Path::new("/mock/jvm/invalid/bin/java");
        let err = JavaInfo::parse_from_output(path, output)
            .expect_err("should fail with non-numeric spec version");
        match err {
            CoreError::JavaProbeFailed {
                path: err_path,
                reason,
            } => {
                assert_eq!(err_path, path);
                assert!(reason.contains("Failed to parse major version"));
            }
            _ => panic!("Unexpected error variant: {err:?}"),
        }
    }

    fn make_installation(
        path: impl Into<PathBuf>,
        major: u32,
        version: &str,
        source: JavaSource,
    ) -> JavaInstallation {
        JavaInstallation {
            path: path.into(),
            info: JavaInfo {
                version: version.to_string(),
                major_version: major,
                vendor: Some("TestVendor".to_string()),
                is_64bit: true,
                arch: None,
            },
            source,
        }
    }

    #[test]
    fn test_managed_java_version_major_and_mapping() {
        assert_eq!(
            ManagedJavaVersion::ALL,
            [
                ManagedJavaVersion::Java8,
                ManagedJavaVersion::Java17,
                ManagedJavaVersion::Java21,
                ManagedJavaVersion::Java25,
            ]
        );
        assert_eq!(ManagedJavaVersion::Java8.major(), 8);
        assert_eq!(ManagedJavaVersion::Java17.major(), 17);
        assert_eq!(ManagedJavaVersion::Java21.major(), 21);
        assert_eq!(ManagedJavaVersion::Java25.major(), 25);

        assert_eq!(
            ManagedJavaVersion::from_required_major(0),
            Some(ManagedJavaVersion::Java8)
        );
        assert_eq!(
            ManagedJavaVersion::from_required_major(8),
            Some(ManagedJavaVersion::Java8)
        );
        assert_eq!(
            ManagedJavaVersion::from_required_major(9),
            Some(ManagedJavaVersion::Java17)
        );
        assert_eq!(
            ManagedJavaVersion::from_required_major(16),
            Some(ManagedJavaVersion::Java17)
        );
        assert_eq!(
            ManagedJavaVersion::from_required_major(17),
            Some(ManagedJavaVersion::Java17)
        );
        assert_eq!(
            ManagedJavaVersion::from_required_major(18),
            Some(ManagedJavaVersion::Java21)
        );
        assert_eq!(
            ManagedJavaVersion::from_required_major(21),
            Some(ManagedJavaVersion::Java21)
        );
        assert_eq!(
            ManagedJavaVersion::from_required_major(22),
            Some(ManagedJavaVersion::Java25)
        );
        assert_eq!(
            ManagedJavaVersion::from_required_major(25),
            Some(ManagedJavaVersion::Java25)
        );
        assert_eq!(ManagedJavaVersion::from_required_major(26), None);
        assert_eq!(ManagedJavaVersion::from_required_major(u32::MAX), None);
    }

    #[test]
    fn test_java_source_default_serde_and_priority() {
        assert_eq!(JavaSource::default(), JavaSource::Discovered);
        assert!(JavaSource::Discovered.priority() < JavaSource::Imported.priority());
        assert!(JavaSource::Imported.priority() < JavaSource::Managed.priority());

        #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
        struct Wrapper {
            source: JavaSource,
        }

        for (source, expected) in [
            (JavaSource::Discovered, "source = \"discovered\"\n"),
            (JavaSource::Imported, "source = \"imported\"\n"),
            (JavaSource::Managed, "source = \"managed\"\n"),
        ] {
            let serialized = toml::to_string(&Wrapper { source }).expect("serialize source");
            assert_eq!(serialized, expected);
            let parsed: Wrapper = toml::from_str(&serialized).expect("deserialize source");
            assert_eq!(parsed.source, source);
        }
    }

    #[test]
    fn test_sort_java_installations() {
        let mut list = vec![
            make_installation("/jvm/b/java", 17, "17.0.9", JavaSource::Discovered),
            make_installation("/jvm/a/java", 17, "17.0.9", JavaSource::Discovered),
            make_installation("/jvm/c/java", 17, "17.0.10", JavaSource::Discovered),
            make_installation("/jvm/d/java", 21, "21.0.2", JavaSource::Managed),
            make_installation("/jvm/e/java", 8, "1.8.0_402", JavaSource::Imported),
        ];

        sort_java_installations(&mut list);

        let ordered: Vec<(u32, &str, &Path)> = list
            .iter()
            .map(|j| {
                (
                    j.info.major_version,
                    j.info.version.as_str(),
                    j.path.as_path(),
                )
            })
            .collect();
        assert_eq!(
            ordered,
            vec![
                (21, "21.0.2", Path::new("/jvm/d/java")),
                (17, "17.0.9", Path::new("/jvm/a/java")),
                (17, "17.0.9", Path::new("/jvm/b/java")),
                (17, "17.0.10", Path::new("/jvm/c/java")),
                (8, "1.8.0_402", Path::new("/jvm/e/java")),
            ]
        );
    }

    #[test]
    fn test_merge_java_installations_priority_and_preservation() {
        use craftport_common::fs::TempDirGuard;

        let temp = TempDirGuard::create_in_temp("merge_java").expect("create temp dir");
        let existing_imported_path = temp.path().join("imported_java");
        let existing_managed_path = temp.path().join("managed_java");
        let shared_path = temp.path().join("shared_java");
        let missing_imported_path = temp.path().join("missing_imported_java");
        let stale_discovered_path = temp.path().join("stale_discovered_java");

        fs::write(&existing_imported_path, b"").expect("create imported java file");
        fs::write(&existing_managed_path, b"").expect("create managed java file");
        fs::write(&shared_path, b"").expect("create shared java file");
        fs::write(&stale_discovered_path, b"").expect("create stale discovered file");

        let existing = vec![
            make_installation(&existing_imported_path, 17, "17.0.8", JavaSource::Imported),
            make_installation(&existing_managed_path, 21, "21.0.4", JavaSource::Managed),
            make_installation(&shared_path, 21, "21.0.1-old", JavaSource::Managed),
            make_installation(&missing_imported_path, 8, "1.8.0_392", JavaSource::Imported),
            make_installation(
                &stale_discovered_path,
                11,
                "11.0.20",
                JavaSource::Discovered,
            ),
        ];

        // Freshly discovered contains `shared_path` with updated JavaInfo but lower source priority,
        // plus a duplicate entry to verify deduplication and priority upgrade within `discovered`.
        let discovered = vec![
            make_installation(&shared_path, 21, "21.0.5-new", JavaSource::Discovered),
            make_installation(&shared_path, 21, "21.0.5-dup", JavaSource::Imported),
        ];

        let merged = merge_java_installations(&existing, discovered);

        assert_eq!(merged.len(), 3);
        // Sorted descending by major version, full version, then path ascending.
        let shared = merged
            .iter()
            .find(|j| j.path == shared_path)
            .expect("shared_path should be present");
        // Freshly discovered JavaInfo is preserved while source upgrades to Managed.
        assert_eq!(shared.info.version, "21.0.5-new");
        assert_eq!(shared.source, JavaSource::Managed);

        assert!(merged.iter().any(|j| j.path == existing_imported_path));
        assert!(merged.iter().any(|j| j.path == existing_managed_path));
        assert!(!merged.iter().any(|j| j.path == missing_imported_path));
        assert!(!merged.iter().any(|j| j.path == stale_discovered_path));
    }

    #[test]
    fn test_import_java_nonexistent_path_returns_io_error() {
        use craftport_common::fs::TempDirGuard;

        let temp = TempDirGuard::create_in_temp("import_missing").expect("create temp dir");
        let missing_file = temp.path().join("no_such_java");
        let err = import_java(&missing_file).expect_err("missing file should error");
        assert!(matches!(err, CoreError::Io { .. }));

        // Directory without `bin/java` should resolve to `<dir>/bin/java` and fail with Io error.
        let empty_dir = temp.path().join("empty_jdk");
        fs::create_dir_all(&empty_dir).expect("create empty jdk dir");
        let err = import_java(&empty_dir).expect_err("dir missing bin/java should error");
        match err {
            CoreError::Io { path, .. } => {
                assert_eq!(path, empty_dir.join("bin").join("java"));
            }
            other => panic!("Unexpected error variant: {other:?}"),
        }
    }

    #[test]
    fn test_managed_java_root_dir_valid_and_invalid_paths() {
        use craftport_common::fs::TempDirGuard;
        use std::os::unix::fs::symlink;

        let temp = TempDirGuard::create_in_temp("managed_java_root").expect("create temp dir");
        let runtimes_dir = temp.path().join("runtimes");
        let canonical_base = {
            fs::create_dir_all(&runtimes_dir).expect("create runtimes dir");
            fs::canonicalize(&runtimes_dir).expect("canonicalize runtimes dir")
        };

        // Valid existing Temurin runtime path.
        let temurin_root = runtimes_dir.join("temurin").join("21");
        let temurin_bin = temurin_root.join("bin").join("java");
        fs::create_dir_all(temurin_root.join("bin")).expect("create temurin bin dir");
        fs::write(&temurin_bin, b"").expect("create temurin java file");
        assert_eq!(
            managed_java_root_dir(&temurin_bin, &runtimes_dir),
            Some(canonical_base.join("temurin").join("21"))
        );

        // Valid missing (already-deleted) Zulu runtime path under canonicalized runtimes_dir.
        let missing_zulu_bin = canonical_base
            .join("zulu")
            .join("17")
            .join("bin")
            .join("java");
        assert_eq!(
            managed_java_root_dir(&missing_zulu_bin, &runtimes_dir),
            Some(canonical_base.join("zulu").join("17"))
        );

        // Unknown provider must be rejected.
        let unknown_provider = canonical_base
            .join("corretto")
            .join("21")
            .join("bin")
            .join("java");
        assert_eq!(
            managed_java_root_dir(&unknown_provider, &runtimes_dir),
            None
        );

        // Path outside runtimes_dir must be rejected.
        assert_eq!(
            managed_java_root_dir(Path::new("/usr/lib/jvm/java-21/bin/java"), &runtimes_dir),
            None
        );
        let outside_dir = temp.path().join("outside").join("temurin").join("21");
        let outside_bin = outside_dir.join("bin").join("java");
        fs::create_dir_all(outside_dir.join("bin")).expect("create outside bin dir");
        fs::write(&outside_bin, b"").expect("create outside java file");
        assert_eq!(managed_java_root_dir(&outside_bin, &runtimes_dir), None);

        // Symlink inside runtimes_dir pointing outside must be rejected.
        let symlink_root = runtimes_dir.join("temurin").join("escaped");
        fs::create_dir_all(symlink_root.join("bin")).expect("create symlink bin dir");
        let symlink_java = symlink_root.join("bin").join("java");
        symlink(&outside_bin, &symlink_java).expect("create symlink to outside java");
        assert_eq!(managed_java_root_dir(&symlink_java, &runtimes_dir), None);

        // Invalid structure, executable name, depth, or parent traversal must be rejected.
        let invalid_paths = [
            canonical_base
                .join("temurin")
                .join("21")
                .join("jre")
                .join("bin")
                .join("java"),
            canonical_base.join("temurin").join("21").join("bin"),
            canonical_base
                .join("temurin")
                .join("21")
                .join("bin")
                .join("javac"),
            canonical_base
                .join("temurin")
                .join("21")
                .join("lib")
                .join("java"),
            canonical_base
                .join("temurin")
                .join("..")
                .join("bin")
                .join("java"),
        ];
        for path in invalid_paths {
            assert_eq!(
                managed_java_root_dir(&path, &runtimes_dir),
                None,
                "expected rejection for {}",
                path.display()
            );
        }
    }

    #[test]
    fn test_remove_managed_java_dir_deletes_and_guards_outside_paths() {
        use craftport_common::fs::TempDirGuard;

        let temp = TempDirGuard::create_in_temp("remove_managed_java").expect("create temp dir");
        let runtimes_dir = temp.path().join("runtimes");
        fs::create_dir_all(&runtimes_dir).expect("create runtimes dir");
        let canonical_base = fs::canonicalize(&runtimes_dir).expect("canonicalize runtimes dir");

        // Create two managed runtimes; deleting one must not affect the sibling runtime.
        let target_root = runtimes_dir.join("temurin").join("21");
        let target_bin = target_root.join("bin").join("java");
        fs::create_dir_all(target_root.join("bin")).expect("create target bin dir");
        fs::write(&target_bin, b"java21").expect("create target java");
        fs::write(target_root.join("release"), b"21").expect("create target release file");

        let sibling_root = runtimes_dir.join("temurin").join("17");
        let sibling_bin = sibling_root.join("bin").join("java");
        fs::create_dir_all(sibling_root.join("bin")).expect("create sibling bin dir");
        fs::write(&sibling_bin, b"java17").expect("create sibling java");

        remove_managed_java_dir(&target_bin, &runtimes_dir)
            .expect("deleting managed runtime should succeed");
        assert!(!target_root.exists());
        assert!(sibling_bin.is_file());

        // Already-missing managed directory should succeed so config cleanup can proceed.
        let missing_bin = canonical_base
            .join("zulu")
            .join("21")
            .join("bin")
            .join("java");
        remove_managed_java_dir(&missing_bin, &runtimes_dir)
            .expect("already-missing managed runtime should return Ok");

        // Path outside runtimes_dir must fail with InvalidInput and leave disk untouched.
        let outside_root = temp.path().join("external_jdk");
        let outside_bin = outside_root.join("bin").join("java");
        fs::create_dir_all(outside_root.join("bin")).expect("create outside bin dir");
        fs::write(&outside_bin, b"keep").expect("create outside java");

        let err = remove_managed_java_dir(&outside_bin, &runtimes_dir)
            .expect_err("path outside runtimes_dir must be rejected");
        match err {
            CoreError::Io { path, source } => {
                assert_eq!(path, outside_bin);
                assert_eq!(source.kind(), std::io::ErrorKind::InvalidInput);
            }
            other => panic!("Unexpected error variant: {other:?}"),
        }
        assert!(outside_bin.is_file());
    }

    #[test]
    fn test_parse_java_output_os_arch() {
        let path = Path::new("/mock/jvm/bin/java");

        let amd64_output = r#"
Property settings:
    java.specification.version = 21
    java.version = 21.0.4
    os.arch = amd64
    sun.arch.data.model = 64
"#;
        let amd64 = JavaInfo::parse_from_output(path, amd64_output).expect("parse amd64");
        assert_eq!(amd64.arch, Some(Arch::X64));

        let aarch64_output = r#"
Property settings:
    java.specification.version = 21
    java.version = 21.0.4
    os.arch = aarch64
    sun.arch.data.model = 64
"#;
        let aarch64 = JavaInfo::parse_from_output(path, aarch64_output).expect("parse aarch64");
        assert_eq!(aarch64.arch, Some(Arch::Aarch64));

        let unsupported_output = r#"
Property settings:
    java.specification.version = 17
    java.version = 17.0.1
    os.arch = i386
    sun.arch.data.model = 32
"#;
        let unsupported =
            JavaInfo::parse_from_output(path, unsupported_output).expect("parse i386");
        assert_eq!(unsupported.arch, None);

        let missing_arch_output = r#"
Property settings:
    java.specification.version = 21
    java.version = 21.0.4
    sun.arch.data.model = 64
"#;
        let missing =
            JavaInfo::parse_from_output(path, missing_arch_output).expect("parse missing os.arch");
        assert_eq!(missing.arch, None);
    }

    #[test]
    fn test_java_info_toml_arch_serde_and_backwards_compat() {
        let legacy_toml = r#"
version = "21.0.2"
major_version = 21
vendor = "Eclipse Adoptium"
is_64bit = true
"#;
        let legacy: JavaInfo = toml::from_str(legacy_toml).expect("deserialize legacy JavaInfo");
        assert_eq!(legacy.arch, None);

        let modern = JavaInfo {
            version: "21.0.4".to_string(),
            major_version: 21,
            vendor: Some("Eclipse Adoptium".to_string()),
            is_64bit: true,
            arch: Some(Arch::Aarch64),
        };
        let serialized = toml::to_string(&modern).expect("serialize JavaInfo");
        assert!(serialized.contains("arch = \"aarch64\""));
        let roundtrip: JavaInfo = toml::from_str(&serialized).expect("deserialize JavaInfo");
        assert_eq!(roundtrip, modern);
    }
}
