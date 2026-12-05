#!/usr/bin/env bash
set -euo pipefail

export PATH="/usr/local/cargo/bin:$PATH"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D missing-docs" cargo doc --workspace --lib --no-deps
bash ci/security.sh fast

# The statistical performance lane is intentionally opt-in because it runs
# the complete suite repeatedly and builds the release-mode Criterion benches.
if [[ ${FLYCUT_PERF_GATE:-0} == 1 ]]; then
  bash ci/performance.sh
fi
