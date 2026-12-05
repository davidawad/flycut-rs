use std::{fs, path::Path};

use flycut_core::config::{Config, CustomTransform, HookRule, Kind, KEYS};
use serde_json::{json, Map, Value};

fn insert_path(root: &mut Map<String, Value>, path: &[&str], value: Value) {
    let Some((head, tail)) = path.split_first() else {
        return;
    };
    if tail.is_empty() {
        root.insert((*head).to_owned(), value);
        return;
    }
    let is_array = head.ends_with("[]");
    let name = head.trim_end_matches("[]");
    let child = root.entry(name.to_owned()).or_insert_with(|| {
        if is_array {
            json!({ "type": "array", "items": { "type": "object", "properties": {} } })
        } else {
            json!({ "type": "object", "properties": {} })
        }
    });
    if is_array {
        if child["type"] != "array" {
            *child = json!({ "type": "array", "items": { "type": "object", "properties": {} } });
        }
        if child.get("items").is_none() {
            child["items"] = json!({ "type": "object", "properties": {} });
        }
        if let Some(properties) = child
            .get_mut("items")
            .and_then(|item| item.get_mut("properties"))
            .and_then(Value::as_object_mut)
        {
            insert_path(properties, tail, value);
        }
        return;
    }
    if let Some(properties) = child.get_mut("properties").and_then(Value::as_object_mut) {
        insert_path(properties, tail, value);
    }
}

fn default_for_path<'a>(
    defaults: &'a Value,
    hook_rule: &'a Value,
    custom_transform: &'a Value,
    path: &str,
) -> &'a Value {
    if let Some((_, tail)) = path.split_once("[].") {
        let item = if path.starts_with("transforms.custom[]") {
            custom_transform
        } else {
            hook_rule
        };
        return tail.split('.').fold(item, |value, part| &value[part]);
    }
    path.split('.').fold(defaults, |value, part| &value[part])
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let defaults = serde_json::to_value(Config::default())?;
    let hook_rule = serde_json::to_value(HookRule::default())?;
    let custom_transform = serde_json::to_value(CustomTransform::default())?;
    fs::write(
        root.join("config/defaults.json"),
        format!("{}\n", serde_json::to_string_pretty(&defaults)?),
    )?;
    fs::write(
        root.join("config/defaults.toml"),
        toml::to_string_pretty(&Config::default())?,
    )?;

    let mut properties = Map::new();
    for key in KEYS {
        let value = default_for_path(&defaults, &hook_rule, &custom_transform, key.path);
        let mut schema = match key.kind {
            Kind::Bool => json!({ "type": "boolean" }),
            Kind::Int { min, max } => json!({
                "type": "integer",
                "minimum": min,
                "maximum": max
            }),
            Kind::Text => json!({ "type": "string" }),
            Kind::Choice { variants } => json!({ "type": "string", "enum": variants }),
            Kind::List => json!({ "type": "array" }),
            Kind::StringList => json!({ "type": "array", "items": { "type": "string" } }),
            Kind::Integer => json!({ "type": "integer" }),
            Kind::OptionalText => json!({ "type": ["string", "null"] }),
            Kind::OptionalBool => json!({ "type": ["boolean", "null"] }),
            Kind::OptionalInteger => json!({ "type": ["integer", "null"] }),
        };
        schema["default"] = value.clone();
        schema["description"] = json!(key.doc);
        insert_path(
            &mut properties,
            &key.path.split('.').collect::<Vec<_>>(),
            schema,
        );
    }
    let schema = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "flycut-rs configuration",
        "type": "object",
        "properties": properties
    });
    fs::write(
        root.join("config/schema.json"),
        format!("{}\n", serde_json::to_string_pretty(&schema)?),
    )?;
    Ok(())
}
