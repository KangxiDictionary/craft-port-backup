// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Arch {
    X64,
    Aarch64,
}

impl Arch {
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
}
