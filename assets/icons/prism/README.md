# Bundled page icons

The icons in this directory are taken from Prism Launcher's bundled
**Breeze** icon themes (`launcher/resources/breeze_dark/scalable/` and
`launcher/resources/breeze_light/scalable/`), which are part of Prism Launcher
and licensed under the GPL-3.0.

- Project: <https://github.com/PrismLauncher/PrismLauncher>
- License: GPL-3.0 (see the Prism Launcher repository for the full text)

They are shipped inside Craft Port's GResource so the launcher's navigation and
page icons stay legible regardless of the host desktop's icon theme.

Two variants are bundled:

- `craftport-<page>.svg` — the Breeze (White) variant, used with a dark UI;
- `light/craftport-<page>.svg`, registered as `craftport-<page>-light` — the
  Breeze (Black) variant, used with a light UI.

`crates/craftport-gui/src/icons.rs` picks the variant from the current
libadwaita colour scheme. The files were renamed to `craftport-<page>.svg` to
make their purpose obvious from the UI code; no visual changes were made.
