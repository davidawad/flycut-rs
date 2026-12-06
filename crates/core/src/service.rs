//! Typed dispatch shared by the control socket, HTTP, `ctl`, and MCP.
//!
//! Every transport normalizes its input into one [`Request`], [`dispatch`]
//! resolves it through the [`Registry`], validates parameters, and returns one
//! typed [`Response`]. Clients never implement their own validation rules.

use crate::api::{ApiError, ErrorCode, Request, Response, API_VERSION};
use crate::config::Config;
use crate::registry::{
    config_schema, CtlArgs, LocalOp, Registry, Route, ServiceContext, Transport,
};
use serde_json::{json, Map, Value};

/// Parse one socket request line into a typed request.
pub fn parse_line(line: &str) -> Result<Request, ApiError> {
    let value: Value = serde_json::from_str(line)
        .map_err(|error| ApiError::new(ErrorCode::InvalidJson, error.to_string()))?;
    parse_value(value)
}

/// Parse a JSON request body (HTTP, or an already decoded socket line).
pub fn parse_value(value: Value) -> Result<Request, ApiError> {
    let Value::Object(object) = &value else {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "request must be a JSON object",
        ));
    };
    match object.get("version").and_then(Value::as_u64) {
        None => {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "version is required",
            ))
        }
        Some(version) if version != u64::from(API_VERSION) => {
            return Err(ApiError::new(
                ErrorCode::UnsupportedVersion,
                format!("unsupported API version {version}"),
            ))
        }
        Some(_) => {}
    }
    let request: Request = serde_json::from_value(value)
        .map_err(|error| ApiError::new(ErrorCode::InvalidRequest, error.to_string()))?;
    if request.method.is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "method is required",
        ));
    }
    Ok(request)
}

fn request(method: &str, params: Value) -> Request {
    Request {
        version: API_VERSION,
        method: method.to_owned(),
        params,
        id: None,
    }
}

/// What a `ctl` invocation sends to the daemon.
#[derive(Clone, Debug, PartialEq)]
pub enum CtlRequest {
    /// Versioned request envelope.
    Api(Request),
    /// Legacy bezel control envelope (`{"action", "payload"}`).
    Control(Value),
    /// Print generated help.
    Help(String),
}

/// Map `ctl <name> [args]` to the registry operation it names.
///
/// `stdin` supplies text for capture/copy and JSON for `config-validate`.
pub fn ctl_request(
    registry: &Registry,
    name: &str,
    args: &[String],
    stdin: impl FnOnce() -> std::io::Result<String>,
) -> Result<CtlRequest, ApiError> {
    if name == "help" {
        return Ok(CtlRequest::Help(ctl_help(registry)));
    }
    let words: Vec<&String> = args.iter().filter(|arg| !arg.starts_with('-')).collect();
    let number = words.iter().find_map(|word| word.parse::<u64>().ok());
    if name == "call" {
        let method = words.first().ok_or_else(|| {
            ApiError::new(ErrorCode::InvalidRequest, "usage: ctl call <method> [JSON]")
        })?;
        let params = match words.get(1) {
            Some(text) => serde_json::from_str(text)
                .map_err(|error| ApiError::new(ErrorCode::InvalidJson, error.to_string()))?,
            None => json!({}),
        };
        return Ok(CtlRequest::Api(request(method, params)));
    }
    let descriptor = registry.ctl_binding(name).ok_or_else(|| {
        ApiError::new(
            ErrorCode::UnknownMethod,
            format!("unknown ctl action {name}"),
        )
    })?;
    let binding = descriptor.ctl.map_or(CtlArgs::None, |binding| binding.args);
    let read_stdin = |stdin: Box<dyn FnOnce() -> std::io::Result<String>>| {
        stdin().map_err(|error| ApiError::new(ErrorCode::InvalidRequest, error.to_string()))
    };
    let params = match binding {
        CtlArgs::None => json!({}),
        CtlArgs::Index => number.map_or_else(|| json!({}), |index| json!({"index": index})),
        CtlArgs::Limit => number.map_or_else(|| json!({}), |limit| json!({"limit": limit})),
        CtlArgs::Id => words
            .first()
            .map_or_else(|| json!({}), |id| json!({"id": id})),
        CtlArgs::Kind => words
            .first()
            .map_or_else(|| json!({}), |kind| json!({"kind": kind})),
        CtlArgs::Cursor => words
            .first()
            .map_or_else(|| json!({}), |cursor| json!({"cursor": cursor})),
        CtlArgs::Query => {
            json!({"query": words.iter().map(|word| word.as_str()).collect::<Vec<_>>().join(" ")})
        }
        CtlArgs::StdinText => json!({"text": read_stdin(Box::new(stdin))?}),
        CtlArgs::StdinConfig => {
            let text = read_stdin(Box::new(stdin))?;
            let config: Value = serde_json::from_str(&text)
                .map_err(|error| ApiError::new(ErrorCode::InvalidJson, error.to_string()))?;
            json!({"config": config})
        }
        CtlArgs::Legacy => {
            let reverse = args.iter().any(|arg| arg == "--reverse" || arg == "-r");
            json!({"index": number, "reverse": reverse, "key": words.first()})
        }
    };
    let params = ctl_flags(descriptor, args, params)?;
    Ok(match descriptor.route {
        Route::Control(action) => CtlRequest::Control(json!({"action": action, "payload": params})),
        _ => CtlRequest::Api(request(&descriptor.id, params)),
    })
}

