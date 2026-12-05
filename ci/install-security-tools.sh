#!/usr/bin/env bash
set -euo pipefail

export PATH="/usr/local/cargo/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export UV_TOOL_DIR="$HOME/.local/share/uv/tools"
export UV_TOOL_BIN_DIR="$HOME/.local/bin"
export GOBIN="$HOME/.local/bin"
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$repo_root/ci/security-tool-versions.env"

command -v uv >/dev/null || { echo "uv is required to install Semgrep" >&2; exit 1; }
command -v go >/dev/null || { echo "Go is required to install OSV-Scanner, Gitleaks and Syft" >&2; exit 1; }
command -v cargo >/dev/null || { echo "cargo is required to install Rust tools" >&2; exit 1; }

uv tool install --python 3.12 --force "semgrep==${SEMGREP_VERSION}"
go install "github.com/google/osv-scanner/v2/cmd/osv-scanner@v${OSV_SCANNER_VERSION}"
go install "github.com/zricethezav/gitleaks/v8@v${GITLEAKS_VERSION}"
go install "github.com/anchore/syft/cmd/syft@v${SYFT_VERSION}"
cargo install --locked --version "$CARGO_AUDIT_VERSION" cargo-audit
cargo install --locked --version "$CARGO_DENY_VERSION" cargo-deny
cargo install --locked --version "$CARGO_MACHETE_VERSION" cargo-machete

echo "Pinned security tools installed. Run ci/security.sh fast or ci/security.sh slow."
