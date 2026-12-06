# Clipboard API v1

The local control socket accepts newline-delimited JSON. Each request is one JSON object with `version: 1`, a `method`, optional `params`, and optional correlation `id`. The response echoes `version` and `id`, and contains either `result` or a typed error (`error`, `code`, `fields`). Legacy `ctl` bezel requests remain supported.

Every method is a descriptor in one core registry (`flycut_core::registry`). The control socket, HTTP, `ctl`, and MCP are projections of that registry: they normalize input into the same request envelope, the daemon validates parameters against the descriptor's schema, and all of them return the same typed result. Use `registry.list`, `registry.describe`, `registry.schema`, and `capabilities` to discover operations instead of hard-coding this page.

```json
{"version":1,"method":"history.list","params":{"limit":20},"id":"a1"}
```

The Unix socket is at `$XDG_RUNTIME_DIR/flycut-rs.sock` (or the system temporary directory if `XDG_RUNTIME_DIR` is unset). Its filesystem permissions are inherited from the user's runtime directory. The Windows daemon continues to use its named pipe. API errors are returned in the response envelope; malformed JSON may close the connection.

## Methods

All indices are zero-based, with index 0 the newest history item. Optional `limit` values are capped at 500. Entries contain `text`, `captured_at_ms`, `favorite`, and `image`; image entries include MIME type, dimensions, content hash, and payload size. `history.get` also includes the original image payload as base64 in `image_base64`. API responses never appear in daemon logs.

