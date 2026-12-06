use flycut_core::config::{Kind, KEYS};

#[test]
fn schema_and_defaults_cover_every_typed_key() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let schema: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join("config/schema.json")).expect("schema file exists"),
    )
    .expect("schema is valid JSON");
    let defaults: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join("config/defaults.json")).expect("defaults file exists"),
    )
    .expect("defaults are valid JSON");
    let rule_defaults = serde_json::to_value(flycut_core::config::HookRule::default())
        .expect("hook rule default serializes");
    for key in KEYS {
        let (schema_node, default_node) = if let Some(field) =
            key.path.strip_prefix("hooks.rules[].")
        {
            (
                &schema["properties"]["hooks"]["properties"]["rules"]["items"]["properties"][field],
                &rule_defaults[field],
            )
        } else if let Some((list, field)) = key.path.split_once("[].") {
            // Other list items: the schema item carries the per-field default.
            let mut list_node = &schema;
            for component in list.split('.') {
                list_node = &list_node["properties"][component];
            }
            let node = &list_node["items"]["properties"][field];
            (node, &node["default"])
        } else {
            let mut schema_node = &schema;
            let mut default_node = &defaults;
            for component in key.path.split('.') {
                schema_node = &schema_node["properties"][component];
                default_node = &default_node[component];
            }
            (schema_node, default_node)
        };
        assert!(!schema_node.is_null(), "{} missing from schema", key.path);
        if !matches!(
            key.kind,
            Kind::OptionalText | Kind::OptionalBool | Kind::OptionalInteger
        ) {
            assert!(
                !default_node.is_null(),
                "{} missing from defaults",
                key.path
            );
        }
        match key.kind {
            Kind::Bool => assert_eq!(schema_node["type"], "boolean", "{}", key.path),
            Kind::Int { min, max } => {
                assert_eq!(schema_node["type"], "integer", "{}", key.path);
                assert_eq!(schema_node["minimum"], min, "{}", key.path);
                assert_eq!(schema_node["maximum"], max, "{}", key.path);
            }
            Kind::Text => assert_eq!(schema_node["type"], "string", "{}", key.path),
            Kind::Choice { variants } => {
                assert_eq!(schema_node["type"], "string", "{}", key.path);
                assert_eq!(
                    schema_node["enum"],
                    serde_json::json!(variants),
                    "{}",
                    key.path
                );
            }
            Kind::List => assert_eq!(schema_node["type"], "array", "{}", key.path),
            Kind::Object => assert_eq!(schema_node["type"], "object", "{}", key.path),
            Kind::StringList => {
                assert_eq!(schema_node["type"], "array", "{}", key.path);
                assert_eq!(schema_node["items"]["type"], "string", "{}", key.path);
            }
            Kind::Integer => assert_eq!(schema_node["type"], "integer", "{}", key.path),
            Kind::OptionalText => assert!(
                schema_node["type"]
                    .as_array()
                    .is_some_and(|types| types.contains(&serde_json::json!("string"))
                        && types.contains(&serde_json::json!("null"))),
                "{}",
                key.path
            ),
            Kind::OptionalBool => assert!(
                schema_node["type"]
                    .as_array()
                    .is_some_and(|types| types.contains(&serde_json::json!("boolean"))
                        && types.contains(&serde_json::json!("null"))),
                "{}",
                key.path
            ),
            Kind::OptionalInteger => assert!(
                schema_node["type"]
                    .as_array()
                    .is_some_and(|types| types.contains(&serde_json::json!("integer"))
                        && types.contains(&serde_json::json!("null"))),
                "{}",
                key.path
            ),
        }
    }
}

#[test]
fn defaults_file_matches_the_typed_defaults() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let defaults: flycut_core::config::Config = serde_json::from_slice(
        &std::fs::read(root.join("config/defaults.json")).expect("defaults file exists"),
    )
    .expect("defaults parse as Config");
    assert_eq!(defaults, flycut_core::config::Config::default());
    assert_eq!(defaults.bezel.unheld, flycut_core::config::Unheld::Sticky);
    assert_eq!(defaults.hyprland.submap, "flycut");
    assert!(defaults.paste.set_primary);
    assert_eq!(defaults.log.level, "info");
    assert_eq!(defaults.performance.test_suite_mean_max_ms, 120_000);
    assert_eq!(defaults.performance.hotkey_to_bezel_p95_ms, 100);
    assert_eq!(defaults.performance.release_to_paste_p95_ms, 150);
}

#[test]
fn log_directive_defaults_to_info_and_rust_log_wins() {
    use flycut_core::config::LogConfig;
    let defaults = LogConfig::default();
    assert_eq!(defaults.directive(None), "info");
    assert_eq!(defaults.directive(Some("")), "info");
    assert_eq!(
        defaults.directive(Some("flycut_rs=trace")),
        "flycut_rs=trace"
    );
    let configured = LogConfig {
        level: "debug".into(),
    };
    assert_eq!(configured.directive(None), "debug");
    let blank = LogConfig { level: " ".into() };
    assert_eq!(blank.directive(None), "info");
}