fn ctl_flags(
    descriptor: &crate::registry::Descriptor,
    args: &[String],
    params: Value,
) -> Result<Value, ApiError> {
    let mut object = params.as_object().cloned().unwrap_or_default();
    let properties = descriptor
        .request_schema
        .get("properties")
        .and_then(Value::as_object);
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if !arg.starts_with('-') {
            index += 1;
            continue;
        }
        let (field, inline) = arg
            .trim_start_matches('-')
            .split_once('=')
            .map_or((arg.trim_start_matches('-'), None), |(field, value)| {
                (field, Some(value))
            });
        let field = field.replace('-', "_");
        if descriptor
            .ctl
            .is_some_and(|ctl| ctl.args == CtlArgs::Legacy)
            && (field == "reverse" || field == "r")
        {
            object.insert("reverse".into(), json!(true));
            index += 1;
            continue;
        }
        let Some(schema) = properties.and_then(|properties| properties.get(&field)) else {
            return Err(ApiError::new(
                ErrorCode::InvalidParams,
                format!("unknown field: {field}"),
            ));
        };
        let typ = ctl_schema_type(schema);
        let mut values = Vec::new();
        if let Some(value) = inline {
            values.push(value.to_owned());
        } else if typ == Some("boolean")
            && (index + 1 == args.len() || args[index + 1].starts_with('-'))
        {
            values.push("true".to_owned());
        } else if let Some(value) = args.get(index + 1).filter(|value| !value.starts_with('-')) {
            values.push(value.clone());
            index += 1;
        } else {
            return Err(ApiError::new(
                ErrorCode::InvalidParams,
                format!("missing value for field: {field}"),
            ));
        }
        let parsed = match typ {
            Some("integer") => values[0]
                .parse::<i64>()
                .map(Value::from)
                .map_err(|_| invalid_ctl_field(&field))?,
            Some("number") => values[0]
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number)
                .ok_or_else(|| invalid_ctl_field(&field))?,
            Some("boolean") => match values[0].as_str() {
                "true" | "1" | "yes" => json!(true),
                "false" | "0" | "no" => json!(false),
                _ => return Err(invalid_ctl_field(&field)),
            },
            Some("array") => Value::Array(
                values
                    .iter()
                    .flat_map(|value| value.split(','))
                    .filter(|part| !part.is_empty())
                    .map(|part| json!(part))
                    .collect(),
            ),
            Some("object") => {
                serde_json::from_str(&values[0]).map_err(|_| invalid_ctl_field(&field))?
            }
            _ => Value::String(values[0].clone()),
        };
        if typ == Some("array") {
            let current = object.entry(field).or_insert_with(|| json!([]));
            if let (Some(target), Some(incoming)) = (current.as_array_mut(), parsed.as_array()) {
                target.extend(incoming.iter().cloned());
            }
        } else {
            object.insert(field, parsed);
        }
        index += 1;
    }
    Ok(Value::Object(object))
}

fn ctl_schema_type(schema: &Value) -> Option<&str> {
    schema.get("type").and_then(Value::as_str).or_else(|| {
        schema
            .get("type")
            .and_then(Value::as_array)
            .and_then(|types| types.iter().find_map(Value::as_str))
    })
}

fn invalid_ctl_field(field: &str) -> ApiError {
    ApiError::new(
        ErrorCode::InvalidParams,
        format!("invalid value for field: {field}"),
    )
}

