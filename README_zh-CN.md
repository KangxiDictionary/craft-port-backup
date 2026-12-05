<div align="center">
    <img src="assets/icons/launcher.svg" width="128" height="128" alt="Adwaita Craft Launcher" />
    <h1>ACL - Adwaita Craft Launcher</h1>
    <p>基于 GTK 4、libadwaita 和 Relm4 构建的原生 GNOME 风格 Minecraft 启动器。</p>
    <p><a href="README.md">English</a> | 简体中文</p>
    <p>
        <a href="https://github.com/acl-project/acl/releases">
            <img src="https://img.shields.io/github/v/release/acl-project/acl?include_prereleases&style=flat-square" alt="Release" />
        </a>
        <a href="https://github.com/acl-project/acl/actions/workflows/ci.yaml">
            <img src="https://img.shields.io/github/actions/workflow/status/acl-project/acl/ci.yaml?branch=main&style=flat-square&label=CI" alt="CI" />
        </a>
        <a href="LICENSE">
            <img src="https://img.shields.io/github/license/acl-project/acl?style=flat-square" alt="License" />
        </a>
    </p>
</div>

> **免责声明**  
> 本项目并非官方 Minecraft 产品，未获得 Mojang 或 Microsoft 的批准，亦与其无任何关联。

## 界面预览

<table>
    <tr>
        <td><img src="docs/screenshots/home-light.png" alt="主页（浅色）" /></td>
        <td><img src="docs/screenshots/home-dark.png" alt="主页（深色）" /></td>
    </tr>
    <tr>
        <td align="center">主页（浅色）</td>
        <td align="center">主页（深色）</td>
    </tr>
    <tr>
        <td><img src="docs/screenshots/download.png" alt="下载中心" /></td>
        <td><img src="docs/screenshots/instances.png" alt="实例管理" /></td>
    </tr>
    <tr>
        <td align="center">下载中心（Modrinth &amp; CurseForge）</td>
        <td align="center">多实例管理</td>
    </tr>
</table>

## 特性

- **原生 GTK 4 / libadwaita 界面**：遵循 GNOME 桌面设计规范，支持自动跟随系统浅色/深色主题，内置简体中文与英文界面。
- **非阻塞下载**：游戏版本、模组加载器、模组、整合包及 Java 运行时均在**任务**视图中异步下载，不弹出阻塞式进度对话框。
- **单窗口设计**：对话框克制且严格在主窗口内部呈现（基于 libadwaita 应用内对话框与导航视图），不在应用外部创建独立顶层弹窗。
- **良好的 Wayland 与平铺窗口管理器兼容性**：原生 GTK 4 Wayland 支持结合单窗口设计，避免在 Wayland 及 Hyprland、Sway、Niri 等平铺窗口管理器中产生多余的浮动窗口。
- **凭据不以明文落盘**：微软 OAuth 令牌仅存储于系统密钥环（Secret Service）并支持自动刷新；当系统密钥环不可用时直接返回错误，不会降级为明文文件存储。
- **模组加载器与整合包**：支持 Vanilla、Fabric、Quilt、Forge、NeoForge，以及 Modrinth 和 CurseForge 整合包安装。
- **内置下载中心**：支持从 Modrinth 和 CurseForge 浏览并下载模组、整合包、资源包与光影，提供手动下载兜底及 BMCLAPI 镜像支持。
- **内置 Java 管理**：支持自动检测本地 Java 环境，并可在启动器内直接下载 Adoptium 与 Azul Zulu 运行时。
- **实例隔离**：每个实例拥有独立的游戏目录，支持单独配置内存上限、JVM 参数、环境变量、独立显卡选项及按日轮转的文件日志。


## 安装方式

请从 [GitHub Releases](https://github.com/acl-project/acl/releases) 页面下载最新安装包。

> **注意**  
> ACL 使用了较新的 GTK 4（`>= 4.22`）和 libadwaita（`>= 1.9`）API。如果你使用的是较旧的 LTS 发行版，请优先选择 **Flatpak** 或 **AppImage**。

### Flatpak

适用于绝大多数已安装 Flatpak 的 Linux 发行版：

```bash
flatpak install --user adwaita-craft-launcher-*.flatpak
flatpak run io.github.acl_project.AdwaitaCraftLauncher
```

### AppImage（便携版）

无需安装，下载即可跨发行版运行：

```bash
chmod +x adwaita-craft-launcher-*.AppImage
./adwaita-craft-launcher-*.AppImage
```

### Arch Linux（`.pkg.tar.zst`）

```bash
sudo pacman -U adwaita-craft-launcher-*.pkg.tar.zst
```

### Debian / Ubuntu（`.deb`）

需要 Ubuntu 26.04+ 或 Debian Testing/Sid（GTK `>= 4.22`，libadwaita `>= 1.9`）：

```bash
sudo apt install ./adwaita-craft-launcher_*.deb
```

### Fedora（Copr / `.rpm`）

需要 Fedora 44+（GTK `>= 4.22`，libadwaita `>= 1.9`）。

通过 [Fedora Copr](https://copr.fedorainfracloud.org/coprs/zhenyan121/adwaita-craft-launcher/) 安装（推荐）：

```bash
sudo dnf copr enable zhenyan121/adwaita-craft-launcher
sudo dnf install adwaita-craft-launcher
```

或从 GitHub Releases 手动下载 `.rpm` 安装：

```bash
sudo dnf install ./adwaita-craft-launcher-*.rpm
```

## 从源码构建

### 1. 安装系统依赖

构建前请确保环境满足以下要求：

- **Rust**：最新稳定版工具链（支持 `edition = "2024"`）
- **GTK 4**（`>= 4.22`）与 **libadwaita**（`>= 1.9`）开发库
- **GLib / libxml2 工具**：`glib-compile-resources` 与 `xmllint`（用于编译内嵌图标资源）
- **OpenSSL**：开发库（用于 HTTPS/TLS）

> **注意**  
> 由于 ACL 使用了较新的 GTK 4.22 和 libadwaita 1.9 API，较旧的 LTS 发行版默认软件源可能未提供足够新的版本。

**Arch Linux：**

```bash
sudo pacman -S --needed base-devel pkgconf gtk4 libadwaita glib2-devel openssl libxml2
```

**Fedora (44+)：**

```bash
sudo dnf install -y gcc pkg-config gtk4-devel libadwaita-devel glib2-devel openssl-devel libxml2
```

**Ubuntu (26.04+)：**

```bash
sudo apt-get update
sudo apt-get install -y build-essential pkg-config libgtk-4-dev libadwaita-1-dev libssl-dev libxml2-utils
```

### 2. 编译与运行

克隆仓库：

```bash
git clone https://github.com/acl-project/acl.git
cd acl
```

开发模式运行：

```bash
cargo run
```

编译 Release 版本：

```bash
cargo build --release
```

### 3. 开发与代码规范

本项目使用 `pre-commit` 在提交前自动运行 `cargo fmt` 和 `cargo clippy` 检查。

安装 pre-commit 钩子：

```bash
pre-commit install
```

手动运行检查：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## 开源协议

本项目基于 GPL-3.0-or-later 协议开源，详情请参阅 LICENSE。
