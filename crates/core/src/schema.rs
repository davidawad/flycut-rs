//! Minimal JSON Schema subset used by registry descriptors and configuration.
//!
//! Supported keywords: `type` (string or list), `properties`, `required`,
//! `additionalProperties` (boolean or schema), `items`, `enum`, `minimum`,
//! `maximum`, and `minLength`. Every failure carries a dotted field path and a
//! stable diagnostic code.

use crate::api::FieldError;
use serde_json::Value;

/// Field diagnostic: a required property is missing.
pub const REQUIRED: &str = "required";
/// Field diagnostic: the value has the wrong JSON type.
pub const INVALID_TYPE: &str = "invalid_type";
/// Field diagnostic: the property is not part of the schema.
pub const UNKNOWN_FIELD: &str = "unknown_field";
/// Field diagnostic: a number is outside its inclusive bounds.
pub const OUT_OF_RANGE: &str = "out_of_range";
/// Field diagnostic: the value is not one of the allowed choices.
pub const INVALID_ENUM: &str = "invalid_enum";
/// Field diagnostic: a string is shorter than allowed.
pub const TOO_SHORT: &str = "too_short";
/// Field diagnostic: the value names an item that is not registered or defined.
pub const UNKNOWN_REFERENCE: &str = "unknown_reference";

/// Validate `value` against `schema`, returning diagnostics rooted at `path`.
#[must_use]
pub fn validate(schema: &Value, value: &Value, path: &str) -> Vec<FieldError> {
    let mut errors = Vec::new();
    check(schema, value, path, &mut errors);
    errors
}

/// Join a parent path and child key.
#[must_use]
pub fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_i64() || number.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn type_matches(expected: &str, value: &Value) -> bool {
    let actual = type_name(value);
    actual == expected || (expected == "number" && actual == "integer")
}

fn push(errors: &mut Vec<FieldError>, path: &str, code: &str, message: String) {
    errors.push(FieldError {
        path: path.to_owned(),
        code: code.to_owned(),
        message,
    });
}

fn check(schema: &Value, value: &Value, path: &str, errors: &mut Vec<FieldError>) {
    let types: Vec<&str> = match &schema["type"] {
        Value::String(name) => vec![name.as_str()],
        Value::Array(names) => names.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if !types.is_empty() && !types.iter().any(|name| type_matches(name, value)) {
        push(
            errors,
            path,
            INVALID_TYPE,
            format!(
                "expected {}, found {}",
                types.join(" or "),
                type_name(value)
            ),
        );
        return;
    }
    if let Some(choices) = schema["enum"].as_array() {
        if !choices.contains(value) {
            let names: Vec<String> = choices.iter().map(Value::to_string).collect();
            push(
                errors,
                path,
                INVALID_ENUM,
                format!("expected one of {}", names.join(", ")),
            );
            return;
        }
    }
    match value {
        Value::Number(number) => {
            let Some(actual) = number.as_f64() else {
                return;
            };
            if let Some(minimum) = schema["minimum"].as_f64().filter(|min| actual < *min) {
                push(
                    errors,
                    path,
                    OUT_OF_RANGE,
                    format!("must be at least {minimum}"),
                );
            }
            if let Some(maximum) = schema["maximum"].as_f64().filter(|max| actual > *max) {
                push(
                    errors,
                    path,
                    OUT_OF_RANGE,
                    format!("must be at most {maximum}"),
                );
            }
        }
        Value::String(text) => {
            if let Some(minimum) = schema["minLength"]
                .as_u64()
                .filter(|min| (text.chars().count() as u64) < *min)
            {
                push(
                    errors,
                    path,
                    TOO_SHORT,
                    format!("must be at least {minimum} characters"),
                );
            }
        }
        Value::Array(items) => {
            if schema.get("items").is_some() {
                for (index, item) in items.iter().enumerate() {
                    check(&schema["items"], item, &format!("{path}[{index}]"), errors);
                }
            }
        }
        Value::Object(object) => {
            let properties = schema["properties"].as_object();
            if let Some(required) = schema["required"].as_array() {
                for key in required.iter().filter_map(Value::as_str) {
                    if !object.contains_key(key) {
                        push(errors, &join(path, key), REQUIRED, "is required".to_owned());
                    }
                }
            }
            for (key, child) in object {
                let child_path = join(path, key);
                if let Some(property) = properties.and_then(|properties| properties.get(key)) {
                    check(property, child, &child_path, errors);
                    continue;
                }
                match &schema["additionalProperties"] {
                    Value::Bool(false) => {
                        push(
                            errors,
                            &child_path,
                            UNKNOWN_FIELD,
                            "is not a known field".to_owned(),
                        );
                    }
                    additional @ Value::Object(_) => check(additional, child, &child_path, errors),
                    _ => {}
                }
            }
        }
        Value::Null | Value::Bool(_) => {}
    }
}
