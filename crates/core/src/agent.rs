//! Low-token agent workflow operations computed in core.
//!
//! The workflow is `capabilities`, then `state.summary` (entry IDs,
//! revisions, kinds, cursor; no payloads), `entry.describe` (metadata and
//! provenance, payload only on request), `paste.dry_run`, and `paste.commit`
//! with the reviewed plan token. `paste.replay` recomputes a stored paste
//! record. Each operation reads daemon state through the same handler the
//! transports use, so every transport returns the same result.

use crate::api::{ApiError, ErrorCode, FieldError};
use crate::config::Config;
use crate::history::{ClaimStatus, Entry};
use crate::live::{external_value_resolved, Resolvers};
use crate::modifiers::{
    self, entry_kind, verify_token, PlanDiagnostic, PreviewMode, PreviewPlan, PreviewRequest,
    BUILTIN_MODIFIERS,
};
use crate::paste::{PasteContent, PasteOutput, PlatformOutput, StoredRecord, PLAIN_TEXT};
use crate::registry::ServiceContext;
use serde_json::{json, Value};

/// Entries `id` lookups scan, newest first.
pub const ID_LOOKUP_LIMIT: u64 = 500;
const DEFAULT_SUMMARY_LIMIT: u64 = 5;
/// Backend name recorded for pastes committed through the API.
pub const API_BACKEND: &str = "api";

/// Daemon access used by the operations here.
pub type Handler<'a> = dyn FnMut(&str, &Value) -> Result<Value, ApiError> + 'a;

fn failed(error: impl std::fmt::Display) -> ApiError {
    ApiError::new(ErrorCode::ActionFailed, error.to_string())
}

fn parse_entry(value: &Value) -> Result<Entry, ApiError> {
    serde_json::from_value(value.clone()).map_err(failed)
}

