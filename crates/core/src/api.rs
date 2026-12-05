//! Versioned JSON request and access policy for local clipboard clients.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

/// Current control API protocol version.
pub const API_VERSION: u32 = 1;

/// One versioned API request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Request {
    /// Protocol version. Currently only version 1 is supported.
    pub version: u32,
    /// Stable method name such as `history.list`.
    pub method: String,
    /// Method-specific JSON object.
    #[serde(default)]
    pub params: Value,
    /// Optional caller correlation value echoed in the response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
}

/// One versioned API response.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Response {
    /// Protocol version.
    pub version: u32,
    /// Optional caller correlation value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    /// Successful method result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Stable error message on failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Request {
    /// Parse a request and reject unsupported protocol versions.
    pub fn parse(line: &str) -> Result<Self, ProtocolError> {
        let request: Self =
            serde_json::from_str(line).map_err(|_| ProtocolError::InvalidRequest)?;
        if request.version != API_VERSION {
            return Err(ProtocolError::UnsupportedVersion(request.version));
        }
        if request.method.is_empty() {
            return Err(ProtocolError::InvalidRequest);
        }
        Ok(request)
    }
}

impl Response {
    /// Build a success response that echoes the request id.
    #[must_use]
    pub fn success(request: &Request, result: Value) -> Self {
        Self {
            version: API_VERSION,
            id: request.id.clone(),
            result: Some(result),
            error: None,
        }
    }

    /// Build an error response that echoes the request id.
    #[must_use]
    pub fn failure(request: &Request, error: impl Into<String>) -> Self {
        Self {
            version: API_VERSION,
            id: request.id.clone(),
            result: None,
            error: Some(error.into()),
        }
    }
}

/// Errors while validating a versioned API request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProtocolError {
    /// JSON did not contain a valid method request.
    InvalidRequest,
    /// Client requested an unsupported version.
    UnsupportedVersion(u32),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest => formatter.write_str("invalid API request"),
            Self::UnsupportedVersion(version) => {
                write!(formatter, "unsupported API version {version}")
            }
        }
    }
}

impl std::error::Error for ProtocolError {}

/// Whether a method is read-only and can be served without write access.
#[must_use]
pub fn is_read_only(method: &str) -> bool {
    matches!(
        method,
        "history.list"
            | "history.search"
            | "history.get"
            | "stats.get"
            | "events.subscribe"
            | "clipboard.get"
            | "mcp.resources.recent"
    )
}

/// Whether a method is allowed under the configured read-only MCP policy.
#[must_use]
pub fn method_allowed(method: &str, allow_write: bool) -> bool {
    is_read_only(method) || allow_write
}

/// Validate a supplied bearer token against the configured token.
#[must_use]
pub fn bearer_token_matches(expected: Option<&str>, authorization: Option<&str>) -> bool {
    let Some(expected) = expected.map(str::trim).filter(|token| !token.is_empty()) else {
        return true;
    };
    let Some((scheme, token)) = authorization.and_then(|header| header.split_once(' ')) else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("bearer") {
        return false;
    }
    constant_time_eq(expected.as_bytes(), token.as_bytes())
}

fn constant_time_eq(expected: &[u8], actual: &[u8]) -> bool {
    let mut difference = expected.len() ^ actual.len();
    for index in 0..expected.len().max(actual.len()) {
        difference |= usize::from(
            expected.get(index).copied().unwrap_or_default()
                ^ actual.get(index).copied().unwrap_or_default(),
        );
    }
    difference == 0
}
