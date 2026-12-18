// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::{Path, PathBuf};

use gtk::gio::prelude::FileExt;
use gtk::{gdk, gio, glib};

use crate::t;

/// Localized content shown while files are dragged over the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DropHint {
    pub icon: &'static str,
    pub title: String,
    pub detail: String,
}

impl DropHint {
    pub fn new(icon: &'static str, title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            icon,
            title: title.into(),
            detail: detail.into(),
        }
    }
}

/// Read local paths from either single-file or multi-file GTK drop values.
pub(crate) fn dropped_paths(value: &glib::Value) -> Vec<PathBuf> {
    if let Ok(files) = value.get::<gdk::FileList>() {
        return files
            .files()
            .into_iter()
            .filter_map(|file| file.path())
            .collect();
    }

    value
        .get::<gio::File>()
        .ok()
        .and_then(|file| file.path())
        .into_iter()
        .collect()
}

pub(crate) fn is_modpack_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mrpack") || ext.eq_ignore_ascii_case("zip"))
}

pub(crate) fn modpack_hint() -> DropHint {
    DropHint::new(
        "document-open-symbolic",
        t!("app-drop-modpack-title", "Drop a modpack to import"),
        t!(
            "app-drop-modpack-detail",
            "Release to import a .mrpack or .zip modpack. Other file types will be skipped."
        ),
    )
}
