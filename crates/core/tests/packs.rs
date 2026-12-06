//! Slice 6 acceptance: plugin packs and cleanup operations.

use flycut_core::api::{ErrorCode, Request};
use flycut_core::cleanup::{self, RepairStatus, Settings};
use flycut_core::config::{Config, ModifierSlotConfig, PackConfig};
use flycut_core::finance::{self, Quote, QuoteOff, QuoteResolver, QuoteSource};
use flycut_core::history::{ClaimStatus, Entry, History};
use flycut_core::modifiers::{
    self, ExternalResolver, PreviewMode, PreviewPlan, PreviewRequest, ResolvedValue, StepStatus,
};
use flycut_core::packs::{
    self, Dependency, Member, PackManifest, SlotDefault, BUILTIN_PACKS, DISABLED_MEMBER_REFERENCED,
    MISSING_DEPENDENCY, PACK_CONFLICT, VERSION_MISMATCH,
};
use flycut_core::registry::{ItemKind, Platform, Registry, ServiceContext};
use flycut_core::service::dispatch;
use serde_json::{json, Value};
use std::cell::Cell;

fn entry(text: &str) -> Entry {
    let mut history = History::new();
    assert!(history.capture(text.to_owned(), 1, 10, true), "captured");
    history.entries()[0].clone()
}

fn enable(config: &mut Config, pack: &str) {
    config.packs.entry(pack.to_owned()).or_default().enabled = Some(true);
}

fn set(config: &mut Config, pack: &str, key: &str, value: Value) {
    config
        .packs
        .entry(pack.to_owned())
        .or_default()
        .settings
        .insert(key.to_owned(), value);
}

fn ids(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn plan(config: &Config, entry: &Entry, modifiers: &[&str]) -> PreviewPlan {
    modifiers::preview(&PreviewRequest {
        entry,
        config,
        modifiers: &ids(modifiers),
        mode: PreviewMode::DryRun,
        resolvers: &[],
        pinned: &[],
    })
}

fn call(method: &str, params: Value) -> flycut_core::api::Response {
    let context = ServiceContext {
        platform: Platform::Linux,
        http: false,
        mcp: true,
        mcp_write: false,
        event_stream: true,
    };
    dispatch(
        &context,
        &Request {
            version: 1,
            method: method.into(),
            params,
            id: None,
        },
        |method, _| Err::<Value, _>(format!("{method} must not reach the daemon")),
    )
}

fn codes(errors: &[flycut_core::api::FieldError]) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = errors
        .iter()
        .map(|error| (error.path.clone(), error.code.clone()))
        .collect();
    found.sort();
    found
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut expected: Vec<(String, String)> = expected
        .iter()
        .map(|(path, code)| ((*path).to_owned(), (*code).to_owned()))
        .collect();
    expected.sort();
    expected
}

// --- Pack expansion is stable and reports exact provider/modifier/transform IDs and versions.

