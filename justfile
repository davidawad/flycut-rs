default:
    just --list

test:
    cargo test

dev:
    cargo run

lint:
    cargo clippy --workspace --all-targets -- -D warnings

fmt:
    cargo fmt

ci:
    ./ci/quality.sh

fmt-check:
    cargo fmt --all -- --check

test-rust:
    cargo test --workspace

test-rust-docs:
    cargo test --doc --workspace

coverage:
    cargo llvm-cov --workspace

audit:
    cargo audit

deny:
    cargo deny check

machete:
    cargo machete

# `just ci` stays aligned with the fast gate in ci/quality.sh.
ci-fast: fmt-check lint test-rust security-fast

# Slower tools are opt-in so the default gate remains predictable.
ci-slow: test-rust-docs coverage security-slow

ci-all: ci-fast ci-slow

security-fast:
    ./ci/security.sh fast

security-slow:
    ./ci/security.sh slow

security-all:
    ./ci/security.sh all

review-baseline:
    ./ci/test-review-guard.sh baseline

review-check:
    ./ci/test-review-guard.sh check

jj-init:
    jj git init --colocate

devshell:
    devenv shell

# Dry run by default; `just release --apply auto` commits and tags.
release *args:
    ./ci/release.sh {{args}}

package:
    ./ci/package-all.sh

e2e-wayland:
    ./ci/e2e-wayland.sh

build-linux:
    ./ci/build-linux.sh

package-linux:
    ./ci/package-linux.sh

package-macos:
    ./ci/package-macos.sh

package-windows:
    ./ci/package-windows.sh
