#!/usr/bin/env bash
set -euo pipefail

# Render local registry metadata from a completed package-all distribution.
# This script has no upload or registry-client commands.
source "$(dirname "$0")/lib.sh"

root="$(flycut_root)"
cd "$root"
version="$(flycut_version)"
dist="${FLYCUT_DIST_DIR:-$(flycut_dist_dir)}"
registry="$dist/registry"

require_artifact() {
    [[ -f "$dist/$1" ]] || die "missing release artifact: $dist/$1; run ci/package-all.sh first"
}

mac_arm="FlyCut-rs-$version-aarch64-apple-darwin.zip"
mac_intel="FlyCut-rs-$version-x86_64-apple-darwin.zip"
windows="flycut-rs-$version-x86_64-pc-windows-gnu.zip"
linux_x86_64="flycut-rs-$version-x86_64-unknown-linux-gnu.tar.gz"
linux_aarch64="flycut-rs-$version-aarch64-unknown-linux-gnu.tar.gz"
for artifact in "$mac_arm" "$mac_intel" "$windows" "$linux_x86_64" "$linux_aarch64" PKGBUILD; do
    require_artifact "$artifact"
done

mkdir -p "$registry/homebrew/Casks" "$registry/homebrew/Formula" "$registry/arch" "$registry/scoop"
sed \
    -e "s/@VERSION@/$version/g" \
    -e "s/@SHA256_AARCH64@/$(sha256_file "$dist/$mac_arm")/g" \
    -e "s/@SHA256_X86_64@/$(sha256_file "$dist/$mac_intel")/g" \
    packaging/homebrew/flycut-rs.rb.in >"$registry/homebrew/Casks/flycut-rs.rb"
sed \
    -e "s/@VERSION@/$version/g" \
    -e "s/@SHA256_LINUX_X86_64@/$(sha256_file "$dist/$linux_x86_64")/g" \
    -e "s/@SHA256_LINUX_AARCH64@/$(sha256_file "$dist/$linux_aarch64")/g" \
    packaging/homebrew/flycut-rs-linux.rb.in >"$registry/homebrew/Formula/flycut-rs-linux.rb"
sed \
    -e "s/@VERSION@/$version/g" \
    -e "s/@SHA256_X86_64@/$(sha256_file "$dist/$windows")/g" \
    packaging/windows/flycut-rs.json.in >"$registry/scoop/flycut-rs.json"
cp packaging/arch/PKGBUILD "$registry/arch/PKGBUILD.source"
cp "$dist/PKGBUILD" "$registry/arch/PKGBUILD"
cp packaging/release-registry.json "$registry/registry.json"

echo "stage-registry: prepared local package metadata under $registry (not published)"
