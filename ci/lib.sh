# shellcheck shell=bash
# Shared helpers for the ci/ release and packaging scripts. Source it; do not run it.
#
# Environment overrides:
#   FLYCUT_TOOLS_DIR   tool cache (default ${XDG_CACHE_HOME:-~/.cache}/flycut-rs/tools)
#   FLYCUT_DIST_DIR    release artifact directory (default target/dist/v<version>)
#   FLYCUT_ALLOW_DIRTY set to 1 to package an uncommitted tree (artifacts say -dirty)

export PATH="/usr/local/cargo/bin:$PATH"

# Pinned toolchain: bump together and re-run.
readonly CARGO_ZIGBUILD_VERSION="0.24.1"
readonly ZIG_VERSION="0.15.2"
readonly RELEASE_PLEASE_VERSION="17.11.2"
readonly CARGO_SEMVER_CHECKS_VERSION="0.51.0"
readonly ZIG_SHA256_X86_64="02aa270f183da276e5b5920b1dac44a63f1a49e55050ebde3aecc9eb82f93239"
readonly ZIG_SHA256_AARCH64="958ed7d1e00d0ea76590d27666efbf7a932281b3d7ba0c6b01b0ff26498f667f"
readonly ZIG_SHA256_MACOS_AARCH64="3cc2bab367e185cdfb27501c4b30b1b0653c28d9f73df8dc91488e66ece5fa6b"
readonly ZIG_SHA256_MACOS_X86_64="375b6909fc1495d16fc2c7db9538f707456bfc3373b14ee83fdd3e22b3d43f7f"
# Prebuilt cargo-zigbuild release tarballs, so no run compiles it from source.
readonly CARGO_ZIGBUILD_SHA256_X86_64_LINUX="32581c8e13f27a807bb244aaaac870522f5b51263c766cf77b1a99771ce9fa5c"
readonly CARGO_ZIGBUILD_SHA256_AARCH64_LINUX="70bb4c9cc71a6d16211b9079996e3cd588671053312adeff4d043499ed887601"
readonly CARGO_ZIGBUILD_SHA256_AARCH64_MACOS="e38d2a30aa8f4c27bf9e3ced266aae1f47e4dbd6be939852ec07d8662eec408e"
readonly CARGO_ZIGBUILD_SHA256_X86_64_MACOS="9f047b1a0f97efbfef64919d7c25e33304a4448b832cde12f6588c4f11489877"

readonly BIN="flycut-rs"

die() {
    echo "${0##*/}: $*" >&2
    exit 1
}

flycut_root() {
    git rev-parse --show-toplevel
}

# Version of the root package, read from Cargo.toml (no cargo or jq needed).
flycut_version() {
    awk '
        /^\[/ { in_package = ($0 == "[package]") }
        in_package && /^version[[:space:]]*=/ {
            gsub(/^version[[:space:]]*=[[:space:]]*"|"[[:space:]]*$/, "")
            print
            exit
        }
    ' "$(flycut_root)/Cargo.toml"
}

# Source revision for BUILD files; refuses a dirty tree unless FLYCUT_ALLOW_DIRTY=1.
flycut_source_sha() {
    local sha
    sha="$(git rev-parse HEAD)"
    if [[ -n "$(git status --porcelain --untracked-files=no)" ]]; then
        [[ "${FLYCUT_ALLOW_DIRTY:-0}" == 1 ]] || die "working tree is dirty; commit first or set FLYCUT_ALLOW_DIRTY=1"
        sha="${sha}-dirty"
    fi
    echo "$sha"
}

flycut_dist_dir() {
    local dir="${FLYCUT_DIST_DIR:-$(flycut_root)/target/dist/v$(flycut_version)}"
    mkdir -p "$dir"
    echo "$dir"
}

flycut_tools_dir() {
    local tools="${FLYCUT_TOOLS_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/flycut-rs/tools}"
    mkdir -p "$tools/bin"
    echo "$tools"
}

sha256_file() {
    if command -v sha256sum >/dev/null; then
        sha256sum "$1" | cut -d' ' -f1
    else
        shasum -a 256 "$1" | cut -d' ' -f1
    fi
}

install_zig() {
    local tools="$1" os arch sha dir
    case "$(uname -s)" in
    Linux) os="linux" ;;
    Darwin) os="macos" ;;
    *) die "no pinned zig for host OS $(uname -s)" ;;
    esac
    case "$(uname -m)" in
    x86_64) arch="x86_64" ;;
    aarch64 | arm64) arch="aarch64" ;;
    *) die "no pinned zig for host arch $(uname -m)" ;;
    esac
    case "$os-$arch" in
    linux-x86_64) sha="$ZIG_SHA256_X86_64" ;;
    linux-aarch64) sha="$ZIG_SHA256_AARCH64" ;;
    macos-x86_64) sha="$ZIG_SHA256_MACOS_X86_64" ;;
    macos-aarch64) sha="$ZIG_SHA256_MACOS_AARCH64" ;;
    esac
    dir="zig-${arch}-${os}-${ZIG_VERSION}"
    if [[ ! -x "$tools/$dir/zig" ]]; then
        local tarball="$tools/$dir.tar.xz"
        curl -fsSL --retry 3 -o "$tarball" "https://ziglang.org/download/${ZIG_VERSION}/${dir}.tar.xz"
        [[ "$(sha256_file "$tarball")" == "$sha" ]] || die "zig tarball checksum mismatch: $tarball"
        tar -xJf "$tarball" -C "$tools"
        rm -f "$tarball"
    fi
    ln -sfn "../$dir/zig" "$tools/bin/zig"
}

