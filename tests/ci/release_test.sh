#!/usr/bin/env bash
# Regression test for ci/release.sh: runs it in a throwaway clone of this
# repository and checks version bumps, CHANGELOG.md, Cargo.lock and tags.
#
# Usage: tests/ci/release_test.sh
set -euo pipefail

export PATH="/usr/local/cargo/bin:$PATH"
source_root="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

git clone -q "$source_root" "$work/repo"
# Test the working-tree script, committed or not.
cp "$source_root/ci/release.sh" "$work/repo/ci/release.sh"
cd "$work/repo"
git config user.name "release test"
git config user.email "release-test@example.invalid"
git config tag.gpgSign false
git config commit.gpgSign false
git add ci/release.sh
git commit -q --allow-empty -m "test: use working-tree release script"
export FLYCUT_RELEASE_DATE="2026-12-01"

fail() {
    echo "release_test: FAIL: $*" >&2
    exit 1
}
version() { sed -n 's/^version = "\(.*\)"$/\1/p' "$1" | head -1; }
commit() { git commit -q --allow-empty -m "$1" ${2:+-m "$2"}; }
expect_release() {
    local want="$1"
    shift
    ci/release.sh --apply "$@" >/dev/null
    [[ "$(git log -1 --format=%s)" == "chore(release): v$want" ]] || fail "commit subject for v$want"
    [[ "$(git describe --tags --exact-match)" == "v$want" ]] || fail "tag v$want"
    for manifest in Cargo.toml crates/*/Cargo.toml; do
        [[ "$(version "$manifest")" == "$want" ]] || fail "$manifest version is not $want"
    done
    [[ "$(grep -A1 '^name = "flycut-' Cargo.lock | grep -c "^version = \"$want\"")" -eq 6 ]] ||
        fail "Cargo.lock workspace entries are not $want"
    grep -q "^pkgver=$want$" packaging/arch/PKGBUILD || fail "PKGBUILD pkgver is not $want"
    grep -q "^## \[$want\] - 2026-12-01$" CHANGELOG.md || fail "CHANGELOG.md lacks $want"
    [[ -z "$(git status --porcelain)" ]] || fail "tree dirty after v$want"
    echo "release_test: ok v$want"
}

# Dry run changes nothing.
ci/release.sh | grep -q '^release: no previous tag -> v0.1.0 (first release' || fail "dry run plan"
[[ -z "$(git status --porcelain)" ]] || fail "dry run wrote files"

# Dirty tree is refused.
echo dirty >>README.md
if ci/release.sh --apply >/dev/null 2>&1; then fail "dirty tree accepted"; fi
git checkout -q README.md

# First release keeps the Cargo.toml version; later ones follow the commits.
expect_release 0.1.0 auto
grep -q '^# Changelog$' CHANGELOG.md || fail "CHANGELOG.md header"
if ci/release.sh --apply >/dev/null 2>&1; then fail "empty release accepted"; fi

commit "fix(core): off-by-one in history"
commit "docs: typo"
expect_release 0.1.1
[[ "$(grep -m1 '^## ' CHANGELOG.md)" == "## [0.1.1] - 2026-12-01" ]] || fail "newest section first"
section="$(awk '/^## \[0.1.1\]/{on=1;next} /^## /{on=0} on' CHANGELOG.md)"
grep -q '^### Fixes$' <<<"$section" || fail "fix section"
grep -q '^- \*\*core:\*\* off-by-one in history (' <<<"$section" || fail "fix entry"
grep -q '^- typo (' <<<"$section" || fail "other entry"
if grep -q 'chore(release)' <<<"$section"; then fail "release commit listed"; fi

commit "feat(linux): tray icon"
expect_release 0.2.0

commit "feat!: new config format"
expect_release 0.3.0
awk '/^## \[0.3.0\]/{on=1;next} /^## /{on=0} on' CHANGELOG.md | grep -q '^### Breaking changes$' ||
    fail "breaking section"

commit "chore: bump" "BREAKING CHANGE: drops X11"
expect_release 0.4.0

commit "refactor: tidy"
expect_release 1.0.0 major

commit "fix: thing" "BREAKING-CHANGE: socket path moved"
expect_release 2.0.0

commit "fix: one"
ci/release.sh --apply --no-tag minor >/dev/null
[[ "$(git log -1 --format=%s)" == "chore(release): v2.1.0" ]] || fail "--no-tag commit"
if git rev-parse -q --verify refs/tags/v2.1.0 >/dev/null; then fail "--no-tag created a tag"; fi

if ci/release.sh bogus >/dev/null 2>&1; then fail "bad argument accepted"; fi
echo "release_test: all passed"
