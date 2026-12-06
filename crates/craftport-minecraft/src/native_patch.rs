// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;

use craftport_common::arch::Arch;
use craftport_common::fs::is_safe_relative_path;
use craftport_common::hash::is_valid_sha1;
use craftport_common::maven::MavenCoordinate;
use craftport_common::maven::compare_maven_rules;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use tracing::warn;

use crate::ExtractRules;
use crate::Library;
use crate::LibraryArtifact;
use crate::LibraryDownloads;
use crate::MinecraftError;
use crate::Result;
use crate::StringOrVec;

pub const SUPPORTED_SCHEMA_VERSION: u32 = 1;
const DEFAULT_LINUX_CLASSIFIER: &str = "natives-linux";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PatchAction {
    /// Explicitly keep the original library entry and stop falling through to lower-priority rules.
    #[default]
    Keep,
    /// Remove this library entry from the launch manifest.
    Remove,
    /// Replace with the artifact identified by this key in `NativePatchTable::artifacts`.
    Replace(String),
}

impl PatchAction {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Keep => "keep",
            Self::Remove => "remove",
            Self::Replace(id) => id.as_str(),
        }
    }
}

impl Serialize for PatchAction {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for PatchAction {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(serde::de::Error::custom("Patch action cannot be empty"));
        }

        match trimmed {
            "keep" => Ok(Self::Keep),
            "remove" => Ok(Self::Remove),
            id => Ok(Self::Replace(id.to_string())),
        }
    }
}

fn matches_version_predicate(actual: &str, pred: &str) -> bool {
    let Some((op, bound)) = VersionOp::parse_version_predicate(pred) else {
        return false;
    };

    match op {
        VersionOp::Eq => actual == bound,
        VersionOp::Lt => matches!(compare_maven_rules(actual, bound), Some(Ordering::Less)),
        VersionOp::Le => matches!(
            compare_maven_rules(actual, bound),
            Some(Ordering::Less | Ordering::Equal)
        ),
        VersionOp::Gt => matches!(compare_maven_rules(actual, bound), Some(Ordering::Greater)),
        VersionOp::Ge => matches!(
            compare_maven_rules(actual, bound),
            Some(Ordering::Greater | Ordering::Equal)
        ),
    }
}

