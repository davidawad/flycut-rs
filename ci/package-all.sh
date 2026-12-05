#!/usr/bin/env bash
# Build every release artifact for the current Cargo.toml version on one Linux
# host: Linux tarballs and PKGBUILD, macOS FlyCut-rs.app zips and the Windows
# zip, all into target/dist/v<version>/ with one SHA256SUMS.
#
# Usage: ci/package-all.sh
#
# Starts from an empty dist directory so SHA256SUMS lists only this build.
# Environment overrides: see ci/lib.sh and the per-platform scripts.
set -euo pipefail

# shellcheck source=ci/lib.sh
source "$(dirname "$0")/lib.sh"

case "${1:-}" in
"") ;;
-h | --help)
    sed -n '2,9p' "$0"
    exit 0
    ;;
*)
    echo "package-all: unknown argument: $1" >&2
    exit 2
    ;;
esac

ci="$(cd "$(dirname "$0")" && pwd)"
dist="$(flycut_dist_dir)"
rm -rf "$dist"
export FLYCUT_DIST_DIR="$dist"

"$ci/package-linux.sh"
"$ci/package-macos.sh"
"$ci/package-windows.sh"
"$ci/stage-registry.sh"

echo "package-all: v$(flycut_version) release artifacts:"
(cd "$dist" && sha256sum --check --quiet SHA256SUMS && ls -l)
