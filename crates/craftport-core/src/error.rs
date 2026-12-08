// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;

use thiserror::Error;

/// Core error type for launcher operations.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("Failed to determine standard application directories")]
    ProjectDirsUnavailable,

    #[error("Resource metadata error: {0}")]
    ResourceMetadata(String),

    #[error("I/O error at path '{path}': {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("Failed to parse configuration file: {0}")]
    ConfigParse(#[from] toml::de::Error),

    #[error("Failed to serialize configuration: {0}")]
    ConfigSerialize(#[from] toml::ser::Error),

    #[error("Failed to find any Java runtime")]
    JavaNotFound,

    #[error("Failed to probe Java version: {path}: {reason}")]
    JavaProbeFailed { path: PathBuf, reason: String },

    #[error("Java version mismatch: required {required_major}, found {found_major}, path: {path}")]
    JavaVersionMismatch {
        required_major: u32,
        found_major: u32,
        path: PathBuf,
    },

    #[error("Instance '{id}' not found")]
    InstanceNotFound { id: String },

    #[error("Instance '{id}' already exists")]
    InstanceAlreadyExists { id: String },

    #[error("Invalid instance id '{id}': {reason}")]
    InvalidInstanceId { id: String, reason: String },

    #[error("System clock error: {0}")]
    SystemTime(#[from] std::time::SystemTimeError),

    #[error("Invalid memory configuration: min {min_mb} MB cannot exceed max {max_mb} MB")]
    InvalidMemoryConfig { min_mb: u32, max_mb: u32 },

    #[error("Failed to spawn game process with Java '{java_path}': {source}")]
    ProcessSpawn {
        java_path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("Failed to join classpath entries: {0}")]
    JoinPaths(#[from] std::env::JoinPathsError),

    #[error("Minecraft error: {0}")]
    Minecraft(#[from] craftport_minecraft::MinecraftError),

    #[error("Failed to parse JSON: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Unsupported CPU architecture: {arch}")]
    UnsupportedArchitecture { arch: String },

    #[error("Failed to download Java runtime: {reason}")]
    JavaDownloadFailed { reason: String },

    #[error("Java archive checksum mismatch: expected {expected}, got {actual}")]
    JavaChecksumMismatch { expected: String, actual: String },

    #[error("Failed to extract Java archive: {reason}")]
    JavaExtractFailed { reason: String },

    #[error("Invalid filename: {name}")]
    InvalidFileName { name: String },

    #[error("Mod already exists in {path}")]
    ModAlreadyExists { path: PathBuf },

    #[error("Failed to find mod {name}")]
    ModNotFound { name: String },

    #[error("Zip archive error at path '{path}': {source}")]
    Zip {
        path: PathBuf,
        #[source]
        source: zip::result::ZipError,
    },
}

pub type Result<T> = std::result::Result<T, CoreError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_core_error_display() {
        let err = CoreError::ProjectDirsUnavailable;
        assert_eq!(
            err.to_string(),
            "Failed to determine standard application directories"
        );

        let io_err = CoreError::Io {
            path: PathBuf::from("/test/path"),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "file not found"),
        };
        assert!(io_err.to_string().contains("/test/path"));
        assert!(io_err.to_string().contains("file not found"));
    }

    #[test]
    fn test_java_error_display() {
        let not_found = CoreError::JavaNotFound;
        assert_eq!(not_found.to_string(), "Failed to find any Java runtime");

        let probe_failed = CoreError::JavaProbeFailed {
            path: PathBuf::from("/mock/bin/java"),
            reason: "Missing java.version property".into(),
        };
        assert_eq!(
            probe_failed.to_string(),
            "Failed to probe Java version: /mock/bin/java: Missing java.version property"
        );

        let mismatch = CoreError::JavaVersionMismatch {
            required_major: 17,
            found_major: 8,
            path: PathBuf::from("/mock/jvm/java-8/bin/java"),
        };
        assert_eq!(
            mismatch.to_string(),
            "Java version mismatch: required 17, found 8, path: /mock/jvm/java-8/bin/java"
        );

        let unsupported_arch = CoreError::UnsupportedArchitecture {
            arch: "riscv64".to_string(),
        };
        assert_eq!(
            unsupported_arch.to_string(),
            "Unsupported CPU architecture: riscv64"
        );

        let download_failed = CoreError::JavaDownloadFailed {
            reason: "HTTP 503".to_string(),
        };
        assert_eq!(
            download_failed.to_string(),
            "Failed to download Java runtime: HTTP 503"
        );

        let checksum_mismatch = CoreError::JavaChecksumMismatch {
            expected: "aaa".to_string(),
            actual: "bbb".to_string(),
        };
        assert_eq!(
            checksum_mismatch.to_string(),
            "Java archive checksum mismatch: expected aaa, got bbb"
        );

        let extract_failed = CoreError::JavaExtractFailed {
            reason: "bad tar header".to_string(),
        };
        assert_eq!(
            extract_failed.to_string(),
            "Failed to extract Java archive: bad tar header"
        );
    }

    #[test]
    fn test_instance_error_display() {
        let not_found = CoreError::InstanceNotFound {
            id: "inst1".to_string(),
        };
        assert_eq!(not_found.to_string(), "Instance 'inst1' not found");

        let already_exists = CoreError::InstanceAlreadyExists {
            id: "inst1".to_string(),
        };
        assert_eq!(
            already_exists.to_string(),
            "Instance 'inst1' already exists"
        );

        let invalid_id = CoreError::InvalidInstanceId {
            id: "bad/id".to_string(),
            reason: "contains slash".to_string(),
        };
        assert_eq!(
            invalid_id.to_string(),
            "Invalid instance id 'bad/id': contains slash"
        );

        let sys_time_err = std::time::UNIX_EPOCH
            .duration_since(std::time::SystemTime::now())
            .expect_err("system time should be after epoch");
        let sys_err = CoreError::SystemTime(sys_time_err);
        assert!(sys_err.to_string().starts_with("System clock error:"));
    }

    #[test]
    fn test_launch_and_process_error_display() {
        let mem_err = CoreError::InvalidMemoryConfig {
            min_mb: 2048,
            max_mb: 1024,
        };
        assert_eq!(
            mem_err.to_string(),
            "Invalid memory configuration: min 2048 MB cannot exceed max 1024 MB"
        );

        let proc_err = CoreError::ProcessSpawn {
            java_path: PathBuf::from("/mock/bin/java"),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "not found"),
        };
        assert_eq!(
            proc_err.to_string(),
            "Failed to spawn game process with Java '/mock/bin/java': not found"
        );

        let join_err = std::env::join_paths([std::path::Path::new("foo:bar")])
            .expect_err("path separator should fail join_paths");
        let core_join_err = CoreError::from(join_err);
        assert!(
            core_join_err
                .to_string()
                .starts_with("Failed to join classpath entries:")
        );

        let mc_err = craftport_minecraft::MinecraftError::VersionNotFound {
            version_id: "1.99".to_string(),
        };
        let core_mc_err = CoreError::from(mc_err);
        assert_eq!(
            core_mc_err.to_string(),
            "Minecraft error: Minecraft version '1.99' not found in manifest"
        );

        let json_err = serde_json::from_str::<serde_json::Value>("{invalid")
            .expect_err("invalid json should error");
        let core_json_err = CoreError::from(json_err);
        assert!(
            core_json_err
                .to_string()
                .starts_with("Failed to parse JSON:")
        );
    }

    #[test]
    fn test_mod_error_display() {
        let invalid = CoreError::InvalidFileName {
            name: "../bad.jar".to_string(),
        };
        assert_eq!(invalid.to_string(), "Invalid filename: ../bad.jar");

        let exists = CoreError::ModAlreadyExists {
            path: PathBuf::from("/mods/sodium.jar"),
        };
        assert_eq!(exists.to_string(), "Mod already exists in /mods/sodium.jar");

        let not_found = CoreError::ModNotFound {
            name: "missing.jar".to_string(),
        };
        assert_eq!(not_found.to_string(), "Failed to find mod missing.jar");
    }

    #[test]
    fn test_zip_error_display() {
        let zip_err = CoreError::Zip {
            path: PathBuf::from("/tmp/crash.zip"),
            source: zip::result::ZipError::FileNotFound,
        };
        assert_eq!(
            zip_err.to_string(),
            "Zip archive error at path '/tmp/crash.zip': specified file not found in archive"
        );
    }
}