fn matches_versions(actual: &str, exprs: &[String]) -> bool {
    if exprs.is_empty() {
        return true;
    }

    exprs.iter().any(|expr| {
        expr.split(',')
            .all(|part| matches_version_predicate(actual, part))
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchArtifact {
    /// Full Maven coordinate (`group:artifact:version[:classifier][@ext]`).
    pub coord: String,
    /// Repository alias defined in `NativePatchTable::repos` (used when `url` is not set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Direct download URL override for non-Maven hosts (takes precedence over `repo`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Optional relative library path override; defaults to `coordinate_to_path(&coord)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub sha1: String,
    pub size: u64,
    /// Extra path prefixes excluded during native extraction (`META-INF/` is always excluded by default).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchRule {
    /// One or more `group:artifact` coordinates (without version) to match against the manifest.
    #[serde(rename = "match")]
    pub target: StringOrVec,
    /// Version matchers evaluated as OR across entries and AND across comma-separated predicates
    /// (e.g. `">=3.1.0, <3.3.3"`). Empty matches any version.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub versions: Vec<String>,
    /// Action for the bytecode library JAR added to the JVM classpath (`-cp`).
    /// `None` means no opinion and falls through to later rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub java: Option<PatchAction>,
    /// Action for the Linux native library JAR whose `.so` files are extracted into `natives_dir`.
    /// `None` means no opinion and falls through to later rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<PatchAction>,
}

impl PatchRule {
    /// Return `true` if this rule matches the given `group:artifact` and `version`.
    pub fn matches(&self, group_artifact: &str, version: &str) -> bool {
        let target_matched = match &self.target {
            StringOrVec::Single(s) => s == group_artifact,
            StringOrVec::Multiple(list) => list.iter().any(|s| s == group_artifact),
        };

        target_matched && matches_versions(version, &self.versions)
    }
}

/// Parsed native library patch table (either a standalone TOML file or merged `common` + arch table).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativePatchTable {
    pub schema: u32,
    /// Named Maven repository base URLs referenced by `PatchArtifact::repo`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repos: BTreeMap<String, String>,

    /// Reusable target artifact definitions keyed by local artifact ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub artifacts: BTreeMap<String, PatchArtifact>,

    /// Replacement rules evaluated in order (top-to-bottom); for each slot (`java` / `native`),
    /// the first matching rule that specifies an action wins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<PatchRule>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VersionOp {
    Eq,
    Lt,
    Le,
    Gt,
    Ge,
}

impl VersionOp {
    pub fn parse_version_predicate(pred: &str) -> Option<(Self, &str)> {
        let trimmed = pred.trim();
        if trimmed.is_empty() {
            return None;
        }

        let (op, version) = if let Some(v) = trimmed.strip_prefix("<=") {
            (Self::Le, v.trim())
        } else if let Some(v) = trimmed.strip_prefix(">=") {
            (Self::Ge, v.trim())
        } else if let Some(v) = trimmed.strip_prefix('<') {
            (Self::Lt, v.trim())
        } else if let Some(v) = trimmed.strip_prefix('>') {
            (Self::Gt, v.trim())
        } else {
            (Self::Eq, trimmed)
        };

        if version.is_empty() || version.contains(['<', '>', '=']) {
            return None;
        }

        Some((op, version))
    }
}

enum LibraryKind {
    /// Non-Linux classifier or legacy non-Linux native; leave untouched.
    Ignore,
    /// Pure bytecode (classpath) library.
    JavaOnly,
    /// Pure Linux native library (either 1.19+ `:natives-linux` or legacy `natives["linux"]`).
    NativeOnly,
    /// Legacy mixed library containing both a bytecode artifact and a Linux native classifier.
    Mixed,
}

// All thanks to Mojang's terrible legacy design
// A single library entry can act as both -cp and a native archive, and even be duplicated with the same name. Pure genius.
fn split_mixed_library(lib: &Library) -> (Library, Library) {
    let mut java_only = lib.clone();
    java_only.natives = None;
    java_only.extract = None;
    if let Some(downloads) = &mut java_only.downloads {
        downloads.classifiers = None;
    }

    let mut native_only = lib.clone();
    if let Some(downloads) = &mut native_only.downloads {
        downloads.artifact = None;
    }

    (java_only, native_only)
}

fn classify_library(lib: &Library, classifier: Option<&str>) -> LibraryKind {
    if let Some(cls) = classifier {
        return if cls == DEFAULT_LINUX_CLASSIFIER {
            LibraryKind::NativeOnly
        } else {
            LibraryKind::Ignore
        };
    }

    let has_linux_native = lib
        .natives
        .as_ref()
        .is_some_and(|natives| natives.contains_key("linux"));
    let has_java_artifact = lib
        .downloads
        .as_ref()
        .is_some_and(|downloads| downloads.artifact.is_some());

    match (has_java_artifact, has_linux_native) {
        (true, true) => LibraryKind::Mixed,
        (false, true) => LibraryKind::NativeOnly,
        (false, false) if lib.natives.is_some() => LibraryKind::Ignore,
        (_, false) => LibraryKind::JavaOnly,
    }
}

impl NativePatchTable {
    /// Parse, merge, and validate a shared `common` TOML table with an architecture-specific TOML table.
    pub fn load(common_toml: &str, arch_toml: &str) -> Result<Self> {
        let common: Self = toml::from_str(common_toml)?;
        let arch: Self = toml::from_str(arch_toml)?;
        Self::merge(common, arch)
    }

    /// Return the built-in native patch table for the target Linux architecture, if any.
    pub fn for_arch(arch: Arch) -> Result<Option<&'static Self>> {
        match arch {
            Arch::X64 => Ok(None),
            // Built-in `linux-arm64.toml` is not bundled yet.
            Arch::Aarch64 => Ok(None),
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema != SUPPORTED_SCHEMA_VERSION {
            return Err(MinecraftError::NativePatchUnsupportedSchema {
                version: self.schema,
            });
        }

        for (name, base_url) in &self.repos {
            if name.trim().is_empty() || base_url.trim().is_empty() {
                return Err(MinecraftError::NativePatchInvalid {
                    reason: format!("Repository '{name}' has an empty name or base URL"),
                });
            }
        }

        for (id, artifact) in &self.artifacts {
            if id.is_empty() || id != id.trim() || matches!(id.as_str(), "keep" | "remove") {
                return Err(MinecraftError::NativePatchInvalid {
                    reason: format!("Artifact ID '{id}' is empty or reserved"),
                });
            }
            let Some(coord) = MavenCoordinate::parse(&artifact.coord) else {
                return Err(MinecraftError::InvalidMavenCoordinate {
                    coordinate: artifact.coord.clone(),
                });
            };

            if !is_safe_relative_path(Path::new(&coord.to_path())) {
                return Err(MinecraftError::InvalidMavenCoordinate {
                    coordinate: artifact.coord.clone(),
                });
            }

            if let Some(repo) = &artifact.repo
                && !self.repos.contains_key(repo)
            {
                return Err(MinecraftError::NativePatchInvalid {
                    reason: format!("Artifact '{id}' references unknown repository '{repo}'"),
                });
            }

            if let Some(url) = &artifact.url
                && url.trim().is_empty()
            {
                return Err(MinecraftError::NativePatchInvalid {
                    reason: format!("Artifact '{id}' has an empty URL override"),
                });
            }

            if artifact.repo.is_none() && artifact.url.is_none() {
                return Err(MinecraftError::NativePatchInvalid {
                    reason: format!("Artifact '{id}' must specify either 'repo' or 'url'"),
                });
            }

            if let Some(path) = &artifact.path {
                let trimmed = path.trim();
                if !is_safe_relative_path(Path::new(trimmed)) {
                    return Err(MinecraftError::NativePatchInvalid {
                        reason: format!(
                            "Artifact '{id}' has an invalid relative path override: '{path}'"
                        ),
                    });
                }
            }

            if !is_valid_sha1(&artifact.sha1) {
                return Err(MinecraftError::NativePatchInvalid {
                    reason: format!(
                        "Artifact '{id}' has an invalid SHA-1 checksum: '{}'",
                        artifact.sha1
                    ),
                });
            }
        }

        for (index, rule) in self.rules.iter().enumerate() {
            if rule.java.is_none() && rule.native.is_none() {
                return Err(MinecraftError::NativePatchInvalid {
                    reason: format!(
                        "Rule #{index} must specify at least one of 'java' or 'native'"
                    ),
                });
            }

            let targets: &[String] = match &rule.target {
                StringOrVec::Single(s) => std::slice::from_ref(s),
                StringOrVec::Multiple(list) => list.as_slice(),
            };

            if targets.is_empty() {
                return Err(MinecraftError::NativePatchInvalid {
                    reason: format!("Rule #{index} has an empty match target list"),
                });
            }

            for target in targets {
                if !Self::is_valid_group_artifact(target) {
                    return Err(MinecraftError::NativePatchInvalid {
                        reason: format!(
                            "Rule #{index} has an invalid 'group:artifact' target: '{target}'"
                        ),
                    });
                }
            }

            for expr in &rule.versions {
                if !Self::is_valid_version_expr(expr) {
                    return Err(MinecraftError::NativePatchInvalid {
                        reason: format!("Rule #{index} has an invalid version matcher: '{expr}'"),
                    });
                }
            }

            for action in [&rule.java, &rule.native].into_iter().flatten() {
                if let PatchAction::Replace(id) = action
                    && !self.artifacts.contains_key(id)
                {
                    return Err(MinecraftError::NativePatchInvalid {
                        reason: format!("Rule #{index} references unknown artifact '{id}'"),
                    });
                }
            }
        }

        Ok(())
    }

    fn is_valid_version_expr(expr: &str) -> bool {
        let mut has_any = false;
        for part in expr.split(',') {
            if VersionOp::parse_version_predicate(part).is_none() {
                return false;
            }
            has_any = true;
        }
        has_any
    }

    fn is_valid_group_artifact(target: &str) -> bool {
        let Some((group, artifact)) = target.split_once(':') else {
            return false;
        };

        !group.is_empty()
            && !artifact.is_empty()
            && !artifact.contains(':')
            && !group.chars().any(char::is_whitespace)
            && !artifact.chars().any(char::is_whitespace)
    }

    /// Merge a shared `common` table with an architecture-specific `arch` table and validate the result.
    /// Entries and rules from `arch` take precedence over `common`.
    pub fn merge(common: Self, arch: Self) -> Result<Self> {
        if common.schema != SUPPORTED_SCHEMA_VERSION {
            return Err(MinecraftError::NativePatchUnsupportedSchema {
                version: common.schema,
            });
        }
        if arch.schema != SUPPORTED_SCHEMA_VERSION {
            return Err(MinecraftError::NativePatchUnsupportedSchema {
                version: arch.schema,
            });
        }

        let mut repos = common.repos;
        repos.extend(arch.repos);

        let mut artifacts = common.artifacts;
        artifacts.extend(arch.artifacts);

        let mut rules = arch.rules;
        rules.extend(common.rules);

        let merged = Self {
            schema: SUPPORTED_SCHEMA_VERSION,
            repos,
            artifacts,
            rules,
        };
        merged.validate()?;
        Ok(merged)
    }

    /// Resolve `(java_action, native_action)` for the given `group:artifact` and `version`(obtained from version metadata).
    /// Each slot takes the first matching rule that specifies an action, defaulting to `Keep`.
    pub fn resolve_actions(
        &self,
        group_artifact: &str,
        version: &str,
    ) -> (PatchAction, PatchAction) {
        let mut java = None;
        let mut native = None;

        for rule in &self.rules {
            if !rule.matches(group_artifact, version) {
                continue;
            }

            if java.is_none()
                && let Some(action) = &rule.java
            {
                java = Some(action.clone());
            }

            if native.is_none()
                && let Some(action) = &rule.native
            {
                native = Some(action.clone());
            }

            if java.is_some() && native.is_some() {
                break;
            }
        }

        (
            java.unwrap_or(PatchAction::Keep),
            native.unwrap_or(PatchAction::Keep),
        )
    }

    pub fn resolve_download(&self, artifact: &PatchArtifact) -> Option<(String, String)> {
        let rel_path = artifact
            .path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .or_else(|| MavenCoordinate::parse(&artifact.coord).map(|c| c.to_path()))?;

        let url = if let Some(url) = artifact
            .url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
        {
            url.to_string()
        } else {
            let repo_key = artifact.repo.as_deref()?;
            let base = self.repos.get(repo_key)?.trim();
            if base.is_empty() {
                return None;
            }
            format!(
                "{}/{}",
                base.trim_end_matches('/'),
                rel_path.trim_start_matches('/')
            )
        };

        Some((rel_path, url))
    }

    pub fn build_java_library(&self, id: &str) -> Option<Library> {
        let artifact = self.artifacts.get(id)?;
        let (rel_path, url) = self.resolve_download(artifact)?;

        Some(Library {
            name: artifact.coord.clone(),
            downloads: Some(LibraryDownloads {
                artifact: Some(LibraryArtifact {
                    path: Some(rel_path),
                    sha1: artifact.sha1.clone(),
                    size: artifact.size,
                    url,
                }),
                classifiers: None,
            }),
            url: None,
            sha1: None,
            size: None,
            natives: None,
            rules: None,
            extract: None,
        })
    }

    pub fn build_native_library(&self, id: &str) -> Option<Library> {
        let artifact = self.artifacts.get(id)?;
        let (rel_path, url) = self.resolve_download(artifact)?;
        let coord = MavenCoordinate::parse(&artifact.coord)?;
        let classifier_key = coord
            .classifier
            .unwrap_or(DEFAULT_LINUX_CLASSIFIER)
            .to_string();

        let native_artifact = LibraryArtifact {
            path: Some(rel_path),
            sha1: artifact.sha1.clone(),
            size: artifact.size,
            url,
        };

        let mut classifiers = HashMap::new();
        classifiers.insert(classifier_key.clone(), native_artifact);

        let mut natives = HashMap::new();
        natives.insert("linux".to_string(), classifier_key);

        let extract = (!artifact.exclude.is_empty()).then(|| ExtractRules {
            exclude: Some(artifact.exclude.clone()),
        });

        Some(Library {
            name: coord.base_coord(),
            downloads: Some(LibraryDownloads {
                artifact: None,
                classifiers: Some(classifiers),
            }),
            url: None,
            sha1: None,
            size: None,
            natives: Some(natives),
            rules: None,
            extract,
        })
    }

    fn apply_action(
        &self,
        original: &Library,
        action: &PatchAction,
        is_native: bool,
        seen: &mut HashSet<(bool, String)>,
        out: &mut Vec<Library>,
    ) {
        match action {
            PatchAction::Keep => out.push(original.clone()),
            PatchAction::Remove => {}
            PatchAction::Replace(id) => {
                let key = (is_native, id.clone());
                if seen.contains(&key) {
                    return;
                }

                let built = if is_native {
                    self.build_native_library(id)
                } else {
                    self.build_java_library(id)
                };

                match built {
                    Some(library) => {
                        seen.insert(key);
                        out.push(library);
                    }
                    None => {
                        warn!(
                            "Failed to resolve patch artifact '{}' for library '{}'; keeping original entry",
                            id, original.name
                        );
                        out.push(original.clone());
                    }
                }
            }
        }
    }

    /// Apply this patch table to a slice of libraries in memory, returning the patched list.
    pub fn patch_libraries(&self, libraries: &[Library]) -> Vec<Library> {
        let mut result = Vec::with_capacity(libraries.len());
        let mut seen: HashSet<(bool, String)> = HashSet::new();

        for lib in libraries {
            if !lib.is_allowed_on_linux() {
                result.push(lib.clone());
                continue;
            }

            let Some(coord) = MavenCoordinate::parse(&lib.name) else {
                result.push(lib.clone());
                continue;
            };

            let (java_action, native_action) =
                self.resolve_actions(&coord.group_artifact(), coord.version);

            match classify_library(lib, coord.classifier) {
                LibraryKind::Ignore => result.push(lib.clone()),
                LibraryKind::JavaOnly => {
                    self.apply_action(lib, &java_action, false, &mut seen, &mut result);
                }
                LibraryKind::NativeOnly => {
                    self.apply_action(lib, &native_action, true, &mut seen, &mut result);
                }
                LibraryKind::Mixed => {
                    if java_action == PatchAction::Keep && native_action == PatchAction::Keep {
                        result.push(lib.clone());
                    } else {
                        let (java_only, native_only) = split_mixed_library(lib);
                        self.apply_action(&java_only, &java_action, false, &mut seen, &mut result);
                        self.apply_action(
                            &native_only,
                            &native_action,
                            true,
                            &mut seen,
                            &mut result,
                        );
                    }
                }
            }
        }

        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule::{OsRule, Rule, RuleAction};

    const VALID_SHA1: &str = "0123456789abcdef0123456789abcdef01234567";
    const VALID_SHA1_B: &str = "fedcba9876543210fedcba9876543210fedcba98";

    fn make_artifact(coord: &str, repo: Option<&str>, url: Option<&str>) -> PatchArtifact {
        PatchArtifact {
            coord: coord.to_string(),
            repo: repo.map(str::to_string),
            url: url.map(str::to_string),
            path: None,
            sha1: VALID_SHA1.to_string(),
            size: 1024,
            exclude: Vec::new(),
        }
    }

    fn make_valid_table() -> NativePatchTable {
        let mut repos = BTreeMap::new();
        repos.insert(
            "maven".to_string(),
            "https://repo.example.com/maven/".to_string(),
        );

        let mut artifacts = BTreeMap::new();
        artifacts.insert(
            "lwjgl-arm64".to_string(),
            make_artifact(
                "org.lwjgl:lwjgl:3.3.3:natives-linux-arm64",
                Some("maven"),
                None,
            ),
        );

        let rules = vec![PatchRule {
            target: StringOrVec::Single("org.lwjgl:lwjgl".to_string()),
            versions: vec![">=3.3.0, <3.4.0".to_string()],
            java: None,
            native: Some(PatchAction::Replace("lwjgl-arm64".to_string())),
        }];

        NativePatchTable {
            schema: SUPPORTED_SCHEMA_VERSION,
            repos,
            artifacts,
            rules,
        }
    }

    fn make_java_lib(name: &str) -> Library {
        Library {
            name: name.to_string(),
            downloads: Some(LibraryDownloads {
                artifact: Some(LibraryArtifact {
                    path: MavenCoordinate::parse(name).map(|c| c.to_path()),
                    sha1: VALID_SHA1.to_string(),
                    size: 512,
                    url: format!("https://libraries.minecraft.net/{name}"),
                }),
                classifiers: None,
            }),
            url: None,
            sha1: None,
            size: None,
            natives: None,
            rules: None,
            extract: None,
        }
    }

    fn make_modern_native_lib(name: &str) -> Library {
        make_java_lib(name)
    }

    fn make_legacy_native_lib(name: &str, linux_classifier: &str) -> Library {
        let mut classifiers = HashMap::new();
        classifiers.insert(
            linux_classifier.to_string(),
            LibraryArtifact {
                path: Some(format!("legacy/{linux_classifier}.jar")),
                sha1: VALID_SHA1.to_string(),
                size: 256,
                url: format!("https://libraries.minecraft.net/legacy/{linux_classifier}.jar"),
            },
        );
        let mut natives = HashMap::new();
        natives.insert("linux".to_string(), linux_classifier.to_string());

        Library {
            name: name.to_string(),
            downloads: Some(LibraryDownloads {
                artifact: None,
                classifiers: Some(classifiers),
            }),
            url: None,
            sha1: None,
            size: None,
            natives: Some(natives),
            rules: None,
            extract: Some(ExtractRules {
                exclude: Some(vec!["META-INF/".to_string()]),
            }),
        }
    }

    fn make_mixed_lib(name: &str, linux_classifier: &str) -> Library {
        let mut lib = make_legacy_native_lib(name, linux_classifier);
        if let Some(downloads) = &mut lib.downloads {
            downloads.artifact = Some(LibraryArtifact {
                path: MavenCoordinate::parse(name).map(|c| c.to_path()),
                sha1: VALID_SHA1.to_string(),
                size: 1024,
                url: format!("https://libraries.minecraft.net/{name}"),
            });
        }
        lib
    }

    #[test]
    fn test_patch_action_as_str_and_serde() {
        #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
        struct Wrapper {
            action: PatchAction,
        }

        assert_eq!(PatchAction::Keep.as_str(), "keep");
        assert_eq!(PatchAction::Remove.as_str(), "remove");
        assert_eq!(PatchAction::Replace("lwjgl".to_string()).as_str(), "lwjgl");

        let keep: Wrapper = toml::from_str("action = \" keep \"").expect("parse keep");
        assert_eq!(keep.action, PatchAction::Keep);
        assert_eq!(
            toml::to_string(&keep).expect("serialize keep"),
            "action = \"keep\"\n"
        );

        let remove: Wrapper = toml::from_str("action = \"remove\"").expect("parse remove");
        assert_eq!(remove.action, PatchAction::Remove);
        assert_eq!(
            toml::to_string(&remove).expect("serialize remove"),
            "action = \"remove\"\n"
        );

        let replace: Wrapper = toml::from_str("action = \"  lwjgl-arm64  \"").expect("parse id");
        assert_eq!(
            replace.action,
            PatchAction::Replace("lwjgl-arm64".to_string())
        );
        assert_eq!(
            toml::to_string(&replace).expect("serialize id"),
            "action = \"lwjgl-arm64\"\n"
        );

        assert!(toml::from_str::<Wrapper>("action = \"\"").is_err());
        assert!(toml::from_str::<Wrapper>("action = \"   \"").is_err());
    }

    #[test]
    fn test_patch_rule_matches_targets_and_versions() {
        let single_any = PatchRule {
            target: StringOrVec::Single("org.lwjgl:lwjgl".to_string()),
            versions: Vec::new(),
            java: Some(PatchAction::Keep),
            native: None,
        };
        assert!(single_any.matches("org.lwjgl:lwjgl", "3.3.3"));
        assert!(!single_any.matches("org.lwjgl:lwjgl-glfw", "3.3.3"));

        let multi_range = PatchRule {
            target: StringOrVec::Multiple(vec![
                "org.lwjgl:lwjgl".to_string(),
                "org.lwjgl:lwjgl-glfw".to_string(),
            ]),
            versions: vec![
                ">=3.1.0, <3.3.3".to_string(),
                "3.4.0".to_string(),
                "<=2.9.4".to_string(),
                ">4.0.0".to_string(),
            ],
            java: None,
            native: Some(PatchAction::Remove),
        };

        assert!(multi_range.matches("org.lwjgl:lwjgl", "3.1.0"));
        assert!(multi_range.matches("org.lwjgl:lwjgl-glfw", "3.3.2"));
        assert!(!multi_range.matches("org.lwjgl:lwjgl", "3.3.3"));
        assert!(multi_range.matches("org.lwjgl:lwjgl", "3.4.0"));
        assert!(multi_range.matches("org.lwjgl:lwjgl", "2.9.4"));
        assert!(multi_range.matches("org.lwjgl:lwjgl", "2.9.3"));
        assert!(!multi_range.matches("org.lwjgl:lwjgl", "2.9.5"));
        assert!(multi_range.matches("org.lwjgl:lwjgl", "4.0.1"));
        assert!(!multi_range.matches("org.lwjgl:lwjgl", "4.0.0"));
        assert!(!multi_range.matches("com.other:lib", "3.2.0"));
    }

    #[test]
    fn test_validate_accepts_valid_and_rejects_invalid_tables() {
        make_valid_table().validate().expect("valid table");

        // Unsupported schema
        let mut bad_schema = make_valid_table();
        bad_schema.schema = SUPPORTED_SCHEMA_VERSION + 1;
        assert!(matches!(
            bad_schema.validate(),
            Err(MinecraftError::NativePatchUnsupportedSchema { version })
                if version == SUPPORTED_SCHEMA_VERSION + 1
        ));

        // Empty repo name / URL
        let mut empty_repo_name = make_valid_table();
        empty_repo_name
            .repos
            .insert("  ".to_string(), "https://example.com".to_string());
        assert!(matches!(
            empty_repo_name.validate(),
            Err(MinecraftError::NativePatchInvalid { .. })
        ));

        let mut empty_repo_url = make_valid_table();
        empty_repo_url
            .repos
            .insert("bad".to_string(), "   ".to_string());
        assert!(matches!(
            empty_repo_url.validate(),
            Err(MinecraftError::NativePatchInvalid { .. })
        ));

        // Invalid artifact IDs (empty, padded whitespace, reserved keywords)
        for bad_id in ["", " ", " keep ", " foo", "keep", "remove"] {
            let mut table = make_valid_table();
            table.artifacts.insert(
                bad_id.to_string(),
                make_artifact("org.lwjgl:lwjgl:3.3.3", Some("maven"), None),
            );
            assert!(
                matches!(
                    table.validate(),
                    Err(MinecraftError::NativePatchInvalid { .. })
                ),
                "expected invalid artifact ID '{bad_id}'"
            );
        }

        // Invalid Maven coordinate and unsafe path traversal inside coordinate
        let mut bad_coord = make_valid_table();
        bad_coord.artifacts.insert(
            "bad".to_string(),
            make_artifact("not-a-coord", Some("maven"), None),
        );
        assert!(matches!(
            bad_coord.validate(),
            Err(MinecraftError::InvalidMavenCoordinate { .. })
        ));

        let mut traversal_coord = make_valid_table();
        traversal_coord.artifacts.insert(
            "bad".to_string(),
            make_artifact("org.lwjgl:..:3.3.3", Some("maven"), None),
        );
        assert!(matches!(
            traversal_coord.validate(),
            Err(MinecraftError::InvalidMavenCoordinate { .. })
        ));

        // Unknown repo, empty URL override, missing both repo and url
        let mut unknown_repo = make_valid_table();
        unknown_repo.artifacts.insert(
            "bad".to_string(),
            make_artifact("org.lwjgl:lwjgl:3.3.3", Some("missing"), None),
        );
        assert!(matches!(
            unknown_repo.validate(),
            Err(MinecraftError::NativePatchInvalid { .. })
        ));

        let mut empty_url = make_valid_table();
        empty_url.artifacts.insert(
            "bad".to_string(),
            make_artifact("org.lwjgl:lwjgl:3.3.3", Some("maven"), Some("   ")),
        );
        assert!(matches!(
            empty_url.validate(),
            Err(MinecraftError::NativePatchInvalid { .. })
        ));

        let mut no_source = make_valid_table();
        no_source.artifacts.insert(
            "bad".to_string(),
            make_artifact("org.lwjgl:lwjgl:3.3.3", None, None),
        );
        assert!(matches!(
            no_source.validate(),
            Err(MinecraftError::NativePatchInvalid { .. })
        ));

        // Unsafe path override (empty, absolute, parent traversal)
        for bad_path in ["", "   ", "/abs/path.jar", "../escape.jar", "a/../b.jar"] {
            let mut table = make_valid_table();
            let mut art = make_artifact("org.lwjgl:lwjgl:3.3.3", Some("maven"), None);
            art.path = Some(bad_path.to_string());
            table.artifacts.insert("bad".to_string(), art);
            assert!(
                matches!(
                    table.validate(),
                    Err(MinecraftError::NativePatchInvalid { .. })
                ),
                "expected invalid path override '{bad_path}'"
            );
        }

        // Invalid SHA-1
        let mut bad_sha1 = make_valid_table();
        let mut art = make_artifact("org.lwjgl:lwjgl:3.3.3", Some("maven"), None);
        art.sha1 = "not-a-sha1".to_string();
        bad_sha1.artifacts.insert("bad".to_string(), art);
        assert!(matches!(
            bad_sha1.validate(),
            Err(MinecraftError::NativePatchInvalid { .. })
        ));

        // Empty rule (neither java nor native)
        let mut empty_rule = make_valid_table();
        empty_rule.rules.push(PatchRule {
            target: StringOrVec::Single("org.lwjgl:lwjgl".to_string()),
            versions: Vec::new(),
            java: None,
            native: None,
        });
        assert!(matches!(
            empty_rule.validate(),
            Err(MinecraftError::NativePatchInvalid { .. })
        ));

        // Empty target list
        let mut empty_targets = make_valid_table();
        empty_targets.rules.push(PatchRule {
            target: StringOrVec::Multiple(Vec::new()),
            versions: Vec::new(),
            java: Some(PatchAction::Remove),
            native: None,
        });
        assert!(matches!(
            empty_targets.validate(),
            Err(MinecraftError::NativePatchInvalid { .. })
        ));

        // Invalid group:artifact target
        for bad_target in ["nogroup", ":art", "grp:", "a:b:c", "a b:c", "a:b c"] {
            let mut table = make_valid_table();
            table.rules.push(PatchRule {
                target: StringOrVec::Single(bad_target.to_string()),
                versions: Vec::new(),
                java: Some(PatchAction::Remove),
                native: None,
            });
            assert!(
                matches!(
                    table.validate(),
                    Err(MinecraftError::NativePatchInvalid { .. })
                ),
                "expected invalid target '{bad_target}'"
            );
        }

        // Invalid version expressions
        for bad_expr in ["", "  ", ">=", "< 3.0, ", "==3.3.3", "=3.3.3", ">=3.0, <= "] {
            let mut table = make_valid_table();
            table.rules.push(PatchRule {
                target: StringOrVec::Single("org.lwjgl:lwjgl".to_string()),
                versions: vec![bad_expr.to_string()],
                java: Some(PatchAction::Remove),
                native: None,
            });
            assert!(
                matches!(
                    table.validate(),
                    Err(MinecraftError::NativePatchInvalid { .. })
                ),
                "expected invalid version expr '{bad_expr}'"
            );
        }

        // Rule referencing unknown artifact ID
        let mut unknown_ref = make_valid_table();
        unknown_ref.rules.push(PatchRule {
            target: StringOrVec::Single("org.lwjgl:lwjgl".to_string()),
            versions: Vec::new(),
            java: Some(PatchAction::Replace("does-not-exist".to_string())),
            native: None,
        });
        assert!(matches!(
            unknown_ref.validate(),
            Err(MinecraftError::NativePatchInvalid { .. })
        ));
    }

    #[test]
    fn test_toml_deny_unknown_fields() {
        // Unknown field in rule (`natives` instead of `native`)
        let bad_rule_toml = format!(
            r#"
schema = 1

[repos]
maven = "https://repo.example.com"

[artifacts.lwjgl]
coord = "org.lwjgl:lwjgl:3.3.3:natives-linux-arm64"
repo = "maven"
sha1 = "{VALID_SHA1}"
size = 100

[[rules]]
match = "org.lwjgl:lwjgl"
natives = "lwjgl"
"#
        );
        assert!(toml::from_str::<NativePatchTable>(&bad_rule_toml).is_err());

        // Unknown field in artifact
        let bad_artifact_toml = format!(
            r#"
schema = 1

[repos]
maven = "https://repo.example.com"

[artifacts.lwjgl]
coord = "org.lwjgl:lwjgl:3.3.3"
repo = "maven"
sha1 = "{VALID_SHA1}"
size = 100
unknown_key = true
"#
        );
        assert!(toml::from_str::<NativePatchTable>(&bad_artifact_toml).is_err());

        // Unknown top-level field
        let bad_top_toml = r#"
schema = 1
unexpected = "oops"
"#;
        assert!(toml::from_str::<NativePatchTable>(bad_top_toml).is_err());
    }

    #[test]
    fn test_load_and_merge_arch_overrides_common() {
        let common_toml = format!(
            r#"
schema = 1

[repos]
shared = "https://common.example.com/maven"
override_repo = "https://common.example.com/old"

[artifacts.shared-art]
coord = "org.lwjgl:lwjgl:3.3.3:natives-linux-arm64"
repo = "shared"
sha1 = "{VALID_SHA1}"
size = 100

[artifacts.replaced-art]
coord = "org.lwjgl:lwjgl-glfw:3.3.3:natives-linux-arm64"
repo = "shared"
sha1 = "{VALID_SHA1}"
size = 200

[[rules]]
match = "org.lwjgl:lwjgl"
native = "shared-art"

[[rules]]
match = "org.lwjgl:lwjgl-openal"
native = "remove"
"#
        );

        let arch_toml = format!(
            r#"
schema = 1

[repos]
override_repo = "https://arch.example.com/new"

[artifacts.replaced-art]
coord = "org.lwjgl:lwjgl-glfw:3.3.4:natives-linux-arm64"
repo = "override_repo"
sha1 = "{VALID_SHA1_B}"
size = 300

[[rules]]
match = "org.lwjgl:lwjgl"
versions = ["3.3.3"]
native = "keep"
"#
        );

        let merged = NativePatchTable::load(&common_toml, &arch_toml).expect("merge should pass");
        assert_eq!(
            merged.repos.get("override_repo").map(String::as_str),
            Some("https://arch.example.com/new")
        );
        assert_eq!(
            merged.artifacts["replaced-art"].coord,
            "org.lwjgl:lwjgl-glfw:3.3.4:natives-linux-arm64"
        );
        // Arch rule takes precedence over common rule for 3.3.3, while common rule handles 3.3.2.
        assert_eq!(
            merged.resolve_actions("org.lwjgl:lwjgl", "3.3.3"),
            (PatchAction::Keep, PatchAction::Keep)
        );
        assert_eq!(
            merged.resolve_actions("org.lwjgl:lwjgl", "3.3.2"),
            (
                PatchAction::Keep,
                PatchAction::Replace("shared-art".to_string())
            )
        );
        assert_eq!(
            merged.resolve_actions("org.lwjgl:lwjgl-openal", "3.3.3"),
            (PatchAction::Keep, PatchAction::Remove)
        );

        // Unsupported schema in either common or arch fails merge.
        let bad_schema = "schema = 99\n";
        assert!(matches!(
            NativePatchTable::load(bad_schema, &arch_toml),
            Err(MinecraftError::NativePatchUnsupportedSchema { version: 99 })
        ));
        assert!(matches!(
            NativePatchTable::load(&common_toml, bad_schema),
            Err(MinecraftError::NativePatchUnsupportedSchema { version: 99 })
        ));
    }

    #[test]
    fn test_resolve_actions_slot_precedence_and_keep_barrier() {
        let mut table = make_valid_table();
        table.artifacts.insert(
            "java-new".to_string(),
            make_artifact("org.lwjgl:lwjgl:3.3.4", Some("maven"), None),
        );
        table.artifacts.insert(
            "native-fallback".to_string(),
            make_artifact(
                "org.lwjgl:lwjgl:3.3.4:natives-linux-arm64",
                Some("maven"),
                None,
            ),
        );
        table.rules = vec![
            // First rule sets only `java`; `native` falls through.
            PatchRule {
                target: StringOrVec::Single("org.lwjgl:lwjgl".to_string()),
                versions: vec!["3.3.3".to_string()],
                java: Some(PatchAction::Replace("java-new".to_string())),
                native: None,
            },
            // Second rule sets `native = Keep` (barrier) and `java = Remove` (ignored since java already resolved).
            PatchRule {
                target: StringOrVec::Single("org.lwjgl:lwjgl".to_string()),
                versions: vec![">=3.3.0".to_string()],
                java: Some(PatchAction::Remove),
                native: Some(PatchAction::Keep),
            },
            // Third rule would replace native, but is blocked by Keep above.
            PatchRule {
                target: StringOrVec::Single("org.lwjgl:lwjgl".to_string()),
                versions: Vec::new(),
                java: Some(PatchAction::Remove),
                native: Some(PatchAction::Replace("native-fallback".to_string())),
            },
        ];

        assert_eq!(
            table.resolve_actions("org.lwjgl:lwjgl", "3.3.3"),
            (
                PatchAction::Replace("java-new".to_string()),
                PatchAction::Keep
            )
        );
        // For 3.2.0, first two rules don't match; third rule applies to both slots.
        assert_eq!(
            table.resolve_actions("org.lwjgl:lwjgl", "3.2.0"),
            (
                PatchAction::Remove,
                PatchAction::Replace("native-fallback".to_string())
            )
        );
        // Unmatched library defaults to (Keep, Keep).
        assert_eq!(
            table.resolve_actions("com.example:unmatched", "1.0.0"),
            (PatchAction::Keep, PatchAction::Keep)
        );
    }

    #[test]
    fn test_resolve_download_and_build_libraries() {
        let mut table = make_valid_table();

        // Artifact with direct URL override, custom path, no classifier, and exclude rules
        let mut custom_native = make_artifact(
            "org.lwjgl:lwjgl-custom:3.3.3",
            Some("maven"),
            Some("https://cdn.example.com/custom-native.jar"),
        );
        custom_native.path = Some("custom/lwjgl-custom-native.jar".to_string());
        custom_native.exclude = vec!["META-INF/".to_string(), "git.properties".to_string()];
        table
            .artifacts
            .insert("custom-native".to_string(), custom_native.clone());

        let (rel_path, url) = table
            .resolve_download(&custom_native)
            .expect("resolve custom native");
        assert_eq!(rel_path, "custom/lwjgl-custom-native.jar");
        assert_eq!(url, "https://cdn.example.com/custom-native.jar");

        // Repo-based artifact builds URL by joining trimmed base + derived Maven path
        let repo_art = &table.artifacts["lwjgl-arm64"];
        let (repo_path, repo_url) = table.resolve_download(repo_art).expect("resolve repo art");
        assert_eq!(
            repo_path,
            "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-linux-arm64.jar"
        );
        assert_eq!(
            repo_url,
            "https://repo.example.com/maven/org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-linux-arm64.jar"
        );

        // build_java_library
        let java_lib = table
            .build_java_library("lwjgl-arm64")
            .expect("build java lib");
        assert_eq!(java_lib.name, "org.lwjgl:lwjgl:3.3.3:natives-linux-arm64");
        assert!(java_lib.natives.is_none());
        let java_dl = java_lib
            .downloads
            .as_ref()
            .and_then(|d| d.artifact.as_ref())
            .expect("java artifact");
        assert_eq!(java_dl.path.as_deref(), Some(repo_path.as_str()));
        assert_eq!(java_dl.url, repo_url);
        assert_eq!(java_dl.sha1, VALID_SHA1);
        assert_eq!(java_dl.size, 1024);

        // build_native_library with explicit classifier
        let native_lib = table
            .build_native_library("lwjgl-arm64")
            .expect("build native lib");
        assert_eq!(native_lib.name, "org.lwjgl:lwjgl:3.3.3");
        assert_eq!(
            native_lib
                .natives
                .as_ref()
                .and_then(|n| n.get("linux"))
                .map(String::as_str),
            Some("natives-linux-arm64")
        );
        assert!(native_lib.extract.is_none());
        let cls_art = native_lib
            .downloads
            .as_ref()
            .and_then(|d| d.classifiers.as_ref())
            .and_then(|c| c.get("natives-linux-arm64"))
            .expect("native classifier artifact");
        assert_eq!(cls_art.path.as_deref(), Some(repo_path.as_str()));
        assert_eq!(cls_art.url, repo_url);

        // build_native_library without classifier falls back to DEFAULT_LINUX_CLASSIFIER and preserves exclude
        let custom_lib = table
            .build_native_library("custom-native")
            .expect("build custom native");
        assert_eq!(custom_lib.name, "org.lwjgl:lwjgl-custom:3.3.3");
        assert_eq!(
            custom_lib
                .natives
                .as_ref()
                .and_then(|n| n.get("linux"))
                .map(String::as_str),
            Some("natives-linux")
        );
        assert_eq!(
            custom_lib
                .extract
                .as_ref()
                .and_then(|e| e.exclude.as_ref())
                .cloned(),
            Some(vec!["META-INF/".to_string(), "git.properties".to_string()])
        );

        // Missing artifact ID returns None
        assert!(table.build_java_library("missing").is_none());
        assert!(table.build_native_library("missing").is_none());
    }

    #[test]
    fn test_patch_libraries_full_behavior() {
        let mut table = make_valid_table();
        table.artifacts.insert(
            "lwjgl-java-new".to_string(),
            make_artifact("org.lwjgl:lwjgl:3.3.4", Some("maven"), None),
        );
        table.artifacts.insert(
            "mixed-native-new".to_string(),
            make_artifact(
                "ca.weblite:java-objc-bridge:1.1:natives-linux-arm64",
                Some("maven"),
                None,
            ),
        );
        table.rules = vec![
            PatchRule {
                target: StringOrVec::Single("org.lwjgl:lwjgl".to_string()),
                versions: vec!["3.3.3".to_string()],
                java: Some(PatchAction::Replace("lwjgl-java-new".to_string())),
                native: Some(PatchAction::Replace("lwjgl-arm64".to_string())),
            },
            PatchRule {
                target: StringOrVec::Single("org.lwjgl:lwjgl-legacy".to_string()),
                versions: Vec::new(),
                java: None,
                native: Some(PatchAction::Remove),
            },
            PatchRule {
                target: StringOrVec::Single("ca.weblite:java-objc-bridge".to_string()),
                versions: Vec::new(),
                java: Some(PatchAction::Keep),
                native: Some(PatchAction::Replace("mixed-native-new".to_string())),
            },
            // Both entries map to the same replacement artifact -> deduplicated to one entry.
            PatchRule {
                target: StringOrVec::Multiple(vec![
                    "org.dup:lib-a".to_string(),
                    "org.dup:lib-b".to_string(),
                ]),
                versions: Vec::new(),
                java: None,
                native: Some(PatchAction::Replace("lwjgl-arm64".to_string())),
            },
        ];

        // Disallowed on Linux -> left untouched even if coordinates match a rule
        let mut windows_only = make_java_lib("org.lwjgl:lwjgl:3.3.3");
        windows_only.rules = Some(vec![Rule {
            action: RuleAction::Allow,
            os: Some(OsRule {
                name: Some("windows".to_string()),
                arch: None,
            }),
            features: None,
        }]);

        // Non-Linux classifier -> ignored and preserved untouched
        let macos_native = make_modern_native_lib("org.lwjgl:lwjgl:3.3.3:natives-macos");

        // Invalid Maven coordinate -> preserved untouched
        let invalid_coord = make_java_lib("invalid-coord");

        // JavaOnly -> replaced with lwjgl-java-new
        let lwjgl_java = make_java_lib("org.lwjgl:lwjgl:3.3.3");

        // Modern NativeOnly -> replaced with lwjgl-arm64
        let lwjgl_native = make_modern_native_lib("org.lwjgl:lwjgl:3.3.3:natives-linux");

        // Legacy NativeOnly -> removed
        let legacy_removed =
            make_legacy_native_lib("org.lwjgl:lwjgl-legacy:2.9.4", "natives-linux");

        // Mixed library -> split into kept java-only + replaced native-only
        let mixed = make_mixed_lib("ca.weblite:java-objc-bridge:1.0", "natives-linux");

        // Mixed library with (Keep, Keep) -> stays unsplit
        let mixed_kept = make_mixed_lib("com.unchanged:mixed:1.0", "natives-linux");

        // Duplicate replacement targets (same artifact ID as lwjgl_native above) -> deduplicated
        let dup_a = make_modern_native_lib("org.dup:lib-a:1.0:natives-linux");
        let dup_b = make_modern_native_lib("org.dup:lib-b:1.0:natives-linux");

        let patched = table.patch_libraries(&[
            windows_only.clone(),
            macos_native.clone(),
            invalid_coord.clone(),
            lwjgl_java,
            lwjgl_native,
            legacy_removed,
            mixed,
            mixed_kept.clone(),
            dup_a,
            dup_b,
        ]);

        // Expected entries:
        // 0: windows_only (untouched)
        // 1: macos_native (untouched)
        // 2: invalid_coord (untouched)
        // 3: lwjgl-java-new (JavaOnly replaced)
        // 4: lwjgl-arm64 (NativeOnly replaced; dup_a & dup_b deduplicated against it)
        // 5: mixed java-only half (kept)
        // 6: mixed-native-new (mixed native half replaced)
        // 7: mixed_kept (unsplit)
        assert_eq!(patched.len(), 8);
        assert_eq!(patched[0], windows_only);
        assert_eq!(patched[1], macos_native);
        assert_eq!(patched[2], invalid_coord);
        assert_eq!(patched[3].name, "org.lwjgl:lwjgl:3.3.4");
        assert!(patched[3].natives.is_none());
        assert_eq!(patched[4].name, "org.lwjgl:lwjgl:3.3.3");
        assert_eq!(
            patched[4]
                .natives
                .as_ref()
                .and_then(|n| n.get("linux"))
                .map(String::as_str),
            Some("natives-linux-arm64")
        );

        // Mixed split: java-only keeps artifact and drops natives/classifiers/extract
        assert_eq!(patched[5].name, "ca.weblite:java-objc-bridge:1.0");
        assert!(patched[5].natives.is_none());
        assert!(patched[5].extract.is_none());
        assert!(
            patched[5]
                .downloads
                .as_ref()
                .is_some_and(|d| d.artifact.is_some() && d.classifiers.is_none())
        );

        // Mixed split: native-only replaced with mixed-native-new
        assert_eq!(patched[6].name, "ca.weblite:java-objc-bridge:1.1");
        assert_eq!(
            patched[6]
                .natives
                .as_ref()
                .and_then(|n| n.get("linux"))
                .map(String::as_str),
            Some("natives-linux-arm64")
        );

        // Unmodified mixed entry stays unsplit
        assert_eq!(patched[7], mixed_kept);
    }

    #[test]
    fn test_patch_libraries_preserves_all_originals_when_replace_fails() {
        // Bypass validate() intentionally to test runtime fallback when artifact resolution fails.
        let table = NativePatchTable {
            schema: SUPPORTED_SCHEMA_VERSION,
            repos: BTreeMap::new(),
            artifacts: BTreeMap::new(),
            rules: vec![PatchRule {
                target: StringOrVec::Multiple(vec![
                    "org.lwjgl:lwjgl".to_string(),
                    "org.lwjgl:lwjgl-glfw".to_string(),
                ]),
                versions: Vec::new(),
                java: None,
                native: Some(PatchAction::Replace("missing-id".to_string())),
            }],
        };

        let first = make_modern_native_lib("org.lwjgl:lwjgl:3.3.3:natives-linux");
        let second = make_modern_native_lib("org.lwjgl:lwjgl-glfw:3.3.3:natives-linux");

        let patched = table.patch_libraries(&[first.clone(), second.clone()]);
        assert_eq!(patched, vec![first, second]);
    }

    #[test]
    fn test_for_arch_returns_none_for_now() {
        assert!(
            NativePatchTable::for_arch(Arch::X64)
                .expect("x64")
                .is_none()
        );
        assert!(
            NativePatchTable::for_arch(Arch::Aarch64)
                .expect("aarch64")
                .is_none()
        );
    }
}