#[test]
fn pack_expansion_is_stable_and_reports_exact_ids_and_versions() {
    let registry = Registry::builtin();
    let defaults = packs::expand(&Config::default());
    assert_eq!(defaults, packs::expand(&Config::default()), "deterministic");
    assert_eq!(
        serde_json::to_string(&defaults).expect("serializes"),
        serde_json::to_string(&packs::expand(&Config::default())).expect("serializes"),
    );
    let order: Vec<&str> = defaults.iter().map(|pack| pack.id.as_str()).collect();
    assert_eq!(
        order,
        [
            "pack.engineering",
            "pack.law",
            "pack.finance",
            "pack.cleanup"
        ]
    );
    let enabled: Vec<bool> = defaults.iter().map(|pack| pack.enabled).collect();
    assert_eq!(
        enabled,
        [false, false, false, true],
        "packs are opt-in except cleanup"
    );

    for (pack, manifest) in defaults.iter().zip(BUILTIN_PACKS) {
        let descriptor = registry.get(&pack.id).expect("pack is registered");
        assert_eq!(descriptor.kind, ItemKind::Pack);
        assert_eq!(descriptor.version, pack.version);
        assert_eq!(
            descriptor.config_path.as_deref(),
            Some(format!("packs.{}", manifest.id).as_str())
        );
        assert_eq!(pack.members.len(), manifest.members.len());
        for (expanded, member) in pack.members.iter().zip(manifest.members) {
            assert_eq!(expanded.id, member.id, "manifest order");
            let item = registry.get(member.id).expect("member registered");
            assert_eq!(expanded.kind, Some(item.kind), "{}", member.id);
            assert_eq!(expanded.version, Some(item.version), "{}", member.id);
            assert_eq!(expanded.pinned_version, item.version, "{}", member.id);
        }
    }

    let engineering: Vec<(&str, Option<u32>)> = defaults[0]
        .members
        .iter()
        .map(|member| (member.id.as_str(), member.version))
        .collect();
    assert_eq!(
        engineering,
        [
            ("provider.builtin.classifier", Some(1)),
            ("modifier.code.pretty", Some(1)),
            ("modifier.code.highlight", Some(1)),
            ("modifier.json.pretty", Some(1)),
            ("transform.code.format", Some(1)),
            ("transform.json_pretty", Some(1)),
            ("transform.json_minify", Some(1)),
            ("renderer.code.highlight", Some(1)),
        ]
    );
    let kinds: Vec<Option<ItemKind>> = defaults[2].members.iter().map(|m| m.kind).collect();
    assert!(kinds.contains(&Some(ItemKind::Provider)));
    assert!(kinds.contains(&Some(ItemKind::Modifier)));
    assert!(kinds.contains(&Some(ItemKind::Transform)));

    // Equal documents expand identically regardless of key order.
    let a: Config = serde_json::from_value(json!({"packs": {
        "finance": {"enabled": true, "disabled": ["transform.finance.number_format"], "settings": {"decimals": 3, "grouping": false}},
        "law": {"enabled": true},
    }}))
    .expect("config");
    let b: Config = serde_json::from_value(json!({"packs": {
        "law": {"enabled": true},
        "finance": {"settings": {"grouping": false, "decimals": 3}, "disabled": ["transform.finance.number_format"], "enabled": true},
    }}))
    .expect("config");
    let expanded = packs::expand(&a);
    assert_eq!(expanded, packs::expand(&b));
    let finance = &expanded[2];
    assert!(finance.enabled && finance.explicit && finance.network);
    assert_eq!(finance.settings["decimals"], 3);
    assert_eq!(
        finance.settings["allow_network"], false,
        "network stays off"
    );
    let off: Vec<&str> = finance
        .members
        .iter()
        .filter(|member| !member.enabled)
        .map(|member| member.id.as_str())
        .collect();
    assert_eq!(off, ["transform.finance.number_format"]);

    // Introspection is generated from the same manifests.
    let described = call(
        "packs.describe",
        json!({"id": "pack.finance", "config": {"packs": {"finance": {"enabled": true}}}}),
    )
    .into_result()
    .expect("describe");
    assert_eq!(described["id"], "pack.finance");
    assert_eq!(described["network"], true);
    assert_eq!(
        described["permissions"],
        json!(["packs.finance.settings.allow_network"])
    );
    assert_eq!(described["expansion"]["enabled"], true);
    let member_ids: Vec<&str> = described["members"]
        .as_array()
        .expect("members")
        .iter()
        .filter_map(|member| member["id"].as_str())
        .collect();
    assert!(member_ids.contains(&"provider.finance.quote"));
    let listed = call("packs.list", json!({})).into_result().expect("list");
    assert_eq!(listed["packs"].as_array().expect("packs").len(), 4);
    assert_eq!(listed["packs"][3]["id"], "pack.cleanup");
    assert_eq!(listed["packs"][3]["enabled"], true);
    let via_registry = registry
        .describe(&json!({"id": "pack.engineering"}))
        .expect("registry describe");
    assert_eq!(
        via_registry["pack"]["members"][3]["id"],
        "modifier.json.pretty"
    );
    assert_eq!(
        via_registry["request_schema"],
        BUILTIN_PACKS[0].config_schema()
    );
    let finance_item = registry.get("pack.finance").expect("finance");
    assert_eq!(finance_item.capabilities, ["network"]);
}

#[test]
fn settings_sections_and_config_schema_are_generated_from_manifests() {
    let schema = flycut_core::registry::config_schema();
    let sections = packs::settings_sections();
    assert_eq!(sections.len(), BUILTIN_PACKS.len());
    for section in &sections {
        assert!(section.fields[0].path.ends_with(".enabled"));
        for field in &section.fields {
            let mut node = schema;
            for part in field.path.split('.') {
                node = &node["properties"][part];
            }
            assert!(node.is_object(), "{} is in the config schema", field.path);
            assert_eq!(node["default"], field.default, "{}", field.path);
            assert!(node["description"].is_string(), "{}", field.path);
        }
    }
    let defaults = packs::defaults_value();
    let typed: std::collections::BTreeMap<String, PackConfig> =
        serde_json::from_value(defaults.clone()).expect("defaults deserialize");
    assert_eq!(typed.len(), 4);
    Registry::builtin()
        .validate_config(&json!({"packs": defaults}))
        .expect("generated defaults are valid");
    let shipped: Value = serde_json::from_slice(
        &std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/schema.json"),
        )
        .expect("schema file"),
    )
    .expect("schema json");
    assert_eq!(shipped["properties"]["packs"], packs::config_schema());
}

// --- Pack validation catches missing dependencies, invalid schemas, and conflicts
// --- without changing effective config.

const fn member(id: &'static str, version: u32) -> Member {
    Member {
        id,
        version,
        owned: true,
    }
}

const fn manifest(
    id: &'static str,
    members: &'static [Member],
    requires: &'static [Dependency],
    conflicts: &'static [&'static str],
    slot_defaults: &'static [SlotDefault],
) -> PackManifest {
    PackManifest {
        id,
        version: 1,
        title: id,
        summary: "test pack",
        default_enabled: false,
        members,
        requires,
        conflicts,
        slot_defaults,
        network: false,
        external_effects: &[],
        permissions: &[],
        settings: &[],
    }
}

const TEST_PACKS: &[PackManifest] = &[
    manifest(
        "broken",
        &[
            member("transform.trim", 1),
            member("transform.nope", 1),
            member("modifier.code.pretty", 7),
        ],
        &[
            Dependency {
                id: "provider.missing",
                min_version: 1,
            },
            Dependency {
                id: "transform.trim",
                min_version: 9,
            },
        ],
        &[],
        &[],
    ),
    manifest(
        "left",
        &[member("transform.trim", 1)],
        &[],
        &["right"],
        &[SlotDefault {
            modifier: "code.pretty",
            slot: "format",
        }],
    ),
    manifest(
        "right",
        &[member("transform.title", 1)],
        &[],
        &[],
        &[SlotDefault {
            modifier: "code.pretty",
            slot: "cleanup",
        }],
    ),
];

