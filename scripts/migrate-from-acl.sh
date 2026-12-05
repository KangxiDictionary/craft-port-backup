#!/usr/bin/env sh
# SPDX-FileCopyrightText: 2026 The Craft Port Authors
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Migrate user data from Adwaita Craft Launcher (ACL) to Craft Port.
# Supports both native (XDG) and Flatpak installations.

set -eu

DRY_RUN=0
COPY_MODE=0

usage() {
    cat <<'EOF'
Usage: migrate-from-acl.sh [OPTIONS]

Migrate data from Adwaita Craft Launcher to Craft Port (native & Flatpak).

Options:
  -n, --dry-run   Preview actions without modifying any files
  -c, --copy      Copy data instead of moving (keeps old data intact)
  -h, --help      Show this help message
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        -n|--dry-run) DRY_RUN=1 ;;
        -c|--copy)    COPY_MODE=1 ;;
        -h|--help)    usage; exit 0 ;;
        *)
            printf 'Unknown option: %s\n' "$1" >&2
            usage >&2
            exit 1
            ;;
    esac
    shift
done

info() { printf '[INFO] %s\n' "$*"; }
warn() { printf '[WARN] %s\n' "$*" >&2; }

run_cmd() {
    if [ "$DRY_RUN" -eq 1 ]; then
        printf '[DRY-RUN]'
        for arg in "$@"; do
            printf ' %s' "$arg"
        done
        printf '\n'
    else
        "$@"
    fi
}

transfer_entry() {
    src="$1"
    dst="$2"
    if [ "$COPY_MODE" -eq 1 ]; then
        run_cmd cp -a -- "$src" "$dst"
    else
        run_cmd mv -- "$src" "$dst"
    fi
}

# Literal string replacement without regex pitfalls (handles dots/slashes safely).
replace_path_in_file() {
    target_file="$1"
    old_prefix="$2"
    new_prefix="$3"

    if [ "$DRY_RUN" -eq 1 ]; then
        printf '[DRY-RUN] rewrite paths in %s: %s -> %s\n' \
            "$target_file" "$old_prefix" "$new_prefix"
        return 0
    fi

    [ -f "$target_file" ] || return 0
    tmp_file="${target_file}.migrate.tmp"

    OLD_STR="$old_prefix" NEW_STR="$new_prefix" awk '
    BEGIN {
        old = ENVIRON["OLD_STR"]
        new = ENVIRON["NEW_STR"]
        old_len = length(old)
    }
    {
        if (old_len == 0) {
            print
            next
        }
        out = ""
        rest = $0
        while ((pos = index(rest, old)) > 0) {
            out = out substr(rest, 1, pos - 1) new
            rest = substr(rest, pos + old_len)
        }
        print out rest
    }' "$target_file" > "$tmp_file"
    mv -- "$tmp_file" "$target_file"
}

check_not_running() {
    if command -v pgrep >/dev/null 2>&1; then
        if pgrep -x adwaita-craft-launcher >/dev/null 2>&1 || pgrep -x craft-port >/dev/null 2>&1; then
            warn "Please close Adwaita Craft Launcher / Craft Port before running this script."
            exit 1
        fi
    fi
}

