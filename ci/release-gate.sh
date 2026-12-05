#!/usr/bin/env bash
set -euo pipefail

source "$(dirname "$0")/lib.sh"

usage() {
    cat <<'EOF'
Usage: ci/release-gate.sh [--semver-only | --release-please-dry-run | --both]

With no option, run the opt-in semver comparison. The release-please path is
always dry-run and requires GITHUB_TOKEN for the configured repo.
EOF
}

mode=semver
case "${1:-}" in
    "") ;;
    --semver-only) mode=semver ;;
    --release-please-dry-run) mode=release-please ;;
    --both) mode=all ;;
    -h | --help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
esac
[[ $# -le 1 ]] || { usage >&2; exit 2; }

root="$(flycut_root)"
cd "$root"
tools="$(flycut_tools_dir)"
install_release_tools "$tools"

if [[ "$mode" == all || "$mode" == semver ]]; then
    baseline="${FLYCUT_SEMVER_BASELINE:-}"
    if [[ -z "$baseline" ]]; then
        baseline="$(git describe --tags --abbrev=0 --match 'v[0-9]*' 2>/dev/null || true)"
        if [[ -z "$baseline" ]]; then
            for candidate in origin/main main; do
                if git rev-parse --verify "$candidate^{commit}" >/dev/null 2>&1; then
                    baseline="$candidate"
                    break
                fi
            done
        fi
    fi
    [[ -n "$baseline" ]] || die "set FLYCUT_SEMVER_BASELINE to a release tag or git revision"
    cargo semver-checks check-release --workspace --baseline-rev "$baseline"
fi

if [[ "$mode" == all || "$mode" == release-please ]]; then
    [[ -n "${GITHUB_TOKEN:-}" ]] || die "set GITHUB_TOKEN to run the release-please dry-run"
    release-please release-pr \
        --repo-url="${FLYCUT_GITHUB_REPO:-davidawad/flycut-rs}" \
        --target-branch="${FLYCUT_RELEASE_BRANCH:-main}" \
        --token="$GITHUB_TOKEN" \
        --dry-run
fi