#[test]
fn validation_reports_missing_dependencies_and_conflicts() {
    let registry = Registry::builtin();
    let quiet = packs::validate_with(TEST_PACKS, registry, &json!({}), None);
    assert!(
        quiet.is_empty(),
        "disabled packs are not checked: {quiet:?}"
    );

    let broken = packs::validate_with(TEST_PACKS, registry, &json!({}), Some("pack.broken"));
    assert_eq!(
        codes(&broken),
        pairs(&[
            ("packs.broken.members", MISSING_DEPENDENCY),
            ("packs.broken.members", VERSION_MISMATCH),
            ("packs.broken.requires", MISSING_DEPENDENCY),
            ("packs.broken.requires", MISSING_DEPENDENCY),
        ])
    );
    assert!(broken.iter().any(|e| e.message.contains("transform.nope")));
    assert!(broken
        .iter()
        .any(|e| e.message.contains("needs at least 9")));

    let both = json!({"packs": {"left": {"enabled": true}, "right": {"enabled": true}}});
    let conflicts = packs::validate_with(TEST_PACKS, registry, &both, None);
    assert_eq!(
        codes(&conflicts),
        pairs(&[
            ("packs.left.enabled", PACK_CONFLICT),
            ("packs.right.enabled", PACK_CONFLICT),
        ])
    );
    assert!(conflicts.iter().any(|e| e.message.contains("slot")));
}

#[test]
fn validation_catches_invalid_settings_and_references_without_changing_config() {
    let registry = Registry::builtin();
    let current = Config::default();
    let expansion_before = packs::expand(&current);
    let invalid = json!({
        "packs": {
            "astrology": {"enabled": true},
            "finance": {"enabled": "yes", "settings": {"decimals": 20, "mystery": 1}},
            "cleanup": {"disabled": ["transform.nope"], "settings": {"quotes": "fancy"}},
        },
    });
    let document = invalid.clone();
    let errors = packs::validate(&document, None);
    assert_eq!(
        codes(&errors),
        pairs(&[
            ("packs.astrology", "unknown_field"),
            ("packs.cleanup.disabled[0]", "invalid_enum"),
            ("packs.cleanup.settings.quotes", "invalid_enum"),
            ("packs.finance.enabled", "invalid_type"),
            ("packs.finance.settings.decimals", "out_of_range"),
            ("packs.finance.settings.mystery", "unknown_field"),
        ])
    );
    let rejected = registry.validate_config(&document).expect_err("invalid");
    assert_eq!(rejected.code, ErrorCode::InvalidConfig);
    assert_eq!(
        codes(&rejected.fields),
        codes(&errors),
        "config.validate agrees"
    );

    let unmet = json!({
        "packs": {
            "engineering": {"enabled": true, "settings": {"formatters": ["rustfmt"]}},
            "finance": {"settings": {"quote_provider": "command"}},
            "cleanup": {"enabled": false},
        },
        "transforms": {"copy_pipeline": ["trim", "cleanup.trailing_whitespace"]},
    });
    let reply = call(
        "packs.validate",
        json!({"config": unmet, "pack": "pack.finance"}),
    )
    .into_result()
    .expect("validate replies");
    assert_eq!(reply["valid"], false);
    assert_eq!(
        reply["expansion"],
        Value::Null,
        "nothing is expanded or enabled"
    );
    let found: Vec<(String, String)> = {
        let mut found: Vec<(String, String)> = reply["errors"]
            .as_array()
            .expect("errors")
            .iter()
            .map(|e| {
                (
                    e["path"].as_str().unwrap_or("").to_owned(),
                    e["code"].as_str().unwrap_or("").to_owned(),
                )
            })
            .collect();
        found.sort();
        found
    };
    assert_eq!(
        found,
        pairs(&[
            (
                "packs.engineering.settings.formatters[0]",
                MISSING_DEPENDENCY
            ),
            ("packs.finance.settings.quote_command", MISSING_DEPENDENCY),
            ("transforms.copy_pipeline[1]", DISABLED_MEMBER_REFERENCED),
        ])
    );
    let config_errors = registry
        .validate_config(&unmet)
        .expect_err("config rejects it");
    assert!(
        config_errors
            .fields
            .iter()
            .all(|e| e.path != "packs.finance.settings.quote_command"),
        "finance is only checked when enabled or validated with pack = finance"
    );
    let fixed = json!({
        "packs": {"engineering": {"enabled": true}},
        "transforms": {"custom": [{"name": "rustfmt", "executable": "rustfmt"}]},
    });
    let ok = call(
        "packs.validate",
        json!({"config": fixed, "pack": "finance"}),
    )
    .into_result()
    .expect("valid");
    assert_eq!(ok["valid"], true);
    assert_eq!(
        ok["expansion"][2]["enabled"], true,
        "validated as if enabled"
    );

    assert_eq!(invalid, document, "the candidate document is not modified");
    assert_eq!(current, Config::default(), "effective config is unchanged");
    assert_eq!(packs::expand(&current), expansion_before);
}

// --- Engineering/law/finance fixtures exercise their metadata and modifiers.

