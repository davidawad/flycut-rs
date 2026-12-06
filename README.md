# Flycut

Flycut is a cross-platform clipboard manager that cycles a focused bezel while you hold a hotkey, then pastes the selected item when you release it.

![Flycut bezel preview](docs/showcase/bezel.png)

## Features

- Hold a modifier hotkey and cycle clipboard history one entry at a time; release to paste.
- Preview images alongside text clips.
- Configure the full bezel UI, including opacity, corner radius, border, fonts, and margins.
- Use an Omarchy preset with live theme updates when the active theme changes.
- Run opt-in clipboard hooks and text transforms.
- Access clipboard history through a local API and MCP tools.
- Inspect clipboard statistics in the settings app.

## Platforms

Flycut supports Hyprland and Omarchy, X11, GNOME, macOS, and Windows. Platform integration and available features vary by desktop environment.

## Install

macOS (Homebrew cask, installs FlyCut-rs.app and the `flycut-rs` CLI):

```sh
brew install --cask davidawad/tap/flycut-rs
```

Linux (Homebrew formula with a user service):

```sh
brew install davidawad/tap/flycut-rs-linux
brew services start flycut-rs-linux
```

Or install the latest source with Cargo:

```sh
cargo install --git https://github.com/davidawad/flycut-rs flycut-rs
```

