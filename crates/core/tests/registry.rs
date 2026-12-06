//! Slice 3 acceptance: registry, schemas, typed envelopes, and the event stream.

use flycut_core::api::{ApiError, ErrorCode, Request, Response};
use flycut_core::events::{EventKind, EventLog};
use flycut_core::history::{ClaimProvider, ClaimStatus, History, MetadataClaim};
use flycut_core::registry::{ItemKind, Platform, Registry, ServiceContext, Transport};
use flycut_core::service::{
    ctl_request, dispatch, handle_value, mcp_request, mcp_tools, parse_line, parse_value,
    CtlRequest,
};
use serde_json::{json, Value};

fn linux() -> ServiceContext {
    ServiceContext {
        platform: Platform::Linux,
        http: true,
        mcp: true,
        mcp_write: true,
        event_stream: true,
    }
}

/// In-memory daemon double that serves API methods by canonical ID.
struct FakeDaemon {
    history: History,
    clipboard: Option<String>,
    calls: Vec<String>,
}

impl FakeDaemon {
    fn new() -> Self {
        let mut history = History::new();
        for (at, text) in ["oldest", "middle", "newest"].iter().enumerate() {
            history.capture((*text).to_owned(), at as u64, 50, true);
        }
        Self {
            history,
            clipboard: None,
            calls: Vec::new(),
        }
    }

    fn api(&mut self, method: &str, params: &Value) -> Result<Value, Box<dyn std::error::Error>> {
        self.calls.push(method.to_owned());
        let index = params["index"].as_u64().unwrap_or_default() as usize;
        Ok(match method {
            "history.list" => {
                let limit = params["limit"].as_u64().unwrap_or(100) as usize;
                json!({"entries": self.history.entries().iter().take(limit).collect::<Vec<_>>()})
            }
            "history.get" => match self.history.entries().get(index) {
                Some(entry) => json!({"entry": entry, "image_base64": null}),
                None => return Err("history index out of range".into()),
            },
            "history.favorite" => {
                let favorite = params["favorite"].as_bool().unwrap_or(true);
                json!({"updated": self.history.set_favorite(index, favorite), "favorite": favorite})
            }
            "clipboard.set" => {
                self.clipboard = params["text"].as_str().map(str::to_owned);
                json!({"copied": true})
            }
            "missing.entry" => {
                return Err(Box::new(ApiError::new(
                    ErrorCode::NotFound,
                    "no such entry",
                )))
            }
            other => return Err(format!("unhandled {other}").into()),
        })
    }

    fn serve(&mut self, context: &ServiceContext, request: &Request) -> Response {
        dispatch(context, request, |method, params| self.api(method, params))
    }
}

fn action_ids(registry: &Registry) -> Vec<&str> {
    registry
        .items()
        .iter()
        .filter(|item| item.kind == ItemKind::Action)
        .map(|item| item.id.as_str())
        .collect()
}

// --- Every registered action returns its request/result schema and stable ID.

#[test]
fn every_action_returns_its_schemas_and_stable_id() {
    let registry = Registry::builtin();
    let mut daemon = FakeDaemon::new();
    let ids = action_ids(registry);
    assert!(ids.len() >= 20, "registry lists every action: {ids:?}");
    for id in &ids {
        let response = daemon.serve(
            &linux(),
            &Request {
                version: 1,
                method: "registry.schema".into(),
                params: json!({"id": id}),
                id: Some(json!(id)),
            },
        );
        let schema = response.into_result().expect("schema lookup succeeds");
        assert_eq!(schema["id"], json!(id), "schema echoes stable id");
        assert_eq!(schema["version"], json!(1), "{id} has a version");
        assert_eq!(schema["request"]["type"], "object", "{id} request schema");
        assert!(schema["result"]["type"].is_string(), "{id} result schema");
        let described = registry.describe(&json!({"id": id})).expect("describe");
        assert_eq!(described["id"], json!(id), "describe echoes stable id");
        assert_eq!(
            described["request_schema"], schema["request"],
            "{id} schemas agree"
        );
    }
    // Stable IDs: renaming one of these is a breaking API change.
    for stable in [
        "history.list",
        "history.search",
        "history.get",
        "history.delete",
        "history.favorite",
        "history.clear",
        "stats.get",
        "stats.reset",
        "clipboard.get",
        "clipboard.set",
        "paste.entry",
        "transform.apply",
        "events.subscribe",
        "events.since",
        "registry.list",
        "registry.describe",
        "registry.schema",
        "capabilities",
        "config.schema",
        "config.validate",
        "bezel.show",
        "bezel.key",
        "history.capture",
    ] {
        assert!(ids.contains(&stable), "{stable} is registered");
    }
    let mut unique: Vec<&str> = registry
        .items()
        .iter()
        .map(|item| item.id.as_str())
        .collect();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(
        unique.len(),
        registry.items().len(),
        "IDs are globally unique"
    );
}