fn slots(config: &mut Config) {
    config.modifiers.enabled = true;
    for (id, key) in [
        ("format", "shift"),
        ("cleanup", "alt"),
        ("enrichment", "ctrl"),
    ] {
        config.modifiers.slots.push(ModifierSlotConfig {
            id: id.to_owned(),
            key: key.to_owned(),
            allow_chord_modifier: true,
            ..ModifierSlotConfig::default()
        });
    }
}

fn claim<'a>(entry: &'a Entry, key: &str) -> Option<&'a Value> {
    entry
        .metadata
        .claims
        .iter()
        .find(|claim| claim.key == key && claim.status == ClaimStatus::Current)
        .map(|claim| &claim.value)
}

#[test]
fn engineering_fixtures_exercise_code_and_json_metadata_and_modifiers() {
    let json_entry = entry(r#"{"b":1,"a":[1,2]}"#);
    assert_eq!(
        claim(&json_entry, "content.json").expect("json claim")["root_type"],
        "object"
    );
    let mut off = Config::default();
    slots(&mut off);
    let skipped = plan(&off, &json_entry, &["json.pretty"]);
    assert_eq!(
        skipped.steps[0].status,
        StepStatus::Skipped,
        "pack is opt-in"
    );
    assert_eq!(skipped.text, json_entry.text);

    let mut config = off.clone();
    enable(&mut config, "engineering");
    let (available, _) = modifiers::available_modifiers(&config, &json_entry);
    assert_eq!(
        available[0],
        (
            "format".to_owned(),
            ids(&["code.pretty", "json.pretty", "code.highlight"])
        ),
        "explicit enablement adds the pack's slot defaults"
    );
    let pretty = plan(&config, &json_entry, &["json.pretty", "code.highlight"]);
    assert_eq!(
        pretty.text,
        "{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": 1\n}"
    );
    let operations: Vec<(&str, StepStatus)> = pretty
        .steps
        .iter()
        .map(|step| (step.operation.as_str(), step.status))
        .collect();
    assert_eq!(
        operations,
        [
            ("transform.json_pretty", StepStatus::Applied),
            ("renderer.code.highlight", StepStatus::Applied),
        ]
    );
    assert!(pretty.formats[1].data.contains("language-json"));

    let rust = entry("fn main() {\n\tlet mut x = 1;   \n}\n\n");
    assert_eq!(
        claim(&rust, "content.code").expect("code")["language"],
        "rust"
    );
    let formatted = plan(&config, &rust, &["code.pretty"]);
    assert_eq!(formatted.text, "fn main() {\n    let mut x = 1;\n}\n");
    assert_ne!(formatted.token, skipped.token);

    let mut opted_out = config.clone();
    opted_out
        .packs
        .get_mut("engineering")
        .expect("engineering")
        .disabled = ids(&["modifier.json.pretty"]);
    let disabled = plan(&opted_out, &json_entry, &["json.pretty"]);
    assert_eq!(
        disabled.steps[0].status,
        StepStatus::Skipped,
        "member toggled off"
    );
}

#[test]
fn law_fixtures_record_citation_metadata_and_italicize_recognized_ranges() {
    let mut config = Config::default();
    slots(&mut config);
    let text = "Brown v. Board of Education, 347 U.S. 483 (1954)";
    let mut brown = entry(text);
    packs::enrich_entry(&mut brown, &config);
    assert!(
        claim(&brown, "law.citation").is_none(),
        "law pack is opt-in"
    );

    enable(&mut config, "law");
    packs::enrich_entry(&mut brown, &config);
    let citation = claim(&brown, "law.citation").expect("law claim");
    assert_eq!(citation["case_name"], "Brown v. Board of Education");
    assert_eq!(citation["case_range"], json!({"start": 0, "end": 27}));
    assert_eq!(citation["volume"], 347);
    assert_eq!(citation["reporter"], "U.S.");
    assert_eq!(citation["page"], 483);
    assert_eq!(citation["court"], "U.S. Supreme Court");
    assert_eq!(citation["year"], 1954);
    assert_eq!(citation["style"], "bluebook");
    assert_eq!(citation["jurisdiction"], "us");
    let italic = plan(&config, &brown, &["citation.italicize"]);
    assert_eq!(italic.text, text, "plain text is unchanged");
    assert_eq!(
        italic.formats[1].data,
        "<i>Brown v. Board of Education</i>, 347 U.S. 483 (1954)"
    );
    assert!(italic.formats[2]
        .data
        .contains("{\\i Brown v. Board of Education}"));

    set(&mut config, "law", "jurisdiction", json!("us-federal"));
    let mut circuit = entry("Roe v. Wade Corp., 123 F.3d 456, 460 (9th Cir. 1997)");
    packs::enrich_entry(&mut circuit, &config);
    let citation = claim(&circuit, "law.citation").expect("circuit claim");
    assert_eq!(citation["court"], "9th Cir.");
    assert_eq!(citation["pin"], 460);
    assert_eq!(citation["reporter"], "F.3d");
    assert_eq!(citation["jurisdiction"], "us-federal");

    let mut ambiguous = entry("Smith v. Jones, 12 Foo. Rptr. 3 (1990)");
    packs::enrich_entry(&mut ambiguous, &config);
    assert!(claim(&ambiguous, "law.citation").is_none());
    assert!(ambiguous
        .metadata
        .diagnostics
        .iter()
        .any(|d| d.provider.id == "law.citation" && d.code == "ambiguous_citation"));
    let unchanged = plan(&config, &ambiguous, &["citation.italicize"]);
    assert_eq!(unchanged.formats.len(), 1, "no rich formats were guessed");
    assert_eq!(unchanged.text, ambiguous.text);
    assert!(unchanged
        .diagnostics
        .iter()
        .any(|d| d.code == "render_failed" && d.message.contains("ambiguous")));
}

