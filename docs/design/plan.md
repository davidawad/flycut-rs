# Metadata and live modifier implementation plan

DECIDED: deliver this as ordered vertical slices, keeping each useful without requiring live modifier support on every platform before typed state and introspection are available.

This plan describes the implementation order. Slices 1-3 have landed: stable entry identity and metadata envelopes, providers and classification, and the core registry (`flycut_core::registry`, `service`, `events`) with typed envelopes and the sequenced event stream; see [`../api.md`](../api.md). Slice 4 has landed: `flycut_core::modifiers` holds modifier descriptors, validated slot bindings, the normalized-event session state machine, preview generations, plan tokens, and `paste.dry_run`. Slice 5 has landed: `flycut_core::input` holds the macOS `flagsChanged` and Wayland/X11 depressed-key adapter policy, `flycut_core::live` attaches modifier sessions to the bezel, and `flycut_core::paste` derives paste output and replay records from the previewed plan; the macOS, Wayland, and X11 daemons are wired. Slice 6 has landed: `flycut_core::packs` holds declarative pack manifests (engineering, law, finance, cleanup) with generated introspection, config schema, and settings sections; `flycut_core::cleanup` holds the conservative cleanup repairs; `flycut_core::finance` and `flycut_core::law` hold the pack-owned providers and the opt-in quote resolver. Slice 7 has landed: `flycut_core::agent` serves `state.summary`, `entry.describe`, `paste.commit`, and `paste.replay`; `flycut_core::paste::RecordStore` keeps paste records from live sessions and the API (live sessions now use the opt-in quote provider and pin its value); `flycut_core::migrate` versions and migrates configuration; `capabilities` reports wire-format versions and the legacy compatibility window; legacy API and hook fixtures, payload redaction, and a log audit are tested. See [`../api.md`](../api.md#agent-workflow).

## Slice 1: stable entry identity and metadata envelopes

Add stable entry IDs/revisions and a backward-compatible metadata claim collection to core history. Add typed claim values, provider/version provenance, confidence, observation time, status, schema registry, and serialization round-trip behavior. Existing history files migrate with IDs and empty metadata; unknown claims survive read/write.

Acceptance tests:

- Legacy history loads without losing text, image/file data, or representations.
- Entry IDs survive reorder and favorite changes; content revision changes invalidate dependent claims.
- Typed values reject schema-invalid payloads and preserve unknown claim keys.
- Provider failure records a diagnostic and does not drop the entry.

## Slice 2: provider execution and classification

Define the built-in/external provider contract, bounds, caching, invalidation, and deterministic classification resolver. Implement source context and initial text detectors for code/language, URLs including schemeless URLs, citations, tickers, prose/readability, paths, email, color, number, JSON, and CSV. Keep confidence and source ranges with claims.

Acceptance tests:

- Fixtures cover positive, negative, ambiguous, and competing provider results for every initial subtype.
- Cache keys include entry revision/input digest and provider version.
- External provider timeout, malformed output, and size-limit cases preserve usability and surface typed diagnostics.
- Classification is deterministic for the same claims and resolver version.

## Slice 3: registry, schemas, and event stream

Introduce one core registry for providers, modifiers, transforms, packs, renderers, and actions. Generate list/describe/schema, config validation, and capability discovery from its descriptors. Define typed request/result/error envelopes, stable action IDs, cursors, and a single sequenced event stream. Adapt current local API and `ctl` first; generate MCP tools/resources from the same registry descriptors.

Acceptance tests:

- Every registered action returns its request/result schema and stable ID.
- Invalid config and requests return stable error codes and field paths.
- Socket, HTTP, `ctl`, and MCP map the same operation to equivalent typed results.
- Event cursor resume has no duplicate/skipped sequence; diffs identify stable entry IDs and revisions.
- Capability discovery accurately reflects disabled transports and platform-specific actions.

## Slice 4: modifier state and deterministic preview plans

Add modifier descriptors, schema-validated slots and bindings, per-session state, input transitions, conflict reporting, preview generations, and plan tokens. Implement code, bare URL, citation, and quote examples as registry-backed operations. Keep platform input behind normalized events and report unsupported backends honestly.

Acceptance tests:

- Releasing/re-pressing a configured slot key toggles state without ending the chord; releasing the activation chord follows paste/cancel policy.
- Conflicting or indistinguishable bindings fail config validation with actionable diagnostics.
- Rapid toggles discard stale previews; toggling off recomputes from original entry bytes.
- Plan tokens become stale when entry revision, metadata, config, or resolved external value changes.
- Dry-run does not mutate history/clipboard or call a provider lacking safe-preview capability.

## Slice 5: platform input and render/paste integration

Wire normalized key transitions to the bezel on macOS, Wayland, and X11. Implement macOS `flagsChanged` edge tracking and Wayland/X11 depressed-key tracking. Render preview using the same transformed plan used for rich/plain paste output; preserve base representations. Report platform capability limits.

Acceptance tests:

- Platform-independent state-machine tests cover chord hold, repeated toggles, selection change, cancellation, and release-to-paste.
- Adapter policy tests cover macOS modifier transitions and Linux key down/up sequences, including missed/reordered events and conflicts.
- Preview and paste derive from the same plan and preserve plain text when rich formats are added.
- Paste result records exact entry revision, metadata snapshot, modifiers, transform versions, output formats, and diagnostics for replay.

## Slice 6: plugin packs and cleanup operations

Ship declarative engineering, law, finance, and cleanup packs. Generate pack introspection and settings/config sections from manifests. Add conservative cleanup operations with before/after previews; make network quote providers explicitly configured and opt-in.

Acceptance tests:

- Pack expansion is stable and reports exact provider/modifier/transform IDs and versions.
- Pack validation catches missing dependencies, invalid schemas, and conflicts without changing effective config.
- Engineering/law/finance fixtures exercise their metadata and modifiers.
- Cleanup fixtures prove named safe repairs, idempotence, and unchanged output for uncertain cases.
- Quote values include source/time and replay uses the pinned value without another network request.

## Slice 7: agent workflow and compatibility hardening

Complete low-token summary/detail endpoints, cursor/diff behavior, schema versioning, config migration, redaction, and operation docs. Keep legacy `history.*`, `transform_apply`, and hook protocol behavior through adapters for a documented compatibility window.

Acceptance tests:

- An MCP client can discover capabilities, inspect an entry, dry-run, and commit using registry-generated schemas.
- Replaying a stored paste plan reproduces the same logical output and records unavailable platform output separately.
- Legacy API and hook fixtures retain documented behavior.
- Config migration and unknown metadata round trips are deterministic.
- Events, diagnostics, and routine logs never include clipboard payloads unless explicitly requested.

These are covered by `crates/core/tests/agent_workflow.rs` and `tests/log_redaction.rs`. Deferred beyond this plan: a bezel badge naming active modifiers, desktop key-reservation detection, and X11 modifier auto-repeat.

## Delivery order and scope

Land slices in order. Cross-platform live key handling is not a prerequisite for core metadata and registry slices; each platform capability must be surfaced before modifiers are advertised there. No release or publishing action is implied by this plan.
