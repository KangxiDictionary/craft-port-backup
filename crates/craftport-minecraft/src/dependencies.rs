// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Dependency resolution for resource installation.
//!
//! Port of Prism Launcher's `GetModDependenciesTask`: starting from the user's
//! selection, follow `required` dependency edges until every transitive
//! dependency is either resolved or known to be present already.
//!
//! The resolver is iterative rather than recursive (a work list of pending
//! edges), which makes cycle handling a plain "already seen" check and keeps the
//! stack shallow for pathological dependency graphs.

use std::{
    collections::{HashSet, VecDeque},
    future::Future,
};

use crate::{
    AssetDependency, AssetItemData, AssetVersion, Catalog, DependencyType, ProjectHost,
    ResourceMetadata, Result,
};

/// Maximum length of a dependency chain. Deeper edges are dropped with a
/// warning instead of failing the whole installation.
pub const MAX_DEPENDENCY_DEPTH: u16 = 20;

/// Name of the Fabric API project on each platform.
const FABRIC_API: &[(&str, &str)] = &[("modrinth", "P7dR8mSH"), ("curseforge", "306612")];

/// Quilt replacements for Fabric projects, as `(fabric project id, quilt project id)`.
///
/// Quilt loads Fabric mods, so a Quilt instance still resolves Fabric API and
/// Kotlin Libraries to their Quilt builds instead of installing the Fabric ones.
const QUILT_OVERRIDES: &[(&str, &str, &str)] = &[
    // (provider, fabric project id, quilt project id)
    ("modrinth", "P7dR8mSH", "qvIfYCYJ"),
    ("modrinth", "Ha28R6CL", "lwVhp9o5"),
    ("curseforge", "306612", "634179"),
    ("curseforge", "308769", "720410"),
];

/// Everything the resolver needs to know about the target instance.
#[derive(Debug, Clone, Copy)]
pub struct ResolveContext<'a> {
    /// Minecraft version of the target instance.
    pub game_version: &'a str,
    /// Mod loader of the target instance (`None` for vanilla).
    pub loader: Option<&'a str>,
}

/// A dependency that was resolved into a concrete, downloadable version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDependency {
    pub item: AssetItemData,
    pub version: AssetVersion,
    /// Display names of the selected resources that require this dependency.
    pub required_by: Vec<String>,
}

/// Outcome of a dependency resolution run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DependencyResolution {
    pub dependencies: Vec<ResolvedDependency>,
    /// Human-readable problems that did not abort the installation.
    pub warnings: Vec<String>,
}

impl DependencyResolution {
    /// Total number of resources to download including the selection.
    pub fn total_count(&self, selection_len: usize) -> usize {
        selection_len.saturating_add(self.dependencies.len())
    }
}

/// Catalogue operations the resolver depends on.
///
/// A trait keeps the resolver unit-testable without HTTP: the real
/// implementation is [`crate::Catalog`], tests use an in-memory map.
pub trait DependencySource {
    fn dependency_version(
        &self,
        dependency: &AssetDependency,
        game_version: &str,
        loader: Option<&str>,
    ) -> impl Future<Output = Result<Option<AssetVersion>>> + Send;

    fn project(
        &self,
        host: ProjectHost,
        project_id: &str,
    ) -> impl Future<Output = Result<Option<AssetItemData>>> + Send;
}

impl DependencySource for Catalog<'_> {
    fn dependency_version(
        &self,
        dependency: &AssetDependency,
        game_version: &str,
        loader: Option<&str>,
    ) -> impl Future<Output = Result<Option<AssetVersion>>> + Send {
        Catalog::dependency_version(self, dependency, game_version, loader)
    }

    fn project(
        &self,
        host: ProjectHost,
        project_id: &str,
    ) -> impl Future<Output = Result<Option<AssetItemData>>> + Send {
        Catalog::project(self, host, project_id)
    }
}

