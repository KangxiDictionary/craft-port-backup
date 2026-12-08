// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Opening directories in the user's file manager.

use gtk::prelude::*;
use std::path::Path;

/// Open a directory, falling back to `xdg-open` when the desktop has no
/// default handler registered for `file://` URIs.
pub fn open_directory(path: &Path) -> Result<(), String> {
    let file = gtk::gio::File::for_path(path);

    if gtk::gio::AppInfo::launch_default_for_uri(&file.uri(), gtk::gio::AppLaunchContext::NONE)
        .is_ok()
    {
        return Ok(());
    }

    std::process::Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_open_missing_directory_reports_or_spawns() {
        // The fallback must not panic for paths that do not exist; the result
        // depends on the desktop, so only the call itself is exercised.
        let _ = open_directory(Path::new("/nonexistent/craft-port-test"));
    }
}
