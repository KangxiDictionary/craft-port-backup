#!/usr/bin/env bash
set -euo pipefail

ARCH="$(uname -m)"
VERSION="${VERSION:-0.1.0}"
OUTPATH="${OUTPATH:-./dist}"
SHARUN_URL="https://raw.githubusercontent.com/pkgforge-dev/Anylinux-AppImages/refs/heads/main/useful-tools/quick-sharun.sh"

export ICON="/usr/share/icons/hicolor/scalable/apps/io.github.acl_project.AdwaitaCraftLauncher.svg"
export DESKTOP="/usr/share/applications/io.github.acl_project.AdwaitaCraftLauncher.desktop"
export OUTPATH
export OUTNAME="adwaita-craft-launcher-${VERSION}-${ARCH}.AppImage"
export DEPLOY_GTK=1
export GTK_DIR="gtk-4.0"
export DEPLOY_OPENGL=1
export DEPLOY_VULKAN=1

curl -fsSL "$SHARUN_URL" -o ./quick-sharun
chmod +x ./quick-sharun

# Built on a modern distro without begging linuxdeploy for glibc mercy.
./quick-sharun /usr/bin/adwaita-craft-launcher
./quick-sharun --make-appimage