struct FakeQuotes {
    calls: Cell<u32>,
}

impl QuoteSource for FakeQuotes {
    fn fetch(&self, symbol: &str) -> Result<Quote, String> {
        self.calls.set(self.calls.get() + 1);
        Ok(Quote {
            price: if symbol == "MSFT" { "420.10" } else { "1.00" }.to_owned(),
            currency: "USD".to_owned(),
            source: "Fixture Exchange Data".to_owned(),
        })
    }
}

const OBSERVED: u64 = 1_790_000_000_000;

fn quote_plan(
    config: &Config,
    entry: &Entry,
    mode: PreviewMode,
    resolvers: &[&dyn ExternalResolver],
    pinned: &[ResolvedValue],
) -> PreviewPlan {
    modifiers::preview(&PreviewRequest {
        entry,
        config,
        modifiers: &ids(&["finance.quote"]),
        mode,
        resolvers,
        pinned,
    })
}

#[test]
fn finance_fixtures_detect_tickers_and_format_numbers() {
    let mut config = Config::default();
    slots(&mut config);
    let mut cashtag = entry("$MSFT");
    packs::enrich_entry(&mut cashtag, &config);
    assert!(
        claim(&cashtag, "finance.ticker").is_none(),
        "finance is opt-in"
    );
    enable(&mut config, "finance");
    packs::enrich_entry(&mut cashtag, &config);
    let ticker = claim(&cashtag, "finance.ticker").expect("ticker claim");
    assert_eq!(ticker["symbol"], "MSFT");
    assert_eq!(ticker["exchange"], Value::Null);
    assert_eq!(ticker["exchange_ambiguous"], true);
    let mut qualified = entry("NASDAQ:MSFT");
    packs::enrich_entry(&mut qualified, &config);
    let ticker = claim(&qualified, "finance.ticker").expect("qualified claim");
    assert_eq!(ticker["exchange"], "NASDAQ");
    assert_eq!(ticker["exchange_ambiguous"], false);

    let number = entry("1234567.891");
    assert!(claim(&number, "content.number").is_some());
    let formatted = plan(&config, &number, &["finance.number_format"]);
    assert_eq!(
        formatted.steps[0].status,
        StepStatus::Applied,
        "{:?}",
        formatted.diagnostics
    );
    assert_eq!(formatted.text, "1,234,567.89");
    set(&mut config, "finance", "currency_symbol", json!("$"));
    set(&mut config, "finance", "decimals", json!(0));
    let dollars = plan(&config, &number, &["finance.number_format"]);
    assert_eq!(dollars.text, "$1,234,568");
    assert_ne!(
        dollars.token, formatted.token,
        "pack settings bind the plan"
    );
    assert_eq!(
        finance::format_number("-0.001", 2, true, ""),
        Some("0.00".to_owned())
    );
    assert_eq!(
        finance::format_number("1.234,5", 2, true, ""),
        None,
        "locale text is left alone"
    );

    let off = plan(&Config::default(), &number, &["finance.number_format"]);
    assert_eq!(off.text, "1234567.891");
    assert_eq!(off.steps[0].status, StepStatus::Skipped);
}

// --- Quote values include source/time and replay uses the pinned value without
// --- another network request.

#[test]
fn quote_providers_are_explicitly_configured_and_opt_in() {
    let mut config = Config::default();
    assert_eq!(
        finance::configured_quote_resolver(&config).err(),
        Some(QuoteOff::PackDisabled)
    );
    enable(&mut config, "finance");
    assert_eq!(
        finance::configured_quote_resolver(&config).err(),
        Some(QuoteOff::NoProvider)
    );
    set(&mut config, "finance", "quote_provider", json!("command"));
    assert_eq!(
        finance::configured_quote_resolver(&config).err(),
        Some(QuoteOff::NetworkNotAllowed)
    );
    set(&mut config, "finance", "allow_network", json!(true));
    assert_eq!(
        finance::configured_quote_resolver(&config).err(),
        Some(QuoteOff::NoCommand)
    );
    set(
        &mut config,
        "finance",
        "quote_command",
        json!(["/usr/bin/quote-tool", "--json"]),
    );
    let resolver = finance::configured_quote_resolver(&config).expect("configured");
    assert_eq!(resolver.source().program, "/usr/bin/quote-tool");
    assert_eq!(resolver.source().args, ["--json"]);
    assert!(!resolver.safe_preview(), "dry-run never calls it");
    config.packs.get_mut("finance").expect("finance").disabled = ids(&["provider.finance.quote"]);
    assert_eq!(
        finance::configured_quote_resolver(&config).err(),
        Some(QuoteOff::PackDisabled)
    );
}

