#!/usr/bin/env bash
# Cross-compile stripped release builds of the flycut-rs binary for Linux
# (x86_64 and aarch64) from any Linux host with cargo-zigbuild, then publish
# them as the single commit of the orphan branch dist/linux.
#
# Usage: ci/build-linux.sh [--no-push]
#
#   --no-push   build and verify into target/dist-linux only; leave dist/linux
#
# dist/linux holds flycut-rs-<triple>, SHA256SUMS and BUILD (source sha). It is
# force-pushed as one parentless commit and never shares history with main.
#
# Environment overrides:
#   FLYCUT_TOOLS_DIR   tool cache (default ${XDG_CACHE_HOME:-~/.cache}/flycut-rs/tools)
#   FLYCUT_DIST_REMOTE remote to push dist/linux to (default origin)
#   FLYCUT_ALLOW_DIRTY set to 1 to build from an uncommitted tree (never pushes)
set -euo pipefail

# shellcheck source=ci/lib.sh
source "$(dirname "$0")/lib.sh"

# Zig target triples; a .2.17 suffix pins the glibc floor for older hosts.
readonly TARGETS=(
    "x86_64-unknown-linux-gnu"
    "aarch64-unknown-linux-gnu.2.17"
)
readonly DIST_BRANCH="dist/linux"

push=1
for arg in "$@"; do
    case "$arg" in
    --no-push) push=0 ;;
    -h | --help)
        sed -n '2,17p' "$0"
        exit 0
        ;;
    *)
        echo "build-linux: unknown argument: $arg" >&2
        exit 2
        ;;
    esac
done

root="$(git rev-parse --show-toplevel)"
cd "$root"

source_sha="$(git rev-parse HEAD)"
if [[ -n "$(git status --porcelain --untracked-files=no)" ]]; then
    if [[ "${FLYCUT_ALLOW_DIRTY:-0}" != 1 ]]; then
        echo "build-linux: working tree is dirty; commit first (BUILD records the source sha)" >&2
        exit 1
    fi
    source_sha="${source_sha}-dirty"
    push=0
fi

setup_zigbuild

out="$root/target/dist-linux"
rm -rf "$out"
mkdir -p "$out"

mapfile -t built < <(zigbuild_release "${TARGETS[@]}")
[[ ${#built[@]} -eq ${#TARGETS[@]} ]] || die "expected ${#TARGETS[@]} artifacts, got ${#built[@]}"
for i in "${!TARGETS[@]}"; do
    triple="${TARGETS[$i]%%.*}"
    artifact="$out/$BIN-$triple"
    cp "${built[$i]}" "$artifact"
    check_linux_binary "$artifact"
done

(
    cd "$out"
    sha256sum "$BIN"-* >SHA256SUMS
    {
        echo "source: $source_sha"
        echo "targets: ${TARGETS[*]}"
        echo "toolchain: $(rustc --version), cargo-zigbuild ${CARGO_ZIGBUILD_VERSION}, zig ${ZIG_VERSION}"
    } >BUILD
)
cat "$out/SHA256SUMS"

if [[ "$push" != 1 ]]; then
    echo "build-linux: built into $out (not pushed)"
    exit 0
fi

# Assemble the orphan commit with plumbing so the checkout is never touched.
entries=""
for file in "$out"/*; do
    name="$(basename "$file")"
    mode=100644
    [[ -x "$file" ]] && mode=100755
    blob="$(git hash-object -w "$file")"
    entries+="${mode} blob ${blob}"$'\t'"${name}"$'\n'
done
tree="$(printf '%s' "$entries" | git mktree)"
commit="$(git commit-tree "$tree" -m "dist(linux): $BIN release builds of ${source_sha:0:12}")"
remote="${FLYCUT_DIST_REMOTE:-origin}"
git push --force "$remote" "$commit:refs/heads/$DIST_BRANCH"
echo "build-linux: pushed $commit to $remote $DIST_BRANCH (source $source_sha)"
