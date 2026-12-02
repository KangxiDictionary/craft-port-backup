// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

// Public Microsoft Azure OAuth2 (PKCE) client ID.
// Forking this project? Please register your own Azure application and request
// Minecraft API access instead of reusing this ID, or override it via `CLIENT_ID`:
// - Register an app: https://portal.azure.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade
// - Request Minecraft API approval: https://aka.ms/mce-reviewappid
const DEFAULT_CLIENT_ID: &str = "5133c72a-4f8e-442c-9f1e-206114ec5538";

fn main() {
    println!("cargo::rerun-if-env-changed=CLIENT_ID");

    let client_id = std::env::var("CLIENT_ID")
        .ok()
        .map(|val| val.trim().to_string())
        .filter(|val| !val.is_empty())
        .unwrap_or_else(|| DEFAULT_CLIENT_ID.trim().to_string());

    if !client_id.is_empty() {
        println!("cargo::rustc-env=CLIENT_ID={client_id}");
    }
}