#[test]
fn quotes_carry_source_and_time_and_replay_uses_the_pinned_value() {
    let mut config = Config::default();
    enable(&mut config, "finance");
    let ticker = entry("$MSFT");
    let resolver = QuoteResolver::new(
        FakeQuotes {
            calls: Cell::new(0),
        },
        60_000,
    )
    .with_clock(|| OBSERVED);
    let resolvers: [&dyn ExternalResolver; 1] = [&resolver];

    let dry = quote_plan(&config, &ticker, PreviewMode::DryRun, &resolvers, &[]);
    assert_eq!(dry.steps[0].status, StepStatus::Simulated);
    assert_eq!(resolver.source().calls.get(), 0, "dry-run makes no request");

    let paste = quote_plan(&config, &ticker, PreviewMode::Commit, &resolvers, &[]);
    assert_eq!(resolver.source().calls.get(), 1);
    assert_eq!(paste.steps[0].status, StepStatus::Applied);
    let value = &paste.external_values[0];
    assert_eq!(value.resolver, "finance.quote");
    assert_eq!(value.key, "MSFT");
    assert_eq!(value.source, "Fixture Exchange Data");
    assert_eq!(value.observed_at_ms, OBSERVED);
    assert_eq!(value.value, json!({"price": "420.10", "currency": "USD"}));
    assert_eq!(paste.text, "$MSFT (MSFT 420.10 USD, Fixture Exchange Data)");

    // Replay with the pinned value: no further request, same output and token.
    let replay = quote_plan(
        &config,
        &ticker,
        PreviewMode::Commit,
        &resolvers,
        &paste.external_values,
    );
    assert_eq!(resolver.source().calls.get(), 1, "replay makes no request");
    assert_eq!(replay.steps[0].status, StepStatus::Pinned);
    assert_eq!(replay.text, paste.text);
    assert_eq!(replay.external_values, paste.external_values);
    assert_eq!(replay.token, paste.token);
    let offline = quote_plan(
        &config,
        &ticker,
        PreviewMode::Commit,
        &[],
        &paste.external_values,
    );
    assert_eq!(offline.text, paste.text, "replay needs no provider at all");

    // Within the refresh window the resolver reuses its cached observation.
    let again = quote_plan(&config, &ticker, PreviewMode::Commit, &resolvers, &[]);
    assert_eq!(resolver.source().calls.get(), 1);
    assert_eq!(again.external_values[0].observed_at_ms, OBSERVED);
    let fresh = QuoteResolver::new(
        FakeQuotes {
            calls: Cell::new(0),
        },
        0,
    )
    .with_clock(|| OBSERVED);
    fresh.resolve("MSFT").expect("resolve");
    fresh.resolve("MSFT").expect("resolve");
    assert_eq!(fresh.source().calls.get(), 2, "refresh 0 always looks up");
}

#[cfg(unix)]
#[test]
fn command_quote_source_runs_only_the_configured_executable() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("flycut-quote-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let script = dir.join("quote.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\nread request\ncase \"$request\" in *MSFT*) printf '{\"price\":\"420.10\",\"currency\":\"USD\",\"source\":\"fixture script\"}';; *) exit 3;; esac\n",
    )
    .expect("script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let mut config = Config::default();
    enable(&mut config, "finance");
    set(&mut config, "finance", "quote_provider", json!("command"));
    set(&mut config, "finance", "allow_network", json!(true));
    set(
        &mut config,
        "finance",
        "quote_command",
        json!([script.to_string_lossy()]),
    );
    let resolver = finance::configured_quote_resolver(&config).expect("configured");
    let value = resolver.resolve("MSFT").expect("quote");
    assert_eq!(value.source, "fixture script");
    assert_eq!(value.value["price"], "420.10");
    assert!(value.observed_at_ms > 0);
    let failure = resolver.resolve("ZZZZ").expect_err("script fails");
    assert!(failure.contains("provider_failed"), "{failure}");
    let _ = std::fs::remove_dir_all(&dir);
}

// --- Cleanup fixtures prove named safe repairs, idempotence, and unchanged output
// --- for uncertain cases.

struct Fixture {
    op: &'static str,
    input: &'static str,
    status: RepairStatus,
    output: &'static str,
}

const fn fixed(op: &'static str, input: &'static str, output: &'static str) -> Fixture {
    Fixture {
        op,
        input,
        status: RepairStatus::Repaired,
        output,
    }
}

const fn kept(op: &'static str, input: &'static str, status: RepairStatus) -> Fixture {
    Fixture {
        op,
        input,
        status,
        output: input,
    }
}

const UNSURE: RepairStatus = RepairStatus::Uncertain;
const SAME: RepairStatus = RepairStatus::Unchanged;

