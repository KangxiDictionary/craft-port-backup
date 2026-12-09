<div align="center">
        <img src="assets/icons/launcher.svg" width="128" height="128" alt="Craft Port" />
        <h1>Craft Port</h1>
        <p>A native GNOME Minecraft launcher built with GTK 4, libadwaita, and Relm4.</p>
        <p>English | <a href="README_zh-CN.md">简体中文</a></p>
        <p>
            <a href="https://github.com/craftportapp/craft-port/releases">
                <img src="https://img.shields.io/github/v/release/craftportapp/craft-port?include_prereleases&style=flat-square" alt="Release" />
            </a>
            <a href="https://github.com/craftportapp/craft-port/actions/workflows/ci.yaml">
                <img src="https://img.shields.io/github/actions/workflow/status/craftportapp/craft-port/ci.yaml?branch=main&style=flat-square&label=CI" alt="CI" />
            </a>
            <a href="LICENSE">
                <img src="https://img.shields.io/github/license/craftportapp/craft-port?style=flat-square" alt="License" />
            </a>
        </p>
</div>

> **Disclaimer**  
> NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT.

## Screenshots

<table>
    <tr>
        <td><img src="docs/screenshots/home-light.png" alt="Home (Light)" /></td>
        <td><img src="docs/screenshots/home-dark.png" alt="Home (Dark)" /></td>
    </tr>
    <tr>
        <td align="center">Home (Light)</td>
        <td align="center">Home (Dark)</td>
    </tr>
    <tr>
        <td><img src="docs/screenshots/download.png" alt="Download Center" /></td>
        <td><img src="docs/screenshots/instances.png" alt="Instances" /></td>
    </tr>
    <tr>
        <td align="center">Download Center (Modrinth &amp; CurseForge)</td>
        <td align="center">Instances</td>
    </tr>
</table>

## Features

- **Native GTK 4 / libadwaita Interface**: Follows GNOME design conventions with automatic light/dark theme support and English / Simplified Chinese localization.
- **Non-Blocking Downloads**: Game versions, mod loaders, mods, modpacks, and Java runtimes are downloaded asynchronously in the **Tasks** view, without blocking progress dialogs.
- **Single-Window Design**: Dialogs are kept minimal and presented strictly in-window via libadwaita dialogs and navigation views, without spawning external top-level popup windows.
- **Wayland and Tiling WM Friendly**: Native GTK 4 Wayland support combined with the single-window design prevents stray floating popups on Wayland and tiling window managers (such as Hyprland, Sway, and Niri).
- **No Plaintext Credentials on Disk**: Microsoft OAuth tokens are stored exclusively in the system keyring (Secret Service) with automatic token refresh. If the keyring is unavailable, Craft Port returns an error rather than falling back to plaintext storage.
- **Mod Loaders & Modpacks**: Supports Vanilla, Fabric, Quilt, Forge, and NeoForge, as well as Modrinth and CurseForge modpack installation.
- **Integrated Download Center**: Browse and install Mods, Modpacks, Resource Packs, and Shaders from Modrinth and CurseForge, with manual download fallback and BMCLAPI mirror support.
- **Built-in Java Management**: Detects local Java installations and downloads Adoptium or Azul Zulu runtimes directly inside the launcher.
- **Isolated Instances**: Per-instance game directories with configurable memory limits, JVM arguments, environment variables, discrete GPU selection, and daily file logging.

## Installation

Download the latest packages from the [GitHub Releases](https://github.com/craftportapp/craft-port/releases) page.

> **Note**  
> Craft Port uses newer GTK 4 (`>= 4.18`) and libadwaita (`>= 1.7`) APIs. If you are on an older LTS Linux distribution, please use **Flatpak** or **AppImage**.

### Flatpak

Works on virtually any Linux distribution with Flatpak installed:

```bash
flatpak install --user craft-port-*.flatpak
flatpak run io.github.craftportapp.CraftPort
```

### AppImage (Portable)

No installation required and compatible across distributions:

```bash
chmod +x craft-port-*.AppImage
./craft-port-*.AppImage
```

### Arch Linux (`.pkg.tar.zst`)

```bash
sudo pacman -U craft-port-*.pkg.tar.zst
```

### Debian / Ubuntu (`.deb`)

Requires Debian 13 (trixie) or newer, or Ubuntu 25.10+ (GTK `>= 4.18`, libadwaita `>= 1.7`):

```bash
sudo apt install ./craft-port_*.deb
```

### Fedora (Copr / `.rpm`)

Requires Fedora 42+ (GTK `>= 4.18`, libadwaita `>= 1.7`).

Install via [Fedora Copr](https://copr.fedorainfracloud.org/coprs/zhenyan121/craft-port/) (recommended):

```bash
sudo dnf copr enable zhenyan121/craft-port
sudo dnf install craft-port
```

Or install the `.rpm` package manually from GitHub Releases:

```bash
sudo dnf install ./craft-port-*.rpm
```

## Building from Source

### 1. Install System Dependencies

Before building this project, make sure your environment meets the following requirements:

- **Rust**: latest stable toolchain (supporting `edition = "2024"`)
- **GTK 4** (`>= 4.18`) and **libadwaita** (`>= 1.7`) development libraries
- **GLib / libxml2 tools**: `glib-compile-resources` and `xmllint` (for compiling embedded icon resources)
- **OpenSSL**: development libraries (for HTTPS/TLS)

> **Note**  
> Craft Port only requires GTK 4.18 and libadwaita 1.7 or newer, so current stable distributions can run the native packages. Older LTS releases may still need Flatpak or AppImage.

**Arch Linux:**

```bash
sudo pacman -S --needed base-devel pkgconf gtk4 libadwaita glib2-devel openssl libxml2
```

**Fedora (44+):**

```bash
sudo dnf install -y gcc pkg-config gtk4-devel libadwaita-devel glib2-devel openssl-devel libxml2
```

**Ubuntu (25.10+):**

```bash
sudo apt-get update
sudo apt-get install -y build-essential pkg-config libgtk-4-dev libadwaita-1-dev libssl-dev libxml2-utils
```

### 2. Build and Run

Clone the repository:

```bash
git clone https://github.com/craftportapp/craft-port.git
cd craft-port
```

Run in development mode:

```bash
cargo run
```

Build the release version:

```bash
cargo build --release
```

### 3. Development and Code Quality

This project uses `pre-commit` to automatically run `cargo fmt` and `cargo clippy` checks before each commit.

Install the pre-commit hooks:

```bash
pre-commit install
```

Run the checks manually:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## License

This project is open source under the GPL-3.0-or-later license. See `/LICENSE` for details.
