#!/usr/bin/env bash
set -euo pipefail

ARCH="$(uname -m)"
ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "${ROOT_DIR}/Cargo.toml" | head -n1)}"
if [[ -z "${VERSION}" ]]; then
    echo "Failed to read version from Cargo.toml" >&2
    exit 1
fi
OUTPATH="${OUTPATH:-./dist}"
SHARUN_URL="https://raw.githubusercontent.com/pkgforge-dev/Anylinux-AppImages/eeb417b520bc3439d3a18026ed18ffdb81f30c2d/useful-tools/quick-sharun.sh"

export ICON="/usr/share/icons/hicolor/scalable/apps/io.github.craftportapp.CraftPort.svg"
export DESKTOP="/usr/share/applications/io.github.craftportapp.CraftPort.desktop"
export OUTPATH
export OUTNAME="craft-port-${VERSION}-${ARCH}.AppImage"
export DEPLOY_GTK=1
export GTK_DIR="gtk-4.0"
export DEPLOY_OPENGL=1
export DEPLOY_VULKAN=1

curl -fsSL "$SHARUN_URL" -o ./quick-sharun
chmod +x ./quick-sharun

# Built on a modern distro without begging linuxdeploy for glibc mercy.
./quick-sharun /usr/bin/craft-port
./quick-sharun --make-appimage
