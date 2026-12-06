# Agent-facing system model

DECIDED: keep one canonical registry and one typed operation model, with the control socket, HTTP API, `ctl`, and MCP acting as projections of that registry. This fits the existing shared core and avoids separate agent-specific behavior.

This is the target model. The current code has history entries, hooks, transforms, built-in plugins, a local control API, and MCP; typed metadata providers and the registry with introspection, typed envelopes, and the sequenced event stream have landed (slices 1-3); live modifier state, preview plans, and plan tokens have landed in core (slice 4); platform input wiring on macOS, Wayland, and X11 and paste records derived from the previewed plan have landed (slice 5); plugin packs and cleanup operations have landed (slice 6); the agent workflow below (`state.summary`, `entry.describe`, `paste.dry_run`, `paste.commit`), stored paste records with replay, configuration versioning and migration, and the documented compatibility window have landed (slice 7). See [`plan.md`](plan.md) and [`../api.md`](../api.md#agent-workflow).

## The tower

```text
clipboard capture
  -> Entry (stable identity + original representations)
  -> Metadata (versioned typed facts + provenance)
  -> Kind and subtype (resolved classification)
  -> Modifiers (live user-selected presentation choices)
  -> Transforms (ordered, reproducible operations)
  -> Render and Paste (preview, clipboard formats, platform chord)
```

Each layer takes typed input and returns a typed result. It may add facts or produce a view, but it does not silently overwrite the original captured representations. A paste record names the entry revision, metadata snapshot, modifier choices, transform versions and outputs, and render formats used. This explains and replays the same logical paste; a live external value such as a stock quote is pinned when first resolved rather than fetched again during replay.

### Entry

An entry has a stable opaque `EntryId`, monotonically increasing revision, capture time, source context, and immutable raw representations. Representations retain MIME/UTI, bytes or text, and content digest. An entry may carry image or file payloads as today. Stable IDs survive history reorder and are used by bezel selection, APIs, events, and paste records; array positions are presentation details. A content change creates a new revision. Deduplicated capture follows configured history policy without changing an existing entry's identity.

### Metadata

Metadata is a set of typed claims attached to an entry revision. Each claim has a stable key, typed value, confidence where meaningful, provider identity and version, observation time, and status. Providers can be built-in Rust implementations or configured external hooks. See [`metadata.md`](metadata.md) for the claim model, provider rules, and examples.

Metadata does not replace captured bytes and is not unquestionable truth. Conflicting claims remain attributable; a resolver selects an effective value under documented precedence rules. Sensitive source context and provider output follow the entry's retention and redaction policy.

### Kind and subtype

Kind is a small stable vocabulary used to choose compatible renderers and operations (`text`, `image`, `file`, `binary`). Subtype is more specific (`code(language=rust)`, `url(schemeless=true)`, `citation(style=bluebook)`, `ticker(symbol=MSFT)`, `prose`, `path`, `email`, `color`, `number`, `json`, or `csv`). Subtypes derive from metadata through a versioned resolver and carry confidence and provenance. Unknown or ambiguous content remains valid and falls back to its safe base kind.

### Modifiers

A modifier is a user-toggleable view or paste intent, selected by configured keys while the bezel chord remains active. It is offered only when kind and metadata satisfy its requirements. State is scoped to the current bezel selection and session. Toggling recomputes preview from the original entry and current metadata, so toggling off does not try to reverse a lossy transform. See [`modifiers.md`](modifiers.md).

### Transforms

Transforms are named, versioned operations with typed input/output schemas, applicable kinds, metadata requirements, and deterministic or external-effect classification. A pipeline is ordered transform references plus validated configuration. Each step reports its result, warnings, and provenance. A dry run executes against a snapshot without changing clipboard/history state. Existing transforms and hook subprocesses remain compatible as adapters until they implement the registry contract.

### Render and paste

Rendering converts the selected transformed value into preview data and clipboard representations supported by the target platform. Preview and paste consume the same resolved plan. On commit, the platform adapter writes the chosen representations and sends the configured paste chord. The result identifies successful formats, target context when available, and partial failures. External effects occur only on explicit paste, never on describe or dry-run requests.

## One registry, many clients

The registry is the source of truth for operation identity, schemas, capabilities, and execution. Every registered entry supports common `list`, `describe`, `schema`, `run`, and `dry_run` operations. List returns compact IDs, names, versions, kinds, capabilities, and a cursor. Describe returns purpose, schemas, defaults, effects, and provenance requirements. Dry-run validates and computes against a snapshot without external paste, history mutation, or provider calls unless a provider advertises safe preview.

The local control socket remains the canonical transport. HTTP exposes the same request envelope on loopback. `ctl` serializes those requests, and MCP tools/resources are generated from the same registry descriptors. No client implements separate classification, transform, or validation rules. Capability discovery reports enabled transports, registered operations, platform features, writable actions, and required permissions. Disabled capabilities remain visible with a reason where possible.

Every action has a request ID and typed result envelope. Errors have stable codes, concise messages, and optional field diagnostics. Large result sets use opaque cursors; subscriptions send a cursor and compact diffs from a single ordered event stream. Events carry monotonic sequence, event ID, entry ID/revision, timestamp, and typed payload. A client can resume from a cursor or request compact state. Clipboard content is omitted from routine events and logs; callers request payloads explicitly.

## Configuration and agent workflow

Configuration has a versioned schema generated from the same typed registry descriptors used by settings and API introspection. Every field documents default, constraints, effect, and restart requirements. Unknown fields and invalid enum values produce path-specific diagnostics. Pack enablement expands to explicit provider, modifier, and transform IDs in resolved configuration.

The low-token workflow is: (1) `capabilities`; (2) `state.summary` for selected entry ID/revision, active modifiers, and cursor; (3) `entry.describe` for relevant metadata and provenance; (4) `paste.dry_run` to inspect preview, formats, pipeline, and diagnostics; (5) `paste.commit` with the reviewed plan token. Tokens bind entry revision, effective metadata, modifier choices, pipeline versions, and external values. If an input changes before commit, the server returns stale-plan and the caller previews again.

## Security and failure behavior

Providers and transforms declare whether they are pure, local-only, or network-capable. Network access is disabled unless explicitly configured. Secrets and clipboard payloads are excluded from generic introspection. Hook timeouts, size bounds, failure policies, and executable paths remain explicit. A failed provider adds a diagnostic and leaves the entry usable; a failed optional modifier leaves the unmodified preview available. A required fail-closed transform prevents commit. Dry-run distinguishes simulated values from values actually resolved.
