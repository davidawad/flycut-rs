//! Model Context Protocol server exposing the local clipboard API.

use rmcp::{
    handler::server::wrapper::Parameters,
    model::{
        ListResourcesResult, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult,
        Resource, ResourceContents, ServerCapabilities, ServerConfig,
    },
    schemars,
    service::RequestContext,
    tool, tool_handler, tool_router,
    transport::stdio,
    ErrorData as McpError, RoleServer, ServerHandler, ServiceExt,
};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListParams {
    /// Maximum number of entries to return.
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SearchParams {
    /// Case-insensitive text to search for.
    query: String,
    /// Maximum number of matching entries to return.
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct EntryParams {
    /// Zero-based index in newest-first history.
    index: usize,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ClipboardParams {
    /// Optional zero-based history index. Omit to read the newest item.
    index: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SetParams {
    /// Text to place on the system clipboard and in history.
    text: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct TransformParams {
    /// Zero-based history index.
    index: usize,
    /// One of `uppercase`, `lowercase`, `trim`, or `base64`.
    transform: String,
}

#[derive(Clone, Debug)]
pub(crate) struct McpServer {
    enabled: bool,
    allow_write: bool,
    max_entries: usize,
    redact_secrets: bool,
}

impl McpServer {
    pub(crate) fn configured(config: &flycut_core::config::McpConfig) -> Self {
        Self {
            enabled: config.enabled,
            allow_write: config.allow_write,
            max_entries: config.max_entries,
            redact_secrets: config.redact_secrets,
        }
    }
}

#[tool_router]
impl McpServer {
    #[tool(description = "List recent clipboard history entries.")]
    fn history_list(&self, Parameters(params): Parameters<ListParams>) -> String {
        self.call(
            "history.list",
            &json!({"limit": params.limit.unwrap_or(self.max_entries).min(self.max_entries)}),
        )
    }

    #[tool(description = "Search clipboard history by text.")]
    fn history_search(&self, Parameters(params): Parameters<SearchParams>) -> String {
        self.call("history.search", &json!({"query": params.query, "limit": params.limit.unwrap_or(self.max_entries).min(self.max_entries)}))
    }

    #[tool(description = "Read the current clipboard history entry or an entry by index.")]
    fn clipboard_get(&self, Parameters(params): Parameters<ClipboardParams>) -> String {
        match params.index {
            Some(index) => self.call("history.get", &json!({"index": index})),
            None => self.call("clipboard.get", &json!({})),
        }
    }

    #[tool(description = "Set clipboard text and add it to clipboard history.")]
    fn clipboard_set(&self, Parameters(params): Parameters<SetParams>) -> String {
        self.call("clipboard.set", &json!({"text": params.text}))
    }

    #[tool(description = "Paste a history entry into the foreground application.")]
    fn paste_entry(&self, Parameters(params): Parameters<EntryParams>) -> String {
        self.call("paste.entry", &json!({"index": params.index}))
    }

    #[tool(
        description = "Transform a history entry and copy the transformed text to the clipboard."
    )]
    fn transform_apply(&self, Parameters(params): Parameters<TransformParams>) -> String {
        if !self.allow_write {
            return "error: MCP write access is disabled".to_owned();
        }
        let entry = self.call("history.get", &json!({"index": params.index}));
        let parsed: Value = match serde_json::from_str(&entry) {
            Ok(value) => value,
            Err(_) => return entry,
        };
        let Some(text) = parsed["entry"]["text"].as_str() else {
            return "error: history entry has no text".to_owned();
        };
        let transformed = match params.transform.as_str() {
            "uppercase" => text.to_uppercase(),
            "lowercase" => text.to_lowercase(),
            "trim" => text.trim().to_owned(),
            "base64" => base64_encode(text.as_bytes()),
            _ => return "error: unsupported transform".to_owned(),
        };
        self.call("clipboard.set", &json!({"text": transformed}))
    }
}

#[tool_handler]
#[expect(
    clippy::unused_async_trait_impl,
    reason = "RMCP's handler macro generates async trait wrappers around ready resource futures."
)]
impl ServerHandler for McpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
    }

    fn list_resources(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = Result<ListResourcesResult, McpError>> + Send + '_ {
        std::future::ready(Ok(ListResourcesResult::with_all_items(vec![
            Resource::new("flycut://history/recent", "recent clipboard history")
                .with_description("Recent clipboard entries, newest first.")
                .with_mime_type("application/json"),
        ])))
    }

    fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = Result<ReadResourceResponse, McpError>> + Send + '_ {
        let response = if request.uri == "flycut://history/recent" {
            let result = self.call("mcp.resources.recent", &json!({"limit": self.max_entries}));
            let result = if self.redact_secrets {
                redact(&result)
            } else {
                result
            };
            Ok(ReadResourceResult::new(vec![ResourceContents::text(result, request.uri)]).into())
        } else {
            Err(McpError::resource_not_found(request.uri, None))
        };
        std::future::ready(response)
    }
}

impl McpServer {
    fn call(&self, method: &str, params: &Value) -> String {
        if !self.enabled {
            return "error: MCP server is disabled".to_owned();
        }
        if !flycut_core::api::method_allowed(method, self.allow_write) {
            return "error: MCP write access is disabled".to_owned();
        }
        let request = json!({"version": 1, "method": method, "params": params});
        let response = match crate::send_request(&request) {
            Ok(response) => response,
            Err(error) => return format!("error: {error}"),
        };
        let value: Value = match serde_json::from_str(&response) {
            Ok(value) => value,
            Err(error) => return format!("error: invalid daemon response: {error}"),
        };
        if let Some(error) = value["error"].as_str() {
            return format!("error: {error}");
        }
        let output = value
            .get("result")
            .cloned()
            .unwrap_or(Value::Null)
            .to_string();
        if self.redact_secrets {
            redact(&output)
        } else {
            output
        }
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

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::new();
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or_default();
        let third = chunk.get(2).copied().unwrap_or_default();
        output.push(char::from(TABLE[usize::from(first >> 2)]));
        output.push(char::from(
            TABLE[usize::from(((first & 0x03) << 4) | (second >> 4))],
        ));
        output.push(if chunk.len() > 1 {
            char::from(TABLE[usize::from(((second & 0x0f) << 2) | (third >> 6))])
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            char::from(TABLE[usize::from(third & 0x3f)])
        } else {
            '='
        });
    }
    output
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
    use super::{base64_encode, redact, McpServer};
    use serde_json::json;

    #[test]
    fn base64_transform_encodes_padding() {
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"flycut"), "Zmx5Y3V0");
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
    }

    #[test]
    fn read_only_server_rejects_mutating_tools_before_socket_access() {
        let server = McpServer {
            enabled: true,
            allow_write: false,
            max_entries: 10,
            redact_secrets: true,
        };
        let result = server.call("clipboard.set", &json!({"text": "never sent"}));
        assert_eq!(result, "error: MCP write access is disabled");
    }
}
