#!/usr/bin/env bash
# Build the Windows release artifact for the current Cargo.toml version from a
# Linux (or macOS) host with cargo-zigbuild and the x86_64-pc-windows-gnu target.
#
# Usage: ci/package-windows.sh
#
# Writes into target/dist/v<version>/ (FLYCUT_DIST_DIR overrides):
#   flycut-rs-<version>-x86_64-pc-windows-gnu.zip
#   SHA256SUMS   every artifact in the dist directory
#
# The zip holds flycut-rs-<version>-x86_64-pc-windows-gnu/ with flycut-rs.exe,
# LICENSE, README.md, config/defaults.toml and BUILD. The binary is unsigned.
#
# Environment overrides:
#   FLYCUT_DIST_DIR, FLYCUT_TOOLS_DIR, FLYCUT_ALLOW_DIRTY: see ci/lib.sh
set -euo pipefail

# shellcheck source=ci/lib.sh
source "$(dirname "$0")/lib.sh"

readonly TARGET="x86_64-pc-windows-gnu"

case "${1:-}" in
"") ;;
-h | --help)
    sed -n '2,15p' "$0"
    exit 0
    ;;
*)
    echo "package-windows: unknown argument: $1" >&2
    exit 2
    ;;
esac

root="$(flycut_root)"
cd "$root"
version="$(flycut_version)"
source_sha="$(flycut_source_sha)"
dist="$(flycut_dist_dir)"

setup_zigbuild
artifact="$(zigbuild_release "$TARGET")"

name="$BIN-$version-$TARGET"
stage="$root/target/dist-stage/windows"
rm -rf "$stage"
mkdir -p "$stage/$name/config"
install -m755 "$artifact" "$stage/$name/$BIN.exe"
install -m644 LICENSE README.md "$stage/$name/"
install -m644 config/defaults.toml "$stage/$name/config/"
{
    echo "version: $version"
    echo "source: $source_sha"
    echo "target: $TARGET"
    echo "toolchain: $(rustc --version), cargo-zigbuild ${CARGO_ZIGBUILD_VERSION}, zig ${ZIG_VERSION}"
} >"$stage/$name/BUILD"

(cd "$stage" && make_zip "$dist/$name.zip" "$name")

write_sums "$dist"
echo "package-windows: v$version artifacts in $dist"
cat "$dist/SHA256SUMS"