| Method | Parameters | Result |
| --- | --- | --- |
| `history.list` | `limit?: integer`, `favorites_only?: boolean` | `{entries: Entry[]}` |
| `history.search` | `query: string`, `limit?: integer` | `{entries: Entry[]}` matching text, case-insensitively |
| `history.get` | `index: integer` | `{entry: Entry, image_base64: string|null}` |
| `clipboard.get` | none | `{entry: Entry|null}` for the newest captured clipboard item |
| `clipboard.set` | `text: string` | `{copied: boolean}`; writes to the OS clipboard and captures history |
| `paste.entry` | `index: integer` | Platform paste result for the selected history entry |
| `history.delete` | `index: integer` | `{deleted: boolean}` |
| `history.favorite` | `index: integer`, `favorite?: boolean` | `{updated: boolean, favorite: boolean}`; omission toggles |
| `history.clear` | none | `{cleared: true}` |
| `stats.get` | none | Local aggregate usage counters and history totals; clipboard contents are never returned |
| `stats.reset` | none | `{reset: true}`; clears local aggregate usage counters |
| `events.subscribe` | `cursor?: string` | Keeps the socket open; sends `{subscribed: true, cursor}` then newline JSON sequenced events (see [Event stream](#event-stream)); with `cursor`, first replays every retained event after it |
| `events.since` | `cursor?: string`, `limit?: integer 1..1000` | `{events: Event[], cursor: string, more: boolean}`; without `cursor` returns the head cursor |
| `transform.apply` | `index: integer`, `transform: string` | `{copied: boolean, transform: string}`; applies a registered built-in transform and copies the result |
| `paste.dry_run` | `index?: integer` or `id?: string`, `modifiers?: string[]` | `PreviewPlan` (see [Modifiers and preview plans](#modifiers-and-preview-plans)); read-only: never writes history or the clipboard |
| `state.summary` | `limit?: integer 0..50` (default 5) | `{entries: EntrySummary[], cursor, bezel, last_paste}`; no payloads (see [Agent workflow](#agent-workflow)) |
| `entry.describe` | `index?` or `id?`, `include_text?: boolean` | `EntrySummary` plus `classification`, `metadata {digest, claims, diagnostics}`, `modifiers {available, unavailable}`; `text` only with `include_text` |
| `paste.commit` | `index?` or `id?`, `token: string`, `modifiers?: string[]` | `{committed, copied, record_id, record}`; rejects a stale token with `stale_plan`, writes the plan's `text/plain`, stores the paste record |
| `paste.records` | `cursor?`, `limit?: integer 1..200`, `entry_id?` | `{records: RecordSummary[], cursor}`, newest first |
| `paste.record` | `id?: string` | `StoredRecord` (`{id, seq, recorded_at_ms, origin, record}`); the latest when `id` is omitted |
| `paste.replay` | `id?: string` | `ReplayReport` (see [Stored paste records and replay](#stored-paste-records-and-replay)) |
| `config.migrate` | `config: object` | `{config, from_version, to_version, changes}` (see [Configuration versions and migration](#configuration-versions-and-migration)) |
| `registry.list` | `kind?: action\|provider\|modifier\|transform\|pack\|renderer`, `cursor?: string`, `limit?: integer` | `{items: Summary[], cursor: string\|null}` |
| `registry.describe` | `id: string` | Full descriptor: schemas, effect, platforms, transports, aliases, `ctl` binding, config path |
| `registry.schema` | `id: string` | `{id, version, request, result}` JSON Schemas |
| `capabilities` | none | Platform, transports (with disabled reasons), features, and per-operation availability, transports, and permissions |
| `config.schema` | none | Configuration JSON Schema (also shipped as `config/schema.json`) |
| `config.validate` | `config: object` | `{valid: true}`, or an `invalid_config` error with field paths |
| `packs.list` | `config?: object` | `{format, packs: [{id, version, title, summary, enabled, default_enabled, network, members}]}` |
| `packs.describe` | `id: string`, `config?: object` | Manifest (exact member IDs and pinned versions, dependencies, conflicts, slot defaults, network, permissions, settings, `config_schema`) plus `expansion` under `config` |
| `packs.validate` | `config?: object`, `pack?: string` | `{valid, errors: FieldError[], expansion}`; reports missing dependencies, invalid settings, and conflicts without enabling anything; `pack` validates as if that pack were enabled |
| `cleanup.preview` | `text: string`, `ops?: string[]`, `pack?: object` | `{before, after, repairs: [{op, version, status, before, after, reason?}]}`; `status` is `repaired`, `unchanged`, `uncertain`, or `disabled` |

Example response:

```json
{"version":1,"id":"a1","result":{"entries":[]}}
```

## Request and method schemas

Every method uses this envelope: `Request = {version: 1, method: string, params?: object, id?: string|number|null}`. Success is `{version: 1, id?: value, result: object}`; errors are `{version: 1, id?: value, error: string, code: string, fields?: FieldError[]}` where `FieldError = {path, code, message}`.

Stable error codes: `invalid_json`, `invalid_request`, `unsupported_version`, `unknown_method`, `invalid_params`, `invalid_config`, `unavailable` (disabled, platform-specific, or ctl-only), `permission_denied`, `invalid_cursor`, `cursor_expired`, `not_found`, `action_failed`, `stale_plan`. Field codes: `required`, `invalid_type`, `unknown_field`, `out_of_range`, `invalid_enum`, `too_short`, `unknown_reference`, `duplicate`, `binding_conflict`, `unsupported_binding`, `reserved_key` (a slot key the desktop or compositor reserves), and for `stale_plan` errors `stale_entry_revision`, `stale_metadata`, `stale_config`, `stale_modifiers`, `stale_external_value`, `stale_malformed` (path `params.token`). Paths are dotted, rooted at `params` for requests (`params.index`) and at the document root for configuration (`api.http.port`, `hooks.rules[0].event`).

```json
{"version":1,"id":"a2","error":"invalid parameters for history.get","code":"invalid_params","fields":[{"path":"params.index","code":"required","message":"is required"}]}
```

Deprecated method names resolve to their canonical IDs: `copy` → `clipboard.set`, `paste` → `paste.entry`, `history.stats` → `stats.get`. `stats.reset` is Linux-only; all three desktop daemons serve the sequenced event log and report it in `capabilities`. Bezel actions (`bezel.show`, `bezel.key`, …) are registered as `ctl`-only operations.

| Method | Parameter schema | Result schema |
| --- | --- | --- |
| `history.list` | `{limit?: integer 0..500, favorites_only?: boolean}` | `{entries: Entry[]}` |
| `history.search` | `{query: string, limit?: integer 0..500}` | `{entries: Entry[]}` |
| `history.get` | `{index: integer >= 0}` | `{entry: Entry, image_base64: string|null}` |
| `clipboard.get` | `{}` | `{entry: Entry|null}` |
| `clipboard.set` | `{text: string}` | `{copied: boolean}` |
| `paste.entry` | `{index: integer >= 0}` | `{pasted: boolean, index: integer}` |
| `history.delete` | `{index: integer >= 0}` | `{deleted: boolean}` |
| `history.favorite` | `{index: integer >= 0, favorite?: boolean}` | `{updated: boolean, favorite: boolean}` |
| `history.clear` | `{}` | `{cleared: true}` |
| `stats.get` | `{}` | Daily copy/paste counters, item types, app rankings, history size, bezel depth and activation counts |
| `stats.reset` | `{}` | `{reset: true}` |
| `events.subscribe` | `{cursor?: string}` | `{subscribed: true, cursor: string}`, followed by `Event` messages |

`Entry = {id: string, revision: integer, metadata: object, text: string, captured_at_ms: integer, favorite: boolean, image: Image|null}`. `Image = {hash: string, mime: string, width: integer, height: integer, size_bytes: integer}`.

## Event stream

Each desktop daemon keeps one ordered, bounded event log (1024 events). Each event is

```json
{"version":1,"seq":42,"event_id":"<epoch>-42","cursor":"ev1.<epoch>.42","timestamp_ms":1760000000000,"event":"entry.added","entry_id":"…","revision":1,"payload":{"index":0,"kind":"text"}}
```

`event` is one of `entry.added`, `entry.updated` (new revision; payload carries `previous_revision`), `entry.removed`, `entry.moved` (`from`/`to`; position shifts caused by captures are not moves), `entry.favorite`, and `entry.pasted`. Events identify entries by stable ID and revision and never carry clipboard content; call `history.get` for payloads. Pass any event's `cursor` (or the subscribe/`events.since` cursor) to `events.subscribe` or `events.since` to resume with no duplicated or skipped `seq`. A cursor from a restarted daemon or older than the retained window returns `cursor_expired`: read state again and take a fresh cursor. Linux, macOS, and Windows daemons send the same sequenced event objects and support cursor resume through `events.subscribe` and `events.since`.

## Modifiers and preview plans

Live modifiers are registry items (`registry.list` with `kind: "modifier"`): `modifier.code.pretty`, `modifier.code.highlight`, `modifier.url.complete_scheme`, `modifier.url.strip_tracking`, `modifier.citation.italicize`, and `modifier.finance.quote`. `registry.describe` returns each one's slot, applicable kinds and subtypes, metadata predicates, transform pipeline, renderer, and resolver. Transforms `transform.code.format` and `transform.url.add_https`, renderers `renderer.code.highlight` and `renderer.citation.case_italic`, and the quote resolver contract `provider.finance.quote` (capabilities `network`, `pins_value`; no `safe_preview`) are registered alongside them.

`paste.dry_run` computes a `PreviewPlan` from the entry's original text (named by `index` or stable `id`) and the requested modifier IDs:

```json
{"token":"pt1.…","entry_id":"…","revision":1,"modifiers":["url.complete_scheme"],"steps":[{"modifier":"url.complete_scheme","operation":"transform.url.add_https","version":1,"status":"applied"}],"text":"https://example.com/a","formats":[{"mime":"text/plain","data":"https://example.com/a"}],"external_values":[],"diagnostics":[],"simulated":false,"blocked":false}
```

Step `status` is `applied`, `skipped` (modifier unavailable for this entry, with a `modifier_unavailable` diagnostic), `failed` (the unmodified preview is kept; a `required` item sets `blocked`), `simulated` (a resolver without safe preview was not called in dry-run), or `pinned` (a value resolved earlier in the session was reused). Dry-run reads the entry with `history.get` (or `history.list` for an `id`) only; it never writes history or the clipboard and never calls a provider that lacks safe preview. The daemon has no quote provider configured by default, so `finance.quote` reports `resolver_unavailable`; with the finance pack's quote provider configured, dry-run and the bezel preview report the step `simulated` and the paste resolves and pins the value. API plans use the daemon's effective configuration (modifier items, transforms, packs), so a token from `paste.dry_run` matches the bezel session and stored records.

The `token` binds the entry ID and revision, effective metadata, modifier and transform configuration, modifier choices with step versions, and resolved external values. A commit path recomputes the plan and rejects a token whose inputs changed with `stale_plan`, naming each changed input; preview again and review the new plan. `capabilities.features.live_modifiers` reports whether a platform adapter delivers live key transitions (`available`, `reason`, per-backend `release_edges`/`distinguishes_sides`/`wired` limits), the clipboard formats each backend's paste adapter can offer (`paste_formats`: `text/plain`, `text/html`, `text/rtf` on macOS; `text/plain` on Wayland and X11), and that `dry_run` is available.

During a bezel session the preview and the paste use the same plan: the bezel draws the plan's `text/plain`, and releasing the chord pastes the reviewed plan (re-planned with a `plan_recomputed` diagnostic if the entry, metadata, or config changed). With nothing toggled the base paste path runs unchanged. Each paste through a live session produces a paste record; the legacy control action `{"action":"paste_record"}` on the socket returns the most recent one:

```json
{"record_version":1,"plan_token":"pt1.…","entry_id":"…","revision":3,"metadata":{"digest":"…","claims":[{"key":"content.url","value":{…},"confidence":0.9,"provider":{"id":"builtin.classifier","version":"1"}}]},"config_digest":"…","modifiers":[{"id":"url.complete_scheme","version":1}],"steps":[{"modifier":"url.complete_scheme","operation":"transform.url.add_https","version":1,"status":"applied"}],"external_values":[],"formats":[{"mime":"text/plain","bytes":21,"sha256":"…","written":true}],"base":false,"base_representations":[],"diagnostics":[],"platform":{"backend":"wayland","written":["text/plain"],"unavailable":[]}}
```

Records name formats by length and SHA-256, never by payload. Diagnostics include plan diagnostics, input repairs (`input_missed_release`, `input_missed_press`, `input_unobserved_press`, `input_lost`), `external_value_resolved` (the preview simulated a quote the paste resolved), and `format_unavailable` for rich formats a text-only adapter could not offer. Replay recomputes the plan with `external_values` pinned, so a quote is not fetched again. Records are also stored and exposed through the registry; see below.

## Agent workflow

The low-token path for an agent (and any client) is five registry operations, each available over the socket, HTTP, `ctl`, and MCP with registry-generated schemas:

1. `capabilities` (MCP resource `flycut://capabilities`): platform, transports, operations and permissions, `versions`, and `compatibility`.
2. `state.summary`: `EntrySummary = {index, id, revision, kind, subtype, favorite, captured_at_ms, bytes, lines, representations}` for the newest entries, the event `cursor` (Linux), `bezel` (`{visible, index, entry_id, revision, modifiers, plan_token}` while the bezel shows), and `last_paste` (a record summary). Resume with `events.since`/`events.subscribe` from `cursor` to receive compact diffs instead of polling.
3. `entry.describe` (`id` or `index`): classification (`subtype`, `claim_key`, `resolver_version`), current metadata claims with provider, version, confidence, observation time and whether the key is registered, provider diagnostics as `{provider, code}`, and every built-in modifier as available or unavailable with a reason. The entry text is returned only with `include_text: true`.
4. `paste.dry_run` with the chosen `modifiers`: the plan, formats, steps, diagnostics, and `token`.
5. `paste.commit` with the same entry, `modifiers`, and the reviewed `token`. The server recomputes the dry-run from current state and returns `stale_plan` (naming `stale_entry_revision`, `stale_metadata`, `stale_config`, `stale_modifiers`, or `stale_external_value`) if anything changed; preview again. Otherwise it resolves external values (the only point a network-capable provider runs), writes the plan's `text/plain` to the clipboard (which captures it like `clipboard.set`), and stores a paste record with `origin: "api"`. The API writes text only: rich formats the plan produced are listed in the record's `platform.unavailable` with `format_unavailable` diagnostics. It does not send a paste chord; use the bezel or `paste.entry` for that. A base plan (no modifier applied) copies the entry text; for image and file entries it returns `unavailable`.

`paste.commit` is state-changing: over MCP it needs `mcp.allow_write` (`paste_commit` stays listed with the reason and returns `permission_denied` otherwise).

```json
{"version":1,"method":"paste.commit","params":{"id":"…","modifiers":["url.complete_scheme"],"token":"pt1.…"}}
{"version":1,"result":{"committed":true,"copied":true,"record_id":"pr1.7","record":{"record_version":1,"plan_token":"pt1.…","platform":{"backend":"api","written":["text/plain"],"unavailable":[]},"…":"…"}}}
```

## Stored paste records and replay

The three daemons keep the last 200 paste records (`paste.commit` with `origin: "api"`; Linux and macOS also record bezel sessions with `origin: "live"`) in `paste-records.json` beside the history file. A record is dropped when its entry leaves history. `paste.records` lists payload-free summaries newest first (`{id, seq, recorded_at_ms, origin, entry_id, revision, plan_token, modifiers: ["id@version"], formats: [mime], base, backend, unavailable, diagnostics: [code]}`), paged with `cursor` and filterable by `entry_id`; `paste.record` returns one record in full. The legacy `{"action":"paste_record"}` socket action still returns the most recent live record.

`paste.replay` recomputes a stored record against the current entry in commit mode with its external values pinned and no providers, so nothing is fetched or written:

```json
{"record_id":"pr1.7","reproduced":true,"mismatches":[],"plan_token":"pt1.…","base":false,"formats":[{"mime":"text/plain","bytes":21,"sha256":"…"},{"mime":"text/html","bytes":64,"sha256":"…"}],"pinned":[],"steps":[…],"platform":{"backend":"wayland","written":["text/plain"],"unavailable":["text/html"]}}
```

`formats` is the logical output, compared by digest with the record; `platform` is what the backend wrote and could not offer at the original paste, kept apart. `mismatches` names what no longer reproduces (`revision`, `plan_token`, `steps`, `formats`), for example after the entry or modifier configuration changed. `id` defaults to the latest record.

## Configuration versions and migration

`config_version` stamps the configuration document (current: 2; a document without it is version 1). The daemon migrates older documents in memory on load and logs each change by path and code; the file on disk is left as written. `config.migrate` (`ctl config-migrate` reads JSON on stdin) returns the migrated document so it can be saved. Migration is deterministic: the same input gives the same bytes (object keys are sorted), migrating a current document changes nothing, and unknown fields are kept. Version 1 to 2 rewrites legacy spellings the runtime still accepts: pipeline names such as `lower`, `upper`, and hyphenated names (`json-pretty`) become `lowercase`, `uppercase`, and `json_pretty` (custom transform names are left alone), and `modifiers.items[].id` loses a `modifier.` prefix. A document from a newer build is refused with `invalid_config` at `config_version` (`out_of_range`).

Every wire format is versioned and reported by `capabilities.versions`: `api` (request envelope), `registry` (`registry.list` and `registry.schema` carry `registry_version`; each descriptor has its own `version`), `config`, `event`, `paste_record`, and `plan_token` (`pt1`). The configuration schema carries `x-registry-version` and `x-config-version`.

## Compatibility window

Legacy surfaces are kept through adapters for API version 1; `capabilities.compatibility` lists them. A breaking removal needs a new API version, announced in the changelog first.

- Method aliases `copy` → `clipboard.set`, `paste` → `paste.entry`, `history.stats` → `stats.get`.
- `history.*` methods and their index-based parameters and `Entry` envelope; `transform.apply` (MCP `transform_apply`) with the `base64` alias for `base64_encode`, using the built-in transform defaults.
- The unversioned bezel control envelope `{"action", "payload"}` (`ctl show`, `next`, `paste`, `paste_record`, …).
- The hook protocol (version 1): the stdin envelope and the `keep`/`replace`/`drop` replies in [`hooks.md`](hooks.md).
- Configuration version 1 documents, migrated on load.

Fixtures for each live in `crates/core/tests/fixtures/legacy_api.json` and `legacy_hooks.json` and are checked by the test suite.

## Payloads and logs

Clipboard payloads appear only in responses that ask for them: `history.get`, `history.list`, `history.search`, `clipboard.get`, `entry.describe` with `include_text`, and a plan's own `text`/`formats`. Events, `state.summary`, record summaries, paste records (digests only), plan and provider diagnostics in `entry.describe`, error envelopes, and capability reports carry identities, versions, digests, and codes. Daemon logs never contain entry text; a test audits every `tracing` call site.

## Plugin packs

Packs are registry items (`pack.engineering`, `pack.law`, `pack.finance`, `pack.cleanup`) whose `registry.describe` result includes the declarative manifest under `pack`. Configuration lives under `[packs.<id>]` with `enabled`, `disabled` (member registry IDs), and `settings`; its schema is generated from the manifests, so `config.validate` rejects unknown packs, members, and settings, and also reports pack dependency (`missing_dependency`, `version_mismatch`), conflict (`pack_conflict`), and `disabled_member_referenced` errors. Packs are opt-in except `cleanup`; explicitly enabling a pack adds its suggested modifier slots unless `modifiers.items` already configures that modifier. Quote lookup needs the finance pack, `quote_provider = "command"`, a `quote_command`, and `allow_network = true`; see [`design/plugin-packs.md`](design/plugin-packs.md).

Configuration lives under `[modifiers]` (see [`design/modifiers.md`](design/modifiers.md)); `config.validate` rejects slot keys that collide with the activation chord without `allow_chord_modifier`, keys that one key press could satisfy twice (`alt`/`option`, `alt`/`left_alt`), unknown slots, modifiers, predicates, and pipeline references.

## ctl

`flycut-rs ctl help` is generated from the registry. API-backed subcommands (`history [N]`, `get N`, `search WORDS`, `favorite N`, `remove N`, `clear`, `stats`, `copy` (stdin), `paste-entry N`, `events [CURSOR]`, `state [N]`, `describe-entry N`, `dry-run N`, `paste-records [CURSOR]`, `paste-record [ID]`, `replay [ID]`, `config-migrate` (stdin JSON), `list [KIND]`, `describe ID`, `schema ID`, `capabilities`, `config-schema`, `config-validate` (stdin JSON), `packs`, `pack ID`, `pack-validate` (stdin JSON), `cleanup-preview` (stdin text)) send the versioned envelope and print the typed `result`; on failure they print the error envelope and exit non-zero. `ctl call <method> [JSON]` sends any registered method. Bezel subcommands (`show`, `next`, `key`, `paste`, `capture`, …) keep the legacy control envelope.

## HTTP and WebSocket

The optional listener is controlled by `[api.http]` and is disabled by default. When enabled it must bind to a loopback address. `POST /v1` accepts the same request object as the control socket; malformed envelopes are rejected with HTTP 400 and the typed error. `GET /v1/events[?cursor=…]` upgrades to a WebSocket, sends the subscribe reply, then streams the same event objects as `events.subscribe`. When `bearer_token_file` is set, both routes require `Authorization: Bearer <token>`; an empty path disables token authentication. CORS headers are off by default and are only added when explicitly enabled.

```toml
[api.http]
enabled = false
bind = "127.0.0.1"
port = 8765
bearer_token_file = ""
cors = false
```

## MCP

Run `flycut-rs mcp` to serve MCP over stdio. The daemon must already be running. `mcp.enabled` gates the command and defaults to false. When `api.http.enabled` is also true, the same MCP server is available over Streamable HTTP at `/mcp`. Tools and resources are generated from registry descriptors: each MCP-projected action becomes a tool named after its ID with dots replaced (`history.list` → `history_list`), with the descriptor's input and output schemas and a read-only hint. `mcp.allow_write` defaults to false and gates every state-changing tool (`clipboard_set`, `paste_entry`, `paste_commit`, `transform_apply`, `history_delete`, `history_favorite`); disabled tools stay listed with the reason in their description and return `permission_denied`. Tool errors carry the same typed error envelope. `mcp.max_entries` bounds list/search/resource results. `mcp.redact_secrets` redacts likely bearer and API token values in returned text. Resources: `flycut://history/recent`, `flycut://registry`, and `flycut://capabilities`. Use `history_get` to read an entry by index (`clipboard_get` reads the newest).

```toml
[mcp]
enabled = false
allow_write = false
max_entries = 100
redact_secrets = true
```

All listeners and MCP execution are opt-in. Clipboard contents are not logged.
