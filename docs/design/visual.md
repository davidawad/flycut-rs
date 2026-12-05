# Visual system

Status: the bezel part is implemented on Linux (); the tray menu and settings window parts are still proposals. Reference mockups live in `docs/design/mockups/` (open the `.html` files directly; pick a theme in the top bar). The mockups compute tokens with the algorithm below, so what you see is what the numbers say.

Implementation map:

- Token resolution and accessibility enforcement: `flycut_ui::tokens::resolve` (`crates/ui/src/tokens.rs`), checked against the Accessibility table below in `crates/ui/tests/tokens.rs`. The fallback palettes are the data file `crates/ui/data/fallback-palettes.toml`.
- Content rules, meta line, rail window and hints: `flycut_ui::content`.
- Wayland renderer: `flycut_linux::bezel::BezelRenderer` (one entry, chips, "N of M", body ratchet, meta, rail with walls or chevrons, keycap hints, shadow layers, sticky accent border, output buffer scale).
- Omarchy inputs: `accent`, else `color4`, else `selection_background`; `color1` for danger; `alacritty.toml` `colors.primary`/`colors.normal`; `walker.css` `@define-color`. The UI font is fontconfig `monospace` on Omarchy.
- Config keys implemented so far: `bezel.vertical_anchor`, `bezel.width_em`, `bezel.min_width_px`, `bezel.max_width_px`, `bezel.screen_inset`, `bezel.padding_x`, `bezel.padding_y`, `bezel.section_gap`, `bezel.line_height_percent`, `bezel.rail_height`, `bezel.rail_gap`, `bezel.rail_tick_width`, `bezel.chip_padding`, `bezel.chip_radius`, `bezel.keycap_padding`, `bezel.keycap_radius`, `bezel.keycap_border_width`, `bezel.body_lines`, `bezel.body_chars`, `bezel.border_width`, `bezel.shadow`, `bezel.show_meta`, `bezel.show_rail`, `bezel.show_hints`, `theme.font_ui`, `theme.font_mono`, `a11y.enforce_contrast`, `a11y.min_contrast`. Not yet: density, fades, blur, high contrast, reduced motion and transparency, `bezel.anchor_output` (the focused output is used), per-element font and color overrides beyond `bezel.foreground`/`bezel.background`.

## Rationale

flycut-rs is used for under a second at a time, mid-sentence, with the modifiers still held. The design serves three jobs in this order: (1) tell me which entry this is, (2) tell me where I am in history, (3) tell me what the keys do. Everything else is quiet.

Decisions:

- The memorable element is the history rail: one tick per entry, the current one tall and in the accent colour. Nothing else on the bezel uses the accent, so the eye goes there. It shows "3 of 50" as a shape, makes first, last and only entries obvious (walls at the ends), and costs a handful of rounded rects.
- The tray icon is the bezel's own anatomy: a rounded outline over four ticks.
- On Omarchy the interface font is the user's monospace font, because the whole desktop is mono. Elsewhere it is the platform UI font. Code entries always use the monospace token, so they differ by a surface inset as well as by face.
- Structure carries information: borders mark the sticky state, chips name the entry type, walls mark ends. No decorative gradients, no numbered eyebrows, no all-caps labels. Labels are sentence case.
- Colour is never the only carrier: sticky is a chip with text, paused is a slashed icon, a changed setting has a reset button, errors have text.
- The bezel is drawn with rounded rects, solid or translucent fills, one border, text and stacked-alpha rects for the shadow. Blur is optional and only used if the OS composites it.

Review notes: first plan was a left "spine" strip carrying the position number. It was cut because the rail already encodes position and the spine competed with the chip. Hints were made optional (`bezel.show_hints`) because people who hold the hotkey do not read them, but they teach new users.

## Tokens

All values are resolved once per theme change (and on opacity or config change) into a `ResolvedTheme`; renderers read only tokens. Config overrides win over OS values: `bezel.*` > `theme.*` > OS source > built-in fallback palette. The built-in fallback palettes (generic light and dark below) are data files shipped with the app, not code constants.

### Inputs

