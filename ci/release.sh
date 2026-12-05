#!/usr/bin/env bash
# Cut a semver release: pick the next version from the Conventional Commits
# since the last v* tag, bump every workspace crate (and Cargo.lock and the
# source PKGBUILD), prepend a CHANGELOG.md section, then commit
# 'chore(release): vX.Y.Z' and tag it. Nothing is pushed.
#
# Usage: ci/release.sh [--apply] [--no-tag] [auto|patch|minor|major]
#
#   (no --apply)  dry run: print the next version and its changelog section
#   --apply       write the files, commit and tag (needs a clean tree)
#   --no-tag      with --apply, commit without creating the annotated tag
#   auto          (default) breaking change -> major, feat -> minor, else patch;
#                 below 1.0.0 a breaking change bumps minor. With no v* tag yet,
#                 auto releases the Cargo.toml version unchanged.
#
# Environment overrides:
#   FLYCUT_RELEASE_DATE  changelog date (default: today, UTC)
#
# Runs on bash 3.2 (stock macOS) and needs only git, awk and sed.
set -euo pipefail

die() {
    echo "release: $*" >&2
    exit 1
}

apply=0
tag=1
level=auto
while [[ $# -gt 0 ]]; do
    case "$1" in
    --apply) apply=1 ;;
    --no-tag) tag=0 ;;
    auto | patch | minor | major) level="$1" ;;
    -h | --help)
        sed -n '2,20p' "$0"
        exit 0
        ;;
    *)
        echo "release: unknown argument: $1" >&2
        exit 2
        ;;
    esac
    shift
done

root="$(git rev-parse --show-toplevel)"
cd "$root"

# Cargo.toml files whose [package] version moves with the release.
manifests=(Cargo.toml)
for manifest in crates/*/Cargo.toml; do
    [[ -f "$manifest" ]] && manifests+=("$manifest")
done

# package_field <manifest> <key>: a string value from the [package] table.
package_field() {
    awk -v key="$2" '
        /^\[/ { in_package = ($0 == "[package]") }
        in_package && $0 ~ "^" key "[[:space:]]*=" {
            sub(/^[^=]*=[[:space:]]*"/, "")
            sub(/".*$/, "")
            print
            exit
        }
    ' "$1"
}

current="$(package_field Cargo.toml version)"
[[ "$current" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)$ ]] || die "Cargo.toml version '$current' is not X.Y.Z"
major="${BASH_REMATCH[1]}" minor="${BASH_REMATCH[2]}" patch="${BASH_REMATCH[3]}"

last_tag="$(git describe --tags --abbrev=0 --match 'v[0-9]*' 2>/dev/null || true)"
range="HEAD"
[[ -n "$last_tag" ]] && range="$last_tag..HEAD"

# Sort commits into changelog sections and find the strongest bump.
breaking="" features="" fixes="" performance="" other=""
bump=none # none < patch < minor < major
count=0
raise() {
    case "$bump:$1" in
    major:* | minor:patch | minor:minor | patch:patch) ;;
    *) bump="$1" ;;
    esac
}
conventional='^([A-Za-z]+)(\(([^)]*)\))?(!)?: (.+)$'
while IFS= read -r -d $'\x1e' record; do
    record="${record#$'\n'}"
    [[ -n "$record" ]] || continue
    sha="${record%%$'\x1f'*}"
    rest="${record#*$'\x1f'}"
    subject="${rest%%$'\x1f'*}"
    body="${rest#*$'\x1f'}"
    [[ "$subject" =~ ^chore\(release\): ]] && continue
    count=$((count + 1))
    short="${sha:0:7}"
    if [[ "$subject" =~ $conventional ]]; then
        type="$(echo "${BASH_REMATCH[1]}" | tr '[:upper:]' '[:lower:]')"
        scope="${BASH_REMATCH[3]}"
        bang="${BASH_REMATCH[4]}"
        description="${BASH_REMATCH[5]}"
    else
        type="" scope="" bang="" description="$subject"
    fi
    line="- "
    [[ -n "$scope" ]] && line+="**$scope:** "
    line+="$description ($short)"$'\n'
    if [[ -n "$bang" ]] || printf '%s\n' "$body" | grep -qE '^BREAKING[ -]CHANGE:'; then
        breaking+="$line"
        raise major
    fi
    case "$type" in
    feat)
        features+="$line"
        raise minor
        ;;
    fix)
        fixes+="$line"
        raise patch
        ;;
    perf)
        performance+="$line"
        raise patch
        ;;
    *)
        other+="$line"
        raise patch
        ;;
    esac
done < <(git log --no-merges --format='%H%x1f%s%x1f%b%x1e' "$range")

if [[ "$level" == auto ]]; then
    if [[ -z "$last_tag" ]]; then
        level=none
    else
        [[ "$count" -gt 0 ]] || die "no commits since $last_tag; nothing to release"
        level="$bump"
        [[ "$level" == major && "$major" == 0 ]] && level=minor
    fi
fi
case "$level" in
major) next="$((major + 1)).0.0" ;;
minor) next="$major.$((minor + 1)).0" ;;
patch) next="$major.$minor.$((patch + 1))" ;;
none) next="$current" ;;
esac
git rev-parse -q --verify "refs/tags/v$next" >/dev/null && die "tag v$next already exists"

date="${FLYCUT_RELEASE_DATE:-$(date -u +%Y-%m-%d)}"
section="## [$next] - $date"$'\n'
append() {
    [[ -n "$2" ]] && section+=$'\n'"### $1"$'\n\n'"$2"
    return 0
}
append "Breaking changes" "$breaking"
append "Features" "$features"
append "Fixes" "$fixes"
append "Performance" "$performance"
append "Other changes" "$other"
[[ "$count" -gt 0 ]] || section+=$'\n'"No changes."$'\n'

echo "release: ${last_tag:-no previous tag} -> v$next (${level/none/first release}, $count commits)"
if [[ "$apply" != 1 ]]; then
    printf '\n%s' "$section"
    echo
    echo "release: dry run; re-run with --apply to commit"
    exit 0
fi

[[ -z "$(git status --porcelain)" ]] || die "working tree is dirty; commit or stash first"

if [[ "$next" != "$current" ]]; then
    names=()
    for manifest in "${manifests[@]}"; do
        names+=("$(package_field "$manifest" name)")
        awk -v from="$current" -v to="$next" '
            /^\[/ { in_package = ($0 == "[package]") }
            in_package && !done && $0 == "version = \"" from "\"" {
                $0 = "version = \"" to "\""
                done = 1
            }
            { print }
            END { if (!done) exit 1 }
        ' "$manifest" >"$manifest.tmp" || die "$manifest has no [package] version = \"$current\""
        mv "$manifest.tmp" "$manifest"
    done
    if [[ -f Cargo.lock ]]; then
        awk -v from="$current" -v to="$next" -v names=" ${names[*]} " '
            /^name = "/ {
                name = $0
                gsub(/^name = "|"$/, "", name)
                member = index(names, " " name " ") > 0
            }
            member && $0 == "version = \"" from "\"" { $0 = "version = \"" to "\""; member = 0 }
            { print }
        ' Cargo.lock >Cargo.lock.tmp
        mv Cargo.lock.tmp Cargo.lock
    fi
    if [[ -f packaging/arch/PKGBUILD ]]; then
        sed "s/^pkgver=.*/pkgver=$next/; s/^pkgrel=.*/pkgrel=1/" packaging/arch/PKGBUILD >packaging/arch/PKGBUILD.tmp
        mv packaging/arch/PKGBUILD.tmp packaging/arch/PKGBUILD
    fi
