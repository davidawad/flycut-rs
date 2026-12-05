#!/usr/bin/env bash
set -euo pipefail

export PATH="/usr/local/cargo/bin:$PATH"

for tool in hyperfine python3; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    printf 'missing %s; run ci/install-performance-tools.sh first\n' "$tool" >&2
    exit 127
  fi
done

result=$(mktemp)
trap 'rm -f "$result"' EXIT

hyperfine --warmup 1 --runs 3 --export-json "$result" \
  'cargo test --workspace --locked'

python3 - "$result" config/defaults.json <<'PY'
import json
import math
import sys

with open(sys.argv[1], encoding="utf-8") as report_file:
    report = json.load(report_file)
with open(sys.argv[2], encoding="utf-8") as config_file:
    config = json.load(config_file)

mean_ms = math.ceil(report["results"][0]["summary"]["time_wall_clock"]["mean"] * 1000)
budget_ms = config["performance"]["test_suite_mean_max_ms"]
print(f"workspace test mean: {mean_ms} ms (budget: {budget_ms} ms)")
if mean_ms > budget_ms:
    raise SystemExit(1)
PY

# Smoke every statistical benchmark target without spending time collecting a sample.
cargo bench -p flycut-core --bench history -- --test
cargo bench -p flycut-linux --bench bezel_render -- --test
