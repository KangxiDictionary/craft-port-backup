// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Opening directories in the user's file manager.

use gtk::prelude::*;
use std::path::Path;

fn xdg_open_command(path: &Path) -> std::process::Command {
    let mut command = std::process::Command::new("xdg-open");
    command.arg(path);
    command
}

/// Open a file or directory, falling back to `xdg-open` when the desktop has no
/// default handler registered for `file://` URIs.
pub fn open_path(path: &Path) -> Result<(), String> {
    let file = gtk::gio::File::for_path(path);

    if gtk::gio::AppInfo::launch_default_for_uri(&file.uri(), gtk::gio::AppLaunchContext::NONE)
        .is_ok()
    {
        return Ok(());
    }

    xdg_open_command(path)
        .spawn()
        .map(|_| ())
        .map_err(|err| err.to_string())
}

/// Open a directory in the user's file manager.
pub fn open_directory(path: &Path) -> Result<(), String> {
    open_path(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_xdg_open_command_targets_path_without_launching_processes() {
        let path = Path::new("/nonexistent/craft-port-test");
        let command = xdg_open_command(path);

        assert_eq!(command.get_program(), "xdg-open");
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, [std::ffi::OsStr::new("/nonexistent/craft-port-test")]);
    }
}