install_cargo_zigbuild() {
    local tools="$1" triple sha dir tarball
    [[ "$(cargo-zigbuild --version 2>/dev/null)" == "cargo-zigbuild ${CARGO_ZIGBUILD_VERSION}" ]] && return
    case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) triple="x86_64-unknown-linux-gnu" sha="$CARGO_ZIGBUILD_SHA256_X86_64_LINUX" ;;
    Linux-aarch64) triple="aarch64-unknown-linux-gnu" sha="$CARGO_ZIGBUILD_SHA256_AARCH64_LINUX" ;;
    Darwin-arm64) triple="aarch64-apple-darwin" sha="$CARGO_ZIGBUILD_SHA256_AARCH64_MACOS" ;;
    Darwin-x86_64) triple="x86_64-apple-darwin" sha="$CARGO_ZIGBUILD_SHA256_X86_64_MACOS" ;;
    *)
        # No prebuilt release for this host: compile it once into the tool cache.
        cargo install --locked --root "$tools" --version "$CARGO_ZIGBUILD_VERSION" cargo-zigbuild
        return
        ;;
    esac
    dir="cargo-zigbuild-$triple"
    tarball="$tools/$dir-${CARGO_ZIGBUILD_VERSION}.tar.xz"
    curl -fsSL --retry 3 -o "$tarball" \
        "https://github.com/rust-cross/cargo-zigbuild/releases/download/v${CARGO_ZIGBUILD_VERSION}/$dir.tar.xz"
    [[ "$(sha256_file "$tarball")" == "$sha" ]] || die "cargo-zigbuild tarball checksum mismatch: $tarball"
    tar -xJf "$tarball" -C "$tools"
    install -m755 "$tools/$dir/cargo-zigbuild" "$tools/bin/cargo-zigbuild"
    rm -rf "$tarball" "${tools:?}/$dir"
}

install_release_tools() {
    local tools="$1" release_please_version semver_checks_version
    mkdir -p "$tools/bin"
    export PATH="$tools/bin:$PATH"

    release_please_version="$(release-please --version 2>/dev/null || true)"
    if [[ "$release_please_version" != "$RELEASE_PLEASE_VERSION" ]]; then
        command -v npm >/dev/null || die "npm is required to install release-please $RELEASE_PLEASE_VERSION"
        npm install --global --prefix "$tools" "release-please@$RELEASE_PLEASE_VERSION"
    fi

    semver_checks_version="$(cargo semver-checks --version 2>/dev/null || true)"
    if [[ "$semver_checks_version" != "cargo-semver-checks $CARGO_SEMVER_CHECKS_VERSION" ]]; then
        cargo install --locked --root "$tools" --version "$CARGO_SEMVER_CHECKS_VERSION" cargo-semver-checks
    fi

    [[ "$(release-please --version)" == "$RELEASE_PLEASE_VERSION" ]] ||
        die "expected release-please $RELEASE_PLEASE_VERSION"
    [[ "$(cargo semver-checks --version)" == "cargo-semver-checks $CARGO_SEMVER_CHECKS_VERSION" ]] ||
        die "expected cargo-semver-checks $CARGO_SEMVER_CHECKS_VERSION"
}