| Token | Meaning | Omarchy (`colors.toml`, else `alacritty.toml`, else `walker.css`) | freedesktop portal | macOS | Windows | Fallback |
| --- | --- | --- | --- | --- | --- | --- |
| `color.bg` | Surface of the bezel and windows | `background` | none; use fallback palette for the portal `color-scheme` (1 dark, 2 light) | `NSColor.windowBackgroundColor` resolved in effective appearance | `UISettings` `UIColorType.Background` | light `#f6f5f4`, dark `#242424` |
| `color.fg` | Primary text | `foreground` | fallback palette | `NSColor.labelColor` | `UIColorType.Foreground` | light `#241f31`, dark `#ebebeb` |
| `color.accent` | Selection, focus, rail | `accent`, else `color4`, else `selection_background` | portal `accent-color` where offered, else fallback | `NSColor.controlAccentColor` | `UIColorType.Accent` | light `#3584e4`, dark `#78aeed` |
| `color.danger` | Errors, destructive actions | `color1` | fallback | `NSColor.systemRedColor` | fallback | light `#c01c28`, dark `#ff7b63` |
| `appearance` | light or dark | luminance of `background` (existing `is_light`) | `color-scheme` | `effectiveAppearance` | system dark-mode setting | dark |
| `font.ui` | Interface font | the terminal monospace font (fontconfig `monospace`) | fontconfig `sans` | `NSFont.systemFont` | Segoe UI Variable | `sans-serif` |
| `font.mono` | Code font | same as `font.ui` | fontconfig `monospace` | SF Mono | Cascadia Mono | `monospace` |

Where an OS exposes a semantic colour for a derived token (macOS `secondaryLabelColor`, `separatorColor`, `controlBackgroundColor`), the adapter may supply it as an override for that derived token; otherwise the derivation below applies on every platform. Omarchy's `color0` to `color15` are deliberately not used for neutrals: in gruvbox `color0` and `color8` equal the background, and in tokyo-night `color8` is 1.4:1 on the background.

### Derived tokens

`mix(a, b, t)` is per-channel sRGB interpolation. "Worst-case backdrops" means the bezel background composited at the effective opacity over pure black and over pure white; every contrast target must hold on both, because the window behind a translucent bezel is unknown. `ink` is white for dark themes (background luminance below 0.4) and black otherwise. `ensure(c, target)` mixes `c` toward `ink` in 2% steps until its contrast on both backdrops meets `target`.

| Token | Derivation | Contrast target | Used for |
| --- | --- | --- | --- |
| `color.fg` (effective) | `ensure(fg, a11y.min_contrast)`; if unreachable, raise effective opacity in 5% steps | 7:1 default (`a11y.min_contrast`), 12:1 in high contrast | entry text, position number |
| `color.fg_muted` | `ensure(mix(bg, fg, 0.68), 4.5)` | 4.5:1 | chip text, meta line, hints, URL scheme and path |
| `color.fg_faint` | `ensure(mix(bg, fg, 0.45), 3)` | 3:1 | whitespace glyphs, dimmed hints, rail ticks, wrap arrows |
| `color.surface` | `mix(bg, fg, 0.06)` | none (fill) | chips, code inset, settings sidebar |
| `color.border` | `mix(bg, fg, 0.28)`; `fg` in high contrast | none (decorative); see Accessibility | bezel outline, dividers, wall ticks |
| `color.accent` (effective) | `ensure(accent, 3)` | 3:1 (non-text) | selected tick, sticky border and dot, focus ring, selected menu row |
| `color.on_accent` | whichever of `bg`, `fg` contrasts more with accent; if under 4.5, black or white | 4.5:1 | text on accent fills |
| `color.danger` (effective) | `ensure(danger, 4.5)` | 4.5:1 | validation errors, destructive confirm |
| `color.hover` | `mix(bg, fg, 0.08)` | none | row hover |
| `color.selection` | `mix(bg, accent, 0.18)` | text on it stays at `fg` | selected sidebar item, search highlight |
| `color.shadow` | `mix(bg, black, 0.92)` | none | shadow layers |
| `alpha.bg` | `bezel.opacity / 100`, or 1 in high contrast or reduced transparency | n/a | background fill alpha |

### Metrics

Everything scales from `bezel.font_size` (`f`, default 16). The spacing unit is `u = f / 4 * density`, with density 0.75 (compact), 1 (normal), 1.25 (roomy), so one key rescales the whole bezel. Lengths are logical pixels multiplied by the output scale. Values below are for the defaults (f = 16, u = 4).

