// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

// Default CurseForge Core API key (XOR-obfuscated solely to avoid naive secret scrapers).
// Forking this project? Please apply for your own API key and replace this value
// (plain `$2a$...` keys are accepted directly), or override it via `CURSEFORGE_API_KEY`:
// - Apply for an API key: https://console.curseforge.com/
const DEFAULT_KEY: &str = "eeccdb9afbce9edda9abd3d280a9fec89fac83e7a68d8ed5e4a68bd9bfbbcec48eb2d8f09884f48ca292948d86b0c8f5a0c68bc7b099edf6b8cbd8cf";

// Java `.class` magic number (0xCAFEBABE) used as the XOR mask.
const XOR_MASK: [u8; 4] = [0xCA, 0xFE, 0xBA, 0xBE];

/// Decodes the XOR-obfuscated hex string back into the CurseForge API key.
/// This simple obfuscation exists solely to prevent automated secret scrapers
/// from harvesting the key from public repositories and getting it abused or revoked.
fn decode_xor_hex(hex: &str) -> Option<String> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }

    let bytes: Option<Vec<u8>> = hex
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .enumerate()
        .map(|(i, pair)| {
            let pair_str = std::str::from_utf8(pair).ok()?;
            let byte = u8::from_str_radix(pair_str, 16).ok()?;
            Some(byte ^ XOR_MASK[i % XOR_MASK.len()])
        })
        .collect();

    String::from_utf8(bytes?).ok()
}

fn resolve_default_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if trimmed.starts_with("$2a$") {
        Some(trimmed.to_string())
    } else {
        decode_xor_hex(trimmed)
    }
}

fn main() {
    println!("cargo::rerun-if-env-changed=CURSEFORGE_API_KEY");

    let key = std::env::var("CURSEFORGE_API_KEY")
        .ok()
        .map(|val| val.trim().to_string())
        .filter(|val| !val.is_empty())
        .or_else(|| resolve_default_key(DEFAULT_KEY));

    if let Some(key) = key
        && !key.is_empty()
    {
        println!("cargo::rustc-env=CURSEFORGE_API_KEY={key}");
    }
}