#[test]
fn registry_covers_every_item_kind_and_pages_with_cursors() {
    let registry = Registry::builtin();
    for kind in ["provider", "transform", "pack", "renderer"] {
        let page = registry.list(&json!({"kind": kind})).expect("list by kind");
        assert!(
            !page["items"].as_array().expect("items").is_empty(),
            "{kind} registered"
        );
    }
    let modifiers = registry
        .list(&json!({"kind": "modifier"}))
        .expect("modifiers list");
    let ids: Vec<&str> = modifiers["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter_map(|item| item["id"].as_str())
        .collect();
    for id in [
        "modifier.code.pretty",
        "modifier.url.complete_scheme",
        "modifier.citation.italicize",
        "modifier.finance.quote",
    ] {
        assert!(ids.contains(&id), "slice 4 registers {id}: {ids:?}");
    }
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut params = json!({"limit": 7});
        if let Some(cursor) = &cursor {
            params["cursor"] = json!(cursor);
        }
        let page = registry.list(&params).expect("page");
        for item in page["items"].as_array().expect("items") {
            seen.push(item["id"].as_str().expect("id").to_owned());
        }
        match page["cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    let all: Vec<String> = registry
        .items()
        .iter()
        .map(|item| item.id.clone())
        .collect();
    assert_eq!(seen, all, "paging visits every item exactly once");
    let error = registry
        .list(&json!({"cursor": "garbage"}))
        .expect_err("bad cursor");
    assert_eq!(error.code, ErrorCode::InvalidCursor);
}

// --- Invalid config and requests return stable error codes and field paths.

fn fields(error: &ApiError) -> Vec<(String, String)> {
    error
        .fields
        .iter()
        .map(|field| (field.path.clone(), field.code.clone()))
        .collect()
}

fn call(method: &str, params: Value) -> Response {
    FakeDaemon::new().serve(
        &linux(),
        &Request {
            version: 1,
            method: method.into(),
            params,
            id: Some(json!(7)),
        },
    )
}

#[test]
fn invalid_requests_return_stable_codes_and_field_paths() {
    let cases = [
        ("history.get", json!({}), vec![("params.index", "required")]),
        (
            "history.list",
            json!({"limit": "ten"}),
            vec![("params.limit", "invalid_type")],
        ),
        (
            "history.list",
            json!({"limit": 9999}),
            vec![("params.limit", "out_of_range")],
        ),
        (
            "history.list",
            json!({"bogus": true}),
            vec![("params.bogus", "unknown_field")],
        ),
        (
            "transform.apply",
            json!({"index": 0, "transform": "rot13"}),
            vec![("params.transform", "invalid_enum")],
        ),
        (
            "registry.describe",
            json!({"id": ""}),
            vec![("params.id", "too_short")],
        ),
    ];
    for (method, params, expected) in cases {
        let response = call(method, params);
        assert_eq!(response.id, Some(json!(7)), "id echoed");
        assert_eq!(response.code, Some(ErrorCode::InvalidParams), "{method}");
        let error = response.into_result().expect_err("invalid");
        let expected: Vec<(String, String)> = expected
            .into_iter()
            .map(|(path, code)| (path.to_owned(), code.to_owned()))
            .collect();
        assert_eq!(fields(&error), expected, "{method}");
    }
    let unknown = call("history.explode", json!({}));
    assert_eq!(unknown.code, Some(ErrorCode::UnknownMethod));
    let wire = serde_json::to_value(call("history.get", json!({}))).expect("serializes");
    assert_eq!(
        wire["code"], "invalid_params",
        "codes are snake_case on the wire"
    );
    assert_eq!(wire["fields"][0]["path"], "params.index");
    assert!(
        wire["error"].is_string(),
        "message stays a string for old clients"
    );

    assert_eq!(
        parse_line("{nope").expect_err("json").code,
        ErrorCode::InvalidJson
    );
    assert_eq!(
        parse_line(r#"{"version":2,"method":"history.list"}"#)
            .expect_err("version")
            .code,
        ErrorCode::UnsupportedVersion
    );
    assert_eq!(
        parse_line(r#"{"version":1}"#).expect_err("method").code,
        ErrorCode::InvalidRequest
    );
    let raw = handle_value(
        &linux(),
        json!({"version": 9, "method": "x", "id": "r1"}),
        |_, _| Ok::<_, ApiError>(json!(null)),
    );
    assert_eq!(raw["code"], "unsupported_version");
    assert_eq!(raw["id"], "r1", "envelope errors still echo the request id");
}

#[test]
fn daemon_errors_keep_typed_codes() {
    let mut daemon = FakeDaemon::new();
    let response = dispatch(
        &linux(),
        &Request {
            version: 1,
            method: "history.get".into(),
            params: json!({"index": 99}),
            id: None,
        },
        |method, params| daemon.api(method, params),
    );
    assert_eq!(response.code, Some(ErrorCode::ActionFailed));
    assert_eq!(
        response.error.as_deref(),
        Some("history index out of range")
    );
    let typed = dispatch(
        &linux(),
        &Request {
            version: 1,
            method: "history.list".into(),
            params: json!({}),
            id: None,
        },
        |_, params| daemon.api("missing.entry", params),
    );
    assert_eq!(
        typed.code,
        Some(ErrorCode::NotFound),
        "ApiError survives boxing"
    );
}

#[test]
fn invalid_config_returns_stable_codes_and_field_paths() {
    let registry = Registry::builtin();
    let defaults =
        serde_json::to_value(flycut_core::config::Config::default()).expect("defaults serialize");
    registry
        .validate_config(&defaults)
        .expect("defaults are valid");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let shipped: Value = serde_json::from_slice(
        &std::fs::read(root.join("config/defaults.json")).expect("defaults file"),
    )
    .expect("defaults json");
    registry
        .validate_config(&shipped)
        .expect("shipped defaults valid");
    registry
        .validate_config(&json!({
            "bezel": {"styles": {"image": {"foreground": "#fff"}}},
            "hooks": {"rules": [{"name": "audit", "event": "post_copy"}]},
            "transforms": {"custom": [{"name": "shout", "executable": "/bin/shout"}],
                           "copy_pipeline": ["trim", "Upper", "json-pretty", "shout"]},
        }))
        .expect("partial documents, open maps, aliases, and custom names are valid");

    let invalid = json!({
        "api": {"http": {"port": 0, "enabled": "yes"}},
        "position": {"anchor": "left"},
        "hooks": {"rules": [{"event": "on_copy"}]},
        "transforms": {"paste_pipeline": ["trim", "explode"]},
        "mystery": 1,
    });
    let error = registry.validate_config(&invalid).expect_err("invalid");
    assert_eq!(error.code, ErrorCode::InvalidConfig);
    let mut found = fields(&error);
    found.sort();
    let mut expected: Vec<(String, String)> = [
        ("api.http.enabled", "invalid_type"),
        ("api.http.port", "out_of_range"),
        ("hooks.rules[0].event", "invalid_enum"),
        ("mystery", "unknown_field"),
        ("position.anchor", "invalid_enum"),
        ("transforms.paste_pipeline[1]", "unknown_reference"),
    ]
    .iter()
    .map(|(path, code)| ((*path).to_owned(), (*code).to_owned()))
    .collect();
    expected.sort();
    assert_eq!(found, expected);

    let via_api = call("config.validate", json!({"config": invalid}));
    assert_eq!(via_api.code, Some(ErrorCode::InvalidConfig));
    assert_eq!(
        via_api.fields, error.fields,
        "API reports the same diagnostics"
    );
    let ok = call(
        "config.validate",
        json!({"config": {"mcp": {"enabled": true}}}),
    );
    assert_eq!(ok.into_result().expect("valid"), json!({"valid": true}));
}

#[test]
fn shipped_config_schema_matches_the_generated_schema() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let shipped: Value = serde_json::from_slice(
        &std::fs::read(root.join("config/schema.json")).expect("schema file"),
    )
    .expect("schema json");
    assert_eq!(
        &shipped,
        flycut_core::registry::config_schema(),
        "run `cargo run --bin generate-config` after changing config or the registry"
    );
}

// --- Socket, HTTP, ctl, and MCP map the same operation to equivalent typed results.

fn projections(
    ctl: &[&str],
    tool: &str,
    arguments: Value,
    method: &str,
    params: &Value,
) -> Vec<(&'static str, Result<Request, ApiError>)> {
    let registry = Registry::builtin();
    let envelope = json!({"version": 1, "method": method, "params": params});
    let args: Vec<String> = ctl[1..].iter().map(|arg| (*arg).to_owned()).collect();
    let ctl = match ctl_request(registry, ctl[0], &args, || Ok(String::new())) {
        Ok(CtlRequest::Api(request)) => Ok(request),
        Ok(other) => panic!("ctl {ctl:?} is not an API request: {other:?}"),
        Err(error) => Err(error),
    };
    vec![
        ("socket", parse_line(&envelope.to_string())),
        ("http", parse_value(envelope)),
        ("ctl", ctl),
        (
            "mcp",
            mcp_request(registry, &linux(), tool, arguments.as_object().cloned()),
        ),
    ]
}

#[test]
fn every_transport_maps_the_same_operation_to_equal_typed_results() {
    let cases: Vec<(Vec<&str>, &str, Value, &str, Value)> = vec![
        (
            vec!["history", "2"],
            "history_list",
            json!({"limit": 2}),
            "history.list",
            json!({"limit": 2}),
        ),
        (
            vec!["get", "1"],
            "history_get",
            json!({"index": 1}),
            "history.get",
            json!({"index": 1}),
        ),
        (
            vec!["favorite", "0"],
            "history_favorite",
            json!({"index": 0}),
            "history.favorite",
            json!({"index": 0}),
        ),
        (
            vec!["describe", "history.list"],
            "registry_describe",
            json!({"id": "history.list"}),
            "registry.describe",
            json!({"id": "history.list"}),
        ),
        (
            vec!["capabilities"],
            "capabilities",
            json!({}),
            "capabilities",
            json!({}),
        ),
        // An invalid request must fail identically everywhere.
        (
            vec!["get"],
            "history_get",
            json!({}),
            "history.get",
            json!({}),
        ),
    ];
    for (ctl, tool, arguments, method, params) in cases {
        let mut results = Vec::new();
        for (transport, request) in projections(&ctl, tool, arguments, method, &params) {
            let request = request.unwrap_or_else(|error| panic!("{transport}: {error}"));
            assert_eq!(request.method, method, "{transport} names {method}");
            let mut daemon = FakeDaemon::new();
            // Entry IDs are random per history; reuse one history for every transport.
            daemon.history = FakeDaemon::shared_history();
            let response = daemon.serve(&linux(), &request);
            results.push((transport, response.result, response.code, response.fields));
        }
        let (_, first_result, first_code, first_fields) = &results[0];
        for (transport, result, code, fields) in &results[1..] {
            assert_eq!(
                result, first_result,
                "{method}: {transport} result matches socket"
            );
            assert_eq!(
                code, first_code,
                "{method}: {transport} code matches socket"
            );
            assert_eq!(
                fields, first_fields,
                "{method}: {transport} fields match socket"
            );
        }
    }
}

impl FakeDaemon {
    fn shared_history() -> History {
        static HISTORY: std::sync::OnceLock<History> = std::sync::OnceLock::new();
        HISTORY.get_or_init(|| FakeDaemon::new().history).clone()
    }
}

#[test]
fn composite_transform_runs_identically_for_every_transport() {
    let registry = Registry::builtin();
    let socket = parse_line(
        r#"{"version":1,"method":"transform.apply","params":{"index":2,"transform":"uppercase"}}"#,
    )
    .expect("socket");
    let mcp = mcp_request(
        registry,
        &linux(),
        "transform_apply",
        json!({"index": 2, "transform": "uppercase"})
            .as_object()
            .cloned(),
    )
    .expect("mcp");
    for request in [socket, mcp] {
        let mut daemon = FakeDaemon::new();
        let result = daemon
            .serve(&linux(), &request)
            .into_result()
            .expect("applies");
        assert_eq!(result, json!({"copied": true, "transform": "uppercase"}));
        assert_eq!(daemon.clipboard.as_deref(), Some("OLDEST"));
        assert_eq!(daemon.calls, ["history.get", "clipboard.set"]);
    }
}

#[test]
fn ctl_and_mcp_are_generated_from_descriptors() {
    let registry = Registry::builtin();
    let help = flycut_core::service::ctl_help(registry);
    for item in registry.items() {
        if let Some(binding) = item.ctl {
            assert!(help.contains(binding.name), "help lists {}", binding.name);
            assert!(
                matches!(
                    ctl_request(registry, binding.name, &["0".into()], || Ok("{}".into())),
                    Ok(CtlRequest::Api(_) | CtlRequest::Control(_))
                ),
                "ctl {} maps to a request",
                binding.name
            );
        }
    }
    let legacy = ctl_request(
        registry,
        "show",
        &["--reverse".into()],
        || Ok(String::new()),
    )
    .expect("legacy");
    assert_eq!(
        legacy,
        CtlRequest::Control(
            json!({"action": "show", "payload": {"index": null, "reverse": true, "key": null}})
        )
    );
    let call = ctl_request(
        registry,
        "call",
        &["history.search".into(), r#"{"query":"x"}"#.into()],
        || Ok(String::new()),
    )
    .expect("call");
    assert!(matches!(call, CtlRequest::Api(request) if request.method == "history.search"));
    let tools = mcp_tools(registry, &linux());
    for tool in &tools {
        let descriptor = registry.mcp_tool(&tool.name).expect("tool resolves");
        assert_eq!(tool.input_schema, descriptor.request_schema);
        assert_eq!(tool.name, descriptor.id.replace('.', "_"));
    }
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    for legacy in [
        "history_list",
        "history_search",
        "clipboard_get",
        "clipboard_set",
        "paste_entry",
        "transform_apply",
    ] {
        assert!(names.contains(&legacy), "MCP keeps the {legacy} tool");
    }
    assert!(registry.mcp_resource("flycut://history/recent").is_some());
}

#[test]
fn ctl_schema_flags_parse_values_and_reject_unknown_fields() {
    let registry = Registry::builtin();
    let request = ctl_request(
        registry,
        "dry-run",
        &[
            "--index".into(),
            "2".into(),
            "--modifiers".into(),
            "a,b".into(),
            "--modifiers=c".into(),
        ],
        || Ok(String::new()),
    )
    .expect("schema flags");
    assert!(
        matches!(request, CtlRequest::Api(request) if request.params == json!({"index": 2, "modifiers": ["a", "b", "c"]}))
    );
    let request = ctl_request(
        registry,
        "describe-entry",
        &["--index=3".into(), "--include-text".into()],
        || Ok(String::new()),
    )
    .expect("equals and boolean flags");
    assert!(
        matches!(request, CtlRequest::Api(request) if request.params == json!({"index": 3, "include_text": true}))
    );
    let error = ctl_request(
        registry,
        "dry-run",
        &["--modifires".into(), "a".into()],
        || Ok(String::new()),
    )
    .expect_err("unknown field rejected");
    assert_eq!(error.code, ErrorCode::InvalidParams);
    assert!(error.message.contains("modifires"));
}

// --- Event cursor resume has no duplicate/skipped sequence; diffs identify IDs and revisions.

#[test]
fn event_cursor_resume_has_no_duplicates_or_gaps() {
    let mut history = History::new();
    let mut log = EventLog::with_epoch("test", 1024);
    log.seed(history.entries());
    let start = log.head_cursor();
    for index in 0..25_u64 {
        history.capture(format!("item {index}"), index, 100, true);
        log.observe(history.entries(), index);
    }
    let mut cursor = start.clone();
    let mut seqs = Vec::new();
    loop {
        let batch = log.since(Some(&cursor), 4).expect("page");
        seqs.extend(batch.events.iter().map(|event| event.seq));
        cursor = batch.cursor;
        if !batch.more {
            break;
        }
    }
    assert_eq!(
        seqs,
        (1..=25).collect::<Vec<_>>(),
        "contiguous, unique sequence"
    );
    assert!(log
        .since(Some(&cursor), 10)
        .expect("caught up")
        .events
        .is_empty());

    // Resume after new activity starts exactly after the last seen event.
    history.capture("late".into(), 99, 100, true);
    log.observe(history.entries(), 99);
    let resumed = log.since(Some(&cursor), 10).expect("resume");
    assert_eq!(resumed.events.len(), 1);
    assert_eq!(resumed.events[0].seq, 26);
    assert_eq!(resumed.cursor, resumed.events[0].cursor);
    let mid = log.since(Some(&start), 3).expect("page").cursor;
    let again = log.since(Some(&mid), 100).expect("replay");
    assert_eq!(
        again.events.first().map(|event| event.seq),
        Some(4),
        "replay is idempotent"
    );

    let unique: std::collections::HashSet<_> = log
        .since(Some(&start), 1000)
        .expect("all")
        .events
        .into_iter()
        .map(|event| event.event_id)
        .collect();
    assert_eq!(unique.len(), 26, "event IDs are unique");

    assert_eq!(
        log.since(Some("nonsense"), 1).expect_err("bad").code,
        ErrorCode::InvalidCursor
    );
    assert_eq!(
        log.since(Some("ev1.test.999"), 1).expect_err("ahead").code,
        ErrorCode::InvalidCursor
    );
    assert_eq!(
        log.since(Some("ev1.other.1"), 1).expect_err("restart").code,
        ErrorCode::CursorExpired
    );
    let mut small = EventLog::with_epoch("small", 3);
    let old = small.head_cursor();
    for index in 0..5_u64 {
        history.capture(format!("small {index}"), index, 100, true);
        small.observe(history.entries(), index);
    }
    assert_eq!(
        small.since(Some(&old), 10).expect_err("expired").code,
        ErrorCode::CursorExpired
    );
}

#[test]
fn event_log_reports_metadata_only_changes_at_the_same_revision() {
    let mut history = History::new();
    history.capture("item".into(), 1, 10, false);
    let mut log = EventLog::with_epoch("metadata", 16);
    log.seed(history.entries());
    let id = history.entries()[0].id.clone();
    history
        .entry_mut(&id)
        .expect("entry exists")
        .add_claim(MetadataClaim {
            key: "external.example".into(),
            value: json!({"value": 1}),
            confidence: None,
            provider: ClaimProvider {
                id: "external.example".into(),
                version: "1".into(),
            },
            observed_at_ms: 2,
            status: ClaimStatus::Current,
        })
        .expect("claim valid");

    let events = log.observe(history.entries(), 3);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event, EventKind::EntryMetadata);
    assert_eq!(events[0].revision, 1, "metadata keeps the content revision");
}

#[test]
fn diffs_identify_stable_entry_ids_and_revisions() {
    let mut history = History::new();
    history.capture("alpha".into(), 1, 50, true);
    history.capture("beta".into(), 2, 50, true);
    history.capture("gamma".into(), 3, 50, true);
    let ids: Vec<_> = history
        .entries()
        .iter()
        .map(|entry| entry.id.clone())
        .collect();
    let mut log = EventLog::with_epoch("diff", 64);
    log.seed(history.entries());

    // Edit content: one update with the new revision.
    let beta = ids[1].clone();
    history
        .entry_mut(&beta)
        .expect("beta")
        .replace_text("BETA".into());
    let events = log.observe(history.entries(), 10);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event, EventKind::EntryUpdated);
    assert_eq!(events[0].entry_id, beta);
    assert_eq!(events[0].revision, 2);
    assert_eq!(events[0].payload["previous_revision"], 1);

    // Paste-to-top reorders without changing identity: one move, no remove/add.
    history.pasted(2, true);
    let events = log.observe(history.entries(), 11);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].event, EventKind::EntryMoved);
    assert_eq!(events[0].entry_id, ids[2]);
    assert_eq!(events[0].payload, json!({"from": 2, "to": 0}));

    // Favorites, removal, and capture.
    history.set_favorite(0, true);
    let favorite = log.observe(history.entries(), 12);
    assert_eq!(favorite[0].event, EventKind::EntryFavorite);
    assert_eq!(favorite[0].entry_id, ids[2]);
    let removed_id = history.entries()[1].id.clone();
    history.remove(1);
    history.capture("delta".into(), 13, 50, true);
    let events = log.observe(history.entries(), 13);
    let kinds: Vec<_> = events
        .iter()
        .map(|event| (event.event, event.entry_id.clone()))
        .collect();
    assert_eq!(kinds[0], (EventKind::EntryRemoved, removed_id));
    assert_eq!(
        kinds[1],
        (EventKind::EntryAdded, history.entries()[0].id.clone())
    );
    assert_eq!(
        kinds.len(),
        2,
        "shifts from capture are not moves: {kinds:?}"
    );
    let wire = serde_json::to_value(&events[1]).expect("serializes");
    assert_eq!(wire["event"], "entry.added");
    assert!(
        wire.get("text").is_none() && !wire["payload"].to_string().contains("delta"),
        "routine events omit clipboard content"
    );
    let pasted = log.record_paste(&history.entries()[0], 0, 14);
    assert_eq!(pasted.event, EventKind::EntryPasted);
    let seqs: Vec<u64> = log
        .since(Some("ev1.diff.0"), 100)
        .expect("all")
        .events
        .iter()
        .map(|event| event.seq)
        .collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
}