| Token | Formula | Default | Meaning |
| --- | --- | --- | --- |
| `space.1` to `space.6` | u x 1, 2, 3, 4, 6, 8 | 4, 8, 12, 16, 24, 32 | gaps and padding |
| `radius.bezel` | `bezel.corner_radius` | 12 | outer radius |
| `radius.inner` | radius.bezel / 2 | 6 | chips, code inset |
| `radius.menu` | radius.bezel x 0.67 | 8 | tray menu and window |
| `border.width` | `bezel.border_width` | 1 | outline |
| `font.size.body` | f | 16 | entry text |
| `font.size.header` | f x 0.875 | 14 | position |
| `font.size.small` | f x 0.75 | 12 | chip text, meta, hints |
| `font.size.code` | f x 0.9375 | 15 | code entries |
| `font.size.ui` | `theme.font_size_ui` | 14 | settings, custom tray menu |
| `line.height` | round(f x 1.375) | 22 | all body lines, so mono and prose align |
| `font.weight.strong` | 600; use 700 if the face lacks 600, never synthesize | | position number, URL host |
| `shadow.layers` | 3 rounded rects, offsets y = u/2, u, 2u, growth u/2, 3u/2, 3u, alpha 8%, 5%, 3% of `color.shadow` | | fake soft shadow, no blur |
| `motion.fade` | `bezel.fade_ms` | 90 ms | fade in and out; 0 when reduced motion |

Typography: `font.ui` at regular and semibold only; tabular figures for "3 of 50" and the meta line so the digits do not jitter while cycling; line length is bounded by the 30 em bezel width (about 53 characters of body text at the default).

## Bezel anatomy

Default bezel is 30 em wide (480 px), `max-width` 90% of the output. Horizontally centred; the top edge is placed so the bezel's vertical centre sits at `bezel.vertical_anchor` percent of the output height (default 42, optically above centre). It appears on the output named by `bezel.anchor_output` (default: the focused window's output).

```
+----------------------------------------------------+  radius 12, border 1, fill alpha 90
|  pad 12 top / 16 sides                              |
|  [text]  [sticky]                          3 of 50  |  header 24 tall, chip 20 tall, 8 gap
|  gap 8                                              |
|  Meeting moved to Thursday at 2pm. Can you send     |  body: 3 to 6 lines x 22
|  the revised agenda before then? ...                |
|  gap 8                                              |
|  144 chars                              +296 chars  |  meta 18 tall, 12 px, muted
|  gap 8                                              |
|  ||||||:|||||||||||||||||||||||||||||||||||||||||||  |  rail 20 tall; tick 3 x 8, selected 3 x 16
|  gap 8                                              |
|   [V] older  [Shift][V] newer  release to paste ... |  hints 20 tall, 12 px
|  pad 12 bottom                                      |
+----------------------------------------------------+
```

Height at defaults with six body lines: 12 + 24 + 8 + 132 + 8 + 18 + 8 + 20 + 8 + 20 + 12 = 270 px; with the three-line minimum: 204 px. Bands for the meta line, rail and hints disappear (with their gaps) when their `show_*` key is false.

Rules:

- Header: left, a type chip (`text`, `link`, `code`, `whitespace`, `empty`), then in sticky mode a second chip `sticky` with an accent dot. Right, position as "N of M": N in `font.weight.strong` and `color.fg`, the rest muted. 1 is the newest entry.
- Body height is a ratchet: it is at least three lines and, within one show, never shrinks, so cycling does not make the HUD jump. It resets when the bezel hides.
- Rail: one tick per entry, newest at the left. Tick pitch is 1.5u (6 px). Capacity is floor((inner width) / pitch). When the history is longer, show a window centred on the selection, and a dimmed (55%) tick at an edge means more entries lie beyond it. At the newest or oldest entry (without wraparound) draw a wall, a 2 px by 16 px tick in `color.border`; with wraparound draw a faint chevron instead. A single entry draws one selected tick and no walls.
- Hints: `V older`, `Shift V newer`, then `release to paste` and `Esc cancel` (held mode) or `Enter paste` and `Esc close` (sticky). Keycaps are 1 px bordered rounded rects with `color.surface` fill. A direction that cannot move (end of history without wraparound, or only entry) is drawn at 45% opacity.
- Focus: the bezel is a modal HUD and has no focus ring. Its accessible name is "N of M, type: first 80 characters"; it is announced when it opens and on every selection change.
- Sticky: border becomes `color.accent` at the same width, chip and hints change as above. Nothing moves.

