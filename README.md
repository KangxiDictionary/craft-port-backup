<div align="center">
    <img src="assets/icons/launcher.svg" width="128" height="128" alt="Adwaita Craft Launcher" />
    <h1>ACL - Adwaita Craft Launcher</h1>
    <p>ACL is a Minecraft launcher built with GTK4, libadwaita, and Relm4, featuring a native GNOME-style interface.</p>
</div>

> **Disclaimer**  
> NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT.

## Building from Source

### 1. Install System Dependencies

Before building this project, make sure your environment meets the following requirements:

- **Rust**: latest stable toolchain (supporting `edition = "2024"`)
- **GTK 4** (`>= 4.22`) and **libadwaita** (`>= 1.9`) development libraries
- **GLib / libxml2 tools**: `glib-compile-resources` and `xmllint` (for compiling embedded icon resources)

> **Note**  
> Because ACL uses newer GTK 4.22 and libadwaita 1.9 APIs, older LTS distributions may not ship sufficiently recent versions in their default repositories.

**Arch Linux:**

```bash
sudo pacman -S --needed base-devel pkgconf gtk4 libadwaita openssl libsecret libxml2
```

**Fedora (44+):**

```bash
sudo dnf install -y gcc pkg-config gtk4-devel libadwaita-devel openssl-devel libsecret-devel libxml2
```

**Ubuntu (26.04+):**

```bash
sudo apt-get update
sudo apt-get install -y build-essential pkg-config libgtk-4-dev libadwaita-1-dev libssl-dev libsecret-1-dev libxml2-utils
```

### 2. Build and Run

Clone the repository:

```bash
git clone https://github.com/acl-project/acl.git
cd acl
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

This project is open source under the GPL-3.0 license. See `/LICENSE` for details.