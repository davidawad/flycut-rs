# Plugin packs

DECIDED: packs are named, versioned bundles of registry references, not a second plugin execution system. This keeps pack contents visible, composable, and manageable through the same config and introspection surfaces.

A pack enables metadata providers, modifiers, and transforms together. It may define defaults and dependency constraints, but does not silently override user configuration. Pack expansion produces an inspectable list of explicit operation IDs and versions. Individual operations remain independently disableable. Packs are opt-in except `cleanup`, whose narrowly scoped fixes are individually listed and can be disabled.

TNET-style built-in plugin packs are prior art for shipping curated bundles with the application. Flycut's pack format stays declarative and executes each operation through the same provider/transform contracts as user-installed extensions.

## Initial packs

### Engineering

- Providers: programming-language detection with confidence and source ranges; JSON and CSV structural detection.
- Modifiers: code pretty-print/autoformat; syntax-highlighted rich paste where accepted; JSON pretty formatting.
- Transforms: language-specific formatter adapters and deterministic JSON pretty-print, version-pinned and configurable.
- Requirements: formatter executables are explicit, bounded, and described; preview runs from the selected entry snapshot.

### Law

- Providers: legal citation detection, case-name ranges, jurisdiction/style, reporter, court, and year when confidently available.
- Modifiers: Bluebook-style italicization of detected case names and optional case-name formatting.
- Transforms: citation formatting scoped to recognized ranges, never a global punctuation rewrite.
- Requirements: ambiguous citations remain unchanged and produce diagnostics; style and jurisdiction are visible in config schema.

### Finance

- Providers: ticker detection for forms such as `$MSFT`, with exchange ambiguity represented explicitly.
- Modifiers: live quote interpolation and number formatting.
- Transforms: configurable decimal/currency formatting.
- Requirements: quote lookup uses a user-configured provider, explicit network permission, timeout, cache/refresh policy, attribution, and observation time. The value is pinned for preview-to-paste determinism.

### Cleanup

The cleanup pack targets accidental-copy repairs that are safe, idempotent, and conservative. Each fix is an individual transform with documented preconditions and a confidence threshold when detection is involved:

- normalize smart quotes only when the configured source/target convention is explicit;
- remove trailing horizontal whitespace while preserving intentional blank lines;
- add a scheme only to a confidently recognized bare URL;
- strip known tracking query parameters while preserving other parameters and fragments;
- unwrap PDF lines only when layout evidence supports a wrapped sentence;
- repair line-break hyphenation only when the join is unambiguous;
- normalize non-breaking spaces only in configured contexts.

No broad autocorrect or lossy cleanup runs by default. Each operation has a before/after preview and can be toggled off. “Always-correct” is a pack design bar: uncertain cases are left untouched rather than guessed.

## Pack manifest and discovery

The pack descriptor includes ID, version, summary, operation references, dependency versions, defaults, external effects, network capability, permissions, and configuration schema. `packs.list` returns compact summaries; `packs.describe` expands membership and constraints; `packs.validate` reports missing dependencies, conflicts, and invalid config without enabling the pack. Pack enablement is an explicit config edit and takes effect under declared reload policy. Resolved config reports exact expanded members.

Initially ship packs in the binary. External pack installation and signing are later work; arbitrary code is never downloaded or enabled just by selecting a pack. External hooks remain explicit executable paths under existing timeout and failure policy.

## Implementation (Slice 6)

DECIDED: manifests are `flycut_core::packs::BUILTIN_PACKS`. Each member is an exact registry ID with a pinned version; `owned` members (for example `transform.cleanup.*`, `provider.law.citation`, `provider.finance.ticker`, `modifier.json.pretty`) run only while their pack is enabled and not opted out, while shared members (the built-in classifier, `transform.code.format`, Slice 4 modifiers) stay usable without the pack. This keeps existing configurations valid while still letting each pack operation be toggled off.

DECIDED: configuration is `[packs.<id>]` with `enabled` (unset uses the manifest default), `disabled` (member IDs), and `settings`. The `packs` section of `config/schema.json`, `packs.describe`'s `config_schema`, and the settings window sections are generated from the same manifests. Suggested modifier slots apply only after an explicit `enabled = true`, never over a user's `modifiers.items` entry, and only for slots that exist.

DECIDED: `packs.list`/`packs.describe`/`packs.validate` cover declarative packs. The earlier capture plugins (`pack.pdf_unlock`, `pack.url_clean`, …) remain registry `pack` items configured under `plugins.*`.

Validation codes: `missing_dependency` (unregistered member or dependency, dependency below its minimum version, a formatter that is not an enabled `transforms.custom` entry, or `quote_provider = "command"` without `quote_command`), `version_mismatch` (registered member version differs from the pin), `pack_conflict` (declared conflicts, or two enabled packs suggesting different slots for one modifier), and `disabled_member_referenced` (a pipeline step or enabled modifier item uses a member that is off). Schema errors keep the generic codes (`unknown_field`, `invalid_enum`, `out_of_range`, `invalid_type`).

Cleanup repairs (`transform.cleanup.<name>`, each with a documented precondition in `flycut_core::cleanup::OPS`): `smart_quotes` (only with `settings.quotes` = `ascii` or `typographic`; typographic needs unambiguous pairs and intra-word apostrophes and never touches code), `trailing_whitespace` (keeps blank lines and two-space Markdown breaks), `url_scheme` (whole entry is one bare URL with `www.` or a well-known web suffix; `notes.txt` is uncertain), `tracking_params` (http(s) URLs only; keeps other parameters, order, fragments, and surrounding punctuation), `pdf_unwrap` (three or more lines, every non-final line filled to the column, some break continuing a sentence, no list or indented lines), `dehyphenate` (joins when the text uses the joined word or a derivational suffix makes the split clear; compound prefixes such as `self-` stay unless the text uses the hyphenated form), and `nbsp` (only in `settings.nbsp_contexts`: `code`, `numbers`, `all`). `cleanup.preview` and the `cleanup.repair` modifier show the before/after of each repair.

Quotes: `provider.finance.quote` runs only with the finance pack enabled, `quote_provider = "command"`, a `quote_command` executable (JSON `{"symbol"}` on stdin, `{"price","currency","source"}` on stdout, bounded by `quote_timeout_ms`), and `allow_network = true`. Values carry `source` and `observed_at_ms`, are cached for `quote_refresh_ms`, and are pinned into the plan; replaying with the pinned values makes no lookup. Tests use an in-process source and a local script; nothing in the test suite uses the network.