/// Help text for every `ctl` subcommand, generated from descriptors.
#[must_use]
pub fn ctl_help(registry: &Registry) -> String {
    let mut lines: Vec<String> = registry
        .items()
        .iter()
        .filter_map(|item| {
            item.ctl
                .map(|binding| format!("{:<16} {}", binding.name, item.summary))
        })
        .collect();
    lines.push(format!(
        "{:<16} {}",
        "call", "Send any registered method: call <method> [JSON params]."
    ));
    lines.join("\n")
}

/// One generated MCP tool.
#[derive(Clone, Debug, PartialEq)]
pub struct McpTool {
    /// Tool name (`history.list` becomes `history_list`).
    pub name: String,
    /// Registry ID the tool runs.
    pub id: String,
    /// Description, noting why the tool is disabled when it is.
    pub description: String,
    /// Request schema.
    pub input_schema: Value,
    /// Result schema.
    pub output_schema: Value,
    /// Whether the tool changes no state.
    pub read_only: bool,
}

/// MCP tools generated from every MCP-projected action.
#[must_use]
pub fn mcp_tools(registry: &Registry, context: &ServiceContext) -> Vec<McpTool> {
    registry
        .items()
        .iter()
        .filter(|item| item.transports.contains(&Transport::Mcp) && item.mcp_resource.is_none())
        .map(|item| {
            let mut description = item.summary.clone();
            if let Some(reason) = context.unavailable_via(item, Transport::Mcp) {
                description = format!("{description} (disabled: {reason})");
            }
            McpTool {
                name: item.mcp_tool_name(),
                id: item.id.clone(),
                description,
                input_schema: item.request_schema.clone(),
                output_schema: item.result_schema.clone(),
                read_only: !item.effect.writes(),
            }
        })
        .collect()
}

/// Map an MCP tool call to the registry request it names.
pub fn mcp_request(
    registry: &Registry,
    context: &ServiceContext,
    tool: &str,
    arguments: Option<Map<String, Value>>,
) -> Result<Request, ApiError> {
    let descriptor = registry
        .mcp_tool(tool)
        .ok_or_else(|| ApiError::new(ErrorCode::UnknownMethod, format!("unknown tool {tool}")))?;
    if let Some(reason) = context.unavailable_via(descriptor, Transport::Mcp) {
        let code = if reason == "mcp.allow_write is false" {
            ErrorCode::PermissionDenied
        } else {
            ErrorCode::Unavailable
        };
        return Err(ApiError::new(code, format!("{}: {reason}", descriptor.id)));
    }
    Ok(request(
        &descriptor.id,
        Value::Object(arguments.unwrap_or_default()),
    ))
}

/// Dispatch a typed request under the default configuration.
///
/// `handler` serves daemon-backed operations under their canonical ID. Errors
/// that are (or wrap) an [`ApiError`] keep their code; others become
/// `action_failed`.
pub fn dispatch<F, E>(context: &ServiceContext, request: &Request, handler: F) -> Response
where
    F: FnMut(&str, &Value) -> Result<Value, E>,
    E: Into<Box<dyn std::error::Error>>,
{
    dispatch_with(context, &Config::default(), request, handler)
}

/// Dispatch a typed request under the daemon's effective `config`.
///
/// Plans (`paste.dry_run`, `paste.commit`, `paste.replay`) use `config`, so
/// their tokens match the bezel session and stored paste records. Besides the
/// registered methods, `handler` may be asked for the internal reads
/// `bezel.state` and `paste.records.append`; an error there reads as absent.
pub fn dispatch_with<F, E>(
    context: &ServiceContext,
    config: &Config,
    request: &Request,
    mut handler: F,
) -> Response
where
    F: FnMut(&str, &Value) -> Result<Value, E>,
    E: Into<Box<dyn std::error::Error>>,
{
    let registry = Registry::builtin();
    let result = run(registry, context, config, request, &mut |method, params| {
        handler(method, params).map_err(|error| {
            let error: Box<dyn std::error::Error> = error.into();
            match error.downcast::<ApiError>() {
                Ok(api) => *api,
                Err(other) => ApiError::new(ErrorCode::ActionFailed, other.to_string()),
            }
        })
    });
    match result {
        Ok(value) => Response::success(request, value),
        Err(error) => Response::error(request.id.clone(), error),
    }
}

/// Parse and dispatch a raw socket request, returning the serialized response.
pub fn handle_value<F, E>(context: &ServiceContext, raw: Value, handler: F) -> Value
where
    F: FnMut(&str, &Value) -> Result<Value, E>,
    E: Into<Box<dyn std::error::Error>>,
{
    handle_value_with(context, &Config::default(), raw, handler)
}

