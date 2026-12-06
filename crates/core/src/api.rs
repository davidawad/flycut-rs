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
    /// Stable machine-readable error code on failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<ErrorCode>,
    /// Field diagnostics for invalid requests or configuration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldError>,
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
            code: None,
            fields: Vec::new(),
        }
    }

    /// Build an error response that echoes the request id.
    #[must_use]
    pub fn failure(request: &Request, error: impl Into<String>) -> Self {
        Self::error(
            request.id.clone(),
            ApiError::new(ErrorCode::ActionFailed, error),
        )
    }

    /// Build a typed error response for an optional request id.
    #[must_use]
    pub fn error(id: Option<Value>, error: ApiError) -> Self {
        Self {
            version: API_VERSION,
            id,
            result: None,
            error: Some(error.message),
            code: Some(error.code),
            fields: error.fields,
        }
    }

    /// Convert the response into a typed result.
    pub fn into_result(self) -> Result<Value, ApiError> {
        match (self.result, self.error) {
            (Some(result), None) => Ok(result),
            (_, error) => Err(ApiError {
                code: self.code.unwrap_or(ErrorCode::ActionFailed),
                message: error.unwrap_or_else(|| "missing result".to_owned()),
                fields: self.fields,
            }),
        }
    }
}

/// Stable machine-readable error codes shared by every transport.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The request line was not valid JSON.
    InvalidJson,
    /// The JSON did not form a valid request envelope.
    InvalidRequest,
    /// The requested protocol version is not supported.
    UnsupportedVersion,
    /// No registered operation has the requested ID.
    UnknownMethod,
    /// Request parameters failed schema validation.
    InvalidParams,
    /// Configuration failed schema validation.
    InvalidConfig,
    /// The operation or transport is disabled or unsupported on this platform.
    Unavailable,
    /// The caller lacks the permission this operation requires.
    PermissionDenied,
    /// A cursor was malformed or does not belong to this stream.
    InvalidCursor,
    /// A cursor refers to events no longer retained; request state again.
    CursorExpired,
    /// A referenced registry item or entry does not exist.
    NotFound,
    /// The operation ran and failed.
    ActionFailed,
    /// A plan token no longer matches the entry, metadata, config, or external values.
    StalePlan,
}

impl ErrorCode {
    /// Stable string form used on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidJson => "invalid_json",
            Self::InvalidRequest => "invalid_request",
            Self::UnsupportedVersion => "unsupported_version",
            Self::UnknownMethod => "unknown_method",
            Self::InvalidParams => "invalid_params",
            Self::InvalidConfig => "invalid_config",
            Self::Unavailable => "unavailable",
            Self::PermissionDenied => "permission_denied",
            Self::InvalidCursor => "invalid_cursor",
            Self::CursorExpired => "cursor_expired",
            Self::NotFound => "not_found",
            Self::ActionFailed => "action_failed",
            Self::StalePlan => "stale_plan",
        }
    }
}

/// One path-specific validation diagnostic.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FieldError {
    /// Dotted field path such as `params.limit` or `api.http.port`.
    pub path: String,
    /// Stable diagnostic code such as `required` or `invalid_type`.
    pub code: String,
    /// Concise human-readable explanation.
    pub message: String,
}

/// A typed error carried by every transport.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ApiError {
    /// Stable error code.
    pub code: ErrorCode,
    /// Concise human-readable message.
    pub message: String,
    /// Optional field diagnostics.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldError>,
}

impl ApiError {
    /// Build an error without field diagnostics.
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            fields: Vec::new(),
        }
    }

    /// Attach field diagnostics.
    #[must_use]
    pub fn with_fields(mut self, fields: Vec<FieldError>) -> Self {
        self.fields = fields;
        self
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for ApiError {}

impl From<ProtocolError> for ApiError {
    fn from(error: ProtocolError) -> Self {
        let code = match error {
            ProtocolError::InvalidRequest => ErrorCode::InvalidRequest,
            ProtocolError::UnsupportedVersion(_) => ErrorCode::UnsupportedVersion,
        };
        Self::new(code, error.to_string())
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
    crate::registry::Registry::builtin()
        .resolve(method)
        .is_some_and(|descriptor| !descriptor.effect.writes())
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
