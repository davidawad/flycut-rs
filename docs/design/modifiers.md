# Live paste modifiers

DECIDED: model a modifier as a session-scoped, reversible selection that rebuilds preview from the entry snapshot. This makes live toggling safe even when the underlying transform is not invertible.

Live modifiers are a target bezel interaction. Current bezel cycling and paste-on-chord-release remain the base interaction; this document specifies the additional live behavior and its integration with [`system.md`](system.md).

## Interaction

While the activation chord is held (for example Cmd+Shift+V), the user may release and press Shift again without ending the chord. That edge toggles the configured modifier slot. The selected entry does not change, the bezel stays open, and preview is recomputed immediately from the original entry plus current modifier state. Releasing the activation chord commits the current preview through the normal paste path. Escape cancels. A toggle never writes to the system clipboard by itself.

Modifier options are evaluated for the selected entry's kind and effective metadata. On selection change, Flycut resolves options for the new entry and resets or carries slots only under an explicit `selection_policy`; the default is reset. An unavailable modifier is removed with a visible reason. Preview status indicates computation; stale results are discarded by session ID, entry revision, and increasing preview generation.

## Modifier definition and slots

A registry descriptor contains stable ID/version, label, slot, activation key, applicable kinds/subtypes, metadata predicates, transform references, preview renderer, and paste formats. A modifier may be pure formatting (`code.pretty`), render-only (`code.highlight`), or resolver-backed (`finance.quote`). Slots allow independent choices such as `format`, `cleanup`, and `enrichment`; each has a configured key and exclusive or multi-select policy.

Config is schema-validated. Conceptual form:

```toml
[modifiers]
enabled = true

[[modifiers.slots]]
id = "format"
key = "shift"
selection_policy = "reset"
mode = "exclusive"
allow_chord_modifier = true

[[modifiers.items]]
id = "code.pretty"
enabled = true
slot = "format"
when_kind = ["text"]
when_subtype = ["code", "json"]
pipeline = ["code.format"]

[[modifiers.items]]
id = "url.complete_scheme"
enabled = true
slot = "format"
when_subtype = ["url"]
when_metadata = ["content.url.bare"]
pipeline = ["url.add_https"]
```

Modifiers remain opt-in in the generated defaults. When configured modifiers exist but are disabled, the bezel shows a discovery hint; set `bezel.show_modifier_hint = false` to hide it. With an enabled slot, the bezel shows the available options, the active options, and the Shift keycap while a modifier can be toggled.

The schema rejects duplicate activation keys where the platform cannot disambiguate them, unknown slots or modifier IDs, invalid predicates, and missing pipeline references. `describe` includes modifier requirements and effects.

## Input handling across platforms

Modifier state is driven by key transitions while the activation session is active, not by polling key flags. Adapters emit normalized `Pressed`, `Released`, and `FlagsChanged` events with monotonic sequence and physical/logical identity where available.

On macOS, `flagsChanged` transitions are compared against prior modifier bitsets to detect Shift release/re-press while the chord remains active. The adapter distinguishes required activation modifiers from a slot key and ignores toggle events after session end.

On Wayland, an exclusive-keyboard bezel observes key press/release pairs. The adapter tracks depressed keys for the session. On X11 the keyboard grab provides equivalent transitions. Adapters report missing release visibility as a capability limitation; they do not guess from a single modifier-down snapshot. If the compositor reserves the key, config validation reports a conflict and the feature is unavailable on that backend.

The chord parser defines its exact activation keys. A slot key also used by the activation chord requires explicit `allow_chord_modifier`; its toggle is based on an in-session release/re-press edge, while release of a required chord key still follows the end-session policy. The default ends and pastes on release, preserving paste-on-release. If the platform cannot distinguish these events, config is rejected with a conflict diagnostic. The UI displays the binding summary.

## Preview, execution, and replay

Every toggle issues a dry-run preview against the immutable entry revision. Its typed result includes selected modifier IDs, transform steps, preview text/rich formats, warnings, and plan token. The same token is used on chord release. If entry, metadata, or config changed, Flycut re-runs preview before commit. A rich paste may publish plain text plus HTML/RTF; syntax highlight is a render output and does not replace plain source unless the user selected a formatting transform.

Examples:

- Code: pretty-print or autoformat text and optionally publish syntax-highlighted HTML/RTF alongside plain text.
- Bare URL: add `https://`; another slot can strip tracking parameters.
- Legal citation: italicize only the detected case-name range, preserving remaining text.
- `$MSFT`: resolve a quote using an explicitly enabled provider, show timestamp and source in preview, and pin the resolved value into the paste plan.

The bezel reports progress and diagnostics without exposing hidden clipboard payloads to logs. Provider or transform failure preserves the unmodified preview when optional; a configured required step can block paste with a typed error.

