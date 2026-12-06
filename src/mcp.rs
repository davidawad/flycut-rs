//! Model Context Protocol server generated from the core registry.
//!
//! Tools and resources are projections of registry descriptors: names come
//! from stable IDs (`history.list` becomes `history_list`), schemas from the
//! descriptor, and every call travels the same typed request envelope as the
//! control socket, HTTP, and `ctl`.

use flycut_core::{
    api::{ApiError, ErrorCode, Response},
    registry::{Registry, ServiceContext},
    service,
};
use rmcp::{
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListResourcesResult,
        ListToolsResult, PaginatedRequestParams, ReadResourceRequestParams, ReadResourceResponse,
        ReadResourceResult, Resource, ResourceContents, ServerCapabilities, ServerConfig, Tool,
        ToolAnnotations,
    },
    service::RequestContext,
    transport::stdio,
    ErrorData as McpError, RoleServer, ServerHandler, ServiceExt,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(crate) struct McpServer {
    context: ServiceContext,
    max_entries: usize,
    redact_secrets: bool,
}

impl McpServer {
    pub(crate) fn configured(mcp: &flycut_core::config::McpConfig) -> Self {
        // MCP gating depends only on the platform and the MCP switches.
        let config = flycut_core::config::Config {
            mcp: mcp.clone(),
            ..flycut_core::config::Config::default()
        };
        Self {
            context: crate::service_context(&config),
            max_entries: mcp.max_entries,
            redact_secrets: mcp.redact_secrets,
        }
    }

    fn tools(&self) -> Vec<Tool> {
        service::mcp_tools(Registry::builtin(), &self.context)
            .into_iter()
            .map(|tool| {
                let input = Arc::new(tool.input_schema.as_object().cloned().unwrap_or_default());
                let output = Arc::new(tool.output_schema.as_object().cloned().unwrap_or_default());
                Tool::new(tool.name, tool.description, input)
                    .with_raw_output_schema(output)
                    .annotate(ToolAnnotations::new().read_only(tool.read_only))
            })
            .collect()
    }

    /// Run a generated tool: map it to the registry request and send it to the daemon.
    fn invoke(&self, tool: &str, arguments: Option<Map<String, Value>>) -> Result<Value, ApiError> {
        let mut request =
            service::mcp_request(Registry::builtin(), &self.context, tool, arguments)?;
        self.bound(&mut request.params);
        Self::send(&request)
    }

    /// Read a generated resource through the action that serves it.
    fn resource(&self, uri: &str) -> Option<Result<Value, ApiError>> {
        let descriptor = Registry::builtin().mcp_resource(uri)?;
        let mut params = json!({});
        if descriptor.request_schema["properties"]
            .get("limit")
            .is_some()
        {
            params["limit"] = json!(self.max_entries);
        }
        let request = flycut_core::api::Request {
            version: flycut_core::api::API_VERSION,
            method: descriptor.id.clone(),
            params,
            id: None,
        };
        Some(Self::send(&request))
    }

    /// Apply the configured MCP entry bound to history-sized results.
    fn bound(&self, params: &mut Value) {
        if let Some(limit) = params.get("limit").and_then(Value::as_u64) {
            params["limit"] = json!(limit.min(self.max_entries as u64));
        }
    }

    fn send(request: &flycut_core::api::Request) -> Result<Value, ApiError> {
        let value = serde_json::to_value(request)
            .map_err(|error| ApiError::new(ErrorCode::InvalidRequest, error.to_string()))?;
        let response = crate::send_request(&value)
            .map_err(|error| ApiError::new(ErrorCode::Unavailable, error.to_string()))?;
        let response: Response = serde_json::from_str(&response).map_err(|error| {
            ApiError::new(
                ErrorCode::ActionFailed,
                format!("invalid daemon response: {error}"),
            )
        })?;
        response.into_result()
    }

    fn render(&self, value: &Value) -> (String, Option<Value>) {
        let text = value.to_string();
        if !self.redact_secrets {
            return (text, Some(value.clone()));
        }
        let redacted = redact(&text);
        let structured = serde_json::from_str(&redacted).ok();
        (redacted, structured)
    }
}

fn error_result(error: &ApiError) -> CallToolResult {
    CallToolResult::structured_error(
        serde_json::to_value(Response::error(None, error.clone())).unwrap_or_default(),
    )
}

