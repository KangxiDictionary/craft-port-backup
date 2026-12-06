// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Arch {
    X64,
    Aarch64,
}

impl Arch {
    /// Parses a JVM `os.arch` property string into a supported `Arch`.
    pub fn from_java_arch(arch: &str) -> Option<Self> {
        match arch.trim().to_ascii_lowercase().as_str() {
            "amd64" | "x86_64" | "x64" => Some(Self::X64),
            "aarch64" | "arm64" => Some(Self::Aarch64),
            _ => None,
        }
    }

    pub const fn linux_platform_id(self) -> &'static str {
        match self {
            Self::X64 => "linux-x86_64",
            Self::Aarch64 => "linux-arm64",
        }
    }

    /// Returns the current host CPU architecture if supported.
    pub const fn current() -> Option<Self> {
        Self::from_rust_arch(std::env::consts::ARCH)
    }

    /// Parses a `std::env::consts::ARCH` string into a supported `Arch`.
    pub const fn from_rust_arch(arch: &str) -> Option<Self> {
        match arch.as_bytes() {
            b"x86_64" => Some(Self::X64),
            b"aarch64" => Some(Self::Aarch64),
            _ => None,
        }
    }

    /// Returns the architecture string used by Adoptium / Azul APIs (`"x64"` / `"aarch64"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X64 => "x64",
            Self::Aarch64 => "aarch64",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_from_rust_arch() {
        assert_eq!(Arch::from_rust_arch("x86_64"), Some(Arch::X64));
        assert_eq!(Arch::from_rust_arch("aarch64"), Some(Arch::Aarch64));

        for unsupported in ["", "x86", "arm", "arm64", "riscv64", "X86_64", "AARCH64"] {
            assert_eq!(Arch::from_rust_arch(unsupported), None);
        }
    }

    #[test]
    fn test_as_str() {
        assert_eq!(Arch::X64.as_str(), "x64");
        assert_eq!(Arch::Aarch64.as_str(), "aarch64");
    }

    #[test]
    fn test_current_matches_std_arch() {
        assert_eq!(
            Arch::current(),
            Arch::from_rust_arch(std::env::consts::ARCH)
        );
    }

    #[test]
    fn test_from_java_arch() {
        for x64 in ["amd64", "x86_64", "x64", "AMD64", "  X86_64 \n"] {
            assert_eq!(Arch::from_java_arch(x64), Some(Arch::X64));
        }

        for arm64 in ["aarch64", "arm64", "AARCH64", " Arm64\t"] {
            assert_eq!(Arch::from_java_arch(arm64), Some(Arch::Aarch64));
        }

        for unsupported in ["", "   ", "i386", "x86", "arm", "riscv64", "loongarch64"] {
            assert_eq!(Arch::from_java_arch(unsupported), None);
        }
    }

    #[test]
    fn test_linux_platform_id() {
        assert_eq!(Arch::X64.linux_platform_id(), "linux-x86_64");
        assert_eq!(Arch::Aarch64.linux_platform_id(), "linux-arm64");
    }

    #[test]
    fn test_arch_serde_deserialization() {
        use serde::de::{IntoDeserializer, value::Error};

        let de =
            |s: &'static str| -> Result<Arch, Error> { Arch::deserialize(s.into_deserializer()) };

        assert_eq!(de("x64").expect("deserialize x64"), Arch::X64);
        assert_eq!(de("aarch64").expect("deserialize aarch64"), Arch::Aarch64);

        for invalid in ["X64", "amd64", "arm64", "x86_64", ""] {
            assert!(de(invalid).is_err(), "expected error for '{invalid}'");
        }
    }
}
