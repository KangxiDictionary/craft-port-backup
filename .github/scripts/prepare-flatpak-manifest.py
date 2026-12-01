#!/usr/bin/env python3
"""Prepare a temporary Flatpak manifest in RUNNER_TEMP with secrets and workspace path."""

import json
import os
from pathlib import Path
import yaml

workspace = Path(os.environ["GITHUB_WORKSPACE"]).resolve()
runner_temp = Path(os.environ["RUNNER_TEMP"]).resolve()
manifest_in = workspace / "packaging/flatpak/io.github.acl_project.AdwaitaCraftLauncher.yml"
manifest_out = runner_temp / "acl-flatpak-manifest.json"

with manifest_in.open("r", encoding="utf-8") as f:
    manifest = yaml.safe_load(f)

env = manifest.setdefault("build-options", {}).setdefault("env", {})
for key in ("CLIENT_ID", "CURSEFORGE_API_KEY"):
    val = os.environ.get(key)
    if val:
        env[key] = val

for module in manifest.get("modules", []):
    new_sources = []
    for src in module.get("sources", []):
        if isinstance(src, dict) and src.get("type") == "dir":
            src = dict(src)
            src["path"] = str(workspace)
            new_sources.append(src)
        else:
            new_sources.append(src)
    module["sources"] = new_sources

with manifest_out.open("w", encoding="utf-8") as f:
    json.dump(manifest, f, indent=2)