impl ServerHandler for McpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
    }

    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = Result<ListToolsResult, McpError>> + Send + '_ {
        std::future::ready(Ok(ListToolsResult::with_all_items(self.tools())))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools().into_iter().find(|tool| tool.name == name)
    }

    fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = Result<CallToolResponse, McpError>> + Send + '_ {
        let result = match self.invoke(&request.name, request.arguments) {
            Ok(value) => match self.render(&value) {
                (_, Some(structured)) => CallToolResult::structured(structured),
                (text, None) => CallToolResult::success(vec![ContentBlock::text(text)]),
            },
            Err(error) => error_result(&error),
        };
        std::future::ready(Ok(result.into()))
    }

    fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = Result<ListResourcesResult, McpError>> + Send + '_ {
        let resources = Registry::builtin()
            .items()
            .iter()
            .filter_map(|item| {
                let uri = item.mcp_resource.as_deref()?;
                Some(
                    Resource::new(uri, item.id.as_str())
                        .with_description(item.summary.as_str())
                        .with_mime_type("application/json"),
                )
            })
            .collect();
        std::future::ready(Ok(ListResourcesResult::with_all_items(resources)))
    }

    fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = Result<ReadResourceResponse, McpError>> + Send + '_ {
        let response = match self.resource(&request.uri) {
            Some(Ok(value)) => {
                let (text, _) = self.render(&value);
                Ok(ReadResourceResult::new(vec![ResourceContents::text(text, request.uri)]).into())
            }
            Some(Err(error)) => Err(McpError::internal_error(
                error.to_string(),
                serde_json::to_value(&error).ok(),
            )),
            None => Err(McpError::resource_not_found(request.uri, None)),
        };
        std::future::ready(response)
    }
}

pub(crate) fn run() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    let config = crate::windows_daemon::load_config().unwrap_or_default();
    #[cfg(not(windows))]
    let config = crate::load_config().unwrap_or_default();
    if !config.mcp.enabled {
        return Err("MCP server is disabled; set mcp.enabled=true".into());
    }
    let service = McpServer::configured(&config.mcp);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let running = service.serve(stdio()).await?;
        running.waiting().await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn redact(text: &str) -> String {
    let Ok(pattern) = regex::Regex::new(
        r"(?i)(?:bearer\s+[A-Za-z0-9._~+/-]+=*|sk-[A-Za-z0-9_-]{12,}|gh(?:p|o|s|r)_[A-Za-z0-9_]{20,}|github_pat_[A-Za-z0-9_]{20,}|eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,})",
    ) else {
        return "[REDACTION UNAVAILABLE]".to_owned();
    };
    pattern.replace_all(text, "[REDACTED]").into_owned()
}

#[cfg(test)]
mod tests {
    use super::{redact, McpServer};
    use flycut_core::{api::ErrorCode, registry::Registry};
    use serde_json::json;

    fn server(allow_write: bool) -> McpServer {
        let mut config = flycut_core::config::Config::default();
        config.mcp.enabled = true;
        config.mcp.allow_write = allow_write;
        config.mcp.max_entries = 10;
        McpServer::configured(&config.mcp)
    }

    #[test]
    fn secrets_are_redacted_inside_serialized_output() {
        // Built at runtime so secret scanners do not flag the fixture.
        let fake_key = format!("sk-{}", "1234567890".repeat(2));
        let output = redact(&format!(
            r#"{{"authorization":"Bearer abc.def","key":"{fake_key}"}}"#
        ));
        assert!(!output.contains("abc.def"), "bearer token leaked");
        assert!(!output.contains(&fake_key), "api key leaked");
        let (text, structured) = server(false).render(&json!({"key": fake_key}));
        assert!(!text.contains(&fake_key), "rendered text is redacted");
        assert_eq!(structured, Some(json!({"key": "[REDACTED]"})));
    }

    #[test]
    fn read_only_server_rejects_mutating_tools_before_socket_access() {
        let error = server(false)
            .invoke(
                "clipboard_set",
                json!({"text": "never sent"}).as_object().cloned(),
            )
            .expect_err("write tools are denied");
        assert_eq!(error.code, ErrorCode::PermissionDenied);
        let unknown = server(true)
            .invoke("history_explode", None)
            .expect_err("unknown tools never reach the socket");
        assert_eq!(unknown.code, ErrorCode::UnknownMethod);
    }

    #[test]
    fn tools_are_generated_from_registry_descriptors() {
        let tools = server(false).tools();
        let registry = Registry::builtin();
        assert!(!tools.is_empty(), "registry projects MCP tools");
        for tool in &tools {
            let descriptor = registry
                .mcp_tool(&tool.name)
                .expect("tool maps to descriptor");
            assert_eq!(
                serde_json::Value::Object((*tool.input_schema).clone()),
                descriptor.request_schema
            );
            let read_only = tool.annotations.as_ref().and_then(|a| a.read_only_hint);
            assert_eq!(
                read_only,
                Some(!descriptor.effect.writes()),
                "{}",
                tool.name
            );
        }
    }

    #[test]
    fn limits_are_bounded_by_configured_max_entries() {
        let mut params = json!({"limit": 400});
        server(false).bound(&mut params);
        assert_eq!(params["limit"], 10);
    }
}
