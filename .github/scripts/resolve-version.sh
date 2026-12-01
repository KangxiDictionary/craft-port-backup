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
PRERELEASE="false"
if [[ "${VERSION_NO_BUILD}" == *-* ]]; then
    PRERELEASE="true"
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