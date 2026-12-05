#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"
export PATH="/usr/local/cargo/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
source ci/security-tool-versions.env

version_of() {
    case "$1" in
        semgrep) run_semgrep --version | tail -n 1 | sed -E 's/.*([0-9]+\.[0-9]+\.[0-9]+).*/\1/' ;;
        osv-scanner) osv-scanner --version | head -n 1 | sed -E 's/.*([0-9]+\.[0-9]+\.[0-9]+).*/\1/' ;;
        gitleaks) { gitleaks version 2>/dev/null || go version -m "$(command -v gitleaks)" | awk '$1 == "mod" && $2 == "github.com/zricethezav/gitleaks/v8" { print $3 }'; } | grep -Eo '[0-9]+\.[0-9]+\.[0-9]+' | head -n 1 ;;
        syft) go version -m "$(command -v syft)" | awk '$1 == "mod" && $2 == "github.com/anchore/syft" { sub(/^v/, "", $3); print $3 }' ;;
        cargo-audit) cargo audit --version | sed -E 's/.*([0-9]+\.[0-9]+\.[0-9]+).*/\1/' ;;
        cargo-deny) cargo deny --version | sed -E 's/.*([0-9]+\.[0-9]+\.[0-9]+).*/\1/' ;;
        cargo-machete) cargo machete --version | sed -E 's/.*([0-9]+\.[0-9]+\.[0-9]+).*/\1/' ;;
    esac
}

run_semgrep() {
    uv tool run --from "semgrep==${SEMGREP_VERSION}" semgrep "$@"
}

require_version() {
    local name="$1" expected="$2" actual
    local executable="$name"
    [[ "$name" == semgrep ]] && executable=uv
    if ! command -v "$executable" >/dev/null 2>&1 && [[ "$name" != cargo-* ]]; then
        if [[ "$name" == semgrep ]]; then
            echo "Missing uv; install uv to run pinned Semgrep" >&2
        else
            echo "Missing $name; run ci/install-security-tools.sh" >&2
        fi
        return 1
    fi
    actual="$(version_of "$name")"
    if [[ "$actual" != "$expected" ]]; then
        echo "$name version mismatch: expected $expected, found $actual" >&2
        return 1
    fi
}

# Install the pinned gitleaks release binary into ~/.local/bin when the host
# copy is missing or another version (build environments may ship their own). The archive
# is verified against the release's published checksums file.
ensure_gitleaks() {
    local expected="$1" os arch base tmp archive
    if [[ "$(command -v gitleaks >/dev/null 2>&1 && version_of gitleaks)" == "$expected" ]]; then
        return 0
    fi
    case "$(uname -s)" in Linux) os=linux ;; Darwin) os=darwin ;; *) return 0 ;; esac
    case "$(uname -m)" in x86_64 | amd64) arch=x64 ;; aarch64 | arm64) arch=arm64 ;; *) return 0 ;; esac
    command -v curl >/dev/null 2>&1 || return 0
    echo "installing pinned gitleaks $expected" >&2
    base="https://github.com/gitleaks/gitleaks/releases/download/v${expected}"
    archive="gitleaks_${expected}_${os}_${arch}.tar.gz"
    tmp="$(mktemp -d)"
    curl -fsSL -o "$tmp/$archive" "$base/$archive"
    curl -fsSL -o "$tmp/checksums.txt" "$base/gitleaks_${expected}_checksums.txt"
    (cd "$tmp" && grep " ${archive}\$" checksums.txt | sha256sum -c - >&2)
    tar -xzf "$tmp/$archive" -C "$tmp" gitleaks
    mkdir -p "$HOME/.local/bin"
    install -m 755 "$tmp/gitleaks" "$HOME/.local/bin/gitleaks"
    rm -rf "$tmp"
    hash -r
}

# Install a pinned cargo subcommand when the host copy is another version.
ensure_cargo_tool() {
    local name="$1" expected="$2"
    if [[ "$(version_of "$name" 2>/dev/null)" == "$expected" ]]; then
        return 0
    fi
    echo "installing pinned $name $expected" >&2
    cargo install --locked --quiet --version "$expected" "$name" >&2
}

run_fast() {
    require_version semgrep "$SEMGREP_VERSION"
    ensure_gitleaks "$GITLEAKS_VERSION"
    require_version gitleaks "$GITLEAKS_VERSION"
    ensure_cargo_tool cargo-machete "$CARGO_MACHETE_VERSION"
    require_version cargo-machete "$CARGO_MACHETE_VERSION"
    run_semgrep scan --config config/semgrep-rust.yml --error --metrics=off
    gitleaks dir --no-banner --redact .
    cargo machete
}

run_slow() {
    require_version osv-scanner "$OSV_SCANNER_VERSION"
    require_version cargo-audit "$CARGO_AUDIT_VERSION"
    require_version cargo-deny "$CARGO_DENY_VERSION"
    require_version syft "$SYFT_VERSION"
    cargo audit
    cargo deny check licenses bans sources
    osv-scanner scan source -r .
    mkdir -p target
    syft dir:. -o cyclonedx-json=target/flycut-rs.cdx.json
}

case "${1:-fast}" in
    fast) run_fast ;;
    slow) run_slow ;;
    all) run_fast; run_slow ;;
    *) echo "Usage: $0 [fast|slow|all]" >&2; exit 2 ;;
esac