/// Pending edge in the work list.
#[derive(Debug, Clone)]
struct PendingDependency {
    dependency: AssetDependency,
    depth: u16,
    required_by: Vec<String>,
}

/// Resolve the transitive `required` dependencies of `selection`.
///
/// `installed` is the metadata of every resource already present in the target
/// instance; anything already there is skipped, including transitive duplicates.
pub async fn resolve<S: DependencySource>(
    source: &S,
    selection: &[(AssetItemData, AssetVersion)],
    context: ResolveContext<'_>,
    installed: &[ResourceMetadata],
) -> DependencyResolution {
    let mut resolution = DependencyResolution::default();
    let mut seen: HashSet<(ProjectHost, String)> = HashSet::new();

    // The selection itself must not be re-resolved as its own dependency, and
    // neither must anything already installed.
    for (item, _) in selection {
        seen.insert((item.host, item.project_id.clone()));
    }
    for metadata in installed {
        seen.insert((metadata.provider, metadata.project_id.clone()));
    }

    let mut queue: VecDeque<PendingDependency> = VecDeque::new();

    for (item, version) in selection {
        enqueue_required(&mut queue, item, version, 0);
    }

    while let Some(pending) = queue.pop_front() {
        if pending.depth > MAX_DEPENDENCY_DEPTH {
            resolution.warnings.push(format!(
                "Dependency '{}' was skipped because the dependency chain is too deep",
                pending.dependency.project_id
            ));
            continue;
        }

        let dependency = quilt_override(&pending.dependency, context.loader);

        if !seen.insert((dependency.host, dependency.project_id.clone())) {
            // Already selected, already installed, or already part of this
            // graph: this is also what breaks dependency cycles.
            continue;
        }

        let version = match source
            .dependency_version(&dependency, context.game_version, context.loader)
            .await
        {
            Ok(Some(version)) => version,
            Ok(None) => {
                resolution.warnings.push(format!(
                    "Dependency '{}' could not be resolved for Minecraft {} and will not be installed",
                    dependency.project_id, context.game_version
                ));
                continue;
            }
            Err(err) => {
                resolution.warnings.push(format!(
                    "Failed to resolve dependency '{}': {err}",
                    dependency.project_id
                ));
                continue;
            }
        };

        let item = match source
            .project(dependency.host, &dependency.project_id)
            .await
        {
            Ok(Some(item)) => item,
            Ok(None) => {
                resolution.warnings.push(format!(
                    "Dependency '{}' has no catalogue entry and will not be installed",
                    dependency.project_id
                ));
                continue;
            }
            Err(err) => {
                resolution.warnings.push(format!(
                    "Failed to load details for dependency '{}': {err}",
                    dependency.project_id
                ));
                continue;
            }
        };

        let mut required_by = pending.required_by;
        required_by.sort_unstable();
        required_by.dedup();

        let child = ResolvedDependency {
            item: item.clone(),
            version: version.clone(),
            required_by,
        };

        enqueue_required(&mut queue, &item, &version, pending.depth + 1);
        resolution.dependencies.push(child);
    }

    resolution
}

/// Queue every `required` edge of `version`.
fn enqueue_required(
    queue: &mut VecDeque<PendingDependency>,
    item: &AssetItemData,
    version: &AssetVersion,
    depth: u16,
) {
    for dependency in &version.dependencies {
        if dependency.dependency_type != DependencyType::Required {
            continue;
        }

        queue.push_back(PendingDependency {
            dependency: dependency.clone(),
            depth,
            required_by: vec![item.title.clone()],
        });
    }
}