### Content rules

Classification runs on the raw text, in this order: empty, whitespace-only, link, code, text. Layout input is capped at `bezel.body_chars` (800) grapheme clusters; everything after is dropped before shaping and counted as hidden.

| Entry | Detection | Rendering | Wrap | Truncation |
| --- | --- | --- | --- | --- |
| Text | default | `font.ui`, `color.fg` | Soft wrap at word boundaries; hard newlines kept; 2 or more consecutive blank lines collapse to one; tabs expand to `bezel.tab_width`; a word wider than the line breaks at any grapheme | After `bezel.body_lines` visual lines the last line is cut and ends with an ellipsis. Meta row right side: "+N lines" if the source has more than one line, else "+N chars" |
| Link | trimmed text matches `scheme:` followed by non-space, or `www.` | scheme and path `color.fg_muted`, host `font.weight.strong` | Break opportunities after `/ ? & = # .`; else any grapheme | Same as text; the host is first so it always survives |
| Code | at least 3 lines and either 2 or more lines indented 2+ spaces or a tab, or the first two lines end in `{`, `}` or `;`; disabled by `bezel.code_detect` | `font.mono` at `font.size.code` on a `color.surface` inset with `radius.inner` and `space.2` padding | None. Each line clips at the inset edge with an ellipsis in the last cell | Lines beyond `bezel.body_lines` are dropped, last visible line ends with an ellipsis, meta shows "+N lines" |
| Whitespace only | `trim()` is empty, non-empty | space drawn as `·`, tab as `→`, newline as `↵`, in `color.fg_faint`; meta row counts them ("7 spaces, 1 tab, 2 newlines"). With `bezel.show_whitespace` off, drawn blank | Hard newlines kept | Same line cap |
| Empty | length 0 | "Empty entry" in `color.fg_muted`, no glyph | none | none |
| Multi-line text | text with newlines | like text, line structure kept | per line | per text rule |

Other facts: right-to-left text is shaped per paragraph with the bidi algorithm and left-aligned by paragraph direction; emoji use a colour font when one is present, otherwise the shaper's fallback glyph; non-text clipboard offers never reach history (see `accepts_clipboard_offer`). Ellipsis is a single U+2026. If a glyph (`·`, `→`, `↵`) is missing from every available font, draw it as a small rect or line instead of a tofu box.

## Tray menu

The menu is drawn by the OS (StatusNotifierItem dbusmenu, NSMenu, Win32 popup), so tokens do not reach it; what the design controls is structure, labels and the icon. `tray.render = custom` draws the same structure with the CPU renderer using `radius.menu`, `font.size.ui` and the tokens above (mockup: `tray.html`).

```
  50 entries, newest first        (disabled header)
1 https://github.com/basecamp/omarchy/…
2 Meeting moved to Thursday at 2pm. Ca…
3 fn cycle(&mut self, input) ↵ match (…
  ... up to tray.display_num rows, digit 0 is the tenth
------------------------------------------
  Favorites                              >
✓ Pause capture
  Clear history…
------------------------------------------
  Settings…                         Ctrl+,
  Quit flycut-rs                    Ctrl+Q
```

- Row label: trim; collapse runs of spaces and tabs to one space; each newline plus its surrounding blank space becomes ` ↵ `; truncate to `tray.display_len` graphemes ending with an ellipsis; whitespace-only becomes "(whitespace, N chars)"; empty becomes "(empty)". Mnemonic digits 1 to 9 then 0 for rows 1 to 10; rows past 10 have no digit.
- Choosing a row does `tray.click_action` (paste, falling back to copy when the previous focus cannot be restored). No icons per row.
- Empty history shows two disabled lines: "Nothing copied yet" and "Copy some text and it shows up here".
- "Clear history…" asks for confirmation. "Pause capture" is a check item; while paused a disabled "Capture paused" line appears above the separator and the icon is slashed at 35% on the ticks.
- Icon: 20 px, single 1.6 px stroke, no fill, recoloured with `color.fg` (or the colour of `tray.icon_style`); the slash, not colour, signals pause. macOS uses it as a template image.

## Settings window

