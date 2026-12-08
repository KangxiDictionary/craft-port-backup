// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Bundled page icons.
//!
//! The navigation and page icons come from Prism Launcher's Breeze icon theme
//! (see `assets/icons/prism/README.md`) and are shipped as a white and a black
//! variant so they stay legible on both a dark and a light UI. The variant is
//! chosen from the current libadwaita colour scheme when the widgets are built.

use craftport_core::{Instance, ModLoader};
use craftport_minecraft::VersionType;
use relm4::adw;

/// Isometric block icon for a Minecraft version type.
pub fn version_type_icon(version_type: Option<VersionType>) -> &'static str {
    match version_type {
        Some(VersionType::Snapshot) => "craftport-command-block",
        Some(VersionType::OldAlpha) | Some(VersionType::OldBeta) => "craftport-cobblestone",
        Some(VersionType::Release) | None => "craftport-grass-block",
    }
}

/// Icon for an instance: its mod loader, or a version block for vanilla.
pub fn instance_icon(instance: &Instance) -> &'static str {
    match instance.config.mod_loader {
        ModLoader::Fabric => "craftport-fabric",
        ModLoader::Forge => "craftport-forge",
        ModLoader::NeoForge => "craftport-neoforge",
        ModLoader::Quilt => "craftport-quilt",
        ModLoader::Vanilla => version_type_icon(instance.config.version_type),
    }
}

/// A page that has a bundled icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageIcon {
    Home,
    Instances,
    Tasks,
    Downloads,
    Modpacks,
    Mods,
    Game,
    ResourcePacks,
    ShaderPacks,
    Java,
    Accounts,
    Settings,
}

impl PageIcon {
    /// `(dark UI, light UI)` icon names.
    const fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Home => ("craftport-home", "craftport-home-light"),
            Self::Instances => ("craftport-instances", "craftport-instances-light"),
            Self::Tasks => ("craftport-tasks", "craftport-tasks-light"),
            Self::Downloads => ("craftport-downloads", "craftport-downloads-light"),
            Self::Modpacks => ("craftport-modpacks", "craftport-modpacks-light"),
            Self::Mods => ("craftport-mods", "craftport-mods-light"),
            Self::Game => ("craftport-game", "craftport-game-light"),
            Self::ResourcePacks => ("craftport-resourcepacks", "craftport-resourcepacks-light"),
            Self::ShaderPacks => ("craftport-shaderpacks", "craftport-shaderpacks-light"),
            Self::Java => ("craftport-java", "craftport-java-light"),
            Self::Accounts => ("craftport-accounts", "craftport-accounts-light"),
            Self::Settings => ("craftport-settings", "craftport-settings-light"),
        }
    }

    /// Icon name matching the current colour scheme.
    pub fn name(self) -> &'static str {
        let (dark, light) = self.names();
        let dark_scheme = adw::StyleManager::default().is_dark();

        if dark_scheme { dark } else { light }
    }
}
