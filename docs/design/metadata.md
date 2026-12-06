# Typed entry metadata

DECIDED: represent metadata as versioned claims attached to a stable entry revision, preserving raw clipboard representations as the source of truth. Claims make provider output inspectable and let classification evolve without recapturing the clipboard.

DECIDED: use opaque UUIDv4 entry IDs, revision 1 for migrated entries, and a built-in claim schema registry that validates known JSON value shapes while retaining unknown keys verbatim. This gives independent captures collision-resistant identity and forward-compatible history files.

Metadata is a first-class part of every entry, including when its claim set is empty. It is not a bag of untyped strings: each claim has a registered key, schema-checked value, and explicit provenance.

## Claim envelope

The target serialized shape is conceptually:

```json
{
  "key": "text.url",
  "value": {"canonical": "https://example.test/a", "bare": true},
  "confidence": 0.98,
  "provider": {"id": "builtin.url", "version": "1"},
  "observed_at_ms": 1796428800000,
  "status": "current"
}
```

`key` resolves to a registered value schema. `confidence` is optional for facts directly supplied by the platform and bounded to 0..1 when present. `provider` identifies the exact built-in or external provider and version. Status distinguishes current, stale, rejected, and failed observations. Errors are diagnostics, not fabricated claims.

Entry metadata includes platform context and derived content facts. Initial schemas should cover:

| Claim | Typed value |
| --- | --- |
| `source.app` | Bundle/executable ID or application name plus platform |
| `source.window` | Optional title, class/role, and opaque platform identifier |
| `capture.time` | UTC milliseconds and optional monotonic sequence |
| `content.size` | Character count, byte count, and representation MIME/UTI |
| `content.code` | Language ID, confidence, and optional detection ranges |
| `content.url` | Parsed URL, scheme-present flag, host, bare/schemeless flag |
| `content.citation` | Jurisdiction/style, case name, reporter/court/year when found |
| `content.ticker` | Symbol, exchange if known, and match confidence |
| `content.prose` | Language, Flesch reading-ease score, and algorithm version |
| `content.path` | Path flavor, normalized path, and optional existence observation |
| `content.email` | Address components and validation status; no network verification |
| `content.color` | Color-space and normalized channel values |
| `content.number` | Decimal value and locale/units when known |
| `content.json` / `content.csv` | Parse status and structural summary, not another payload copy |

These are claims, not mandatory classifications. A string can have multiple claims; a URL embedded in prose does not force the entire entry to become a URL. Detection ranges refer to byte offsets in a named representation and its digest, avoiding ambiguous offsets after a transform.

## Providers and precedence

Providers implement a versioned contract: declare IDs, claim schemas, supported raw kinds/MIME types, configuration schema, resource bounds, and whether execution is deterministic, network-capable, or safe for preview. They receive an immutable entry snapshot and return claims plus diagnostics. Built-in Rust providers and external hook providers use this same contract. External providers keep the bounded JSON process model, extended with entry ID/revision, representation digest, provider ID/version, and requested claim keys. They receive only the representations and context permitted by config.

External capture providers are configured in `providers.external`. Each entry supplies a stable `id` and `version`, an executable `command` and optional `args`, the allowed `claim_keys`, and `input_bytes`, `output_bytes`, and `timeout_ms` limits. Providers are disabled unless `enabled = true`. The daemon sends one JSON object on stdin with `entry_id`, `revision`, `input_digest`, `text`, and `requested_claim_keys`, plus the provider ID/version envelope. The command returns a JSON object with a `claims` array of claim envelopes. Only requested keys are accepted and the daemon stamps claims with the configured provider provenance. Commands run without a shell.

Claims are cached on the entry revision with provider version and input digest. Byte or provider-version changes stale dependent claims. Source-app/window facts are supplied by platform adapters and carry platform provenance. Provider failures do not discard an entry. A resolver chooses effective claims by explicit policy: trusted source facts first for capture context; otherwise configured provider priority, confidence, then deterministic provider ID. All competing claims remain inspectable.

Network providers such as quote lookup are opt-in, with explicit refresh policy and timeout, and cache response value and observation time. Dry-run does not refresh network data unless the caller requests refresh and that capability is enabled. Replaying a paste uses the cached quote in its plan record.

## Classification and presentation

Kind is the renderer/operation compatibility category; subtype resolves from claims. A high-confidence `content.code` claim can produce `text/code(language="rust")`, while low-confidence detection can leave subtype as plain text. Classification records resolver version and claim IDs used. It is recalculated when relevant claims change.

The bezel meta row shows a compact summary such as `Code · Rust · 93%` or `URL · missing scheme`; it never shows all provider payloads. API entry summaries include stable metadata IDs and compact values. Detail requests can fetch full typed values, provider versions, timestamps, and diagnostics. Secrets and sensitive window titles follow the configured redaction policy in MCP and event summaries.

## Evolution and compatibility

Metadata schemas are versioned independently from the entry wire envelope. Unknown claim keys are preserved as opaque versioned values by clients that do not understand them. Schema migrations are explicit and deterministic. Legacy entries are valid with an empty metadata map; providers can populate metadata lazily after load. The history serializer must not silently discard unknown metadata or alter original clipboard bytes.

## Slice 2 implementation contract

The core `MetadataProvider` receives an immutable entry snapshot with its stable ID, revision, text digest, text, and optional source app/platform. Providers return schema-checked claims and stable diagnostics. The built-in classifier is deterministic for the same text and provider version; it records UTF-8 byte ranges and the SHA-256 digest of the `text/plain` representation on each claim. Its initial detectors cover source context, code/language, URLs with or without a scheme, case citations, ticker symbols, prose readability, paths, email, colors, numbers, JSON, and CSV.

Provider results are cached by entry ID, revision, representation digest, provider ID, and provider version. Content changes invalidate all results for the entry; provider upgrades invalidate that provider's older results. External providers use a bounded JSON process request and response, with an input limit, output limit, and wall timeout. Output must contain a `claims` array of valid claim envelopes. Timeout, invalid JSON/schema, and size-limit failures return diagnostics; the original entry remains available.

Subtype resolution considers only current claims. It ranks by confidence, then the documented classifier key order and provider ID, and reports resolver version `1`. Competing claims remain attached to the entry. The bezel metadata line appends the selected subtype summary, such as `Code · rust · 94%` or `URL · missing scheme`.