The window is generated from the config schema; nothing is hand-laid-out per key. Default size 1040 by 640, minimum 640 by 480. Mockup: `settings.html` (rows are built from a JS copy of the schema).

### Schema annotations the generator needs

`config/schema.json` today carries type, bounds and default. Add per key: `title` (user words), `description` (the existing `doc`), `group` (sub-heading inside a section), `unit`, `format` (`color`, `chord`, `csv-list`, or `enum` with `enum` and `x-labels`), `x-restart` (needs restart), `x-platform` (hide on other OSes), `x-moved-from` (alias for a renamed key). `config::Kind` must gain `Enum`, `Color`, `Chord` and `List` so the Rust key inventory and the schema stay one source.

### Layout

```
+--------------------------------------------------------------------------+
| flycut-rs settings                                                    x  |
+-------------+------------------------------------------+-----------------+
| [Search /]  | Bezel                                    | Preview         |
|             | The popup shown while you cycle...       | [ live bezel ]  |
| History     | Behavior                                 | [Text Link ...] |
| Bezel    3  |  o Stay open until Enter or Esc  [ ]  R  |                 |
| Tray        |    bezel.sticky                          |                 |
| Hotkey      |  o Preview lines   ---o---  [ 6 ]  R     |                 |
| Paste       | Look ...                                 |                 |
| Theme       |                                          |                 |
| Accessibility|                                         |                 |
| This window |                                          |                 |
| ----------- |                                          |                 |
| Open config |                                          |                 |
| Reset section|                                         |                 |
| Reset all.. |                                          |                 |
| 3 of 61 chg |                                          |                 |
+-------------+------------------------------------------+-----------------+
```

- Sidebar: one entry per config section, in schema order (History, Bezel, Tray, Hotkey, Paste, Theme, Accessibility, This window). An accent pill shows the number of changed keys in a section. The footer has "Open config file", "Reset this section", "Reset everything…" and a count "N of M changed".
- Content: a section title, a one-line description, then rows grouped under the schema `group` headings (Bezel: Behavior, Content, Look, Colours; Theme: Base colours, Derived colours, Fonts).
- Row: changed-dot (accent, 7 px), title, description, key path in monospace (`settings.show_key_paths`), the control, and a Reset text button. The Reset column is always reserved and hidden when the value equals the default, so rows never shift.
- Controls by type: bool = switch; int = slider plus numeric field with unit; enum = segmented control (up to 4 choices) or select; text = input; colour = swatch and hex field whose placeholder shows the resolved OS value ("follows OS (#1a1b26)"), empty means follow OS; chord = keycaps plus a Record button; list = removable chips and an add field. Invalid input shows an error under the row, is not saved, and the previous valid value stays live.
- Preview (right column, hidden under 1100 px or when `settings.live_preview` is false): the real bezel renderer, at 60% scale, fed the draft config on every change. Chooser: Text, Link, Code, Blank.
- Applying: every change is written to the config file atomically and applied at once; there is no OK or Apply. Reset shows a toast "Reset bezel.opacity to 90. Undo". Keys flagged `x-restart` show "Takes effect after restart" under the row. External edits to the file are picked up live and the changed row flashes its dot.

### Search and keyboard

- `/` or Ctrl+F focuses search; Esc clears it, then leaves it.
- Search matches title, description, key path and section name; every space-separated term must match. While searching, the content shows all matching rows across sections under section headings, sidebar counts become match counts, non-matching sections are hidden, and matched text gets the selection highlight with an accent underline. Empty result: "No settings match “xyz”. Search by name, description or key, for example opacity or bezel.sticky." with a Clear search button.
- Tab order: search, sidebar, rows. Each row is focusable; Up and Down move between rows, Space toggles a switch, Left and Right adjust a slider by 1 (Shift: 10), Delete or Backspace resets the focused row, Enter enters the row's control. Focus ring: 2 px `color.accent`, offset 2 (inset on rows).
- Reset section and Reset everything are undoable from the toast; Reset everything also asks first.

## Accessibility

Targets: primary text 7:1 (`a11y.min_contrast`, AAA; lower to 4.5 for AA), secondary text 4.5:1, non-text indicators 3:1, measured on both worst-case backdrops. Results from the mockup algorithm (`derive` in every mockup file), at `bezel.opacity` 90 and 60:

