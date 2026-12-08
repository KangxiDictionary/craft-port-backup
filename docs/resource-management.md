<!--
SPDX-FileCopyrightText: 2026 The Craft Port Authors
SPDX-License-Identifier: GPL-3.0-or-later
-->

# Resource Management: Download, Manage, Update

This document describes the design for the resource-management subsystem (mods,
resource packs, shaders, modpacks) and how it maps to the code base. It is a
port of the ideas implemented by Prism Launcher, adapted to Craft Port's Rust
architecture and to the GNOME Human Interface Guidelines.

## Goals

1. A resource can be **selected** (browse, search, filter, multi-select),
   **reviewed** (with dependency resolution), **installed**, **managed**
   (enable, disable, delete, re-install, change version) and **updated**
   without leaving the launcher.
2. Every installed resource keeps **provenance metadata** on disk, so update
   checks, dependency deduplication, and offline re-verification are possible.
3. Downloads are **streamed, verified, atomic and resumable-by-retry**, with a
   single code path for every resource type.
4. All pages follow the GNOME HIG: in-window navigation, no stray popups,
   `AdwPreferencesPage` for settings-like content, destructive actions marked
   as such, and progress reported in the Tasks view.

## Layer model

```
┌──────────────────────────────────────────────────────────────┐
│ UI (craftport-gui)                                           │
│  BrowserPage    multi-select catalogue + filters             │
│  ReviewPage     cart + target + dependency confirmation      │
│  ModsPage       installed resources + update entry           │
│  UpdatePage     update candidates + changelog                │
└───────────────────────────┬──────────────────────────────────┘
                            │ (no HTTP nor FS knowledge)
┌───────────────────────────▼──────────────────────────────────┐
│ Engine (craftport-minecraft)                                 │
│  catalog      provider dispatch: search/versions/project     │
│  dependencies recursive REQUIRED-dependency resolver         │
│  update       update candidates from installed metadata      │
│  metadata     on-disk provenance (.index/<slug>.json)        │
│  installed    scan/attach/orphan cleanup, enabled state      │
│  hash         sha1/sha256/sha512/md5/murmur2                 │
│  download     streamed + verified + atomic                   │
└───────────────────────────┬──────────────────────────────────┘
                            │
┌───────────────────────────▼──────────────────────────────────┐
│ Platform APIs (modrinth.rs / curseforge.rs)                  │
└──────────────────────────────────────────────────────────────┘
```

The UI never speaks to Modrinth or CurseForge directly; every operation goes
through `catalog`, which is the only place that switches on `ProjectHost`.

## Provenance metadata

Stored next to the resource files, mirroring Prism Launcher's `.index` layout:

```
<version dir>/mods/.index/<slug>.json
<version dir>/resourcepacks/.index/<slug>.json
<version dir>/shaderpacks/.index/<slug>.json
```

`slug` is `{sanitized name}-{project id}`, so renaming a project upstream does
not orphan its metadata. `filename` inside the metadata always reflects the real
file name on disk (including the `.disabled` suffix), which is what the
installed-resource scanner uses to associate files with metadata.

```jsonc
{
  "format_version": 1,
  "slug": "sodium-aAN8mvZF",
  "name": "Sodium",
  "filename": "sodium-fabric-0.5.11.jar",
  "provider": "modrinth",
  "project_id": "AAN8mvZF",
  "version_id": "hvqBIM5n",
  "file_id": null,
  "version_number": "0.5.11+mc1.20.1",
  "release_type": "release",
  "loaders": ["fabric"],
  "game_versions": ["1.20.1"],
  "dependencies": [
    { "host": "modrinth", "project_id": "P7dR8mSH", "version_id": null,
      "dependency_type": "required" }
  ],
  "file": { "url": "https://cdn.modrinth.com/...", "filename": "...",
            "size": 123, "sha1": "...", "sha512": "..." },
  "installed_at": "2026-12-07T08:00:00Z"
}
```

Rules:

* Writes are atomic (`craftport_common::fs::write_atomic`).
* Unknown fields are rejected, missing optional fields default, so old
  metadata stays readable when new fields are added.
* Metadata without a matching file is an **orphan** and is cleaned up on scan.
* A file without metadata is `NoMetadata`: it is still manageable, but cannot
  take part in update checks or dependency deduplication until the user runs
  "identify" (hash lookup).

## Dependency resolution

Port of Prism Launcher's `GetModDependenciesTask`, with an iterative work list
instead of recursion:

* Only `DependencyType::Required` edges are followed (`Optional` is shown in the
  UI but never auto-installed; `Incompatible` is surfaced as a warning).
* Each node is deduplicated against, in order: the current work list, the user's
  selection, already installed metadata (`project_id`), and the resolved set.
  This also breaks cycles.
* Depth is capped (`MAX_DEPENDENCY_DEPTH = 20`); deeper nodes are dropped with a
  warning instead of failing the whole operation.
* Quilt instances substitute the Quilt-specific builds of Fabric API and Kotlin
  Libraries, exactly like Prism Launcher does.
* A dependency that cannot be resolved becomes a warning; it never aborts the
  install.

The resolver is generic over a `Catalog` trait so it can be unit tested with an
in-memory catalogue and no network.

## Update checks

| Provider   | Strategy |
|------------|----------|
| Modrinth   | `POST /v2/version_files/update` with the hash of every installed file (sha512 preferred, sha1 fallback) plus instance game version and loaders. |
| CurseForge | `GET /v1/mods/{id}/files?gameVersion=…&modLoaderType=…` per installed project, then pick the newest file honouring the release-type preference. |

