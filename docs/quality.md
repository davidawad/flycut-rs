# Quality and development tools

Use the project recipes for common development tasks:

- `just fmt-check` checks formatting.
- `just lint` runs workspace Clippy with warnings denied.
- `just test-rust` runs workspace tests.
- `just ci` runs the project quality gate.
- `just security-fast` runs the fast security checks.

Optional recipes cover documentation tests, coverage, slower dependency and vulnerability scans, platform packaging, and Wayland integration checks. See `just --list` for the available commands. Some platform integration checks require the matching desktop environment.

## Release checks

`ci/release-gate.sh` runs the semver compatibility check and the configured release preview. The release preview runs in dry-run mode. A repository-scoped GitHub token is required for that preview. See [release.md](release.md) for versioning and artifact details.

## Security checks

The security scripts use pinned tools. `just security-fast` checks Rust rules, repository secrets, and unused dependencies. `just security-slow` checks dependency advisories, licenses, and software inventory. Slow checks need network access to refresh advisory data. Fix findings or document a narrow, reviewed exception.

## Development environment

The optional Nix development environment is described by `devenv.yaml` and `devenv.nix`; enter it with `just devshell`. A standard Rust toolchain is sufficient for formatting, linting, tests, and local builds.