migrate_profile() {
    label="$1"
    old_cfg="$2"
    new_cfg="$3"
    old_data="$4"
    new_data="$5"
    old_cache="$6"

    info "=== Checking ${label} ==="

    if [ ! -d "$old_cfg" ] && [ ! -d "$old_data" ]; then
        info "${label}: no legacy data found, skipping."
        return 0
    fi

    # Guard against overwriting an existing Craft Port installation.
    for existing in \
        "$new_cfg/config.toml" \
        "$new_cfg/instances.toml" \
        "$new_data/versions" \
        "$new_data/assets" \
        "$new_data/libraries" \
        "$new_data/runtimes"
    do
        if [ -e "$existing" ]; then
            warn "${label}: destination already exists (${existing}), skipping to avoid overwriting."
            return 0
        fi
    done

    run_cmd mkdir -p -- "$new_cfg" "$new_data"
    run_cmd chmod 700 -- "$new_cfg"

    # 1. Config: migrate config.toml and instances.toml, skip accounts.toml
    if [ -f "$old_cfg/config.toml" ]; then
        info "${label}: migrating config.toml"
        transfer_entry "$old_cfg/config.toml" "$new_cfg/config.toml"
        replace_path_in_file "$new_cfg/config.toml" "$old_data" "$new_data"
    fi

    if [ -f "$old_cfg/instances.toml" ]; then
        info "${label}: migrating instances.toml"
        transfer_entry "$old_cfg/instances.toml" "$new_cfg/instances.toml"
    fi

    if [ -f "$old_cfg/accounts.toml" ]; then
        warn "${label}: skipping accounts.toml (keyring service changed; please sign in again in Craft Port)."
    fi

    # 2. Data directories (instances live under versions/)
    for sub in versions assets libraries runtimes instances; do
        if [ -d "$old_data/$sub" ]; then
            info "${label}: migrating data/${sub}"
            transfer_entry "$old_data/$sub" "$new_data/$sub"
        fi
    done

    # 3. Rename aclcfg.toml -> craftport.toml in each instance under versions/ & fix managed Java paths
    scan_versions="$new_data/versions"
    if [ "$DRY_RUN" -eq 1 ]; then
        scan_versions="$old_data/versions"
    fi

    if [ -d "$scan_versions" ]; then
        for inst_dir in "$scan_versions"/*; do
            [ -d "$inst_dir" ] || continue
            inst_name="$(basename -- "$inst_dir")"
            old_inst_cfg="$inst_dir/aclcfg.toml"
            new_inst_cfg="$new_data/versions/$inst_name/craftport.toml"

            if [ -f "$old_inst_cfg" ]; then
                if [ "$DRY_RUN" -eq 0 ] && [ -e "$new_inst_cfg" ]; then
                    warn "${label}: instance '${inst_name}' already has craftport.toml, skipping rename."
                    continue
                fi
                info "${label}: renaming instance '${inst_name}' aclcfg.toml -> craftport.toml"
                if [ "$DRY_RUN" -eq 1 ]; then
                    printf '[DRY-RUN] mv -- %s %s\n' \
                        "$new_data/versions/$inst_name/aclcfg.toml" "$new_inst_cfg"
                else
                    mv -- "$old_inst_cfg" "$new_inst_cfg"
                fi
                replace_path_in_file "$new_inst_cfg" "$old_data" "$new_data"
            fi
        done
    fi

    # 4. Delete legacy launcher logs & cache (only in move mode)
    if [ "$COPY_MODE" -eq 0 ]; then
        if [ -d "$old_data/logs" ]; then
            info "${label}: removing legacy launcher logs"
            run_cmd rm -rf -- "$old_data/logs"
        fi
        if [ -d "$old_cache" ]; then
            info "${label}: removing legacy cache"
            run_cmd rm -rf -- "$old_cache"
        fi

        # Clean up now-empty legacy directories (keeps accounts.toml if present)
        for dir in "$old_data" "$old_cfg"; do
            if [ -d "$dir" ]; then
                if [ "$DRY_RUN" -eq 1 ]; then
                    printf '[DRY-RUN] rmdir -- %s (if empty)\n' "$dir"
                else
                    rmdir -- "$dir" 2>/dev/null || true
                fi
            fi
        done
    fi

    info "${label}: migration completed."
}

main() {
    check_not_running

    xdg_cfg="${XDG_CONFIG_HOME:-$HOME/.config}"
    xdg_data="${XDG_DATA_HOME:-$HOME/.local/share}"
    xdg_cache="${XDG_CACHE_HOME:-$HOME/.cache}"

    # Native (RPM / deb / Arch / AppImage / cargo run)
    migrate_profile \
        "Native" \
        "$xdg_cfg/adwaita-craft-launcher" \
        "$xdg_cfg/craft-port" \
        "$xdg_data/adwaita-craft-launcher" \
        "$xdg_data/craft-port" \
        "$xdg_cache/adwaita-craft-launcher"

    # Flatpak
    fp_old="$HOME/.var/app/io.github.acl_project.AdwaitaCraftLauncher"
    fp_new="$HOME/.var/app/io.github.craftportapp.CraftPort"
    migrate_profile \
        "Flatpak" \
        "$fp_old/config/adwaita-craft-launcher" \
        "$fp_new/config/craft-port" \
        "$fp_old/data/adwaita-craft-launcher" \
        "$fp_new/data/craft-port" \
        "$fp_old/cache/adwaita-craft-launcher"

    info "Done. Please launch Craft Port and sign in to your account again."
}

main