/// Parse and dispatch a raw socket request under the daemon's `config`.
pub fn handle_value_with<F, E>(
    context: &ServiceContext,
    config: &Config,
    raw: Value,
    handler: F,
) -> Value
where
    F: FnMut(&str, &Value) -> Result<Value, E>,
    E: Into<Box<dyn std::error::Error>>,
{
    let id = raw.get("id").cloned();
    let response = match parse_value(raw) {
        Ok(request) => dispatch_with(context, config, &request, handler),
        Err(error) => Response::error(id, error),
    };
    serde_json::to_value(response).unwrap_or_else(
        |_| json!({"version": API_VERSION, "error": "response serialization failed", "code": "action_failed"}),
    )
}

type Handler<'a> = dyn FnMut(&str, &Value) -> Result<Value, ApiError> + 'a;

fn run(
    registry: &Registry,
    context: &ServiceContext,
    config: &Config,
    request: &Request,
    handler: &mut Handler<'_>,
) -> Result<Value, ApiError> {
    let descriptor = registry.resolve(&request.method).ok_or_else(|| {
        ApiError::new(
            ErrorCode::UnknownMethod,
            format!("unknown API method: {}", request.method),
        )
    })?;
    if let Some(reason) = context.operation_unavailable(descriptor) {
        return Err(ApiError::new(
            ErrorCode::Unavailable,
            format!("{}: {reason}", descriptor.id),
        ));
    }
    let params = if request.params.is_null() {
        json!({})
    } else {
        request.params.clone()
    };
    registry.validate_params(descriptor, &params)?;
    match descriptor.route {
        Route::Api => handler(&descriptor.id, &params),
        Route::Local(op) => local(registry, context, config, op, &params, handler),
        Route::Control(_) | Route::None => Err(ApiError::new(
            ErrorCode::Unavailable,
            format!("{}: only available through ctl", descriptor.id),
        )),
    }
}

fn local(
    registry: &Registry,
    context: &ServiceContext,
    config: &Config,
    op: LocalOp,
    params: &Value,
    handler: &mut Handler<'_>,
) -> Result<Value, ApiError> {
    match op {
        LocalOp::List => registry.list(params),
        LocalOp::Describe => registry.describe(params),
        LocalOp::Schema => registry.schema(params),
        LocalOp::Capabilities => Ok(registry.capabilities(context)),
        LocalOp::ConfigSchema => Ok(config_schema().clone()),
        LocalOp::ConfigValidate => match registry.validate_config(&params["config"]) {
            Ok(()) => Ok(json!({"valid": true})),
            Err(error) => Err(error),
        },
        LocalOp::PacksList => crate::packs::list(params),
        LocalOp::PacksDescribe => crate::packs::describe(params),
        LocalOp::PacksValidate => crate::packs::validate_request(params),
        LocalOp::CleanupPreview => crate::cleanup::preview_request(params),
        LocalOp::PasteDryRun => crate::agent::dry_run(config, params, handler),
        LocalOp::PasteCommit => crate::agent::commit(config, params, handler),
        LocalOp::PasteReplay => crate::agent::replay(config, params, handler),
        LocalOp::StateSummary => crate::agent::state_summary(context, params, handler),
        LocalOp::EntryDescribe => crate::agent::describe_entry(config, params, handler),
        LocalOp::ConfigMigrate => {
            crate::migrate::migrate_config(&params["config"]).and_then(|migration| {
                serde_json::to_value(migration)
                    .map_err(|error| ApiError::new(ErrorCode::ActionFailed, error.to_string()))
            })
        }
        LocalOp::TransformApply => {
            let entry = handler("history.get", &json!({"index": params["index"]}))?;
            let Some(text) = entry["entry"]["text"].as_str() else {
                return Err(ApiError::new(
                    ErrorCode::ActionFailed,
                    "history entry has no text",
                ));
            };
            let name = params["transform"].as_str().unwrap_or_default();
            let canonical = if name == "base64" {
                "base64_encode"
            } else {
                name
            };
            let transformed = crate::transforms::apply_named(
                &crate::config::Config::default(),
                canonical,
                text,
                None,
                None,
            )
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::ActionFailed,
                    format!("{canonical} produced no output"),
                )
            })?;
            let copied = handler("clipboard.set", &json!({"text": transformed}))?;
            Ok(
                json!({"copied": copied["copied"].as_bool().unwrap_or(false), "transform": canonical}),
            )
        }
    }
}
