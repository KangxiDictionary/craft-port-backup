// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Sets the X11 window icon of the game process.
//!
//! Minecraft 26.3 (SDL3) publishes an empty `_NET_WM_ICON` property, which some
//! desktops render as a fully transparent icon. While the game is starting we
//! set the property ourselves using the icon shipped in its assets.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use craftport_core::{Instance, LauncherDirs};
use tracing::{debug, info, warn};
use x11_dl::xlib;

/// One icon size in ARGB (non-premultiplied).
pub struct IconImage {
    width: u32,
    height: u32,
    argb: Vec<u32>,
}

/// Load the standard icon sizes from the game's asset index.
pub fn game_icons(instance: &Instance, dirs: &LauncherDirs) -> Vec<IconImage> {
    let Ok(version_json) = std::fs::read_to_string(instance.version_json()) else {
        return Vec::new();
    };
    let Ok(version) = serde_json::from_str::<serde_json::Value>(&version_json) else {
        return Vec::new();
    };
    let Some(index_id) = version
        .get("assetIndex")
        .and_then(|index| index.get("id"))
        .and_then(|id| id.as_str())
    else {
        return Vec::new();
    };

    let index_path = dirs
        .assets_dir()
        .join("indexes")
        .join(format!("{index_id}.json"));
    let Ok(index_json) = std::fs::read_to_string(index_path) else {
        return Vec::new();
    };
    let Ok(index) = serde_json::from_str::<serde_json::Value>(&index_json) else {
        return Vec::new();
    };
    let Some(objects) = index.get("objects").and_then(|objects| objects.as_object()) else {
        return Vec::new();
    };

    let mut icons = Vec::new();

    for size in [16u32, 32, 48, 128, 256] {
        let key = format!("icons/icon_{size}x{size}.png");
        let Some(hash) = objects
            .get(&key)
            .and_then(|object| object.get("hash"))
            .and_then(|hash| hash.as_str())
        else {
            continue;
        };
        if hash.len() < 2 {
            continue;
        }

        let path = dirs
            .assets_dir()
            .join("objects")
            .join(&hash[..2])
            .join(hash);

        if let Some(icon) = load_icon(&path) {
            icons.push(icon);
        }
    }

    icons
}

fn load_icon(path: &Path) -> Option<IconImage> {
    let bytes = std::fs::read(path).ok()?;
    let image = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let (width, height) = image.dimensions();

    let mut argb = Vec::with_capacity((width * height) as usize);
    for pixel in image.pixels() {
        argb.push(
            (u32::from(pixel[3]) << 24)
                | (u32::from(pixel[0]) << 16)
                | (u32::from(pixel[1]) << 8)
                | u32::from(pixel[2]),
        );
    }

    Some(IconImage {
        width,
        height,
        argb,
    })
}

/// Install the icon on every X11 window owned by `pid`.
///
/// Returns immediately; a short-lived background thread waits for the game
/// window to appear (up to ~20 seconds) and sets the property.
pub fn install_game_icon(pid: u32, instance: &Instance, dirs: &LauncherDirs) {
    if std::env::var_os("DISPLAY").is_none() {
        debug!("No DISPLAY set; skipping the X11 window icon");
        return;
    }

    let icons = game_icons(instance, dirs);
    if icons.is_empty() {
        warn!("No icon assets found; skipping the X11 window icon");
        return;
    }

    info!(
        "Setting the game window icon from {} icon size(s)",
        icons.len()
    );
    let data = Arc::new(encode_property(&icons));
    std::thread::spawn(move || {
        // SAFETY: the thread only talks to the X server through the Xlib
        // bindings and owns its own Display connection.
        unsafe {
            set_icon(pid, &data);
        }
    });
}

/// Xlib expects an array of C `long` values for 32-bit properties.
fn encode_property(icons: &[IconImage]) -> Vec<std::os::raw::c_ulong> {
    let mut data = Vec::new();

    for icon in icons {
        data.push(icon.width as std::os::raw::c_ulong);
        data.push(icon.height as std::os::raw::c_ulong);
        data.extend(
            icon.argb
                .iter()
                .map(|value| *value as std::os::raw::c_ulong),
        );
    }

    data
}

unsafe fn set_icon(pid: u32, data: &[std::os::raw::c_ulong]) {
    let Ok(xlib) = xlib::Xlib::open() else {
        return;
    };

    // SAFETY: XOpenDisplay accepts a null display name for the default display.
    let display = unsafe { (xlib.XOpenDisplay)(std::ptr::null()) };
    if display.is_null() {
        return;
    }

    let root = unsafe { (xlib.XDefaultRootWindow)(display) };
    let pid_atom = unsafe { intern(&xlib, display, "_NET_WM_PID") };
    let icon_atom = unsafe { intern(&xlib, display, "_NET_WM_ICON") };
    let client_list_atom = unsafe { intern(&xlib, display, "_NET_CLIENT_LIST") };

    let class_atom = unsafe { intern(&xlib, display, "WM_CLASS") };
    let mut applied = false;

    for _ in 0..100 {
        let mut windows = unsafe { client_windows(&xlib, display, root, client_list_atom) };

        if windows.is_empty() {
            // Some compositors do not publish _NET_CLIENT_LIST; walk the tree.
            unsafe { collect_windows(&xlib, display, root, &mut windows, 0) };
        }

        for window in windows {
            let by_pid = unsafe { window_pid(&xlib, display, window, pid_atom) } == Some(pid);
            let by_class = unsafe {
                window_class_matches(&xlib, display, window, class_atom, "com.mojang.minecraft")
            };

            if !by_pid && !by_class {
                continue;
            }

            // SAFETY: data lives for the whole call and the atom/format
            // constants match the Xlib API.
            unsafe {
                (xlib.XChangeProperty)(
                    display,
                    window,
                    icon_atom,
                    xlib::XA_CARDINAL,
                    32,
                    xlib::PropModeReplace,
                    data.as_ptr() as *const u8,
                    data.len() as i32,
                );
            }

            if !applied {
                info!("Game window found; window icon applied");
                applied = true;
            }
        }

        unsafe { (xlib.XFlush)(display) };
        std::thread::sleep(Duration::from_millis(200));
    }

    if !applied {
        warn!("Could not find the game window to set its icon");
    }

    unsafe { (xlib.XCloseDisplay)(display) };
}