| Theme | fg from theme | fg after enforcement | muted | faint | accent | on_accent | danger | border |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| tokyo-night (90) | `#a9b1d6` 6.02 | `#bac1de` 7.12 | 4.55 | 3.03 | 5.05 | 6.79 | 4.80 | 1.43 |
| catppuccin-latte (90) | `#4c4f69` 5.65 | `#3e4156` 7.09 | 4.53 | 3.12 | 3.48 | 4.91 | 4.54 | 1.29 |
| gruvbox (90) | `#d4be98` 6.01 | `#deceb1` 7.02 | 4.57 | 3.04 | 4.37 | 5.94 | 4.57 | 1.49 |
| generic light (90) | `#241f31` 11.75 | unchanged | 4.57 | 3.11 | 3.10 | 4.99 | 4.65 | 1.43 |
| generic dark (90) | `#ebebeb` 9.54 | unchanged | 4.95 | 3.00 | 4.92 | 6.71 | 4.57 | 1.70 |
| tokyo-night (60) | 2.14 | `#f6f7fb` 7.03, effective opacity raised to 75 | 4.52 | 3.06 | 3.06 | 6.94 | 4.57 | 1.08 |
| catppuccin-latte (60) | 2.52 | `#0e0e13` 7.07, opacity raised to 65 | 4.56 | 3.06 | 3.05 | 7.34 | 4.53 | 1.27 |

Findings. The three Omarchy themes' own foregrounds are 5.6 to 6.0:1 in the worst case, below 7:1, so the enforcement step nudges them slightly (a few percent toward white or black) and does not change their hue. At 60% opacity the theme foreground falls to about 2:1 over a hostile backdrop; the renderer raises the effective opacity (to 65 to 80%) and nudges text rather than letting it go unreadable. `bezel.opacity` is the user's wish, `alpha.bg` is the resolved value; the settings preview shows the resolved one. `a11y.enforce_contrast = false` turns all of this off.

The 1 px border is 1.1 to 1.7:1. It is decorative: the bezel's edge is defined by the fill, the shadow layers and the surface of the hint keycaps. The sticky border uses the accent (at least 3:1). In high contrast the border is `color.fg`, 2 px.

Other:

- High contrast (`a11y.high_contrast`, auto follows the portal `contrast` setting, `NSWorkspace.accessibilityDisplayShouldIncreaseContrast`, or Windows high-contrast): opaque background, no blur, no shadow layers, fg at 12:1, border `color.fg` 2 px, muted text at 90% mix.
- Reduced transparency (`a11y.reduce_transparency`, auto follows macOS `accessibilityDisplayShouldReduceTransparency` and the Windows transparency-effects setting): `alpha.bg` 1, `bezel.blur` off.
- Reduced motion (`a11y.reduce_motion`, auto follows macOS `accessibilityDisplayShouldReduceMotion`, Windows animations-enabled, and `enable-animations` where gsettings exists): `motion.fade` 0, so the bezel appears and disappears in one frame. There is no other motion: rail ticks jump, they do not slide.
- Not colour alone: sticky chip text, pause slash, walls on the rail, reset buttons, error text.
- Minimum sizes: hints and meta are 12 px at the default font size and scale with `bezel.font_size`; settings controls are at least 24 px tall; the tray hit area is the OS's.
- Screen readers: bezel accessible name as above, settings rows are groups with label and "changed from default" state, switches use `role=switch`, segmented controls `role=radiogroup`.

## Mockups

| File | Shows |
| --- | --- |
| `docs/design/mockups/bezel.html` | Live bezel (V, Shift+V, Home, End, S sticky), 8 entry types, first, last, only, wraparound, sticky, 500-entry history, resolved token and contrast table; sliders for opacity, radius, font size, lines; high contrast toggle |
| `docs/design/mockups/tray.html` | Open menu with keyboard navigation, empty and paused states, icon states, row-length slider |
| `docs/design/mockups/settings.html` | Schema-generated settings: section nav, search, per-key reset with undo, live bezel preview, "show proposed keys" toggle |

Each page has a theme switch for tokyo-night, catppuccin-latte, gruvbox (Omarchy palettes copied from `basecamp/omarchy` `themes/*/colors.toml`), generic light and generic dark, and a font-source switch (Omarchy mono, Linux, macOS, Windows). The `#t=<theme>` URL hash selects a theme. The wallpaper behind each stage is fake content so translucency can be judged.