fi

# shellcheck disable=SC2016 # backticks are Markdown, not command substitution
changelog_header='# Changelog

All notable changes to flycut-rs are documented here. Versions follow
[Semantic Versioning](https://semver.org/); sections are generated by
`ci/release.sh` from [Conventional Commits](https://www.conventionalcommits.org/).
'
[[ -f CHANGELOG.md ]] || printf '%s' "$changelog_header" >CHANGELOG.md
section_file="$(mktemp)"
trap 'rm -f "$section_file"' EXIT
printf '%s' "$section" >"$section_file"
# Insert before the first existing release section, else append.
awk -v file="$section_file" '
    function emit(   line) {
        while ((getline line < file) > 0) print line
        inserted = 1
    }
    !inserted && /^## / { emit(); print "" }
    { print }
    END { if (!inserted) { print ""; emit() } }
' CHANGELOG.md >CHANGELOG.md.tmp
mv CHANGELOG.md.tmp CHANGELOG.md

if command -v cargo >/dev/null && [[ -f Cargo.lock ]]; then
    cargo metadata --locked --offline --format-version 1 >/dev/null ||
        die "Cargo.lock does not match the bumped manifests"
fi

git add CHANGELOG.md "${manifests[@]}"
[[ -f Cargo.lock ]] && git add Cargo.lock
[[ -f packaging/arch/PKGBUILD ]] && git add packaging/arch/PKGBUILD
git commit -q -m "chore(release): v$next"
echo "release: committed $(git rev-parse --short HEAD) chore(release): v$next"
if [[ "$tag" == 1 ]]; then
    git tag -a "v$next" -m "flycut-rs v$next"
    echo "release: tagged v$next (not pushed)"
fi
