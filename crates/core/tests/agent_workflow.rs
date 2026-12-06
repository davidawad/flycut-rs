//! Slice 7 acceptance: agent workflow, stored paste replay, legacy
//! compatibility, deterministic migration, and payload redaction.

use flycut_core::api::{ApiError, ErrorCode, Request, Response};
use flycut_core::config::{
    Config, ModifierItemConfig, ModifierSlotConfig, SelectionPolicy, SlotMode, CONFIG_VERSION,
};
use flycut_core::events::EventLog;
use flycut_core::history::{ClaimProvider, ClaimStatus, Entry, History, MetadataClaim};
use flycut_core::live::{LiveModifiers, LiveUpdate};
use flycut_core::migrate::migrate_config;
use flycut_core::modifiers::{
    ExternalResolver, InputCapabilities, Key, KeyEvent, ModKey, PhysicalKey, ResolvedValue, Side,
};
use flycut_core::paste::{RecordStore, PLAIN_TEXT};
use flycut_core::registry::{Platform, Registry, ServiceContext};
use flycut_core::schema;
use flycut_core::service::{
    ctl_request, dispatch_with, mcp_request, mcp_tools, parse_value, CtlRequest,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

const BARE_URL: &str = "example.com/page?utm_source=news&id=3";
const CODE: &str = "fn main() {\n\tlet mut x = 1;   \n}\n\n";
const SENTINEL: &str = "Quietly the SENTINEL7f3a payload walked home before dusk.";

fn service(mcp_write: bool) -> ServiceContext {
    ServiceContext {
        platform: Platform::Linux,
        http: false,
        mcp: true,
        mcp_write,
        event_stream: true,
    }
}

fn slot(id: &str, key: &str, allow_chord_modifier: bool) -> ModifierSlotConfig {
    ModifierSlotConfig {
        id: id.into(),
        key: key.into(),
        mode: SlotMode::Exclusive,
        selection_policy: SelectionPolicy::Reset,
        allow_chord_modifier,
    }
}

fn item(id: &str, slot: &str) -> ModifierItemConfig {
    ModifierItemConfig {
        id: id.into(),
        slot: slot.into(),
        ..ModifierItemConfig::default()
    }
}

/// `format` toggled by Shift (a chord key), `cleanup` by Alt.
fn config() -> Config {
    let mut config = Config::default();
    config.hotkey.linux = "SUPER SHIFT V".into();
    config.modifiers.enabled = true;
    config.modifiers.slots = vec![slot("format", "shift", true), slot("cleanup", "alt", false)];
    config.modifiers.items = vec![
        item("code.highlight", "format"),
        item("url.complete_scheme", "format"),
        item("url.strip_tracking", "cleanup"),
        item("finance.quote", "cleanup"),
    ];
    config
}

/// In-memory daemon double: history, clipboard, paste records, event cursor.
struct Daemon {
    history: History,
    clipboard: Option<String>,
    records: RecordStore,
    calls: Vec<String>,
}

impl Daemon {
    fn new(texts: &[&str]) -> Self {
        let mut history = History::new();
        for (at, text) in texts.iter().enumerate() {
            assert!(history.capture((*text).to_owned(), at as u64 + 1, 50, true));
        }
        Self {
            history,
            clipboard: None,
            records: RecordStore::in_memory(),
            calls: Vec::new(),
        }
    }

    fn api(&mut self, method: &str, params: &Value) -> Result<Value, ApiError> {
        self.calls.push(method.to_owned());
        if let Some(result) = self.records.serve(method, params, 1_700_000_000_000) {
            return result;
        }
        let index = params["index"].as_u64().unwrap_or_default() as usize;
        Ok(match method {
            "history.list" => {
                let limit = params["limit"].as_u64().unwrap_or(100) as usize;
                json!({"entries": self.history.entries().iter().take(limit).collect::<Vec<_>>()})
            }
            "history.get" => match self.history.entries().get(index) {
                Some(entry) => json!({"entry": entry, "image_base64": null}),
                None => return Err(ApiError::new(ErrorCode::NotFound, "index out of range")),
            },
            "clipboard.set" => {
                let text = params["text"].as_str().unwrap_or_default().to_owned();
                self.clipboard = Some(text.clone());
                self.history.capture(text, 99, 50, true);
                json!({"copied": true})
            }
            "events.since" => json!({"events": [], "cursor": "ev1.test.0", "more": false}),
            "stats.get" => json!({"entries": self.history.entries().len()}),
            "paste.entry" => json!({"pasted": true, "index": index}),
            other => {
                return Err(ApiError::new(
                    ErrorCode::UnknownMethod,
                    format!("unhandled {other}"),
                ))
            }
        })
    }

    fn call(&mut self, context: &ServiceContext, config: &Config, request: &Request) -> Response {
        dispatch_with(context, config, request, |method, params| {
            self.api(method, params)
        })
    }

    fn mcp(
        &mut self,
        context: &ServiceContext,
        config: &Config,
        tool: &str,
        arguments: Value,
    ) -> Result<Value, ApiError> {
        let request = mcp_request(
            Registry::builtin(),
            context,
            tool,
            arguments.as_object().cloned(),
        )?;
        let result = self.call(context, config, &request).into_result()?;
        let descriptor = Registry::builtin()
            .resolve(&request.method)
            .expect("registered");
        let errors = schema::validate(&descriptor.result_schema, &result, "result");
        assert!(
            errors.is_empty(),
            "{tool} result matches its schema: {errors:?}"
        );
        Ok(result)
    }
}

fn request(method: &str, params: Value) -> Request {
    parse_value(json!({"version": 1, "method": method, "params": params})).expect("request")
}

fn field_codes(error: &ApiError) -> Vec<&str> {
    error
        .fields
        .iter()
        .map(|field| field.code.as_str())
        .collect()
}

// --- An MCP client can discover capabilities, inspect an entry, dry-run, and
// --- commit using registry-generated schemas.

#[test]
fn mcp_client_discovers_inspects_dry_runs_and_commits_with_generated_schemas() {
    let config = config();
    let context = service(true);
    let registry = Registry::builtin();
    let tools = mcp_tools(registry, &context);
    for (tool, id, read_only) in [
        ("state_summary", "state.summary", true),
        ("entry_describe", "entry.describe", true),
        ("paste_dry_run", "paste.dry_run", true),
        ("paste_commit", "paste.commit", false),
        ("paste_replay", "paste.replay", true),
    ] {
        let generated = tools
            .iter()
            .find(|candidate| candidate.name == tool)
            .unwrap_or_else(|| panic!("{tool} is generated"));
        let schema = registry.schema(&json!({"id": id})).expect("schema");
        assert_eq!(generated.input_schema, schema["request"], "{tool} input");
        assert_eq!(generated.output_schema, schema["result"], "{tool} output");
        assert_eq!(generated.read_only, read_only, "{tool} read-only hint");
        assert_eq!(schema["registry_version"], 1);
    }

    let mut daemon = Daemon::new(&["older text", BARE_URL]);
    // Capabilities and the registry are MCP resources generated from the same descriptors.
    let resource = registry
        .mcp_resource("flycut://capabilities")
        .expect("capabilities resource");
    let capabilities = daemon
        .call(&context, &config, &request(&resource.id, json!({})))
        .into_result()
        .expect("capabilities");
    assert_eq!(capabilities["versions"]["config"], CONFIG_VERSION);
    assert_eq!(capabilities["versions"]["plan_token"], "pt1");
    for id in [
        "state.summary",
        "entry.describe",
        "paste.dry_run",
        "paste.commit",
    ] {
        let operation = capabilities["operations"]
            .as_array()
            .expect("operations")
            .iter()
            .find(|operation| operation["id"] == id)
            .expect("listed");
        assert_eq!(operation["available"], true, "{id}");
    }

    let state = daemon
        .mcp(&context, &config, "state_summary", json!({"limit": 2}))
        .expect("summary");
    assert_eq!(state["cursor"], "ev1.test.0");
    let newest = &state["entries"][0];
    assert_eq!(newest["kind"], "text");
    assert_eq!(newest["subtype"], "url");
    assert!(newest.get("text").is_none(), "summaries carry no payload");
    let id = newest["id"].as_str().expect("id").to_owned();

    let described = daemon
        .mcp(&context, &config, "entry_describe", json!({"id": id}))
        .expect("describe");
    assert_eq!(described["revision"], 1);
    assert!(described.get("text").is_none());
    let available: Vec<&str> = described["modifiers"]["available"]
        .as_array()
        .expect("available")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(available.contains(&"url.complete_scheme"), "{available:?}");
    assert!(described["metadata"]["claims"]
        .as_array()
        .expect("claims")
        .iter()
        .any(|claim| claim["key"] == "content.url" && claim["provider"]["id"].is_string()));
    let with_text = daemon
        .mcp(
            &context,
            &config,
            "entry_describe",
            json!({"id": id, "include_text": true}),
        )
        .expect("describe with text");
    assert_eq!(with_text["text"], BARE_URL, "payload only when requested");

    let chosen = json!(["url.complete_scheme"]);
    let plan = daemon
        .mcp(
            &context,
            &config,
            "paste_dry_run",
            json!({"id": id, "modifiers": chosen}),
        )
        .expect("dry run");
    assert_eq!(plan["text"], format!("https://{BARE_URL}"));
    assert!(daemon.clipboard.is_none(), "dry-run writes nothing");
    let token = plan["token"].as_str().expect("token").to_owned();

    // A token reviewed under other configuration is stale and names why.
    let mut changed = config.clone();
    changed.modifiers.items.push(item("code.pretty", "format"));
    let stale = daemon
        .mcp(
            &context,
            &changed,
            "paste_commit",
            json!({"id": id, "token": token, "modifiers": chosen}),
        )
        .expect_err("stale");
    assert_eq!(stale.code, ErrorCode::StalePlan);
    assert_eq!(field_codes(&stale), ["stale_config"]);
    assert!(daemon.clipboard.is_none());

    // Write tools stay listed but are denied without mcp.allow_write.
    let denied = daemon
        .mcp(
            &service(false),
            &config,
            "paste_commit",
            json!({"id": id, "token": token, "modifiers": chosen}),
        )
        .expect_err("denied");
    assert_eq!(denied.code, ErrorCode::PermissionDenied);

    let committed = daemon
        .mcp(
            &context,
            &config,
            "paste_commit",
            json!({"id": id, "token": token, "modifiers": chosen}),
        )
        .expect("commit");
    assert_eq!(committed["copied"], true);
    assert_eq!(
        daemon.clipboard.as_deref(),
        Some(format!("https://{BARE_URL}").as_str())
    );
    assert_eq!(committed["record"]["plan_token"], token);
    assert_eq!(committed["record"]["platform"]["backend"], "api");
    let record_id = committed["record_id"].as_str().expect("stored").to_owned();

    let records = daemon
        .call(&context, &config, &request("paste.records", json!({})))
        .into_result()
        .expect("records");
    assert_eq!(records["records"][0]["id"], record_id);
    assert_eq!(records["records"][0]["origin"], "api");

    let replayed = daemon
        .mcp(&context, &config, "paste_replay", json!({"id": record_id}))
        .expect("replay");
    assert_eq!(replayed["reproduced"], true, "{replayed}");
}

#[test]
fn entries_are_named_by_index_or_id_and_unknown_ids_are_not_found() {
    let config = config();
    let context = service(true);
    let mut daemon = Daemon::new(&[CODE]);
    let missing = daemon
        .call(&context, &config, &request("paste.dry_run", json!({})))
        .into_result()
        .expect_err("needs an entry");
    assert_eq!(missing.code, ErrorCode::InvalidParams);
    assert_eq!(missing.fields[0].path, "params.index");
    let unknown = daemon
        .call(
            &context,
            &config,
            &request("entry.describe", json!({"id": "nope"})),
        )
        .into_result()
        .expect_err("unknown id");
    assert_eq!(unknown.code, ErrorCode::NotFound);
    let by_index = daemon
        .call(
            &context,
            &config,
            &request("entry.describe", json!({"index": 0})),
        )
        .into_result()
        .expect("index");
    assert_eq!(by_index["subtype"], "code/rust");
}

// --- Replaying a stored paste plan reproduces the same logical output and
// --- records unavailable platform output separately.

struct Quotes(Arc<AtomicU32>);

impl ExternalResolver for Quotes {
    fn id(&self) -> &str {
        "finance.quote"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn safe_preview(&self) -> bool {
        false
    }
    fn resolve(&self, key: &str) -> Result<ResolvedValue, String> {
        let calls = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(ResolvedValue {
            resolver: "finance.quote".into(),
            version: "1".into(),
            key: key.into(),
            value: json!({"price": format!("41{calls}.00"), "currency": "USD"}),
            source: "Test Feed".into(),
            observed_at_ms: 1_760_000_000_000,
        })
    }
}

fn press(seq: u64, key: ModKey) -> KeyEvent {
    KeyEvent::Pressed {
        seq,
        key: Key::Modifier(PhysicalKey {
            key,
            side: Side::Left,
        }),
    }
}

fn live(config: &Config) -> LiveModifiers {
    LiveModifiers::new(
        config,
        Platform::Linux,
        InputCapabilities::for_backend("wayland"),
        &[],
    )
    .expect("valid bindings")
}

fn scratch(name: &str) -> std::path::PathBuf {
    let directory = std::env::temp_dir().join(format!(
        "flycut-agent-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&directory).expect("scratch");
    directory
}

#[test]
fn live_sessions_use_the_opt_in_quote_provider_and_pin_its_value() {
    let config = config();
    let default_live = live(&config);
    assert!(
        default_live.resolvers().ids().is_empty(),
        "no quote provider is configured by default"
    );
    let calls = Arc::new(AtomicU32::new(0));
    let mut session = live(&config).with_resolver(Box::new(Quotes(calls.clone())));
    let mut history = History::new();
    history.capture("$MSFT".into(), 1, 10, true);
    let ticker = history.entries()[0].clone();
    session.begin(&ticker, &[]);
    let LiveUpdate::Preview(preview) = session.handle(&ticker, &press(1, ModKey::Alt)) else {
        panic!("toggling the cleanup slot previews");
    };
    assert_eq!(preview.text, "$MSFT", "the preview simulates the quote");
    assert_eq!(calls.load(Ordering::SeqCst), 0, "previews never call it");
    let plan = session.plan().expect("plan");
    assert!(plan.simulated);
    assert!(plan
        .diagnostics
        .iter()
        .all(|diagnostic| diagnostic.code != "resolver_unavailable"));

    let output = session.commit(&ticker).expect("paste");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the paste resolves once");
    assert_eq!(output.record.external_values.len(), 1);
    assert!(output.plain_text().expect("text").contains("411.00"));
    let codes: Vec<&str> = output
        .record
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.as_str())
        .collect();
    assert_eq!(codes, ["external_value_resolved"]);
}

#[test]
fn stored_paste_records_replay_the_same_logical_output_with_platform_output_apart() {
    let config = config();
    let directory = scratch("replay");
    let path = directory.join("paste-records.json");
    let mut daemon = Daemon::new(&[CODE]);
    let code = daemon.history.entries()[0].clone();

    // A live Wayland paste of highlighted code: text/html cannot be offered.
    let mut session = live(&config);
    session.begin(&code, &[]);
    session.handle(&code, &press(1, ModKey::Shift));
    let mut output = session.commit(&code).expect("paste");
    output.written_by("wayland", flycut_core::paste::supported_formats("wayland"));
    let mut store = RecordStore::open(path.clone());
    let stored = store
        .append("live", output.record.clone(), 1_700_000_000_000)
        .expect("stored");
    assert_eq!(stored.id, "pr1.1");

    // The record survives a daemon restart and serializes without payloads.
    let reopened = RecordStore::open(path.clone());
    assert_eq!(reopened.records(), store.records());
    let bytes = std::fs::read_to_string(&path).expect("file");
    assert!(!bytes.contains("let mut x"), "records hold digests only");
    daemon.records = reopened;

    // A quote paste pins its value; replay never resolves it again.
    let calls = Arc::new(AtomicU32::new(0));
    let mut quoting = live(&config).with_resolver(Box::new(Quotes(calls.clone())));
    daemon.history.capture("$MSFT".into(), 2, 50, true);
    let ticker = daemon.history.entries()[0].clone();
    quoting.begin(&ticker, &[]);
    quoting.handle(&ticker, &press(1, ModKey::Alt));
    let mut quoted = quoting.commit(&ticker).expect("quote paste");
    quoted.written_by("wayland", flycut_core::paste::supported_formats("wayland"));
    let quote_record = daemon
        .records
        .append("live", quoted.record.clone(), 1_700_000_000_001)
        .expect("stored");

    let context = service(true);
    let replay = daemon
        .call(
            &context,
            &config,
            &request("paste.replay", json!({"id": stored.id})),
        )
        .into_result()
        .expect("replay");
    assert_eq!(replay["reproduced"], true, "{replay}");
    assert_eq!(replay["plan_token"], output.record.plan_token);
    let logical: Vec<&str> = replay["formats"]
        .as_array()
        .expect("formats")
        .iter()
        .filter_map(|format| format["mime"].as_str())
        .collect();
    assert_eq!(logical, [PLAIN_TEXT, "text/html"], "the logical output");
    assert_eq!(
        replay["formats"][1]["sha256"], output.record.formats[1].sha256,
        "the rich format reproduces byte for byte"
    );
    assert_eq!(replay["platform"]["backend"], "wayland");
    assert_eq!(replay["platform"]["written"], json!([PLAIN_TEXT]));
    assert_eq!(
        replay["platform"]["unavailable"],
        json!(["text/html"]),
        "what the platform could not offer is kept apart from the logical output"
    );

    let latest = daemon
        .call(&context, &config, &request("paste.replay", json!({})))
        .into_result()
        .expect("latest");
    assert_eq!(latest["record_id"], quote_record.id);
    assert_eq!(latest["reproduced"], true, "{latest}");
    assert_eq!(latest["pinned"][0]["source"], "Test Feed");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "replay reuses the pin");

    // Drift is reported, not hidden.
    let mut drifted = config.clone();
    drifted
        .modifiers
        .items
        .retain(|item| item.id != "code.highlight");
    let drift = daemon
        .call(
            &context,
            &drifted,
            &request("paste.replay", json!({"id": stored.id})),
        )
        .into_result()
        .expect("replay");
    assert_eq!(drift["reproduced"], false);
    assert!(drift["mismatches"]
        .as_array()
        .expect("mismatches")
        .contains(&json!("plan_token")));

    let page = daemon
        .call(
            &context,
            &config,
            &request("paste.records", json!({"limit": 1})),
        )
        .into_result()
        .expect("page");
    assert_eq!(page["records"][0]["id"], quote_record.id);
    let next = daemon
        .call(
            &context,
            &config,
            &request("paste.records", json!({"cursor": page["cursor"]})),
        )
        .into_result()
        .expect("next");
    assert_eq!(next["records"][0]["id"], stored.id);
    assert_eq!(next["cursor"], Value::Null);

    // Records of entries that left history are dropped.
    let mut store = RecordStore::open(path);
    store
        .retain_entries(|id| id == ticker.id.as_str())
        .expect("retain");
    assert_eq!(
        store
            .records()
            .iter()
            .map(|stored| stored.id.as_str())
            .collect::<Vec<_>>(),
        [quote_record.id.as_str()],
        "only records of entries still in history remain"
    );
    let _ = std::fs::remove_dir_all(directory);
}

// --- Legacy API and hook fixtures retain documented behavior.

fn fixture(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("json")
}

#[test]
fn legacy_api_fixtures_retain_documented_behavior() {
    let fixtures = fixture("legacy_api.json");
    let context = service(true);
    let config = Config::default();
    for case in fixtures["requests"].as_array().expect("requests") {
        let mut daemon = Daemon::new(&["oldest", "aGk=", "newest"]);
        let name = case["name"].as_str().expect("name");
        let raw = case["request"].clone();
        let response = match parse_value(raw.clone()) {
            Ok(request) => daemon.call(&context, &config, &request),
            Err(error) => Response::error(raw.get("id").cloned(), error),
        };
        let response = serde_json::to_value(response).expect("response");
        let expected = &case["response"];
        for (key, value) in expected.as_object().expect("expected object") {
            assert_eq!(&response[key], value, "{name}: {key} in {response}");
        }
        if let Some(handled) = case["daemon_method"].as_str() {
            assert!(
                daemon.calls.iter().any(|call| call == handled),
                "{name}: legacy name served as {handled}: {:?}",
                daemon.calls
            );
        }
        if let Some(clipboard) = case["clipboard"].as_str() {
            assert_eq!(daemon.clipboard.as_deref(), Some(clipboard), "{name}");
        }
    }

    let tools = mcp_tools(Registry::builtin(), &context);
    for name in fixtures["mcp_tools"].as_array().expect("tools") {
        assert!(
            tools
                .iter()
                .any(|tool| tool.name == name.as_str().unwrap_or("")),
            "legacy MCP tool {name} is still generated"
        );
    }
    for case in fixtures["ctl"].as_array().expect("ctl") {
        let words: Vec<String> = case["args"]
            .as_array()
            .expect("args")
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let sent = match ctl_request(Registry::builtin(), &words[0], &words[1..], || {
            Ok(String::new())
        })
        .expect("ctl")
        {
            CtlRequest::Control(envelope) => envelope,
            CtlRequest::Api(request) => serde_json::to_value(request).expect("request"),
            CtlRequest::Help(_) => json!("help"),
        };
        assert_eq!(sent, case["sends"], "ctl {words:?}");
    }

    let capabilities = Registry::builtin().capabilities(&context);
    let aliases = &capabilities["compatibility"]["method_aliases"];
    for alias in ["copy", "paste", "history.stats"] {
        assert!(
            aliases
                .as_array()
                .expect("aliases")
                .iter()
                .any(|entry| entry["alias"] == alias),
            "{alias} is reported with its compatibility window"
        );
    }
    assert_eq!(capabilities["compatibility"]["window"], "API version 1");
}

#[cfg(unix)]
#[test]
fn legacy_hook_fixtures_retain_the_documented_envelope_and_replies() {
    use flycut_core::config::HookRule;
    use flycut_core::hooks::{apply_hooks, HookEntry, HookEvent, HookOutcome};

    let fixtures = fixture("legacy_hooks.json");
    let directory = scratch("hooks");
    let captured = directory.join("stdin.json");
    let rule = |script: String| HookRule {
        event: "pre_copy".into(),
        executable: "sh".into(),
        args: vec!["-c".into(), script],
        enabled: true,
        ..HookRule::default()
    };
    let entry = HookEntry {
        text: "abc",
        mime: Some("text/plain"),
        image_ref: None,
        source_app: Some("Browser"),
        window_class: Some("browser-window"),
        secret_hint: false,
    };

    let mut config = Config::default();
    config.hooks.rules = vec![rule(format!(
        "cat > '{}'; printf '{{\"action\":\"keep\"}}'",
        captured.display()
    ))];
    assert_eq!(
        apply_hooks(&config, HookEvent::PreCopy, &entry),
        HookOutcome::Keep("abc".into())
    );
    let sent: Value =
        serde_json::from_str(&std::fs::read_to_string(&captured).expect("stdin")).expect("json");
    let expected = &fixtures["envelope"];
    let keys = |value: &Value| {
        let mut keys: Vec<String> = value.as_object().expect("object").keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(keys(&sent), keys(expected), "documented envelope fields");
    for (key, value) in expected.as_object().expect("object") {
        assert_eq!(&sent[key], value, "envelope {key}");
    }

    for case in fixtures["replies"].as_array().expect("replies") {
        let reply = case["reply"].to_string().replace('\'', "'\\''");
        config.hooks.rules = vec![rule(format!("cat >/dev/null; printf '%s' '{reply}'"))];
        let outcome = apply_hooks(&config, HookEvent::PreCopy, &entry);
        let expected = match case["outcome"].as_str() {
            Some("drop") => HookOutcome::Drop,
            _ => HookOutcome::Keep(case["text"].as_str().expect("text").to_owned()),
        };
        assert_eq!(outcome, expected, "reply {}", case["reply"]);
    }
    let _ = std::fs::remove_dir_all(directory);
}

// --- Config migration and unknown metadata round trips are deterministic.

#[test]
fn config_migration_is_deterministic_idempotent_and_keeps_unknown_fields() {
    let legacy = json!({
        "transforms": {
            "copy_pipeline": ["lower", "json-pretty", "url-clean", "my-custom", "trim"],
            "custom": [{"name": "my-custom", "executable": "/bin/cat"}],
        },
        "modifiers": {
            "items": [{"id": "modifier.code.pretty", "slot": "format", "pipeline": ["code_format"]}],
        },
        "future_section": {"zeta": 1, "alpha": [3, 2, 1]},
        "history": {"remember_num": 77},
    });
    let first = migrate_config(&legacy).expect("migrates");
    assert_eq!((first.from_version, first.to_version), (1, CONFIG_VERSION));
    let changes: Vec<(&str, &str)> = first
        .changes
        .iter()
        .map(|change| (change.path.as_str(), change.code.as_str()))
        .collect();
    assert_eq!(
        changes,
        [
            ("config_version", "stamped_version"),
            ("modifiers.items[0].id", "canonical_modifier_id"),
            ("modifiers.items[0].pipeline[0]", "canonical_transform"),
            ("transforms.copy_pipeline[0]", "canonical_transform"),
            ("transforms.copy_pipeline[1]", "canonical_transform"),
            ("transforms.copy_pipeline[2]", "canonical_transform"),
        ]
    );
    let migrated = &first.config;
    assert_eq!(
        migrated["transforms"]["copy_pipeline"],
        json!(["lowercase", "json_pretty", "url_clean", "my-custom", "trim"])
    );
    assert_eq!(migrated["modifiers"]["items"][0]["id"], "code.pretty");
    assert_eq!(
        migrated["modifiers"]["items"][0]["pipeline"],
        json!(["code.format"])
    );
    assert_eq!(migrated["future_section"], legacy["future_section"]);
    assert_eq!(migrated["config_version"], CONFIG_VERSION);

    // Same input, same bytes; key order does not matter; a second run is a no-op.
    let bytes = serde_json::to_string(migrated).expect("bytes");
    assert_eq!(
        serde_json::to_string(&migrate_config(&legacy).expect("again").config).expect("bytes"),
        bytes
    );
    let reordered: Value = serde_json::from_str(
        r#"{"history":{"remember_num":77},"future_section":{"alpha":[3,2,1],"zeta":1},
            "modifiers":{"items":[{"pipeline":["code_format"],"slot":"format","id":"modifier.code.pretty"}]},
            "transforms":{"custom":[{"executable":"/bin/cat","name":"my-custom"}],
            "copy_pipeline":["lower","json-pretty","url-clean","my-custom","trim"]}}"#,
    )
    .expect("json");
    assert_eq!(
        serde_json::to_string(&migrate_config(&reordered).expect("reordered").config)
            .expect("bytes"),
        bytes
    );
    let again = migrate_config(migrated).expect("current");
    assert_eq!(again.from_version, CONFIG_VERSION);
    assert!(again.changes.is_empty());
    assert_eq!(&again.config, migrated);

    // The migrated document loads and still means what the legacy one meant.
    let typed: Config = serde_json::from_value(migrated.clone()).expect("typed");
    let old: Config = serde_json::from_value(legacy.clone()).expect("typed legacy");
    let text = "{\"b\": 1}";
    for config in [&typed, &old] {
        assert_eq!(config.history.remember_num, 77);
    }
    let run = |config: &Config| {
        config.transforms.copy_pipeline[..3]
            .iter()
            .fold(text.to_owned(), |text, name| {
                flycut_core::transforms::apply_named(config, name, &text, None, None)
                    .expect("applies")
            })
    };
    assert_eq!(run(&typed), run(&old));

    // The API serves the same migration; newer documents are refused.
    let context = service(true);
    let mut daemon = Daemon::new(&[]);
    let served = daemon
        .call(
            &context,
            &Config::default(),
            &request("config.migrate", json!({"config": legacy})),
        )
        .into_result()
        .expect("served");
    assert_eq!(served["config"], *migrated);
    let newer = daemon
        .call(
            &context,
            &Config::default(),
            &request("config.migrate", json!({"config": {"config_version": 99}})),
        )
        .into_result()
        .expect_err("newer");
    assert_eq!(newer.code, ErrorCode::InvalidConfig);
    assert_eq!(newer.fields[0].path, "config_version");
    assert_eq!(newer.fields[0].code, "out_of_range");
}

#[test]
fn unknown_metadata_round_trips_byte_for_byte() {
    let mut history = History::new();
    history.capture(BARE_URL.into(), 1, 10, true);
    history.capture("plain words".into(), 2, 10, true);
    let id = history.entries()[0].id.clone();
    let entry = history.entry_mut(&id).expect("entry");
    entry.metadata.claims.push(MetadataClaim {
        key: "vendor.future.signal".into(),
        value: json!({"zeta": [1, 2], "alpha": {"nested": true}}),
        confidence: Some(0.25),
        provider: ClaimProvider {
            id: "vendor.provider".into(),
            version: "9".into(),
        },
        observed_at_ms: 42,
        status: ClaimStatus::Current,
    });
    let bytes = serde_json::to_vec(&history).expect("serialize");
    let restored: History = serde_json::from_slice(&bytes).expect("deserialize");
    assert_eq!(restored, history);
    assert_eq!(serde_json::to_vec(&restored).expect("again"), bytes);
    let twice: History =
        serde_json::from_slice(&serde_json::to_vec(&restored).expect("bytes")).expect("again");
    assert_eq!(serde_json::to_vec(&twice).expect("bytes"), bytes);

    // Unknown claims are part of the paste snapshot and survive its round trip too.
    let entry: &Entry = &restored.entries()[0];
    let snapshot = flycut_core::paste::MetadataSnapshot::of(entry);
    assert!(snapshot
        .claims
        .iter()
        .any(|claim| claim.key == "vendor.future.signal"));
    let snapshot_bytes = serde_json::to_vec(&snapshot).expect("snapshot");
    let snapshot_again: flycut_core::paste::MetadataSnapshot =
        serde_json::from_slice(&snapshot_bytes).expect("restore");
    assert_eq!(
        serde_json::to_vec(&snapshot_again).expect("bytes"),
        snapshot_bytes
    );
    assert_eq!(
        flycut_core::modifiers::metadata_digest(entry),
        snapshot.digest
    );
}

// --- Events, diagnostics, and routine logs never include clipboard payloads
// --- unless explicitly requested.

#[test]
fn events_diagnostics_records_and_summaries_never_carry_payloads() {
    let config = config();
    let context = service(true);
    let mut daemon = Daemon::new(&[SENTINEL]);
    let id = daemon.history.entries()[0].id.clone();
    daemon
        .history
        .entry_mut(&id)
        .expect("entry")
        .record_provider_failure(
            ClaimProvider {
                id: "provider.external".into(),
                version: "1".into(),
            },
            "provider_failed".into(),
            format!("hook echoed {SENTINEL}"),
        );
    let leaks = |label: &str, value: &Value| {
        assert!(
            !value.to_string().contains("SENTINEL7f3a"),
            "{label} leaked the payload: {value}"
        );
    };

    let mut log = EventLog::with_epoch("test", 64);
    let events = log.observe(daemon.history.entries(), 1);
    leaks("events", &serde_json::to_value(&events).expect("events"));
    leaks(
        "events.since",
        &log.since_params(&json!({"cursor": "ev1.test.0"}))
            .expect("since"),
    );

    let summary = daemon
        .call(&context, &config, &request("state.summary", json!({})))
        .into_result()
        .expect("summary");
    leaks("state.summary", &summary);
    let described = daemon
        .call(
            &context,
            &config,
            &request("entry.describe", json!({"index": 0})),
        )
        .into_result()
        .expect("describe");
    leaks("entry.describe", &described);
    assert_eq!(
        described["metadata"]["diagnostics"][0]["code"], "provider_failed",
        "diagnostics keep their code and provider"
    );
    let plan = daemon
        .call(
            &context,
            &config,
            &request(
                "paste.dry_run",
                json!({"index": 0, "modifiers": ["url.complete_scheme", "code.highlight", "no.such"]}),
            ),
        )
        .into_result()
        .expect("plan");
    leaks("plan diagnostics", &plan["diagnostics"]);
    leaks("plan steps", &plan["steps"]);
    let token = plan["token"].clone();
    let committed = daemon
        .call(
            &context,
            &config,
            &request(
                "paste.commit",
                json!({"index": 0, "token": token, "modifiers": ["url.complete_scheme", "code.highlight", "no.such"]}),
            ),
        )
        .into_result()
        .expect("commit");
    leaks("paste record", &committed["record"]);
    let records = daemon
        .call(&context, &config, &request("paste.records", json!({})))
        .into_result()
        .expect("records");
    leaks("paste.records", &records);
    let stale = daemon
        .call(
            &context,
            &Config::default(),
            &request("paste.commit", json!({"index": 0, "token": token})),
        )
        .into_result()
        .expect_err("stale");
    leaks(
        "stale_plan error",
        &serde_json::to_value(Response::error(None, stale)).expect("error"),
    );
    leaks("capabilities", &Registry::builtin().capabilities(&context));

    // Explicit requests still return the payload.
    let explicit = daemon
        .call(
            &context,
            &config,
            &request("entry.describe", json!({"index": 0, "include_text": true})),
        )
        .into_result()
        .expect("explicit");
    assert_eq!(explicit["text"], SENTINEL);
}