unsafe fn intern(xlib: &xlib::Xlib, display: *mut xlib::Display, name: &str) -> xlib::Atom {
    let name = std::ffi::CString::new(name).unwrap_or_default();
    unsafe { (xlib.XInternAtom)(display, name.as_ptr(), xlib::False) }
}

unsafe fn client_windows(
    xlib: &xlib::Xlib,
    display: *mut xlib::Display,
    root: xlib::Window,
    client_list_atom: xlib::Atom,
) -> Vec<xlib::Window> {
    let mut windows = Vec::new();
    let mut actual_type = 0;
    let mut actual_format = 0;
    let mut nitems = 0;
    let mut bytes_after = 0;
    let mut property: *mut u8 = std::ptr::null_mut();

    // SAFETY: all pointers refer to stack locals and the returned property is
    // released with XFree below.
    let status = unsafe {
        (xlib.XGetWindowProperty)(
            display,
            root,
            client_list_atom,
            0,
            4096,
            xlib::False,
            xlib::XA_WINDOW,
            &mut actual_type,
            &mut actual_format,
            &mut nitems,
            &mut bytes_after,
            &mut property,
        )
    };

    if status == i32::from(xlib::Success) && !property.is_null() && actual_format == 32 {
        let values = unsafe {
            std::slice::from_raw_parts(property as *const std::os::raw::c_ulong, nitems as usize)
        };
        windows.extend(values.iter().map(|value| *value as xlib::Window));
    }

    if !property.is_null() {
        unsafe { (xlib.XFree)(property as *mut std::ffi::c_void) };
    }

    windows
}

unsafe fn collect_windows(
    xlib: &xlib::Xlib,
    display: *mut xlib::Display,
    parent: xlib::Window,
    out: &mut Vec<xlib::Window>,
    depth: u32,
) {
    if depth > 2 {
        return;
    }

    let mut root_ret = 0;
    let mut parent_ret = 0;
    let mut children: *mut xlib::Window = std::ptr::null_mut();
    let mut count = 0;

    // SAFETY: XQueryTree fills the out pointers with an allocated array that is
    // released with XFree below.
    let status = unsafe {
        (xlib.XQueryTree)(
            display,
            parent,
            &mut root_ret,
            &mut parent_ret,
            &mut children,
            &mut count,
        )
    };

    if status == 0 || children.is_null() {
        return;
    }

    let windows = unsafe { std::slice::from_raw_parts(children, count as usize) };

    for window in windows {
        out.push(*window);
        unsafe { collect_windows(xlib, display, *window, out, depth + 1) };
    }

    unsafe { (xlib.XFree)(children as *mut std::ffi::c_void) };
}

unsafe fn window_class_matches(
    xlib: &xlib::Xlib,
    display: *mut xlib::Display,
    window: xlib::Window,
    class_atom: xlib::Atom,
    needle: &str,
) -> bool {
    let mut actual_type = 0;
    let mut actual_format = 0;
    let mut nitems = 0;
    let mut bytes_after = 0;
    let mut property: *mut u8 = std::ptr::null_mut();

    // SAFETY: as elsewhere; the property is released with XFree.
    let status = unsafe {
        (xlib.XGetWindowProperty)(
            display,
            window,
            class_atom,
            0,
            1024,
            xlib::False,
            xlib::XA_STRING,
            &mut actual_type,
            &mut actual_format,
            &mut nitems,
            &mut bytes_after,
            &mut property,
        )
    };

    let matches = if status == i32::from(xlib::Success)
        && !property.is_null()
        && nitems > 0
        && actual_format == 8
    {
        let bytes = unsafe { std::slice::from_raw_parts(property, nitems as usize) };
        String::from_utf8_lossy(bytes)
            .to_lowercase()
            .contains(needle)
    } else {
        false
    };

    if !property.is_null() {
        unsafe { (xlib.XFree)(property as *mut std::ffi::c_void) };
    }

    matches
}

unsafe fn window_pid(
    xlib: &xlib::Xlib,
    display: *mut xlib::Display,
    window: xlib::Window,
    pid_atom: xlib::Atom,
) -> Option<u32> {
    let mut actual_type = 0;
    let mut actual_format = 0;
    let mut nitems = 0;
    let mut bytes_after = 0;
    let mut property: *mut u8 = std::ptr::null_mut();

    // SAFETY: as above; only one 32-bit item is requested.
    let status = unsafe {
        (xlib.XGetWindowProperty)(
            display,
            window,
            pid_atom,
            0,
            1,
            xlib::False,
            xlib::XA_CARDINAL,
            &mut actual_type,
            &mut actual_format,
            &mut nitems,
            &mut bytes_after,
            &mut property,
        )
    };

    let result = if status == i32::from(xlib::Success)
        && !property.is_null()
        && actual_format == 32
        && nitems > 0
    {
        Some(unsafe { *(property as *const std::os::raw::c_ulong) as u32 })
    } else {
        None
    };

    if !property.is_null() {
        unsafe { (xlib.XFree)(property as *mut std::ffi::c_void) };
    }

    result
}
