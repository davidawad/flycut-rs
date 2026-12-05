#!/usr/bin/env bash
set -euo pipefail

export PATH="/usr/local/cargo/bin:$PATH"

# Keep tool versions explicit so workstation measurements are comparable.
cargo install --locked --version 2.0.0 hyperfine
cargo install --locked --version 0.6.15 flamegraph