#[test]
fn events_since_is_served_through_dispatch() {
    let mut history = History::new();
    let mut log = EventLog::with_epoch("api", 16);
    log.seed(history.entries());
    history.capture("one".into(), 1, 10, true);
    log.observe(history.entries(), 1);
    let request =
        parse_line(r#"{"version":1,"method":"events.since","params":{"cursor":"ev1.api.0"}}"#)
            .expect("request");
    let response = dispatch(&linux(), &request, |method, params| {
        assert_eq!(method, "events.since");
        log.since_params(params)
    });
    let result = response.into_result().expect("events");
    assert_eq!(result["events"][0]["seq"], 1);
    assert_eq!(
        result["events"][0]["entry_id"],
        json!(history.entries()[0].id)
    );
    let expired = dispatch(
        &linux(),
        &parse_line(r#"{"version":1,"method":"events.since","params":{"cursor":"ev1.old.0"}}"#)
            .expect("request"),
        |_, params| log.since_params(params),
    );
    assert_eq!(expired.code, Some(ErrorCode::CursorExpired));
}

// --- Capability discovery reflects disabled transports and platform-specific actions.

fn operation<'a>(capabilities: &'a Value, id: &str) -> &'a Value {
    capabilities["operations"]
        .as_array()
        .expect("operations")
        .iter()
        .find(|operation| operation["id"] == id)
        .unwrap_or_else(|| panic!("{id} reported"))
}