const FIXTURES: &[Fixture] = &[
    fixed("cleanup.trailing_whitespace", "alpha  \t\nbeta \n\n  \ngamma\t", "alpha\nbeta\n\n\ngamma"),
    fixed("cleanup.trailing_whitespace", "one \r\ntwo\r\n", "one\r\ntwo\r\n"),
    kept("cleanup.trailing_whitespace", "line one  \nline two", SAME),
    fixed("cleanup.url_scheme", "example.com/docs?q=1", "https://example.com/docs?q=1"),
    fixed("cleanup.url_scheme", "  www.rust-lang.org\n", "  https://www.rust-lang.org\n"),
    kept("cleanup.url_scheme", "notes.txt", UNSURE),
    kept("cleanup.url_scheme", "config.rs", UNSURE),
    kept("cleanup.url_scheme", "see example.com", SAME),
    kept("cleanup.url_scheme", "https://example.com", SAME),
    kept("cleanup.url_scheme", "user@example.com", SAME),
    fixed(
        "cleanup.tracking_params",
        "Read https://example.com/a?id=7&utm_source=news&fbclid=abc#sec-2.",
        "Read https://example.com/a?id=7#sec-2.",
    ),
    fixed("cleanup.tracking_params", "https://example.com/?utm_medium=x", "https://example.com/"),
    fixed(
        "cleanup.tracking_params",
        "(https://en.wikipedia.org/wiki/Rust_(language)?gclid=1)",
        "(https://en.wikipedia.org/wiki/Rust_(language))",
    ),
    kept("cleanup.tracking_params", "https://example.com/?id=1&ref=home#top", SAME),
    kept("cleanup.tracking_params", "what?utm_source=x", SAME),
    fixed(
        "cleanup.pdf_unwrap",
        "The quick brown fox jumps over the lazy dog and then\ncontinues running through the forest until it reaches\nthe river bank where it stops.\n\nNext paragraph.",
        "The quick brown fox jumps over the lazy dog and then continues running through the forest until it reaches the river bank where it stops.\n\nNext paragraph.",
    ),
    kept("cleanup.pdf_unwrap", "Jane Doe\n123 Main Street\nSpringfield", SAME),
    kept(
        "cleanup.pdf_unwrap",
        "Two long lines are not enough evidence of a column\nwrapped by a PDF viewer, so they are kept as is",
        SAME,
    ),
    kept(
        "cleanup.pdf_unwrap",
        "- first item in the list that is quite long here\n- second item in the list that is also long\n- third item in the list that is long too",
        UNSURE,
    ),
    kept(
        "cleanup.pdf_unwrap",
        "This is a fairly long line of text that goes on.\nAnother sentence begins here and is also long.\nA third line of similar length finishes it off.",
        UNSURE,
    ),
    kept(
        "cleanup.pdf_unwrap",
        "A long line of wrapped text that ends with a hyphen-\nated word continues on the next line here and\nthen ends on a third line.",
        UNSURE,
    ),
    fixed("cleanup.dehyphenate", "The infor-\nmation was useful.", "The information\nwas useful."),
    fixed("cleanup.dehyphenate", "keep infor-\nmation\nnext", "keep information\nnext"),
    fixed(
        "cleanup.dehyphenate",
        "a self-\ncontained unit and another self-contained one",
        "a self-contained\nunit and another self-contained one",
    ),
    fixed("cleanup.dehyphenate", "the mar-\nket and the market", "the market\nand the market"),
    kept("cleanup.dehyphenate", "a self-\ncontained unit", UNSURE),
    kept("cleanup.dehyphenate", "the mar-\nket opened", UNSURE),
    kept("cleanup.dehyphenate", "no breaks here", SAME),
    kept("cleanup.nbsp", "1\u{a0}000", SAME),
    kept("cleanup.smart_quotes", "\u{201c}x\u{201d}", SAME),
];

#[test]
fn cleanup_fixtures_prove_safe_repairs_idempotence_and_uncertain_cases() {
    let settings = Settings::default();
    for fixture in FIXTURES {
        let op = cleanup::op(fixture.op).expect("named repair");
        let first = cleanup::repair(op, fixture.input, &settings);
        assert_eq!(
            first.status, fixture.status,
            "{} on {:?}: {:?}",
            fixture.op, fixture.input, first.reason
        );
        assert_eq!(
            first.after, fixture.output,
            "{} on {:?}",
            fixture.op, fixture.input
        );
        assert_eq!(first.before, fixture.input);
        assert_eq!(first.op, format!("transform.{}", fixture.op));
        if fixture.status == RepairStatus::Uncertain {
            assert!(
                first.reason.as_deref().is_some_and(|r| !r.is_empty()),
                "uncertain cases explain why"
            );
        }
        let second = cleanup::repair(op, &first.after, &settings);
        assert_eq!(
            second.after, first.after,
            "{} is idempotent on {:?}",
            fixture.op, fixture.input
        );
        assert_ne!(
            second.status,
            RepairStatus::Repaired,
            "{} second pass",
            fixture.op
        );
    }
    for op in cleanup::OPS {
        let id = format!("transform.{}", op.name);
        assert!(Registry::builtin().get(&id).is_some(), "{id} is registered");
        assert!(
            BUILTIN_PACKS[3]
                .members
                .iter()
                .any(|member| member.id == id),
            "{id} is listed in the cleanup pack"
        );
        assert!(!op.precondition.is_empty());
    }
}

#[test]
fn configured_quote_and_nbsp_conventions_are_explicit() {
    let quotes = |convention: &str, text: &str| {
        let settings = Settings {
            quotes: convention.to_owned(),
            nbsp_contexts: Vec::new(),
        };
        cleanup::repair(
            cleanup::op("cleanup.smart_quotes").expect("op"),
            text,
            &settings,
        )
    };
    let ascii = quotes(
        "ascii",
        "\u{201c}Hello,\u{201d} she said, \u{2018}it\u{2019}s fine\u{2019}",
    );
    assert_eq!(ascii.after, "\"Hello,\" she said, 'it's fine'");
    let curly = quotes("typographic", "She said \"it's fine\" today.");
    assert_eq!(
        curly.after,
        "She said \u{201c}it\u{2019}s fine\u{201d} today."
    );
    assert_eq!(
        quotes("typographic", &curly.after).after,
        curly.after,
        "idempotent"
    );
    for uncertain in [
        "the 'quoted' word",
        "an \"open quote",
        "fn main() { let mut s = \"x\"; }",
    ] {
        let result = quotes("typographic", uncertain);
        assert_eq!(result.status, RepairStatus::Uncertain, "{uncertain}");
        assert_eq!(result.after, uncertain);
    }

    let nbsp = |contexts: &[&str], text: &str| {
        let settings = Settings {
            quotes: "none".to_owned(),
            nbsp_contexts: ids(contexts),
        };
        cleanup::repair(cleanup::op("cleanup.nbsp").expect("op"), text, &settings).after
    };
    let total = "Total: 1\u{a0}000\u{a0}\u{20ac}";
    assert_eq!(nbsp(&[], total), total, "no contexts, no change");
    assert_eq!(nbsp(&["numbers"], total), "Total: 1 000\u{a0}\u{20ac}");
    assert_eq!(nbsp(&["code"], total), total, "not code");
    assert_eq!(
        nbsp(&["code"], "fn main() {\u{a0}let mut x = 1; }"),
        "fn main() { let mut x = 1; }"
    );
    assert_eq!(nbsp(&["all"], total), "Total: 1 000 \u{20ac}");
}