Prebuilt binaries are available from the [GitHub Releases](https://github.com/davidawad/flycut-rs/releases) page.

## Install on Omarchy

Install build dependencies and build the Arch package for either supported architecture:

```sh
sudo pacman -S --needed base-devel git rust wl-clipboard xclip
git clone https://github.com/davidawad/flycut-rs
cd flycut-rs/packaging/arch
makepkg -si
```

The PKGBUILD supports `x86_64` and `aarch64`. It installs the daemon, a systemd user unit and two Hyprland snippets. Enable the daemon:

```sh
systemctl --user enable --now flycut-rs
```

## macOS

Build the agent app bundle with `ci/package-macos.sh aarch64-apple-darwin` (or
`x86_64-apple-darwin`) and launch `FlyCut-rs.app`. The app is an `LSUIElement`
agent and keeps history in `~/Library/Application Support/flycut-rs`. The
default global hotkey is `CMD SHIFT V`; change it with `hotkey.macos` in
`config.json`. At startup the daemon checks, and prompts for, two grants and
logs each one (`macOS privacy permissions accessibility=… post_events=…
input_monitoring=…`), with a warning naming the missing one:

- **System Settings → Privacy & Security → Accessibility**: the synthesized
  Cmd+V paste and global key monitoring.
- **System Settings → Privacy & Security → Input Monitoring**: seeing the
  hotkey's modifiers released while another app is frontmost.

Add `FlyCut-rs` (or the `flycut-rs` binary when run from a terminal) to both
lists, then quit and reopen it; macOS applies grants on the next launch.

While the bezel is shown it takes keyboard focus without activating FlyCut-rs:
V or Down steps older, Shift+V or Up steps newer, Home and End jump, 1-9 and 0
select positions 1-10, Delete removes the entry, Return pastes it and Escape
cancels. Releasing the hotkey's modifiers pastes, as on Linux. Scripts can press
the same keys without synthetic OS events: `flycut-rs ctl key <name>` with
`v`, `shift+v`, `up`, `down`, `home`, `end`, `0`-`9`, `delete`, `return`,
`escape` or `release`. Run the daemon with `RUST_LOG=debug` to log every
hotkey press, bezel key and modifier release.
The scissors menu-bar item lists recent entries; choose one to paste it, or use
**Clear history** and **Quit** from the same menu.

Then add the hotkey. Omarchy now configures Hyprland in Lua; copy the Lua snippet and load it from your Lua config (for example with `dofile(os.getenv("HOME") .. "/.config/hypr/flycut-rs.lua")`):

```sh
mkdir -p ~/.config/hypr
cp /usr/share/flycut-rs/flycut-rs.lua ~/.config/hypr/flycut-rs.lua
```

It contains `hl.bind("SUPER + SHIFT + V", hl.dsp.exec_cmd("flycut-rs ctl show"))`. With a hyprlang config (`hyprland.conf`) use the `.conf` snippet instead:

```sh
cp /usr/share/flycut-rs/flycut-rs.conf ~/.config/hypr/flycut-rs.conf
printf '\nsource = ~/.config/hypr/flycut-rs.conf\n' >> ~/.config/hypr/hyprland.conf
hyprctl reload
```

Both bind `SUPER SHIFT V` to `flycut-rs ctl show` and carry a commented reverse bind (`ctl show --reverse`). Clipboard history is stored under `$XDG_DATA_HOME/flycut-rs/history.json` or `~/.local/share/flycut-rs`. `flycut-rs ctl history` lists entries; `flycut-rs ctl capture` can still add text from stdin. Set `linux.backend` in `~/.config/flycut-rs/config.json` to `auto`, `wayland`, `gnome` or `x11`; `auto` selects GNOME, then other Wayland sessions, then X11 from session variables. Wayland/GNOME clipboard capture requires `wl-paste`; X11 capture requires `xclip`.

The Hyprland snippets define a temporary `flycut` submap. While the bezel is open, V cycles through entries while arrow and digit keys reach the bezel instead of Omarchy's window/workspace bindings. Escape cancels and releasing Super or Shift resets the submap. The daemon also resets it at startup, which recovers from a prior daemon crash. Set `hyprland.submap` in `config.json` to the same submap name used in the snippet; set it to `""` to disable switching. On sway, GNOME, X11 and other compositors, key interception depends on that compositor's global shortcut and exclusive keyboard support; configure a compositor-specific mode if its global binds take precedence.

Live Hyprland check: put at least three distinct entries in history, hold Super+Shift and tap V three times, then tap Up and a digit before releasing. Up should select a newer entry, the digit should select its numbered entry, and neither should switch windows or workspaces. Releasing either modifier should paste the current selection and restore normal Hyprland binds; Escape should cancel and restore binds without pasting.

### How the bezel behaves

On wlroots compositors (Hyprland, sway) the daemon watches the clipboard over its own data-control connection. `ctl show` maps a layer-shell bezel on the focused output (Hyprland's focused monitor) at the newest entry, with exclusive keyboard focus.

- **Cycling.** Hyprland's key binds win over the bezel's keyboard focus, so every further `V` tap with Super+Shift still held arrives as another `ctl show`. Like Flycut's hotkey while the bezel is shown, `ctl show` on a visible bezel steps to the next older entry (wrapping when `bezel.wraparound` is set); `ctl show --reverse` (or `ctl prev`) steps newer, for a Shift-style reverse bind. Compositors that do deliver keys to the bezel keep the in-bezel keys: `V` or Down steps older, Up steps newer, digits jump, Delete removes, Escape cancels. When the hotkey includes Shift, Shift does not reverse direction.
- **Hyprland submap.** While open, the configured submap keeps global arrow and workspace binds from consuming Up and digits. `V` remains bound to `ctl show`; releasing either hotkey modifier or pressing Escape leaves the submap. Other compositors may have their own equivalent keybinding modes; Flycut only manages the Hyprland submap.
- **Paste on release.** Releasing the modifiers (or Return when `bezel.sticky` is set) unmaps the bezel, puts the entry on the clipboard and, with `paste.set_primary` (default true), on the primary selection too, waits `paste.settle_delay_ms`, and types the paste chord through a virtual keyboard. The primary selection matters for Alacritty, whose Shift+Insert pastes PRIMARY. The chord follows Omarchy's `keys.lua`: `paste.super_v_classes` (wezterm, frankenterm, emacs, neomacs) get `SUPER V`; windows Hyprland tags `terminal` (`paste.terminal_tags`, Omarchy's terminal tag) or that match `paste.terminal_classes` get `SHIFT INSERT`; everything else gets `paste.default_chord` (`CTRL V`).
- **Shown with nothing held.** `ctl show` from a launcher or a terminal opens the bezel with no modifier held. With `bezel.unheld = "sticky"` (default) it stays open until Return (paste), Escape, or a click (on the bezel pastes, beside it closes); `"paste"` pastes the newest entry at once.
- **Look.** The bezel follows docs/design/visual.md: one entry with its type, "N of M", the history rail, a size line and key hints, horizontally centred with its middle at `bezel.vertical_anchor` percent of the output height. Every colour and font comes from the resolved theme: the Omarchy current theme (`colors.toml`, else `alacritty.toml`, else `walker.css`, live-reloaded on theme switch) or the XDG appearance portal, with the shipped fallback palettes for anything missing. With `a11y.enforce_contrast` (default) text is nudged and the panel opacity raised until text meets `a11y.min_contrast` over any backdrop.
- **Logs.** The daemon logs at `info` by default (`log.level`; `RUST_LOG` wins when set): startup, backend, theme source and colours, and each paste's target window and chord. Entry text is never logged.
- **Tray.** The tray icon is a StatusNotifierItem. If no StatusNotifierWatcher is running (a bar without a tray module, or one started after the daemon) the daemon logs it once at `info` and registers as soon as a watcher appears on the session bus; it waits on D-Bus name-owner signals and does not poll. Waybar shows it with its `tray` module.

GNOME sessions poll `wl-paste`. X11 sessions use XFixes to watch and own CLIPBOARD (and optional PRIMARY), grab the configured global shortcut, show the shared CPU-rendered bezel, and synthesize paste with XTest. X11 translucency uses an ARGB visual when a compositor is running and an opaque themed surface otherwise; `xclip` polling is the fallback if the X11 frontend cannot start.

Configuration defaults are in [config/defaults.toml](config/defaults.toml), with the schema in [config/schema.json](config/schema.json). Bezel navigation is configured under `ui.keys`; `ui.hints` controls the footer guide, and `ui.labels` controls kind names, metadata and visible copy. `bezel.show_kind_chip`, `bezel.show_sticky_chip`, and `bezel.show_position` independently control the header. Set `bezel.stealth` to `true` to cycle entries without opening the bezel; releasing the hotkey still pastes the selected entry, and history remains available from the settings app and tray. Use `bezel.elements.<element>` to override visibility, colors, opacity, font, padding, radius, and border properties for individual parts such as `panel`, `body`, `meta`, `rail`, and `keycaps`. Use `bezel.styles.<kind>` to override body appearance for `text`, `url`, `code`, `path`, `email`, `color`, `number`, `image`, `empty`, and `whitespace` entries; kind values take precedence over matching body-element values. Image previews preserve their source aspect ratio and use `images.preview_max_width` and `images.preview_max_height` as logical-pixel bounds; `images.preview_max_scale_percent` defaults to `100` to avoid enlarging small images. Regenerate the shipped JSON/TOML defaults and schema after changing config keys with `cargo run --bin generate-config`. Empty bezel color overrides mean “follow the OS theme”; toolkit and theme adapter decisions are in [docs/design/toolkit.md](docs/design/toolkit.md).

Color settings also accept names from the active Omarchy `colors.toml` palette
(for example `accent`, `muted`, `selection`, `background`, `lighter_background`,
`red`, and `color0` through `color15`); the names update with the live theme.
Set `ui.style.preset` to `omarchy` for square corners, an accent border, and no
shadow. Hyprland rounding, border size, and `decoration:active_opacity` seed
only unset preset values; explicit bezel and font keys keep precedence. When an
Omarchy theme is present and the preset is `none`,
`settings.recommended_preset` reports `omarchy` as a suggestion without changing
the selected preset.

Entry-kind appearance overrides live under `bezel.styles`: keys such as
`bezel.styles.code.foreground`, `.background`, `.font_family`, and `.font_size`
override the selected entry's body styling. Supported kinds include `text`,
`url` (also used for links), `code`, `path`, `email`, `color`, `number`,
`image`, and `empty`; omitted or invalid values inherit the normal bezel
appearance. Set `bezel.stealth` to `true` to request hidden cycling; full
cross-platform daemon integration is still in progress.

Executable clipboard hooks are opt-in and configured under `hooks.rules`; see [docs/hooks.md](docs/hooks.md) for the JSON protocol, policies, and examples.

Clipboard transforms are configured under `transforms`. The built-ins are `lowercase`, `uppercase`, `title`, `trim`, `collapse_whitespace`, `strip_formatting`, `url_clean`, `json_pretty`, `json_minify`, `base64_encode`, `base64_decode`, `sort_lines`, and `dedupe_lines`. Transforms are off by default. Set `transforms.enabled = true`, then set `pipeline_on_copy` or `pipeline_on_paste` and the ordered `copy_pipeline` or `paste_pipeline` names. Custom executable transforms use the same JSON stdin/stdout hook protocol; see [docs/transforms.md](docs/transforms.md). Clipboard text is never logged.

The opt-in versioned control socket, localhost HTTP/WebSocket API, and MCP tools are documented in [docs/api.md](docs/api.md).

The planned typed metadata, live paste modifiers, registry-driven agent API, and built-in plugin packs are specified in [docs/design/system.md](docs/design/system.md), [docs/design/metadata.md](docs/design/metadata.md), [docs/design/modifiers.md](docs/design/modifiers.md), [docs/design/plugin-packs.md](docs/design/plugin-packs.md), and sequenced in [docs/design/plan.md](docs/design/plan.md).

Run `flycut-rs settings` to open the separate, schema-generated settings window. Its Statistics tab reads local aggregate usage from the daemon and can export or reset it. Collection is opt-in with `stats.enabled = true`; see [docs/design/settings.md](docs/design/settings.md).

## Workspace

- `flycut-core`: configuration key inventory, clipboard history, and bezel state machine; no platform dependencies.
- `flycut-ui`: theme data and platform adapter trait.
- `flycut-linux`: Linux-specific event policy, theme parsing, and focused-window chord selection.
- `flycut-windows`: Win32 clipboard, hotkey, keyboard-hook, bezel, and paste adapter. Construct `WindowsPlatform` from the shared `flycut_core::config::Config` so its Windows behavior uses typed settings.

- `flycut-macos`: macOS pasteboard, Carbon hotkey, flags-changed release, paste, and AppKit bezel adapter.
- `flycut-rs`: daemon and `ctl` local control CLI.

## Development

```bash
cargo test -p flycut-core --test history --test bezel
ci/e2e-wayland.sh   # headless sway: V taps, repeated ctl show/--reverse, unheld sticky, primary paste
cargo run -- ctl help
cargo build --release
```

Releases (semver from conventional commits, with Linux, macOS and Windows artifacts built in one job) are described in [docs/release.md](docs/release.md): `ci/release.sh --apply auto`, then `ci/package-all.sh`. A release's `PKGBUILD` installs the prebuilt tarball as `flycut-rs-bin`.

The in-repo check script is `ci/quality.sh`; run it before sending changes.

## Screenshots

See [the showcase](docs/showcase.md) for rendered examples and instructions for regenerating them.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for build, test, and contribution basics.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