A candidate is produced when the remote file differs from the installed one.
`ResourceUpdateDialog` becomes a navigation page (`UpdatePage`) listing
candidates with their changelog, a per-item switch, and an "Update selected"
action that reuses the same install task as the download flow.

## Download pipeline

```
url ──▶ mirror rewrite ──▶ GET (retry ×3, skip 404) ──▶ stream to <file>.part
                                                        │
                              hash while streaming ◀────┘
                                    │
                     mismatch ──────┴──▶ delete .part, report error
                                    │
                        atomic rename ◀── match
```

* One implementation in `craftport-minecraft::download`; the previous
  buffer-the-whole-body behaviour is removed.
* Checksums: `sha1`, `sha512`, `md5`. CurseForge files whose `downloadUrl` is
  absent cannot be fetched automatically and are reported as "manual download"
  (the existing `manual` module already handles the browser hand-off).
* Concurrency is bounded by `max_concurrent_downloads`; large files use the
  HTTP/1.1 bulk client, small ones the HTTP/2 client.

## GNOME HIG page design

### Download Centre → Mods

`AdwNavigationSplitView` (already present) with:

* `GtkSearchEntry` + host `AdwToggleGroup` + **Minecraft version**, loader and
  **"install for instance"** drop-downs in an `AdwClamp` toolbar-ish row. The
  instance selector drives the "installed" badges and preselects the target on
  the review page. Filters are "sticky" per resource type.
* `GtkListView` rows: icon, title, author, description, category tags, download
  count, and an `installed` badge when the resource is already present in the
  bound instance.
* A `GtkCheckButton` per row for multi-select; pointer and keyboard activation
  toggle the checkbox in place instead of rebuilding the list, so the scroll
  position survives. When the selection is non-empty a **bottom action bar**
  (`GtkActionBar`) appears with "Review" — HIG prefers a contextual action bar
  over a modal.
* Pagination is replaced by incremental "Load more" appended on scroll
  (`GtkListView` + `GioListStore`), as infinite pagination with page numbers is
  not idiomatic on GNOME.

### Review page

An in-window `AdwNavigationPage` (not a dialog) pushed on the installer stack:

1. **Target** — `AdwComboRow` for instance / custom folder.
2. **Items** — one `AdwActionRow` per selected resource, subtitle showing the
   chosen version, provider, and required-by chain; a "change version" suffix
   button opens the version chooser page.
3. **Dependencies** — a dedicated group listing resolved dependencies with the
   same affordances; unresolved ones show a warning-styled row.
4. **Footer** — `AdwPreferencesPage`-style summary and a suggested-action
   button "Install N items".

### Instance → Mods

* Header gains "Download Mods" (opens the browser bound to this instance, so the
  MC version and loader filters are pre-set and the install target is fixed) and
  "Check for Updates".
* Rows show version, provider, loader, and the number of mods that depend on
  them (`Required by`), plus the existing enable switch and delete button.
* Rows without metadata show an "Identify" affordance (hash lookup).

### Update page

* `AdwPreferencesPage` with one `AdwExpanderRow` per update: name, old → new
  version, changelog body, and a switch to include it.
* Unavailable (blocked by the author) resources are listed in a separate group
  with an "Open download page" action.

## Phasing

1. **Engine** (landed) — `hash` (sha1/sha256/sha512/md5 + CurseForge murmur2),
   `metadata`, `installed` (`craftport-core::resources`), `dependencies`,
   `update`, streamed `download`, `catalog`. Covered by hermetic unit tests.
2. **Browse & review UI** (landed) — Minecraft version filter, multi-select with
   contextual action bar, installed badges, `ReviewPage` with dependency
   resolution and batch install (`spawn_resource_install`).
3. **Manage UI** (landed) — "Download Mods" and "Updates" header actions on the
   instance's mods page; rows show version and provider from the provenance
   metadata; `UpdatePage` lists available updates with a per-item switch and
   installs the selection through the same batch install task.

Known follow-ups:

* **Changelogs** are not fetched for update candidates yet: that would double
  the number of API requests per check. The page shows the version transition.
* **Disabled resources** become enabled when updated; the replacement file is
  written under its canonical name. Preserving the `.disabled` suffix is a
  small follow-up in `spawn_resource_install`.
* **Identify** for resources without metadata (hash lookup via
  `POST /version_files` for Modrinth and `POST /v1/fingerprints` for
  CurseForge) is not implemented; such resources are listed but skipped by the
  update check.
* Download verification uses SHA-1, which both platforms publish for every
  file. SHA-512/MD5/Murmur2 are available in `craftport_common::hash` and are
  recorded in the metadata, but the download pipeline does not fail over to
  them when a file has no SHA-1.

## Verification

The GUI crate needs GTK >= 4.22, libadwaita >= 1.9 and OpenSSL development
files. With those installed the whole workspace is checked with:

```bash
cargo fmt --all -- --check
cargo xtask i18n --check          # or: cargo run -p xtask -- i18n --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Open questions

* Drop `AssetConfigPage` in favour of `ReviewPage`, or keep the single-item flow
  as a shortcut? Current plan: `ReviewPage` handles 1..N, `AssetConfigPage` is
  removed to avoid two implementations of the same target/version logic.
* Should "identify" (fingerprint lookup) be part of phase 2 or a follow-up? The
  hash primitives land in phase 1 either way.
