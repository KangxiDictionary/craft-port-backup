// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

pub mod asset;
pub mod cache;
pub mod catalog;
pub mod cfpack;
pub mod curseforge;
pub mod dependencies;
pub mod details;
pub mod download;
pub mod error;
pub mod fabric;
pub mod forge;
pub mod manifest;
pub mod metadata;
pub mod mirror;
pub mod modpack;
pub mod modrinth;
pub mod mrpack;
pub mod native;
pub mod native_patch;
pub mod project;
pub mod rule;
pub mod update;
pub mod version;

pub use asset::{AssetIndex, AssetObject, RESOURCES_BASE_URL};
pub use cache::{Cached, DEFAULT_MANIFEST_TTL, cache_key_for_url};
pub use catalog::{CURSEFORGE_MAX_RESULTS, Catalog};
pub use dependencies::{
    DependencyResolution, DependencySource, MAX_DEPENDENCY_DEPTH, ResolveContext,
    ResolvedDependency, is_fabric_api,
};
pub use error::{MinecraftError, Result};
pub use fabric::{
    FABRIC_META_BASE_URL, MetaIntermediaryInfo, MetaLoader, MetaLoaderEntry, MetaLoaderInfo,
    QUILT_META_BASE_URL,
};
pub use manifest::{
    LatestVersions, VERSION_MANIFEST_URL, VersionEntry, VersionManifest, VersionType,
};
pub use metadata::{DISABLED_SUFFIX, INDEX_DIR_NAME, METADATA_FORMAT_VERSION, ResourceMetadata};
pub use mirror::DownloadSource;
pub use modpack::{
    ManualDownloadReason, ManualModpackFile, ModpackFile, ModpackFileSource, ModpackLoader,
    ModpackManifest, ModpackResolution, ResolvedModpackFile,
};
pub use native::{
    DEFAULT_NATIVE_EXCLUDE, NativeArchive, extract_all_natives, extract_native_archive,
};
pub use project::{
    AssetDependency, AssetFile, AssetFilterState, AssetItemData, AssetVersion, DependencyType,
    ProjectHost, ProjectType, ReleaseType, SearchIndex, group_versions_by_game_version,
    match_best_version,
};
pub use rule::{OsRule, Rule, RuleAction};
pub use update::{UpdateCandidate, UpdateSource, check_updates};
pub use version::{
    ArgumentEntry, Arguments, AssetIndexInfo, DownloadFile, ExtractRules, JavaVersionInfo, Library,
    LibraryArtifact, LibraryDownloads, StringOrVec, VersionDownloads, VersionMetadata,
    VersionPatch,
};

#[cfg(test)]
pub mod test_support;