/// Resolve the entry a request names by `id` (stable) or `index` (position).
///
/// # Errors
/// `invalid_params` when neither is given; `not_found` for an unknown ID.
pub fn find_entry(handler: &mut Handler<'_>, params: &Value) -> Result<(usize, Entry), ApiError> {
    if let Some(id) = params["id"].as_str() {
        let reply = handler("history.list", &json!({"limit": ID_LOOKUP_LIMIT}))?;
        return reply["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .find(|(_, entry)| entry["id"] == id)
            .map(|(index, entry)| parse_entry(entry).map(|entry| (index, entry)))
            .unwrap_or_else(|| {
                Err(ApiError::new(
                    ErrorCode::NotFound,
                    format!("no history entry {id}"),
                ))
            });
    }
    let Some(index) = params["index"].as_u64() else {
        return Err(
            ApiError::new(ErrorCode::InvalidParams, "an entry is named by index or id")
                .with_fields(vec![FieldError {
                    path: "params.index".to_owned(),
                    code: "required".to_owned(),
                    message: "index or id is required".to_owned(),
                }]),
        );
    };
    let reply = handler("history.get", &json!({"index": index}))?;
    let position = usize::try_from(index).map_err(failed)?;
    Ok((position, parse_entry(&reply["entry"])?))
}

/// Compact, payload-free summary of one entry.
#[must_use]
pub fn entry_summary(index: usize, entry: &Entry) -> Value {
    let classification = crate::providers::resolve_classification(entry);
    json!({
        "index": index,
        "id": entry.id.as_str(),
        "revision": entry.revision,
        "kind": entry_kind(entry),
        "subtype": classification.as_ref().map(|class| &class.subtype),
        "favorite": entry.favorite,
        "captured_at_ms": entry.captured_at_ms,
        "bytes": entry.text.len(),
        "lines": entry.text.lines().count(),
        "representations": entry
            .representations
            .iter()
            .map(|representation| &representation.mime)
            .collect::<Vec<_>>(),
    })
}

/// Serve `state.summary`.
///
/// # Errors
/// Propagates a failure to list history.
pub fn state_summary(
    context: &ServiceContext,
    params: &Value,
    handler: &mut Handler<'_>,
) -> Result<Value, ApiError> {
    let limit = params["limit"].as_u64().unwrap_or(DEFAULT_SUMMARY_LIMIT);
    let reply = handler("history.list", &json!({"limit": limit}))?;
    let mut entries = Vec::new();
    for (index, entry) in reply["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        entries.push(entry_summary(index, &parse_entry(entry)?));
    }
    // Optional daemon state: absent features read as null, never as errors.
    let cursor = if context.event_stream {
        handler("events.since", &json!({}))
            .ok()
            .and_then(|reply| reply.get("cursor").cloned())
    } else {
        None
    };
    let bezel = handler("bezel.state", &json!({})).ok();
    let last_paste = handler("paste.records", &json!({"limit": 1}))
        .ok()
        .and_then(|reply| reply["records"].get(0).cloned());
    Ok(json!({
        "entries": entries,
        "cursor": cursor,
        "bezel": bezel,
        "last_paste": last_paste,
    }))
}

/// Serve `entry.describe`: classification, metadata with provenance, and
/// modifier availability. The text payload is included only when
/// `include_text` is true.
///
/// # Errors
/// Propagates entry lookup failures.
pub fn describe_entry(
    config: &Config,
    params: &Value,
    handler: &mut Handler<'_>,
) -> Result<Value, ApiError> {
    let (index, entry) = find_entry(handler, params)?;
    let mut result = entry_summary(index, &entry);
    let classification = crate::providers::resolve_classification(&entry);
    let claims: Vec<Value> = entry
        .metadata
        .claims
        .iter()
        .filter(|claim| claim.status == ClaimStatus::Current)
        .map(|claim| {
            json!({
                "key": claim.key,
                "value": claim.value,
                "confidence": claim.confidence,
                "provider": claim.provider,
                "observed_at_ms": claim.observed_at_ms,
                "registered": crate::history::claim_schema(&claim.key).is_some(),
            })
        })
        .collect();
    // Diagnostics name the provider and code; their free-form messages can
    // echo provider output and stay in `history.get`.
    let diagnostics: Vec<Value> = entry
        .metadata
        .diagnostics
        .iter()
        .map(|diagnostic| json!({"provider": diagnostic.provider, "code": diagnostic.code}))
        .collect();
    let mut available = Vec::new();
    let mut unavailable = Vec::new();
    for spec in BUILTIN_MODIFIERS {
        match modifiers::modifier_unavailable(config, spec, &entry) {
            None => available.push(json!(spec.id)),
            Some(reason) => unavailable.push(json!({"id": spec.id, "reason": reason})),
        }
    }
    result["classification"] = json!(classification.map(|class| json!({
        "subtype": class.subtype,
        "claim_key": class.claim_key,
        "resolver_version": class.resolver_version,
    })));
    result["metadata"] = json!({
        "digest": modifiers::metadata_digest(&entry),
        "claims": claims,
        "diagnostics": diagnostics,
    });
    result["modifiers"] = json!({"available": available, "unavailable": unavailable});
    if params["include_text"].as_bool() == Some(true) {
        result["text"] = json!(entry.text);
    }
    Ok(result)
}

fn modifier_ids(params: &Value) -> Vec<String> {
    params["modifiers"]
        .as_array()
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn plan(
    entry: &Entry,
    config: &Config,
    modifiers: &[String],
    mode: PreviewMode,
    resolvers: &Resolvers,
) -> PreviewPlan {
    modifiers::preview(&PreviewRequest {
        entry,
        config,
        modifiers,
        mode,
        resolvers: &resolvers.as_refs(),
        pinned: &[],
    })
}

/// Serve `paste.dry_run`: never writes and never calls a provider without
/// safe preview.
///
/// # Errors
/// Propagates entry lookup failures.
pub fn dry_run(
    config: &Config,
    params: &Value,
    handler: &mut Handler<'_>,
) -> Result<Value, ApiError> {
    let (_, entry) = find_entry(handler, params)?;
    let resolvers = Resolvers::configured(config);
    let plan = plan(
        &entry,
        config,
        &modifier_ids(params),
        PreviewMode::DryRun,
        &resolvers,
    );
    serde_json::to_value(plan).map_err(failed)
}

/// Serve `paste.commit`: check the reviewed token against a dry-run
/// recomputed from current state (`stale_plan` names what changed), then
/// resolve external values, write the plan's `text/plain` to the clipboard,
/// and store the paste record. Rich formats the API cannot offer are recorded
/// as unavailable platform output.
///
/// # Errors
/// `stale_plan` for a stale token, `action_failed` for a blocked plan, and
/// `unavailable` for a base paste of a non-text entry.
pub fn commit(
    config: &Config,
    params: &Value,
    handler: &mut Handler<'_>,
) -> Result<Value, ApiError> {
    let (_, entry) = find_entry(handler, params)?;
    let token = params["token"].as_str().unwrap_or_default();
    let modifiers = modifier_ids(params);
    let resolvers = Resolvers::configured(config);
    let reviewed = plan(&entry, config, &modifiers, PreviewMode::DryRun, &resolvers);
    verify_token(token, &reviewed)?;
    if reviewed.blocked {
        return Err(failed("the reviewed plan is blocked by a required step"));
    }
    let fresh = plan(&entry, config, &modifiers, PreviewMode::Commit, &resolvers);
    let mut notes: Vec<PlanDiagnostic> = Vec::new();
    if fresh.token != reviewed.token {
        if reviewed.simulated {
            notes.push(external_value_resolved());
        } else {
            notes.push(PlanDiagnostic {
                code: "plan_recomputed".to_owned(),
                modifier: String::new(),
                message: "the paste-time plan differs from the reviewed preview".to_owned(),
            });
        }
    }
    let mut output = PasteOutput::from_plan(&entry, config, fresh);
    output.record.diagnostics.extend(notes);
    let text = match &output.content {
        PasteContent::Blocked => return Err(failed("a required step failed at paste time")),
        PasteContent::Base if entry_kind(&entry) != "text" => {
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "a base paste of an image or file entry needs paste.entry",
            ))
        }
        PasteContent::Base => entry.text.clone(),
        PasteContent::Formats(_) => output.plain_text().unwrap_or_default().to_owned(),
    };
    let copied = handler("clipboard.set", &json!({"text": text}))?["copied"]
        .as_bool()
        .unwrap_or(false);
    if matches!(output.content, PasteContent::Base) {
        output.record.platform = Some(PlatformOutput {
            backend: API_BACKEND.to_owned(),
            written: vec![PLAIN_TEXT.to_owned()],
            unavailable: Vec::new(),
        });
    } else {
        output.written_by(API_BACKEND, &[PLAIN_TEXT]);
    }
    let stored = handler(
        "paste.records.append",
        &json!({"origin": "api", "record": output.record}),
    )
    .ok();
    Ok(json!({
        "committed": true,
        "copied": copied,
        "record_id": stored.as_ref().and_then(|stored| stored.get("id")).cloned(),
        "record": output.record,
    }))
}

/// Serve `paste.replay`: recompute a stored record against current history.
///
/// # Errors
/// `not_found` when the record or its entry is gone.
pub fn replay(
    config: &Config,
    params: &Value,
    handler: &mut Handler<'_>,
) -> Result<Value, ApiError> {
    let request = params
        .get("id")
        .map_or_else(|| json!({}), |id| json!({"id": id}));
    let stored: StoredRecord =
        serde_json::from_value(handler("paste.record", &request)?).map_err(failed)?;
    let (_, entry) = find_entry(handler, &json!({"id": stored.record.entry_id}))?;
    serde_json::to_value(crate::paste::replay(&stored, &entry, config)).map_err(failed)
}