#[test]
fn cleanup_previews_show_before_and_after_and_respect_toggles() {
    let text = "Visit https://example.com/?id=2&utm_campaign=x   \nnow";
    let reply = call("cleanup.preview", json!({"text": text}))
        .into_result()
        .expect("preview");
    assert_eq!(reply["before"], text);
    assert_eq!(reply["after"], "Visit https://example.com/?id=2\nnow");
    let repairs = reply["repairs"].as_array().expect("repairs");
    assert_eq!(repairs.len(), cleanup::OPS.len());
    let statuses: Vec<(&str, &str)> = repairs
        .iter()
        .map(|r| {
            (
                r["op"].as_str().unwrap_or(""),
                r["status"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(
        statuses[1],
        ("transform.cleanup.trailing_whitespace", "repaired")
    );
    assert_eq!(
        statuses[3],
        ("transform.cleanup.tracking_params", "repaired")
    );
    assert_eq!(repairs[1]["before"], text);
    assert_eq!(repairs[3]["after"], reply["after"]);

    let toggled = call(
        "cleanup.preview",
        json!({"text": text, "pack": {"disabled": ["transform.cleanup.tracking_params"]}}),
    )
    .into_result()
    .expect("preview");
    assert_eq!(
        toggled["after"],
        "Visit https://example.com/?id=2&utm_campaign=x\nnow"
    );
    assert_eq!(toggled["repairs"][3]["status"], "disabled");
    let invalid = call(
        "cleanup.preview",
        json!({"text": text, "pack": {"settings": {"quotes": "fancy"}}}),
    );
    assert_eq!(invalid.code, Some(ErrorCode::InvalidParams));
    let one = call(
        "cleanup.preview",
        json!({"text": "example.com", "ops": ["cleanup.url_scheme"]}),
    )
    .into_result()
    .expect("one op");
    assert_eq!(one["after"], "https://example.com");
    assert_eq!(one["repairs"].as_array().expect("repairs").len(), 1);

    // The same repairs run as transforms and through the cleanup modifier.
    let mut config = Config::default();
    assert_eq!(
        flycut_core::transforms::apply_named(
            &config,
            "cleanup.trailing-whitespace",
            "a  \t",
            None,
            None
        ),
        Some("a".to_owned())
    );
    let messy = entry(text);
    let repaired = plan(&config, &messy, &["cleanup.repair"]);
    assert_eq!(repaired.text, "Visit https://example.com/?id=2\nnow");
    assert_eq!(repaired.steps.len(), cleanup::OPS.len());
    config
        .packs
        .entry("cleanup".to_owned())
        .or_default()
        .disabled = ids(&["transform.cleanup.trailing_whitespace"]);
    assert_eq!(
        flycut_core::transforms::apply_named(
            &config,
            "cleanup.trailing_whitespace",
            "a  \t",
            None,
            None
        ),
        Some("a  \t".to_owned()),
        "a toggled-off repair leaves text alone"
    );
    config
        .packs
        .entry("cleanup".to_owned())
        .or_default()
        .enabled = Some(false);
    let off = plan(&config, &messy, &["cleanup.repair"]);
    assert_eq!(off.text, text);
    assert_eq!(off.steps[0].status, StepStatus::Skipped);
}

#[test]
fn capture_enrichment_records_source_app_and_runs_enabled_pack_providers() {
    let mut config = Config::default();
    let text = "Brown v. Board of Education, 347 U.S. 483 (1954)";
    let mut anonymous = entry(text);
    packs::enrich_capture(&mut anonymous, &config, None, Platform::Linux);
    assert!(
        claim(&anonymous, "source.app").is_none(),
        "no app, no claim"
    );
    assert!(claim(&anonymous, "law.citation").is_none(), "law is opt-in");

    enable(&mut config, "law");
    let mut captured = entry(text);
    let code_claims = captured.metadata.claims.len();
    packs::enrich_capture(
        &mut captured,
        &config,
        Some("org.mozilla.firefox"),
        Platform::Macos,
    );
    let source = claim(&captured, "source.app").expect("source.app claim");
    assert_eq!(source["name"], "org.mozilla.firefox");
    assert_eq!(source["platform"], "macos");
    assert!(claim(&captured, "law.citation").is_some(), "law pack ran");
    assert_eq!(
        captured.metadata.claims.len(),
        code_claims + 2,
        "builtin claims are replaced, not duplicated"
    );
}
