// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Libc {
    Glibc,
    Musl,
}

impl Libc {
    /// Returns the libc environment of the current target.
    pub const fn current() -> Self {
        if cfg!(target_env = "musl") {
            Self::Musl
        } else {
            Self::Glibc
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Glibc => "glibc",
            Self::Musl => "musl",
        }
    }

    pub fn is_musl(self) -> bool {
        matches!(self, Libc::Musl)
    }
}

pub fn is_flatpak() -> bool {
    Path::new("/.flatpak-info").exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_libc_as_str_and_is_musl() {
        assert_eq!(Libc::Glibc.as_str(), "glibc");
        assert_eq!(Libc::Musl.as_str(), "musl");
        assert!(!Libc::Glibc.is_musl());
        assert!(Libc::Musl.is_musl());
    }

    #[test]
    fn test_libc_current_matches_target_env() {
        let expected = if cfg!(target_env = "musl") {
            Libc::Musl
        } else {
            Libc::Glibc
        };
        assert_eq!(Libc::current(), expected);
        assert_eq!(Libc::current().is_musl(), cfg!(target_env = "musl"));
    }
}