fn transport<'a>(value: &'a Value, id: &str) -> &'a Value {
    value["transports"]
        .as_array()
        .expect("transports")
        .iter()
        .find(|transport| transport["id"] == id)
        .unwrap_or_else(|| panic!("{id} transport reported"))
}

#[test]
fn capabilities_reflect_disabled_transports_and_platform_actions() {
    let registry = Registry::builtin();
    let mut config = flycut_core::config::Config::default();
    config.api.http.enabled = false;
    config.mcp.enabled = true;
    config.mcp.allow_write = false;
    let context = ServiceContext::from_config(&config, Platform::Linux, true);
    let caps = registry.capabilities(&context);
    assert_eq!(caps["platform"], "linux");
    assert_eq!(transport(&caps, "socket")["enabled"], true);
    assert_eq!(transport(&caps, "http")["enabled"], false);
    assert_eq!(
        transport(&caps, "http")["reason"],
        "api.http.enabled is false"
    );
    assert_eq!(transport(&caps, "mcp")["enabled"], true);

    let list = operation(&caps, "history.list");
    assert_eq!(list["available"], true);
    assert_eq!(
        transport(list, "http")["enabled"],
        false,
        "per-op view of disabled HTTP"
    );
    assert_eq!(transport(list, "mcp")["enabled"], true);
    let set = operation(&caps, "clipboard.set");
    assert_eq!(set["writable"], true);
    assert_eq!(set["permissions"], json!(["mcp.allow_write"]));
    assert_eq!(transport(set, "mcp")["reason"], "mcp.allow_write is false");

    let key = operation(&caps, "bezel.key");
    assert_eq!(key["available"], false, "bezel.key is macOS only");
    assert!(key["reason"].as_str().expect("reason").contains("macos"));
    assert_eq!(operation(&caps, "stats.reset")["available"], true);

    let mac = registry.capabilities(&ServiceContext::from_config(&config, Platform::Macos, true));
    assert_eq!(operation(&mac, "bezel.key")["available"], true);
    assert_eq!(operation(&mac, "stats.reset")["available"], false);
    assert_eq!(operation(&mac, "events.since")["available"], true);
    assert_eq!(mac["features"]["event_stream"], true);

    let windows = registry.capabilities(&ServiceContext::from_config(
        &config,
        Platform::Windows,
        true,
    ));
    for action in [
        "paste.commit",
        "paste.records",
        "paste.record",
        "paste.replay",
        "events.since",
    ] {
        assert_eq!(
            operation(&windows, action)["available"],
            true,
            "{action} on Windows"
        );
    }
    assert_eq!(windows["features"]["event_stream"], true);

    let mut off = config.clone();
    off.mcp.enabled = false;
    let off_caps = registry.capabilities(&ServiceContext::from_config(&off, Platform::Linux, true));
    assert_eq!(
        transport(&off_caps, "mcp")["reason"],
        "mcp.enabled is false"
    );

    // Dispatch enforces what discovery reports.
    let mac_context = ServiceContext::from_config(&config, Platform::Macos, false);
    let reset = dispatch(
        &mac_context,
        &parse_line(r#"{"version":1,"method":"stats.reset"}"#).expect("request"),
        |_, _| Ok::<_, ApiError>(json!({"reset": true})),
    );
    assert_eq!(reset.code, Some(ErrorCode::Unavailable));
    let bezel = dispatch(
        &context,
        &parse_line(r#"{"version":1,"method":"bezel.show"}"#).expect("request"),
        |_, _| Ok::<_, ApiError>(json!({})),
    );
    assert_eq!(
        bezel.code,
        Some(ErrorCode::Unavailable),
        "bezel actions are ctl-only"
    );
    let denied = mcp_request(
        registry,
        &context,
        "clipboard_set",
        json!({"text": "x"}).as_object().cloned(),
    )
    .expect_err("read-only MCP");
    assert_eq!(denied.code, ErrorCode::PermissionDenied);
    let tools = mcp_tools(registry, &context);
    let set_tool = tools
        .iter()
        .find(|tool| tool.name == "clipboard_set")
        .expect("listed");
    assert!(set_tool
        .description
        .contains("disabled: mcp.allow_write is false"));
    assert!(!set_tool.read_only);
    let disabled_mcp = ServiceContext::from_config(&off, Platform::Linux, true);
    assert_eq!(
        mcp_request(registry, &disabled_mcp, "history_list", None)
            .expect_err("disabled")
            .code,
        ErrorCode::Unavailable
    );
    // Every reported operation has an entry for each transport it is projected to.
    for item in registry
        .items()
        .iter()
        .filter(|item| item.kind == ItemKind::Action)
    {
        let reported = operation(&caps, &item.id);
        assert_eq!(
            reported["transports"].as_array().expect("transports").len(),
            item.transports.len()
        );
        assert!(item.transports.iter().all(|t| Transport::ALL.contains(t)));
    }
    assert!(flycut_core::api::is_read_only("history.list"));
    assert!(!flycut_core::api::is_read_only("clipboard.set"));
    assert!(
        flycut_core::api::is_read_only("history.stats"),
        "aliases resolve"
    );
}
