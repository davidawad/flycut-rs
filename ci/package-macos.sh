#!/usr/bin/env bash
# Build the macOS release artifacts for the current Cargo.toml version. On a
# Linux it cross-builds with cargo-zigbuild; on macOS it
# uses the native Xcode toolchain. Either way the result is the same bundle.
#
# Usage: ci/package-macos.sh [<triple>...]
#
#   <triple>  aarch64-apple-darwin and/or x86_64-apple-darwin (default: both)
#
# Writes into target/dist/v<version>/ (FLYCUT_DIST_DIR overrides):
#   FlyCut-rs-<version>-<triple>.zip   FlyCut-rs.app (LSUIElement agent app)
#   SHA256SUMS                         every artifact in the dist directory
#
# FlyCut-rs.app/Contents holds Info.plist (from packaging/macos/Info.plist.in),
# MacOS/FlyCut-rs (launcher that execs `flycut-rs daemon`), MacOS/flycut-rs and
# Resources/{LICENSE,README.md,defaults.toml,BUILD}.
#
# Signing is ad-hoc only (no Developer ID, no notarization): `codesign` on a
# macOS host or `rcodesign` on Linux when installed. Without either, the
# aarch64 binary still carries the linker's ad-hoc signature, which is enough
# to run. See docs/release.md for first-launch quarantine steps.
#
# Environment overrides:
#   SDKROOT  macOS SDK for Linux cross-builds that link Apple frameworks
#            (the current binary links only libSystem, which zig provides)
#   FLYCUT_DIST_DIR, FLYCUT_TOOLS_DIR, FLYCUT_ALLOW_DIRTY: see ci/lib.sh
set -euo pipefail

# shellcheck source=ci/lib.sh
source "$(dirname "$0")/lib.sh"

readonly APP="FlyCut-rs"
# Matches LSMinimumSystemVersion in packaging/macos/Info.plist.in.
export MACOSX_DEPLOYMENT_TARGET="11.0"

targets=()
for arg in "$@"; do
    case "$arg" in
    aarch64-apple-darwin | x86_64-apple-darwin) targets+=("$arg") ;;
    -h | --help)
        sed -n '2,26p' "$0"
        exit 0
        ;;
    *)
        echo "package-macos: unknown argument: $arg" >&2
        exit 2
        ;;
    esac
done
[[ ${#targets[@]} -gt 0 ]] || targets=(aarch64-apple-darwin x86_64-apple-darwin)

root="$(flycut_root)"
cd "$root"
version="$(flycut_version)"
source_sha="$(flycut_source_sha)"
dist="$(flycut_dist_dir)"

native=0
if [[ "$(uname -s)" == Darwin ]]; then
    native=1
else
    setup_zigbuild
fi

build() {
    local target="$1"
    if [[ "$native" == 1 ]]; then
        rustup target add "$target" >/dev/null
        CARGO_PROFILE_RELEASE_STRIP=symbols \
            cargo build --release --locked --bin "$BIN" --target "$target" >&2
        echo "$root/target/$target/release/$BIN"
    else
        zigbuild_release "$target"
    fi
}

adhoc_sign() {
    local bundle="$1"
    if command -v codesign >/dev/null; then
        codesign --force --sign - "$bundle/Contents/MacOS/$BIN"
        codesign --force --sign - "$bundle"
        codesign --verify --strict "$bundle"
    elif command -v rcodesign >/dev/null; then
        rcodesign sign "$bundle"
    else
        echo "package-macos: no codesign or rcodesign; $APP.app is unsigned (binary keeps the linker ad-hoc signature)" >&2
    fi
}

for target in "${targets[@]}"; do
    artifact="$(build "$target")"
    stage="$root/target/dist-stage/macos-$target"
    bundle="$stage/$APP.app"
    rm -rf "$stage"
    mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources"

    sed "s|@VERSION@|$version|g" packaging/macos/Info.plist.in >"$bundle/Contents/Info.plist"
    printf 'APPL????' >"$bundle/Contents/PkgInfo"
    install -m755 packaging/macos/FlyCut-rs "$bundle/Contents/MacOS/$APP"
    install -m755 "$artifact" "$bundle/Contents/MacOS/$BIN"
    install -m644 LICENSE README.md config/defaults.toml "$bundle/Contents/Resources/"
    {
        echo "version: $version"
        echo "source: $source_sha"
        echo "target: $target"
        if [[ "$native" == 1 ]]; then
            echo "toolchain: $(rustc --version), native $(xcrun --show-sdk-version 2>/dev/null || echo unknown) SDK"
        else
            echo "toolchain: $(rustc --version), cargo-zigbuild ${CARGO_ZIGBUILD_VERSION}, zig ${ZIG_VERSION}"
        fi
    } >"$bundle/Contents/Resources/BUILD"
    adhoc_sign "$bundle"

    (cd "$stage" && make_zip "$dist/$APP-$version-$target.zip" "$APP.app")
done

write_sums "$dist"
echo "package-macos: v$version artifacts in $dist"
cat "$dist/SHA256SUMS"
