#!/usr/bin/env bash
set -euo pipefail

mode="${1:-check}"
notes_ref=refs/notes/test-baselines

repo_root=$(git rev-parse --show-toplevel)
cd "$repo_root"

is_test_path() {
  case "$1" in
    tests/*|*/tests/*|*_test.rs|test_*.rs) return 0 ;;
    *) return 1 ;;
  esac
}

case "$mode" in
  baseline)
    baseline=$(git ls-files | while IFS= read -r path; do
      if is_test_path "$path"; then printf '%s\n' "$path"; fi
    done)
    git notes --ref="$notes_ref" add --force --message="$baseline" HEAD
    printf 'Recorded test inventory for %s in %s.\n' "$(git rev-parse --short HEAD)" "$notes_ref"
    ;;
  check)
    if ! git notes --ref="$notes_ref" show HEAD >/dev/null 2>&1; then
      printf 'No test baseline note for HEAD. Run `just review-baseline` first.\n' >&2
      exit 2
    fi
    changed=$(git diff --name-status HEAD -- \
      ':(glob)**/tests/**' ':(glob)**/*_test.rs' ':(glob)**/test_*.rs')
    if [[ -z "$changed" ]]; then
      printf 'Test review guard: no tracked test changes since HEAD.\n'
      exit 0
    fi
    printf 'Test files changed since HEAD; inspect these alongside the implementation:\n%s\n' "$changed"
    if grep -Eq '^D[[:space:]]' <<<"$changed"; then
      printf 'Test review guard: deleted tests require explicit human review.\n' >&2
      exit 1
    fi
    ;;
  *)
    printf 'Usage: %s [baseline|check]\n' "$0" >&2
    exit 64
    ;;
esac
