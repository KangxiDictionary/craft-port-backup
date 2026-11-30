// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;
use std::process::Command;
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-changed=resources.gresource.xml");
    println!("cargo:rerun-if-changed=../../assets/icons");

    for entry in fs::read_dir("../../assets/icons").expect("Failed to read assets/icons") {
        let path = entry.expect("Failed to read dir entry").path();
        println!("cargo:rerun-if-changed={}", path.display());
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let target = out_dir.join("acl.gresource");

    let status = Command::new("glib-compile-resources")
        .arg("--sourcedir=../../assets/icons")
        .arg(format!("--target={}", target.display()))
        .arg("resources.gresource.xml")
        .status()
        .expect("Failed to execute glib-compile-resources");

    assert!(status.success(), "glib-compile-resources failed");
}