## Implementation notes (slice 4)

`flycut_core::modifiers` implements the platform-independent part. Adapters feed normalized `KeyEvent::Pressed`, `Released`, or `FlagsChanged` (full held set, diffed against the previous set) with a monotonic sequence; non-increasing sequences, auto-repeat presses, and releases of keys not held are ignored with a reason. A slot toggles on each press edge of its key; a chord key with `allow_chord_modifier` therefore toggles on its in-session release and re-press. The session ends when every remaining chord modifier is released (`release_policy = "paste"` commits, `"cancel"` closes) or on Escape. An exclusive slot cycles through its available modifiers and back to none; a `multi` slot switches every available modifier on or off together. Each toggle and selection change increments the preview generation; a computed plan is accepted only when its ticket (session, entry ID, revision, generation, active modifiers) is still current.

Config validation uses the portable input contract (release edges visible, left/right reported) and the current platform's hotkey. A backend that cannot observe releases is rejected with `unsupported_binding`, and `ModifierSession::start` refuses it rather than guessing. Dry-run is available everywhere.

## Implementation notes (slice 5)

Adapter policy is platform-independent in `flycut_core::input` and unit-tested on every host; the OS glue only forwards raw reports.

- macOS: `MacFlagsAdapter` decodes each `flagsChanged` report's flags, including the device-dependent left/right bits, into held physical keys and emits `FlagsChanged` with the full set. The device-independent bit is authoritative; Caps Lock and other flags are ignored. A report equal to the last one is a duplicate, and one timestamped before the last applied report is stale. Because each report is a full state, a missed report heals on the next; a missed release/re-press pair is invisible and never guessed. The session starts from the flags current at bezel show.
- Wayland and X11: `DepressedKeys` tracks evdev codes (X11 keycodes minus 8) for the bezel session, starting from the `wl_keyboard.enter` keys or X11 `QueryKeymap`. A press of a key already down is a repeat (auto-repeat or missed release) and is dropped; a report older than the last one for the same key (wrapping millisecond time) is stale. Modifier snapshots (`wl_keyboard.modifiers`, X11 event state) only confirm releases: a tracked key whose modifier is absent is released (`missed_release`); a modifier present without a tracked key is noted (`unobserved_press`) but never pressed, so a missed press never toggles. Focus loss (`wl_keyboard.leave`) or a failed X11 grab stops toggles and keeps the reviewed preview; the bezel's own release path still decides paste or cancel.
- Conflicts: two physical keys satisfying one binding toggle once (the session tracks the binding, not the key); side-specific bindings ignore the other side; `reserved_conflicts` rejects slot keys the desktop reserves with `reserved_key`. No reservations are currently discovered: the Hyprland bezel submap isolates compositor binds, the X11 bezel holds an exclusive keyboard grab, and macOS monitors are passive.

`flycut_core::live::LiveModifiers` is the bezel-facing controller. Daemons start a session when the bezel shows, re-select on selection change, feed adapter output, and draw `BezelPreview::text` (the plan's `text/plain`) in place of the selected entry's text; history is never modified. On commit the controller recomputes the plan in commit mode and pastes the reviewed plan when its token still verifies, otherwise the fresh plan with a `plan_recomputed` diagnostic. `flycut_core::paste::PasteOutput` derives what to write from that plan: `Base` when nothing toggled (the existing paste path re-offers captured representations), `Formats` with `text/plain` first and render formats beside it, or `Blocked` when a required step failed. Live bezel sessions use the providers configuration enables (`flycut_core::live::Resolvers`; today the finance pack's opt-in quote command): the preview reports the quote step `simulated` without calling it, the paste resolves and pins the value with an `external_value_resolved` diagnostic, and replay reuses the pin. With no provider configured, `finance.quote` reports `resolver_unavailable`. Paste records are stored by the daemon and served by `paste.records`, `paste.record`, and `paste.replay`.

The `PasteRecord` names the plan token, entry ID and revision, metadata snapshot (digest and current claims), config digest, modifier IDs and versions, step operations and versions, pinned external values, output formats (MIME, length, SHA-256, written or not), whether the base path ran, captured representations not offered beside modified output, and diagnostics. `verify_replay` compares a recomputed plan by revision, token, step operations and versions, and format digests.

Platform limits: macOS writes `text/plain`, `text/html`, and `text/rtf` as one pasteboard item. The Wayland data-control and X11 selection adapters offer text only, so rich formats are recorded `format_unavailable` there. GNOME (no in-session releases) and Windows (no adapter) report live modifiers unavailable. X11 auto-repeat of modifier keys is assumed off (the XKB default); a repeating modifier would surface as release/press pairs.