# Put pinned zig and cargo-zigbuild on PATH. Copies already on PATH at the
# pinned versions (baked into a build image) are used as they are; anything
# missing is installed into the tool cache from checksummed release downloads.
setup_zigbuild() {
    local tools
    tools="$(flycut_tools_dir)"
    if [[ "$(zig version 2>/dev/null)" != "$ZIG_VERSION" ]]; then
        export PATH="$tools/bin:$PATH"
        install_zig "$tools"
    fi
    if [[ "$(cargo-zigbuild --version 2>/dev/null)" != "cargo-zigbuild ${CARGO_ZIGBUILD_VERSION}" ]]; then
        export PATH="$tools/bin:$PATH"
        install_cargo_zigbuild "$tools"
    fi
    echo "${0##*/}: $(cargo-zigbuild --version), zig $(zig version), $(rustc --version)"
}

# Cross-build the release binary for one or more zig targets (a glibc suffix
# such as .2.17 is allowed) in a single cargo invocation, so all targets
# compile in parallel under one jobserver, and print the path of each built
# artifact, one per line, in argument order.
zigbuild_release() {
    local target triple ext root args=() paths=()
    root="$(flycut_root)"
    for target in "$@"; do
        triple="${target%%.*}"
        ext=""
        [[ "$triple" == *windows* ]] && ext=".exe"
        rustup target add "$triple" >/dev/null
        args+=(--target "$target")
        paths+=("$root/target/$triple/release/$BIN$ext")
    done
    # Strip at link time so no target-specific strip binary is needed.
    CARGO_PROFILE_RELEASE_STRIP=symbols \
        cargo zigbuild --release --locked --bin "$BIN" "${args[@]}" >&2
    printf '%s\n' "${paths[@]}"
}

# Shared objects a pure-Rust glibc binary may need; anything else is a
# system C library dependency and fails the build.
readonly ALLOWED_NEEDED='^(libc|libm|libgcc_s|libpthread|libdl|librt|libutil|ld-linux-x86-64|ld-linux-aarch64)\.so'

# Fail unless a Linux artifact is stripped and links only glibc libraries.
check_linux_binary() {
    local artifact="$1" needed
    if readelf -S "$artifact" | grep -q '\.symtab'; then
        die "$artifact is not stripped"
    fi
    while read -r needed; do
        [[ "$needed" =~ $ALLOWED_NEEDED ]] || die "$artifact links system library $needed"
    done < <(readelf -d "$artifact" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p')
}

# make_zip <archive> <dir-in-cwd>: zip a directory, keeping exec bits and symlinks.
make_zip() {
    local archive="$1" dir="$2"
    rm -f "$archive"
    if command -v ditto >/dev/null; then
        ditto -c -k --sequesterRsrc --keepParent "$dir" "$archive"
    elif command -v zip >/dev/null; then
        zip -qry "$archive" "$dir"
    else
        python3 -I - "$archive" "$dir" <<'PY'
import os, sys, zipfile
archive, top = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as out:
    paths = [top]
    for base, dirs, files in os.walk(top):
        dirs.sort()
        paths += [os.path.join(base, name) for name in sorted(dirs) + sorted(files)]
    for path in paths:
        info = zipfile.ZipInfo.from_file(path)
        info.external_attr = (os.lstat(path).st_mode & 0o170777) << 16
        if os.path.isdir(path):
            out.writestr(info, b"")
        else:
            info.compress_type = zipfile.ZIP_DEFLATED
            with open(path, "rb") as handle:
                out.writestr(info, handle.read())
PY
    fi
}

# Regenerate SHA256SUMS over every release artifact in the dist directory.
write_sums() {
    local dist="$1"
    (
        cd "$dist" || exit 1
        local files=()
        for file in *.tar.gz *.zip PKGBUILD; do
            [[ -f "$file" ]] && files+=("$file")
        done
        [[ ${#files[@]} -gt 0 ]] || exit 0
        for file in "${files[@]}"; do
            echo "$(sha256_file "$file")  $file"
        done >SHA256SUMS
    )
}