/// Replace Fabric-only projects with their Quilt equivalents on Quilt instances.
fn quilt_override(dependency: &AssetDependency, loader: Option<&str>) -> AssetDependency {
    if !loader.is_some_and(|loader| loader.eq_ignore_ascii_case("quilt")) {
        return dependency.clone();
    }

    let provider = match dependency.host {
        ProjectHost::Modrinth => "modrinth",
        ProjectHost::CurseForge => "curseforge",
    };

    let Some((_, _, quilt)) = QUILT_OVERRIDES
        .iter()
        .find(|(name, fabric, _)| *name == provider && *fabric == dependency.project_id.as_str())
    else {
        return dependency.clone();
    };

    AssetDependency {
        host: dependency.host,
        project_id: (*quilt).to_string(),
        version_id: None,
        dependency_type: dependency.dependency_type,
    }
}

/// Whether a project id belongs to Fabric API, used by callers that want to
/// warn about a missing loader prerequisite.
pub fn is_fabric_api(host: ProjectHost, project_id: &str) -> bool {
    let provider = match host {
        ProjectHost::Modrinth => "modrinth",
        ProjectHost::CurseForge => "curseforge",
    };

    FABRIC_API
        .iter()
        .any(|(name, id)| *name == provider && *id == project_id)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::test_support::{sample_item_with, sample_version, version_id};

    /// In-memory catalogue used by the resolver tests.
    #[derive(Default)]
    struct FakeSource {
        projects: HashMap<(ProjectHost, String), AssetItemData>,
        versions: HashMap<(ProjectHost, String), AssetVersion>,
        error_for: HashSet<(ProjectHost, String)>,
    }

    impl FakeSource {
        fn with_project(mut self, host: ProjectHost, id: &str, title: &str) -> Self {
            self.projects
                .insert((host, id.to_string()), sample_item_with(host, id, title));
            self
        }

        fn with_version(mut self, host: ProjectHost, id: &str, version: AssetVersion) -> Self {
            self.versions.insert((host, id.to_string()), version);
            self
        }

        fn failing(mut self, host: ProjectHost, id: &str) -> Self {
            self.error_for.insert((host, id.to_string()));
            self
        }
    }

    impl DependencySource for FakeSource {
        fn dependency_version(
            &self,
            dependency: &AssetDependency,
            _game_version: &str,
            _loader: Option<&str>,
        ) -> impl Future<Output = Result<Option<AssetVersion>>> + Send {
            let key = (dependency.host, dependency.project_id.clone());
            let error = self.error_for.contains(&key);
            let version = self.versions.get(&key).cloned();
            async move {
                if error {
                    return Err(crate::MinecraftError::CurseForgeInvalidId {
                        id: "fake".to_string(),
                    });
                }
                Ok(version)
            }
        }

        fn project(
            &self,
            host: ProjectHost,
            project_id: &str,
        ) -> impl Future<Output = Result<Option<AssetItemData>>> + Send {
            let item = self.projects.get(&(host, project_id.to_string())).cloned();
            async move { Ok(item) }
        }
    }

    fn version_with_deps(
        host: ProjectHost,
        project_id: &str,
        name: &str,
        deps: &[&str],
    ) -> AssetVersion {
        let mut version = sample_version(host, true);
        version.id = version_id(host);
        version.project_id = project_id.to_string();
        version.name = name.to_string();
        version.dependencies = deps
            .iter()
            .map(|id| AssetDependency {
                host,
                project_id: (*id).to_string(),
                version_id: None,
                dependency_type: DependencyType::Required,
            })
            .collect();
        version
    }

    fn context<'a>(game_version: &'a str, loader: Option<&'a str>) -> ResolveContext<'a> {
        ResolveContext {
            game_version,
            loader,
        }
    }

    #[tokio::test]
    async fn test_resolves_transitive_dependencies() {
        let host = ProjectHost::Modrinth;
        let source = FakeSource::default()
            .with_project(host, "B", "Intermediate")
            .with_version(host, "B", version_with_deps(host, "B", "B 1.0", &["C"]))
            .with_project(host, "C", "Leaf")
            .with_version(host, "C", version_with_deps(host, "C", "C 1.0", &[]));

        let (item, version) = (
            sample_item_with(host, "A", "Root"),
            version_with_deps(host, "A", "A 1.0", &["B"]),
        );

        let resolved = resolve(
            &source,
            &[(item, version)],
            context("1.20.1", Some("fabric")),
            &[],
        )
        .await;

        assert!(resolved.warnings.is_empty(), "{:?}", resolved.warnings);
        let ids: Vec<&str> = resolved
            .dependencies
            .iter()
            .map(|dep| dep.item.project_id.as_str())
            .collect();
        assert_eq!(ids, vec!["B", "C"]);
        assert_eq!(resolved.dependencies[0].required_by, vec!["Root"]);
        assert_eq!(resolved.dependencies[1].required_by, vec!["Intermediate"]);
        assert_eq!(resolved.total_count(1), 3);
    }

    #[tokio::test]
    async fn test_deduplicates_shared_dependencies() {
        let host = ProjectHost::Modrinth;
        let source = FakeSource::default()
            .with_project(host, "shared", "Shared lib")
            .with_version(
                host,
                "shared",
                version_with_deps(host, "shared", "Shared 1.0", &[]),
            );

        let selection = vec![
            (
                sample_item_with(host, "A", "First"),
                version_with_deps(host, "A", "A 1.0", &["shared"]),
            ),
            (
                sample_item_with(host, "B", "Second"),
                version_with_deps(host, "B", "B 1.0", &["shared"]),
            ),
        ];

        let resolved = resolve(&source, &selection, context("1.20.1", None), &[]).await;

        assert_eq!(resolved.dependencies.len(), 1);
        assert_eq!(resolved.dependencies[0].item.project_id, "shared");
    }

    #[tokio::test]
    async fn test_breaks_dependency_cycles() {
        let host = ProjectHost::Modrinth;
        let source = FakeSource::default()
            .with_project(host, "B", "B")
            .with_version(host, "B", version_with_deps(host, "B", "B 1.0", &["A"]))
            .with_project(host, "A", "A")
            .with_version(host, "A", version_with_deps(host, "A", "A 1.0", &["B"]));

        let item = sample_item_with(host, "A", "A");
        let version = version_with_deps(host, "A", "A 1.0", &["B"]);
        let resolved = resolve(&source, &[(item, version)], context("1.20.1", None), &[]).await;

        assert_eq!(resolved.dependencies.len(), 1);
        assert_eq!(resolved.dependencies[0].item.project_id, "B");
    }

    #[tokio::test]
    async fn test_skips_installed_projects() {
        let host = ProjectHost::Modrinth;
        let source = FakeSource::default()
            .with_project(host, "B", "B")
            .with_version(host, "B", version_with_deps(host, "B", "B 1.0", &[]));

        let metadata_version = version_with_deps(host, "B", "B 1.0", &[]);
        let installed = ResourceMetadata::from_selection(
            &sample_item_with(host, "B", "B"),
            &metadata_version,
            "b.jar",
        );

        let (item, version) = (
            sample_item_with(host, "A", "Root"),
            version_with_deps(host, "A", "A 1.0", &["B"]),
        );

        let resolved = resolve(
            &source,
            &[(item, version)],
            context("1.20.1", None),
            &[installed],
        )
        .await;

        assert!(resolved.dependencies.is_empty());
    }

    #[tokio::test]
    async fn test_unresolvable_dependencies_become_warnings() {
        let host = ProjectHost::Modrinth;
        let source = FakeSource::default().failing(host, "broken");

        let (item, version) = (
            sample_item_with(host, "A", "Root"),
            version_with_deps(host, "A", "A 1.0", &["gone", "broken"]),
        );

        let resolved = resolve(&source, &[(item, version)], context("1.20.1", None), &[]).await;

        assert!(resolved.dependencies.is_empty());
        assert_eq!(resolved.warnings.len(), 2);
        assert!(resolved.warnings.iter().any(|w| w.contains("gone")));
        assert!(resolved.warnings.iter().any(|w| w.contains("broken")));
    }

    #[tokio::test]
    async fn test_stops_at_max_depth() {
        let host = ProjectHost::Modrinth;
        let mut source = FakeSource::default();

        // Build a chain longer than the limit: n0 -> n1 -> ... -> n{MAX+2}
        let total = usize::from(MAX_DEPENDENCY_DEPTH) + 3;
        for index in 0..total {
            let id = format!("n{index}");
            source = source.with_project(host, &id, &id);
            let deps: Vec<String> = if index + 1 < total {
                vec![format!("n{}", index + 1)]
            } else {
                Vec::new()
            };
            let dep_refs: Vec<&str> = deps.iter().map(String::as_str).collect();
            source = source.with_version(host, &id, version_with_deps(host, &id, &id, &dep_refs));
        }

        let item = sample_item_with(host, "n0", "n0");
        let version = version_with_deps(host, "n0", "n0 1.0", &["n1"]);
        let resolved = resolve(&source, &[(item, version)], context("1.20.1", None), &[]).await;

        assert!(resolved.dependencies.len() <= usize::from(MAX_DEPENDENCY_DEPTH) + 1);
        assert!(
            resolved
                .warnings
                .iter()
                .any(|warning| warning.contains("too deep")),
            "{:?}",
            resolved.warnings
        );
    }

    #[tokio::test]
    async fn test_ignores_optional_and_incompatible_edges() {
        let host = ProjectHost::Modrinth;
        let source = FakeSource::default()
            .with_project(host, "opt", "Optional")
            .with_version(host, "opt", version_with_deps(host, "opt", "opt 1.0", &[]));

        let mut version = version_with_deps(host, "A", "A 1.0", &[]);
        version.dependencies = vec![
            AssetDependency {
                host,
                project_id: "opt".to_string(),
                version_id: None,
                dependency_type: DependencyType::Optional,
            },
            AssetDependency {
                host,
                project_id: "bad".to_string(),
                version_id: None,
                dependency_type: DependencyType::Incompatible,
            },
        ];

        let item = sample_item_with(host, "A", "Root");
        let resolved = resolve(&source, &[(item, version)], context("1.20.1", None), &[]).await;

        assert!(resolved.dependencies.is_empty());
        assert!(resolved.warnings.is_empty());
    }

    #[tokio::test]
    async fn test_quilt_replaces_fabric_api() {
        let host = ProjectHost::Modrinth;
        let source = FakeSource::default()
            .with_project(host, "qvIfYCYJ", "Quilted Fabric API")
            .with_version(
                host,
                "qvIfYCYJ",
                version_with_deps(host, "qvIfYCYJ", "QFAPI 1.0", &[]),
            );

        let mut version = version_with_deps(host, "A", "A 1.0", &[]);
        version.dependencies = vec![AssetDependency {
            host,
            project_id: "P7dR8mSH".to_string(),
            version_id: None,
            dependency_type: DependencyType::Required,
        }];

        let item = sample_item_with(host, "A", "Root");

        // Fabric instance keeps the Fabric API dependency.
        let fabric = resolve(
            &source,
            &[(item.clone(), version.clone())],
            context("1.20.1", Some("fabric")),
            &[],
        )
        .await;
        assert!(fabric.dependencies.is_empty());
        assert_eq!(fabric.warnings.len(), 1);

        // Quilt instance swaps in the Quilt build.
        let quilt = resolve(
            &source,
            &[(item, version)],
            context("1.20.1", Some("quilt")),
            &[],
        )
        .await;
        assert_eq!(quilt.dependencies.len(), 1);
        assert_eq!(quilt.dependencies[0].item.project_id, "qvIfYCYJ");
    }

    #[test]
    fn test_is_fabric_api() {
        assert!(is_fabric_api(ProjectHost::Modrinth, "P7dR8mSH"));
        assert!(is_fabric_api(ProjectHost::CurseForge, "306612"));
        assert!(!is_fabric_api(ProjectHost::CurseForge, "P7dR8mSH"));
    }
}
