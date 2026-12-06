//! Deterministic configuration document migration.
//!
//! A document without `config_version` is version 1. Migration rewrites the
//! legacy spellings the runtime still accepts into their canonical form,
//! stamps the current version, keeps unknown fields, and returns the document
//! with object keys sorted so the same input always produces the same bytes.

use crate::api::{ApiError, ErrorCode, FieldError};
use crate::config::CONFIG_VERSION;
use crate::registry::BUILTIN_TRANSFORMS;
use serde::Serialize;
use serde_json::{Map, Value};

/// One change a migration made.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct MigrationChange {
    /// Dotted path of the changed value.
    pub path: String,
    /// Stable change code: `stamped_version`, `canonical_transform`, or `canonical_modifier_id`.
    pub code: String,
    /// What changed.
    pub message: String,
}

/// A migrated configuration document.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ConfigMigration {
    /// Migrated document with sorted keys.
    pub config: Value,
    /// Version of the input document.
    pub from_version: u32,
    /// Version of the output document.
    pub to_version: u32,
    /// Changes in path order; empty when the input was already current.
    pub changes: Vec<MigrationChange>,
}

/// Version a document declares, or 1 when it has no `config_version`.
///
/// # Errors
/// Returns `invalid_config` when the stamp is not a positive integer.
pub fn document_version(raw: &Value) -> Result<u32, ApiError> {
    match raw.get("config_version") {
        None => Ok(1),
        Some(value) => value
            .as_u64()
            .and_then(|version| u32::try_from(version).ok())
            .filter(|version| *version >= 1)
            .ok_or_else(|| {
                invalid(
                    "config_version",
                    "invalid_type",
                    "must be a positive integer",
                )
            }),
    }
}

fn invalid(path: &str, code: &str, message: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidConfig, "configuration cannot be migrated").with_fields(vec![
        FieldError {
            path: path.to_owned(),
            code: code.to_owned(),
            message: message.to_owned(),
        },
    ])
}

/// Migrate a configuration document to [`CONFIG_VERSION`].
///
/// # Errors
/// Returns `invalid_config` when the document is not an object, its version
/// stamp is malformed, or it was written by a newer build.
pub fn migrate_config(raw: &Value) -> Result<ConfigMigration, ApiError> {
    if !raw.is_object() {
        return Err(invalid(
            "",
            "invalid_type",
            "configuration must be an object",
        ));
    }
    let from_version = document_version(raw)?;
    if from_version > CONFIG_VERSION {
        return Err(invalid(
            "config_version",
            "out_of_range",
            &format!("version {from_version} is newer than this build supports ({CONFIG_VERSION})"),
        ));
    }
    let mut config = raw.clone();
    let mut changes = Vec::new();
    if from_version < 2 {
        to_v2(&mut config, &mut changes);
    }
    if from_version < CONFIG_VERSION {
        config["config_version"] = Value::from(CONFIG_VERSION);
        changes.push(MigrationChange {
            path: "config_version".to_owned(),
            code: "stamped_version".to_owned(),
            message: format!("migrated from version {from_version} to {CONFIG_VERSION}"),
        });
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.code.cmp(&b.code)));
    Ok(ConfigMigration {
        config: canonical(config),
        from_version,
        to_version: CONFIG_VERSION,
        changes,
    })
}

/// Canonical transform name for a legacy pipeline spelling, if it differs.
fn canonical_transform(name: &str, custom: &[String]) -> Option<String> {
    if custom.iter().any(|custom| custom == name) {
        return None;
    }
    let lowered = name.to_ascii_lowercase().replace('-', "_");
    let canonical = match lowered.as_str() {
        "lower" => "lowercase".to_owned(),
        "upper" => "uppercase".to_owned(),
        "url_add_https" => "url.add_https".to_owned(),
        "code_format" => "code.format".to_owned(),
        _ => lowered,
    };
    let registered = BUILTIN_TRANSFORMS
        .iter()
        .any(|(known, _)| *known == canonical);
    (registered && canonical != name).then_some(canonical)
}

fn rewrite_pipeline(
    list: Option<&mut Value>,
    path: &str,
    custom: &[String],
    changes: &mut Vec<MigrationChange>,
) {
    let Some(Value::Array(names)) = list else {
        return;
    };
    for (index, name) in names.iter_mut().enumerate() {
        let Some(old) = name.as_str() else {
            continue;
        };
        if let Some(canonical) = canonical_transform(old, custom) {
            changes.push(MigrationChange {
                path: format!("{path}[{index}]"),
                code: "canonical_transform".to_owned(),
                message: format!("{old} is now spelled {canonical}"),
            });
            *name = Value::from(canonical);
        }
    }
}

fn to_v2(config: &mut Value, changes: &mut Vec<MigrationChange>) {
    let custom: Vec<String> = config["transforms"]["custom"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if let Some(transforms) = config.get_mut("transforms") {
        for pipeline in ["copy_pipeline", "paste_pipeline"] {
            rewrite_pipeline(
                transforms.get_mut(pipeline),
                &format!("transforms.{pipeline}"),
                &custom,
                changes,
            );
        }
    }
    let Some(Value::Array(items)) = config
        .get_mut("modifiers")
        .and_then(|modifiers| modifiers.get_mut("items"))
    else {
        return;
    };
    for (index, item) in items.iter_mut().enumerate() {
        if let Some(id) = item["id"]
            .as_str()
            .and_then(|id| id.strip_prefix("modifier."))
        {
            let id = id.to_owned();
            changes.push(MigrationChange {
                path: format!("modifiers.items[{index}].id"),
                code: "canonical_modifier_id".to_owned(),
                message: format!("modifier.{id} is now spelled {id}"),
            });
            item["id"] = Value::from(id);
        }
        rewrite_pipeline(
            item.get_mut("pipeline"),
            &format!("modifiers.items[{index}].pipeline"),
            &custom,
            changes,
        );
    }
}

/// `value` with every object's keys sorted, recursively.
#[must_use]
pub fn canonical(value: Value) -> Value {
    match value {
        Value::Object(object) => {
            let mut entries: Vec<(String, Value)> = object.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(key, child)| (key, canonical(child)))
                    .collect::<Map<String, Value>>(),
            )
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonical).collect()),
        other => other,
    }
}
