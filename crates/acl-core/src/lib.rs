// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

pub mod config;
pub mod crash;
pub mod dirs;
pub mod error;
pub mod gpu;
pub mod instance;
pub mod java;
pub mod launch;
pub mod manager;
pub mod manual;
pub mod mods;
pub mod native_libs;
pub mod system;
pub mod task;

pub use config::LauncherConfig;
pub use dirs::LauncherDirs;
pub use error::{CoreError, Result};
pub use instance::{Instance, InstanceConfig, ModLoader};