## Config keys the design needs

Existing keys keep their meaning. Defaults below are proposals. "Renames" keep the old key as a deprecated alias for one release.

Renames: `bezel.display_num` becomes `tray.display_num`, `bezel.display_len` becomes `tray.display_len` (the existing docs describe them as tray and row settings; the bezel itself shows `bezel.body_lines` and `bezel.body_chars`). `bezel.foreground` and `bezel.background` stay as bezel-scoped overrides that take precedence over `theme.fg` and `theme.bg`.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `bezel.show_delay_ms` | int 0 to 500 | 0 | Release modifiers within this time and the newest entry pastes without the bezel showing |
| `bezel.anchor_output` | enum focused, pointer, primary | focused | Display to show on |
| `bezel.vertical_anchor` | int 0 to 100 | 42 | Vertical centre as percent of output height |
| `bezel.width_em` | int 20 to 60 | 30 | Width in multiples of font size |
| `bezel.density` | enum compact, normal, roomy | normal | Scales the spacing unit |
| `bezel.body_lines` | int 1 to 24 | 6 | Visual lines before truncation |
| `bezel.body_chars` | int 50 to 5000 | 800 | Grapheme cap before shaping |
| `bezel.tab_width` | int 1 to 8 | 4 | Tab expansion |
| `bezel.code_detect` | bool | true | Monospace, no-wrap rendering for code |
| `bezel.show_whitespace` | bool | true | Draw whitespace glyphs |
| `bezel.show_meta` | bool | true | Meta (size) line |
| `bezel.show_rail` | bool | true | History rail |
| `bezel.show_hints` | bool | true | Key hint row |
| `bezel.border_width` | int 0 to 4 | 1 | Outline width |
| `bezel.shadow` | bool | true | Shadow layers |
| `bezel.blur` | bool | true | Blur behind, where the OS provides it |
| `bezel.fade_ms` | int 0 to 400 | 90 | Fade duration |
| `tray.display_num` | int 1 to 50 | 10 | Rows (renamed) |
| `tray.display_len` | int 1 to 500 | 40 | Characters per row (renamed) |
| `tray.click_action` | enum paste, copy | paste | What choosing a row does |
| `tray.render` | enum native, custom | native | OS menu or flycut-rs drawn menu |
| `tray.icon_style` | enum auto, light, dark, accent | auto | Icon colour |
| `hotkey.windows` | chord | `CTRL ALT V` | Windows global hotkey (`WIN+V` is taken by the OS) |
| `theme.source` | enum auto, omarchy, portal, macos, windows, fallback | auto | Where inputs come from |
| `theme.appearance` | enum auto, light, dark | auto | Force appearance |
| `theme.bg`, `theme.fg`, `theme.accent`, `theme.danger` | color | empty | Override the input tokens; empty follows the OS |
| `theme.surface`, `theme.border`, `theme.fg_muted`, `theme.fg_faint` | color | empty | Override derived tokens; empty derives |
| `theme.font_ui`, `theme.font_mono` | text | empty | Font family; empty follows the OS |
| `theme.font_size_ui` | int 10 to 24 | 14 | Settings and custom-menu font size |
| `a11y.min_contrast` | int 3 to 21 | 7 | Primary text contrast target, N:1 |
| `a11y.enforce_contrast` | bool | true | Nudge colours and raise opacity to meet targets |
| `a11y.high_contrast` | enum auto, on, off | auto | High contrast mode |
| `a11y.reduce_motion` | enum auto, on, off | auto | Fades off |
| `a11y.reduce_transparency` | enum auto, on, off | auto | Opaque bezel, no blur |
| `settings.show_key_paths` | bool | true | Show key paths in settings |
| `settings.live_preview` | bool | true | Preview column |

Resolution order for every colour: `bezel.*` override, then `theme.*` override, then the OS source named by `theme.source`, then the fallback palette; then derived tokens are computed from the result, then accessibility enforcement runs last.

## Open questions

- Whether `Theme` in `crates/ui` should become a `ResolvedTheme` with the token set above (it currently has appearance, accent, foreground and background only).
- `font.ui` on Omarchy: the terminal font is the proposed source; if Omarchy exposes a single canonical font setting, use that instead.
- Portal `accent-color` and `contrast` are only offered by newer portal versions; the fallback palette applies when they are absent.
