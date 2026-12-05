# Releases

Release quality checks and staged package targets are documented in
[docs/quality.md](quality.md).

flycut-rs uses semantic versioning. The scripts commit and tag locally and write
artifacts under `target/dist/`; artifact publication is a separate release step.

## Cutting a release

```bash
ci/release.sh                 # dry run: next version and its CHANGELOG section
ci/release.sh --apply auto    # bump, update CHANGELOG.md, commit, tag vX.Y.Z
ci/package-all.sh             # build every artifact for that version
```

Run `ci/package-all.sh` on the release commit. The packaging scripts refuse a
dirty tree because each artifact's `BUILD` file records the source sha.
`FLYCUT_ALLOW_DIRTY=1` overrides that for trial builds, which are marked `-dirty`.

### Versioning

`ci/release.sh [--apply] [--no-tag] [auto|patch|minor|major]` reads the
[Conventional Commits](https://www.conventionalcommits.org/) since the last
`v*` tag (all history when there is none). Merge commits and earlier
`chore(release):` commits are skipped.

| Commits since the last tag | `auto` bump |
|---|---|
| `type!:` or a `BREAKING CHANGE:` / `BREAKING-CHANGE:` footer | major (minor while the version is 0.x) |
| `feat:` | minor |
| anything else (`fix`, `perf`, `docs`, non-conventional, ...) | patch |
| none | refuses: nothing to release |

With no `v*` tag yet, `auto` releases the version already in `Cargo.toml`
unchanged, so the first release is v0.1.0. An explicit `patch`, `minor` or
`major` bumps from the `Cargo.toml` version.

`--apply` needs a clean tree. It:

1. sets `version` in the `[package]` table of `Cargo.toml` and every
   `crates/*/Cargo.toml` (all crates share one version);
2. updates those crates' entries in `Cargo.lock`, then checks them with
   `cargo metadata --locked --offline` when cargo is installed;
3. sets `pkgver` (and resets `pkgrel`) in the source `packaging/arch/PKGBUILD`;
4. adds a `## [X.Y.Z] - YYYY-MM-DD` section to the top of `CHANGELOG.md`
   (creating the file on first use), with Breaking changes, Features, Fixes,
   Performance and Other changes subsections;
5. commits `chore(release): vX.Y.Z` and creates the annotated tag `vX.Y.Z`
   (`--no-tag` skips the tag).

It pushes nothing. To publish, push the commit and tag (`git push origin main vX.Y.Z`)
and run the publisher. `FLYCUT_RELEASE_DATE` overrides the changelog date.
The script needs bash 3.2, git, awk, and sed.

## Artifacts

All in `target/dist/v<version>/` (`FLYCUT_DIST_DIR` overrides):

| File | Script | Contents |
|---|---|---|
| `flycut-rs-<v>-x86_64-unknown-linux-gnu.tar.gz` | `ci/package-linux.sh` | `flycut-rs`, `LICENSE`, `README.md`, `config/defaults.toml`, `packaging/systemd/`, `packaging/hyprland/`, `BUILD` |
| `flycut-rs-<v>-aarch64-unknown-linux-gnu.tar.gz` | `ci/package-linux.sh` | same, linked against glibc 2.17 |
| `PKGBUILD` | `ci/package-linux.sh` | Arch `flycut-rs-bin` that installs the tarball for `$CARCH`, checksums filled in |
| `FlyCut-rs-<v>-aarch64-apple-darwin.zip` | `ci/package-macos.sh` | `FlyCut-rs.app` |
| `FlyCut-rs-<v>-x86_64-apple-darwin.zip` | `ci/package-macos.sh` | `FlyCut-rs.app` |
| `flycut-rs-<v>-x86_64-pc-windows-gnu.zip` | `ci/package-windows.sh` | `flycut-rs.exe`, `LICENSE`, `README.md`, `config/defaults.toml`, `BUILD` |
| `SHA256SUMS` | every script | `sha256sum -c` format, covering every file above that exists |

Each platform script can run alone and regenerates `SHA256SUMS` over whatever
is in the dist directory. `ci/package-all.sh` empties the directory first and
runs all three. `ci/build-linux.sh` is separate: it publishes bare Linux
binaries to the `dist/linux` branch for continuous builds, not releases.

### Toolchain

All cross-builds use [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild)
with zig as the linker. `ci/lib.sh` pins both versions and the SHA-256 of each
release download. Copies already on `PATH` at the pinned versions, such as ones
baked into a build image, are used as they are. Anything missing is downloaded
(prebuilt cargo-zigbuild, never compiled from source on a supported host) into
`${XDG_CACHE_HOME:-~/.cache}/flycut-rs/tools` (`FLYCUT_TOOLS_DIR` overrides) on
first use. Rust targets are added with `rustup target add` as needed. The Linux
targets build in one `cargo zigbuild` invocation, so they compile in parallel.
Binaries are stripped at link time. The Linux
script fails if a binary is unstripped or links anything beyond glibc's own
libraries. The Windows binary imports only system DLLs (KERNEL32, WS2_32,
USERENV, ntdll and the UCRT `api-ms-win-crt-*` set), so it needs Windows 10 or
later, or the UCRT installed.

`ci/package-linux.sh` needs GNU tar and readelf, so it runs on Linux only.
`ci/package-windows.sh` and `ci/package-macos.sh` also run on a Mac.

### Arch PKGBUILD

The generated `PKGBUILD` downloads tarballs from
`https://github.com/davidawad/flycut-rs/releases/download/v<version>`. Set
`FLYCUT_RELEASE_URL` when packaging if the publisher puts them elsewhere. Once
the tarballs are uploaded, install with `makepkg -si` in a directory holding
the `PKGBUILD`. It provides and conflicts with `flycut-rs`, the from-source
`packaging/arch/PKGBUILD`.

## macOS

### Building macOS binaries

`ci/package-macos.sh` cross-builds `aarch64-apple-darwin` and
`x86_64-apple-darwin` with cargo-zigbuild on Linux. zig provides the libSystem stubs, which are all the binary links
today, so no Apple SDK is needed. If the binary later links AppKit through
`flycut-macos`, point `SDKROOT` at an unpacked `MacOSX.sdk`. rustc's warning
that `xcrun` is missing is harmless on Linux. On macOS, the script uses the
native Xcode toolchain instead of zig. Pass one triple to
build only that architecture.

### Bundle

```
FlyCut-rs.app/Contents/
  Info.plist          from packaging/macos/Info.plist.in (version substituted)
  PkgInfo
  MacOS/FlyCut-rs     launcher: exec flycut-rs daemon
  MacOS/flycut-rs     the binary (also usable as the ctl CLI)
  Resources/          LICENSE, README.md, defaults.toml, BUILD
```

`LSUIElement` is true, so the app runs as a menu-bar agent with no Dock icon
or app menu. Its status menu lists recent clipboard entries with configured
`bezel.display_num` and `bezel.display_len` limits, plus Clear history and Quit.
The bundle id is `com.davidawad.flycut-rs` and the minimum
version is macOS 11 (`MACOSX_DEPLOYMENT_TARGET=11.0`). The launcher `exec`s
the binary, so Accessibility and Input Monitoring grants attach to
`flycut-rs` itself.

The daemon runs on Linux and macOS. The macOS frontend watches the pasteboard,
shows the bezel, and accepts hotkey, bezel-key and status-menu actions.
Accessibility permission is required for synthesized paste events and global
key monitors; Input Monitoring is required for modifier release in other apps.
The daemon checks both at startup, prompts once, and logs any that are missing.

### Signing (ad-hoc only)

Releases are not Developer ID signed or notarized. Apple silicon refuses
unsigned code, but zig's linker gives the aarch64 binary an ad-hoc signature,
so it runs even when nothing else signs it. Intel Macs don't require one.
When packaging, the script also signs the whole bundle ad-hoc:

- with `codesign --force --sign -` on a Mac, then `codesign --verify --strict`;
- with `rcodesign sign` (apple-codesign) on Linux when it is installed;
- otherwise it prints a note and leaves the bundle unsigned.

Because the signature is ad-hoc, Gatekeeper blocks the first launch of a
downloaded zip. After unzipping, either right-click the app and choose
**Open** once, or run:

```bash
xattr -dr com.apple.quarantine /Applications/FlyCut-rs.app
```

Ad-hoc signatures change with every build, so macOS may ask again for
Accessibility (paste) and Input Monitoring (modifier release) after each
upgrade. Remove the old entry in System Settings → Privacy & Security and
grant it again. A stable identity needs a Developer ID certificate, which
this repository does not hold.

## Windows

`ci/package-windows.sh` builds `x86_64-pc-windows-gnu` (MinGW ABI, linked by
zig) and zips it. The executable is unsigned, so SmartScreen warns on first
run. Choose **More info → Run anyway**. The Windows adapter lives in
`crates/windows` but isn't wired into the binary yet. Until it is,
`flycut-rs.exe daemon` reports that the daemon control socket is not
implemented for this platform.
