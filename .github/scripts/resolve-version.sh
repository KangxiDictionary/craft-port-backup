#!/usr/bin/env bash
set -euo pipefail

BASE_VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)"
if [[ -z "${BASE_VERSION}" ]]; then
    echo "Failed to read version from Cargo.toml" >&2
    exit 1
fi

if [[ "${GITHUB_REF:-}" == refs/tags/v* ]]; then
    VERSION="${GITHUB_REF_NAME#v}"
    PACKAGE="true"
elif [[ "${GITHUB_EVENT_NAME:-}" == "workflow_dispatch" ]]; then
    if [[ -z "${INPUT_VERSION:-}" || "${INPUT_VERSION}" == "dev" ]]; then
    VERSION="${BASE_VERSION}-dev"
    else
    VERSION="${INPUT_VERSION#v}"
    fi
    PACKAGE="${INPUT_PACKAGE:-true}"
else
    # push to main: warm build caches only
    VERSION="${BASE_VERSION}-dev"
    PACKAGE="false"
fi

SEMVER_REGEX='^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-((0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*)(\.(0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*))*))?(\+([0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*))?$'
if [[ ! "${VERSION}" =~ ${SEMVER_REGEX} ]]; then
    echo "Invalid SemVer version: ${VERSION}" >&2
    exit 1
fi

VERSION_NO_BUILD="${VERSION%%+*}"
RELEASE_BASE_VERSION="${VERSION_NO_BUILD%%-*}"
PRERELEASE="false"
if [[ "${VERSION_NO_BUILD}" == *-* ]]; then
    PRERELEASE="true"
fi

# Validate explicit releases, including prereleases and manual version overrides.
# In-tree packaging files carry the base version; CI adds the prerelease suffix
# using each package format's required syntax.
VALIDATE_VERSION="false"
if [[ "${GITHUB_REF:-}" == refs/tags/v* ]]; then
    VALIDATE_VERSION="true"
elif [[ "${GITHUB_EVENT_NAME:-}" == "workflow_dispatch" && -n "${INPUT_VERSION:-}" && "${INPUT_VERSION}" != "dev" ]]; then
    VALIDATE_VERSION="true"
fi

if [[ "${VALIDATE_VERSION}" == "true" ]]; then
    ERRORS=0

    if [[ "${BASE_VERSION}" != "${RELEASE_BASE_VERSION}" ]]; then
        echo "Version mismatch in Cargo.toml: expected '${RELEASE_BASE_VERSION}', found '${BASE_VERSION}'" >&2
        ERRORS=1
    fi

    SPEC_VERSION="$(sed -n 's/^Version:[[:space:]]*//p' packaging/rpm/craft-port.spec | head -n1 | tr -d '[:space:]')"
    if [[ "${SPEC_VERSION}" != "${RELEASE_BASE_VERSION}" ]]; then
        echo "Version mismatch in packaging/rpm/craft-port.spec: expected '${RELEASE_BASE_VERSION}', found '${SPEC_VERSION}'" >&2
        ERRORS=1
    fi

    PKGBUILD_VERSION="$(sed -n 's/^pkgver=//p' packaging/arch/PKGBUILD | head -n1 | tr -d '[:space:]')"
    if [[ "${PKGBUILD_VERSION}" != "${RELEASE_BASE_VERSION}" ]]; then
        echo "Version mismatch in packaging/arch/PKGBUILD: expected '${RELEASE_BASE_VERSION}', found '${PKGBUILD_VERSION}'" >&2
        ERRORS=1
    fi

    METAINFO_VERSION="$(sed -n 's/.*<release[[:space:]]\+version="\([^"]*\)".*/\1/p' data/io.github.craftportapp.CraftPort.metainfo.xml | head -n1)"
    if [[ "${METAINFO_VERSION}" != "${RELEASE_BASE_VERSION}" ]]; then
        echo "Version mismatch in data/io.github.craftportapp.CraftPort.metainfo.xml: expected '${RELEASE_BASE_VERSION}', found '${METAINFO_VERSION}'" >&2
        ERRORS=1
    fi

    if [[ "${ERRORS}" -ne 0 ]]; then
        echo "Release '${VERSION}' does not match all version files. Set them to base version '${RELEASE_BASE_VERSION}' before releasing." >&2
        exit 1
    fi
fi

if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
{
    echo "version=${VERSION}"
    echo "prerelease=${PRERELEASE}"
    echo "package=${PACKAGE}"
} >> "${GITHUB_OUTPUT}"
else
    echo "version=${VERSION}"
    echo "prerelease=${PRERELEASE}"
    echo "package=${PACKAGE}"
fi
