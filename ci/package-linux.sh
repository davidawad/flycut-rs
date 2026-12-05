#!/usr/bin/env bash
# Build the Linux release artifacts for the current Cargo.toml version from any
# Linux host (GNU tar and readelf required) with cargo-zigbuild. Pinned zig and
# cargo-zigbuild are taken from PATH, or installed into the tool cache on first use.
#
# Usage: ci/package-linux.sh
#
# Writes into target/dist/v<version>/ (FLYCUT_DIST_DIR overrides):
#   flycut-rs-<version>-x86_64-unknown-linux-gnu.tar.gz
#   flycut-rs-<version>-aarch64-unknown-linux-gnu.tar.gz   (glibc 2.17 floor)
#   PKGBUILD        Arch flycut-rs-bin package installing from the tarballs
#   SHA256SUMS      every artifact in the dist directory
#
# Each tarball holds flycut-rs-<version>-<triple>/ with the stripped binary,
# LICENSE, README.md, config/defaults.toml, packaging/systemd and
# packaging/hyprland, plus BUILD (source sha and toolchain).
#
# Environment overrides:
#   FLYCUT_RELEASE_URL  base URL the PKGBUILD downloads tarballs from
#                       (default https://github.com/davidawad/flycut-rs/releases/download/v<version>)
#   FLYCUT_DIST_DIR, FLYCUT_TOOLS_DIR, FLYCUT_ALLOW_DIRTY: see ci/lib.sh
set -euo pipefail

# shellcheck source=ci/lib.sh
source "$(dirname "$0")/lib.sh"

# Zig target triples; a .2.17 suffix pins the glibc floor for older hosts.
readonly TARGETS=(
    "x86_64-unknown-linux-gnu"
    "aarch64-unknown-linux-gnu.2.17"
)

case "${1:-}" in
"") ;;
-h | --help)
    sed -n '2,21p' "$0"
    exit 0
    ;;
*)
    echo "package-linux: unknown argument: $1" >&2
    exit 2
    ;;
esac

root="$(flycut_root)"
cd "$root"
version="$(flycut_version)"
source_sha="$(flycut_source_sha)"
dist="$(flycut_dist_dir)"
release_url="${FLYCUT_RELEASE_URL:-https://github.com/davidawad/flycut-rs/releases/download/v${version}}"

setup_zigbuild

stage="$root/target/dist-stage/linux"
mtime="@$(git log -1 --format=%ct)"
mapfile -t built < <(zigbuild_release "${TARGETS[@]}")
[[ ${#built[@]} -eq ${#TARGETS[@]} ]] || die "expected ${#TARGETS[@]} artifacts, got ${#built[@]}"
for i in "${!TARGETS[@]}"; do
    target="${TARGETS[$i]}"
    triple="${target%%.*}"
    name="$BIN-$version-$triple"
    artifact="${built[$i]}"
    check_linux_binary "$artifact"

    rm -rf "${stage:?}/$name"
    mkdir -p "$stage/$name/packaging" "$stage/$name/config"
    install -m755 "$artifact" "$stage/$name/$BIN"
    install -m644 LICENSE README.md "$stage/$name/"
    install -m644 config/defaults.toml "$stage/$name/config/"
    cp -R packaging/systemd packaging/hyprland "$stage/$name/packaging/"
    {
        echo "version: $version"
        echo "source: $source_sha"
        echo "target: $target"
        echo "toolchain: $(rustc --version), cargo-zigbuild ${CARGO_ZIGBUILD_VERSION}, zig ${ZIG_VERSION}"
    } >"$stage/$name/BUILD"

    tar -C "$stage" --owner=0 --group=0 --numeric-owner --sort=name \
        --mode=go-w,a-s --mtime="$mtime" -czf "$dist/$name.tar.gz" "$name"
    case "$triple" in
    x86_64-*) sha_x86_64="$(sha256_file "$dist/$name.tar.gz")" ;;
    aarch64-*) sha_aarch64="$(sha256_file "$dist/$name.tar.gz")" ;;
    esac
done

sed -e "s|@VERSION@|$version|" \
    -e "s|@BASE_URL@|$release_url|" \
    -e "s|@SHA256_X86_64@|$sha_x86_64|" \
    -e "s|@SHA256_AARCH64@|$sha_aarch64|" \
    packaging/arch/bin/PKGBUILD.in >"$dist/PKGBUILD"

write_sums "$dist"
echo "package-linux: v$version artifacts in $dist"
cat "$dist/SHA256SUMS"
