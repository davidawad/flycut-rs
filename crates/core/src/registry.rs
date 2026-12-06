//! One registry for actions, providers, modifiers, transforms, packs, and renderers.
//!
//! Every client projection (control socket, HTTP, `ctl`, MCP) derives its
//! operation names, schemas, capability reports, and help text from these
//! descriptors, and configuration validation uses the schema generated here.

use crate::api::{ApiError, ErrorCode, FieldError};
use crate::config::{
    Config, CustomTransform, HookRule, Kind, ModifierItemConfig, ModifierSlotConfig, KEYS,
};
use crate::modifiers::{self, InputCapabilities, ModifierSpec, BUILTIN_MODIFIERS};
use crate::packs::{PackManifest, BUILTIN_PACKS};
use crate::providers::{BuiltinProvider, MetadataProvider as _};
use crate::schema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

/// Registry schema version reported by introspection.
pub const REGISTRY_VERSION: u32 = 1;
const LIST_CURSOR_PREFIX: &str = "rg1.";
const DEFAULT_LIST_LIMIT: usize = 50;

/// Category of a registered item.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    /// Directly runnable operation.
    Action,
    /// Metadata provider.
    Provider,
    /// Live presentation modifier.
    Modifier,
    /// Named text or entry transform.
    Transform,
    /// Built-in plugin pack.
    Pack,
    /// Preview and clipboard renderer.
    Renderer,
}

impl ItemKind {
    /// Every kind, in listing order.
    pub const ALL: [Self; 6] = [
        Self::Action,
        Self::Provider,
        Self::Modifier,
        Self::Transform,
        Self::Pack,
        Self::Renderer,
    ];

    /// Stable wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Action => "action",
            Self::Provider => "provider",
            Self::Modifier => "modifier",
            Self::Transform => "transform",
            Self::Pack => "pack",
            Self::Renderer => "renderer",
        }
    }
}

/// Operating system family an operation supports.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    /// Linux desktops (Wayland, GNOME, X11).
    Linux,
    /// macOS.
    Macos,
    /// Windows.
    Windows,
    /// Any other target; only the client side is built.
    Other,
}

impl Platform {
    /// Platform this binary was compiled for.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Other
        }
    }

    /// Stable wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Macos => "macos",
            Self::Windows => "windows",
            Self::Other => "other",
        }
    }
}

/// Client projection of the registry.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    /// Canonical local control socket (or named pipe).
    Socket,
    /// Loopback HTTP and WebSocket listener.
    Http,
    /// Command-line client.
    Ctl,
    /// Model Context Protocol tools and resources.
    Mcp,
}

impl Transport {
    /// Every transport.
    pub const ALL: [Self; 4] = [Self::Socket, Self::Http, Self::Ctl, Self::Mcp];
    /// Transports that carry the versioned request envelope.
    pub const API: &'static [Self] = &[Self::Socket, Self::Http, Self::Ctl, Self::Mcp];
    /// Read-only API without MCP projection.
    pub const LOCAL: &'static [Self] = &[Self::Socket, Self::Http, Self::Ctl];

    /// Stable wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Socket => "socket",
            Self::Http => "http",
            Self::Ctl => "ctl",
            Self::Mcp => "mcp",
        }
    }
}

/// Side effects an operation may have.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// No state changes.
    ReadOnly,
    /// Changes clipboard history or statistics.
    WritesHistory,
    /// Writes the system clipboard.
    WritesClipboard,
    /// Sends a paste chord to the foreground application.
    Paste,
    /// Changes bezel selection or visibility.
    Bezel,
}

impl Effect {
    /// Whether the effect changes state and needs write permission.
    #[must_use]
    pub const fn writes(self) -> bool {
        !matches!(self, Self::ReadOnly)
    }
}

/// Feature an operation needs from the serving daemon.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Requirement {
    /// A sequenced event log with cursor resume.
    EventStream,
}

/// Operation computed in core without daemon state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocalOp {
    /// `registry.list`.
    List,
    /// `registry.describe`.
    Describe,
    /// `registry.schema`.
    Schema,
    /// `capabilities`.
    Capabilities,
    /// `config.schema`.
    ConfigSchema,
    /// `config.validate`.
    ConfigValidate,
    /// `transform.apply`: read an entry, transform it, write the clipboard.
    TransformApply,
    /// `paste.dry_run`: read an entry and compute a modifier preview plan.
    PasteDryRun,
    /// `packs.list`.
    PacksList,
    /// `packs.describe`.
    PacksDescribe,
    /// `packs.validate`.
    PacksValidate,
    /// `cleanup.preview`.
    CleanupPreview,
    /// `state.summary`: compact entry IDs, revisions, kinds, and cursor.
    StateSummary,
    /// `entry.describe`: metadata, provenance, and modifier availability.
    EntryDescribe,
    /// `paste.commit`: verify a reviewed plan token, write, and record.
    PasteCommit,
    /// `paste.replay`: recompute a stored paste record.
    PasteReplay,
    /// `config.migrate`: migrate a configuration document.
    ConfigMigrate,
}

/// How a descriptor executes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Route {
    /// Not directly runnable (providers, transforms, packs, renderers).
    None,
    /// Served by the daemon's versioned API handler under the canonical ID.
    Api,
    /// Served by core from registry data, possibly calling the daemon.
    Local(LocalOp),
    /// Legacy bezel control action, reachable through `ctl` only.
    Control(&'static str),
}

/// How `ctl` arguments become request parameters.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CtlArgs {
    /// No parameters.
    None,
    /// First numeric argument is `index`.
    Index,
    /// First numeric argument is `limit`.
    Limit,
    /// First word is `id`.
    Id,
    /// First word is `kind`.
    Kind,
    /// First word is `cursor`.
    Cursor,
    /// Remaining words joined are `query`.
    Query,
    /// Standard input JSON is `config`.
    StdinConfig,
    /// Standard input text is `text`.
    StdinText,
    /// Legacy control payload (`index`, `reverse`, `key`).
    Legacy,
}

/// `ctl` subcommand bound to a descriptor.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CtlBinding {
    /// Subcommand name.
    pub name: &'static str,
    /// Argument mapping.
    pub args: CtlArgs,
}

/// One registered item.
#[derive(Clone, Debug, Serialize)]
pub struct Descriptor {
    /// Stable globally unique ID.
    pub id: String,
    /// Item category.
    pub kind: ItemKind,
    /// Short display name.
    pub name: String,
    /// Descriptor version; bumped on incompatible schema changes.
    pub version: u32,
    /// Purpose.
    pub summary: String,
    /// JSON Schema for request parameters.
    pub request_schema: Value,
    /// JSON Schema for the result value.
    pub result_schema: Value,
    /// Side effects.
    pub effect: Effect,
    /// Supported platforms; empty means every platform.
    pub platforms: Vec<Platform>,
    /// Client projections that expose this item.
    pub transports: Vec<Transport>,
    /// Deprecated method names that resolve to this ID.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// Daemon features required to serve it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<Requirement>,
    /// Entry kinds this item applies to; empty means not kind-specific.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub applies_to: Vec<String>,
    /// Configuration subtree that controls this item.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,
    /// `ctl` subcommand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ctl: Option<CtlBinding>,
    /// MCP resource URI served by this action, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_resource: Option<String>,
    /// Whether the operation streams events after its first reply.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub streaming: bool,
    /// Execution traits such as `network` or `pins_value`; `safe_preview` marks
    /// providers that dry-run may call.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<&'static str>,
    /// Modifier requirements and effects, for modifier descriptors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modifier: Option<ModifierSpec>,
    /// Declarative manifest, for pack descriptors that have one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack: Option<&'static PackManifest>,
    /// Execution route.
    #[serde(skip)]
    pub route: Route,
}

impl Descriptor {
    fn new(kind: ItemKind, id: &str, summary: &str) -> Self {
        Self {
            id: id.to_owned(),
            kind,
            name: id.rsplit('.').next().unwrap_or(id).to_owned(),
            version: 1,
            summary: summary.to_owned(),
            request_schema: object(&json!({}), &[]),
            result_schema: json!({"type": "object"}),
            effect: Effect::ReadOnly,
            platforms: Vec::new(),
            transports: Vec::new(),
            aliases: Vec::new(),
            requires: Vec::new(),
            applies_to: Vec::new(),
            config_path: None,
            ctl: None,
            mcp_resource: None,
            streaming: false,
            capabilities: Vec::new(),
            modifier: None,
            pack: None,
            route: Route::None,
        }
    }

    fn action(id: &str, summary: &str) -> Self {
        let mut descriptor = Self::new(ItemKind::Action, id, summary);
        descriptor.route = Route::Api;
        descriptor.transports = Transport::API.to_vec();
        descriptor
    }

    fn request(mut self, schema: Value) -> Self {
        self.request_schema = schema;
        self
    }

    fn result(mut self, schema: Value) -> Self {
        self.result_schema = schema;
        self
    }

    fn effect(mut self, effect: Effect) -> Self {
        self.effect = effect;
        self
    }

    fn transports(mut self, transports: &[Transport]) -> Self {
        self.transports = transports.to_vec();
        self
    }

    fn platforms(mut self, platforms: &[Platform]) -> Self {
        self.platforms = platforms.to_vec();
        self
    }

    fn ctl(mut self, name: &'static str, args: CtlArgs) -> Self {
        self.ctl = Some(CtlBinding { name, args });
        self
    }

    fn route(mut self, route: Route) -> Self {
        self.route = route;
        self
    }

    fn aliases(mut self, aliases: &[&str]) -> Self {
        self.aliases = aliases.iter().map(|alias| (*alias).to_owned()).collect();
        self
    }

    /// Whether the descriptor can run on `platform`.
    #[must_use]
    pub fn supports(&self, platform: Platform) -> bool {
        self.platforms.is_empty() || self.platforms.contains(&platform)
    }

    /// MCP tool name generated from the stable ID.
    #[must_use]
    pub fn mcp_tool_name(&self) -> String {
        self.id.replace('.', "_")
    }

    /// Compact listing form.
    #[must_use]
    pub fn summary_value(&self) -> Value {
        json!({
            "id": self.id,
            "kind": self.kind,
            "name": self.name,
            "version": self.version,
            "summary": self.summary,
            "effect": self.effect,
        })
    }
}

/// Transport and platform state used for capability discovery and dispatch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent transport switches mirror configuration flags"
)]
pub struct ServiceContext {
    /// Platform the daemon runs on.
    pub platform: Platform,
    /// Whether the loopback HTTP listener is enabled.
    pub http: bool,
    /// Whether MCP transports are enabled.
    pub mcp: bool,
    /// Whether MCP may run state-changing operations.
    pub mcp_write: bool,
    /// Whether the daemon keeps a sequenced event log.
    pub event_stream: bool,
}

impl ServiceContext {
    /// Build a context from configuration.
    #[must_use]
    pub const fn from_config(config: &Config, platform: Platform, event_stream: bool) -> Self {
        Self {
            platform,
            http: config.api.http.enabled,
            mcp: config.mcp.enabled,
            mcp_write: config.mcp.allow_write,
            event_stream,
        }
    }

    /// Why a transport is disabled, or `None` when enabled.
    #[must_use]
    pub const fn transport_disabled(&self, transport: Transport) -> Option<&'static str> {
        match transport {
            Transport::Socket | Transport::Ctl => None,
            Transport::Http if !self.http => Some("api.http.enabled is false"),
            Transport::Mcp if !self.mcp => Some("mcp.enabled is false"),
            Transport::Http | Transport::Mcp => None,
        }
    }

    /// Why an operation is unavailable regardless of transport, if it is.
    #[must_use]
    pub fn operation_unavailable(&self, descriptor: &Descriptor) -> Option<String> {
        if !descriptor.supports(self.platform) {
            let names: Vec<&str> = descriptor.platforms.iter().map(|p| p.as_str()).collect();
            return Some(format!(
                "not supported on {}; requires {}",
                self.platform.as_str(),
                names.join(" or ")
            ));
        }
        if descriptor.requires.contains(&Requirement::EventStream) && !self.event_stream {
            return Some("this daemon does not keep a sequenced event log".to_owned());
        }
        if descriptor.route == Route::None {
            return Some("not directly runnable".to_owned());
        }
        None
    }

    /// Why an operation is unavailable through `transport`, if it is.
    #[must_use]
    pub fn unavailable_via(&self, descriptor: &Descriptor, transport: Transport) -> Option<String> {
        if let Some(reason) = self.operation_unavailable(descriptor) {
            return Some(reason);
        }
        if !descriptor.transports.contains(&transport) {
            return Some(format!("not exposed over {}", transport.as_str()));
        }
        if let Some(reason) = self.transport_disabled(transport) {
            return Some(reason.to_owned());
        }
        if transport == Transport::Mcp && descriptor.effect.writes() && !self.mcp_write {
            return Some("mcp.allow_write is false".to_owned());
        }
        None
    }
}

/// The canonical registry.
#[derive(Clone, Debug)]
pub struct Registry {
    items: Vec<Descriptor>,
}

/// Built-in transform names accepted by `transform.apply` and pipelines.
pub const BUILTIN_TRANSFORMS: &[(&str, &str)] = &[
    ("lowercase", "Lowercase text."),
    ("uppercase", "Uppercase text."),
    ("title", "Title-case words."),
    ("trim", "Trim surrounding whitespace."),
    (
        "collapse_whitespace",
        "Collapse runs of whitespace to one space.",
    ),
    (
        "strip_formatting",
        "Remove markup and formatting characters.",
    ),
    ("url_clean", "Remove URL tracking parameters."),
    ("json_pretty", "Pretty-print JSON."),
    ("json_minify", "Minify JSON."),
    ("base64_encode", "Encode text as base64."),
    ("base64_decode", "Decode base64 text."),
    ("sort_lines", "Sort lines."),
    ("dedupe_lines", "Remove duplicate lines."),
    (
        "code.format",
        "Pretty-print JSON or normalize code indentation and trailing whitespace.",
    ),
    ("url.add_https", "Add https:// to schemeless URLs."),
    (
        "cleanup.smart_quotes",
        "Normalize quotes to the configured convention when pairs are unambiguous.",
    ),
    (
        "cleanup.trailing_whitespace",
        "Remove trailing horizontal whitespace, keeping blank lines and Markdown breaks.",
    ),
    (
        "cleanup.url_scheme",
        "Add https:// to a confidently recognized bare URL.",
    ),
    (
        "cleanup.tracking_params",
        "Strip known tracking parameters, keeping other parameters and fragments.",
    ),
    (
        "cleanup.pdf_unwrap",
        "Unwrap PDF lines when layout shows a wrapped sentence.",
    ),
    (
        "cleanup.dehyphenate",
        "Join words split across line breaks when the join is unambiguous.",
    ),
    (
        "cleanup.nbsp",
        "Normalize non-breaking spaces in configured contexts.",
    ),
    (
        "finance.number_format",
        "Format a plain number with configured decimals, grouping, and currency symbol.",
    ),
];

const PACKS: &[(&str, &str, &[&str])] = &[
    (
        "pdf_unlock",
        "Remove PDF open passwords and permission restrictions.",
        &["file"],
    ),
    (
        "strip_image_metadata",
        "Strip image metadata by re-encoding.",
        &["image"],
    ),
    (
        "image_convert",
        "Resize or convert copied images.",
        &["image"],
    ),
    (
        "color_convert",
        "Convert color text or extract image palettes.",
        &["text", "image"],
    ),
    (
        "url_clean",
        "Remove URL tracking parameters on copy.",
        &["text"],
    ),
    (
        "redact_secrets",
        "Redact API keys and token assignments on copy.",
        &["text"],
    ),
];

impl Registry {
    /// Shared built-in registry.
    #[must_use]
    pub fn builtin() -> &'static Self {
        static REGISTRY: OnceLock<Registry> = OnceLock::new();
        REGISTRY.get_or_init(Self::build)
    }

    /// All descriptors in listing order.
    #[must_use]
    pub fn items(&self) -> &[Descriptor] {
        &self.items
    }

    /// Descriptor by exact stable ID.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Descriptor> {
        self.items.iter().find(|item| item.id == id)
    }

    /// Action by stable ID or deprecated alias.
    #[must_use]
    pub fn resolve(&self, method: &str) -> Option<&Descriptor> {
        self.items.iter().find(|item| {
            item.kind == ItemKind::Action
                && (item.id == method || item.aliases.iter().any(|alias| alias == method))
        })
    }

    /// Action bound to a `ctl` subcommand.
    #[must_use]
    pub fn ctl_binding(&self, name: &str) -> Option<&Descriptor> {
        self.items
            .iter()
            .find(|item| item.ctl.is_some_and(|binding| binding.name == name))
    }

    /// Action whose generated MCP tool name is `name`.
    #[must_use]
    pub fn mcp_tool(&self, name: &str) -> Option<&Descriptor> {
        self.items.iter().find(|item| {
            item.kind == ItemKind::Action
                && item.transports.contains(&Transport::Mcp)
                && item.mcp_tool_name() == name
        })
    }

    /// Action serving the MCP resource `uri`.
    #[must_use]
    pub fn mcp_resource(&self, uri: &str) -> Option<&Descriptor> {
        self.items
            .iter()
            .find(|item| item.mcp_resource.as_deref() == Some(uri))
    }

    /// Serve `registry.list`.
    pub fn list(&self, params: &Value) -> Result<Value, ApiError> {
        let kind = params["kind"].as_str();
        let limit = params["limit"]
            .as_u64()
            .and_then(|limit| usize::try_from(limit).ok())
            .unwrap_or(DEFAULT_LIST_LIMIT)
            .max(1);
        let offset = match params["cursor"].as_str() {
            None => 0,
            Some(cursor) => cursor
                .strip_prefix(LIST_CURSOR_PREFIX)
                .and_then(|offset| offset.parse::<usize>().ok())
                .ok_or_else(|| ApiError::new(ErrorCode::InvalidCursor, "cursor is malformed"))?,
        };
        let matching: Vec<&Descriptor> = self
            .items
            .iter()
            .filter(|item| kind.is_none_or(|kind| item.kind.as_str() == kind))
            .collect();
        if offset > matching.len() {
            return Err(ApiError::new(
                ErrorCode::InvalidCursor,
                "cursor is past the end",
            ));
        }
        let page: Vec<Value> = matching
            .iter()
            .skip(offset)
            .take(limit)
            .map(|item| item.summary_value())
            .collect();
        let next = offset + page.len();
        Ok(json!({
            "registry_version": REGISTRY_VERSION,
            "items": page,
            "cursor": (next < matching.len()).then(|| format!("{LIST_CURSOR_PREFIX}{next}")),
        }))
    }

    /// Serve `registry.describe`.
    pub fn describe(&self, params: &Value) -> Result<Value, ApiError> {
        let descriptor = self.lookup(params)?;
        serde_json::to_value(descriptor)
            .map_err(|error| ApiError::new(ErrorCode::ActionFailed, error.to_string()))
    }

    /// Serve `registry.schema`.
    pub fn schema(&self, params: &Value) -> Result<Value, ApiError> {
        let descriptor = self.lookup(params)?;
        Ok(json!({
            "id": descriptor.id,
            "version": descriptor.version,
            "registry_version": REGISTRY_VERSION,
            "request": descriptor.request_schema,
            "result": descriptor.result_schema,
        }))
    }

    fn lookup(&self, params: &Value) -> Result<&Descriptor, ApiError> {
        let id = params["id"].as_str().unwrap_or_default();
        self.get(id)
            .or_else(|| self.resolve(id))
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, format!("no registered item {id}")))
    }

    /// Capability report for `context`.
    #[must_use]
    pub fn capabilities(&self, context: &ServiceContext) -> Value {
        let transports: Vec<Value> = Transport::ALL
            .iter()
            .map(|transport| {
                let reason = context.transport_disabled(*transport);
                json!({"id": transport, "enabled": reason.is_none(), "reason": reason})
            })
            .collect();
        let operations: Vec<Value> = self
            .items
            .iter()
            .filter(|item| item.kind == ItemKind::Action)
            .map(|item| {
                let reason = context.operation_unavailable(item);
                let via: Vec<Value> = item
                    .transports
                    .iter()
                    .map(|transport| {
                        let reason = context.unavailable_via(item, *transport);
                        json!({"id": transport, "enabled": reason.is_none(), "reason": reason})
                    })
                    .collect();
                let mut permissions = Vec::new();
                if item.effect.writes() && item.transports.contains(&Transport::Mcp) {
                    permissions.push("mcp.allow_write");
                }
                json!({
                    "id": item.id,
                    "available": reason.is_none(),
                    "reason": reason,
                    "writable": item.effect.writes(),
                    "platforms": item.platforms,
                    "transports": via,
                    "permissions": permissions,
                })
            })
            .collect();
        let counts: Map<String, Value> = ItemKind::ALL
            .iter()
            .map(|kind| {
                let count = self.items.iter().filter(|item| item.kind == *kind).count();
                (kind.as_str().to_owned(), json!(count))
            })
            .collect();
        json!({
            "registry_version": REGISTRY_VERSION,
            "api_version": crate::api::API_VERSION,
            "platform": context.platform,
            "transports": transports,
            "versions": versions(),
            "compatibility": compatibility(self),
            "features": {
                "event_stream": context.event_stream,
                "mcp_write": context.mcp && context.mcp_write,
                "live_modifiers": modifiers::live_support(context.platform),
            },
            "items": counts,
            "operations": operations,
        })
    }

    /// Validate request parameters against an action's request schema.
    pub fn validate_params(&self, descriptor: &Descriptor, params: &Value) -> Result<(), ApiError> {
        let errors = schema::validate(&descriptor.request_schema, params, "params");
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ApiError::new(
                ErrorCode::InvalidParams,
                format!("invalid parameters for {}", descriptor.id),
            )
            .with_fields(errors))
        }
    }

    /// Validate a configuration document against the generated schema.
    pub fn validate_config(&self, config: &Value) -> Result<(), ApiError> {
        let mut errors = schema::validate(config_schema(), config, "");
        let custom: Vec<&str> = config["transforms"]["custom"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item["name"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        for pipeline in ["copy_pipeline", "paste_pipeline"] {
            let Some(names) = config["transforms"][pipeline].as_array() else {
                continue;
            };
            for (index, name) in names.iter().enumerate() {
                let Some(name) = name.as_str() else {
                    continue;
                };
                let canonical = name.to_ascii_lowercase().replace('-', "_");
                let known = self.get(&format!("transform.{canonical}")).is_some()
                    || matches!(canonical.as_str(), "lower" | "upper")
                    || custom.contains(&name);
                if !known {
                    errors.push(FieldError {
                        path: format!("transforms.{pipeline}[{index}]"),
                        code: "unknown_reference".to_owned(),
                        message: format!("{name} is not a registered or custom transform"),
                    });
                }
            }
        }
        if errors.is_empty() {
            errors.extend(crate::packs::semantic_errors(
                BUILTIN_PACKS,
                self,
                config,
                None,
            ));
        }
        if errors.is_empty() {
            match serde_json::from_value::<Config>(config.clone()) {
                Ok(typed) => {
                    let (chord, path) = modifiers::activation_chord(&typed, Platform::current());
                    errors.extend(modifiers::validate_config(
                        &typed,
                        &chord,
                        path,
                        &InputCapabilities::portable(),
                        self,
                    ));
                }
                Err(error) => errors.push(FieldError {
                    path: String::new(),
                    code: schema::INVALID_TYPE.to_owned(),
                    message: error.to_string(),
                }),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(
                ApiError::new(ErrorCode::InvalidConfig, "configuration is invalid")
                    .with_fields(errors),
            )
        }
    }

    fn build() -> Self {
        let mut items = actions();
        items.extend(control_actions());
        let provider = BuiltinProvider;
        let mut builtin = Descriptor::new(
            ItemKind::Provider,
            &format!("provider.{}", provider.id()),
            "Built-in text classifiers and trusted source context claims.",
        )
        .request(object(
            &json!({
                "text": {"type": "string"},
                "source_app": {"type": ["string", "null"]},
                "source_platform": {"type": ["string", "null"]},
            }),
            &["text"],
        ))
        .result(object(
            &json!({
                "claims": {"type": "array", "items": {"type": "object"}},
                "diagnostics": {"type": "array", "items": {"type": "object"}},
            }),
            &["claims", "diagnostics"],
        ));
        builtin.version = provider.version().parse().unwrap_or(1);
        builtin.applies_to = vec!["text".to_owned()];
        builtin.config_path = Some("hooks".to_owned());
        items.push(builtin);
        let mut external = Descriptor::new(
            ItemKind::Provider,
            "provider.external",
            "Configured external hook provider with timeout and size bounds.",
        );
        external.config_path = Some("hooks.rules".to_owned());
        items.push(external);
        for (name, summary) in BUILTIN_TRANSFORMS {
            let mut transform =
                Descriptor::new(ItemKind::Transform, &format!("transform.{name}"), summary)
                    .request(object(&json!({"text": {"type": "string"}}), &["text"]))
                    .result(object(&json!({"text": {"type": "string"}}), &["text"]));
            transform.applies_to = vec!["text".to_owned()];
            transform.config_path = Some("transforms".to_owned());
            items.push(transform);
        }
        let mut custom = Descriptor::new(
            ItemKind::Transform,
            "transform.custom",
            "Configured executable transform using JSON stdin/stdout.",
        );
        custom.config_path = Some("transforms.custom".to_owned());
        items.push(custom);
        for manifest in BUILTIN_PACKS {
            let mut pack =
                Descriptor::new(ItemKind::Pack, &manifest.registry_id(), manifest.summary);
            pack.name = manifest.title.to_owned();
            pack.version = manifest.version;
            pack.applies_to = vec!["text".to_owned()];
            pack.config_path = Some(format!("packs.{}", manifest.id));
            pack.request_schema = manifest.config_schema();
            if manifest.network {
                pack.capabilities = vec!["network"];
            }
            pack.pack = Some(manifest);
            items.push(pack);
        }
        for (id, summary) in [
            (
                "provider.law.citation",
                "Law pack: case name range, reporter, court, and year for one recognized citation.",
            ),
            (
                "provider.finance.ticker",
                "Finance pack: ticker symbol with explicit exchange ambiguity.",
            ),
        ] {
            let mut provider = Descriptor::new(ItemKind::Provider, id, summary)
                .request(object(&json!({"text": {"type": "string"}}), &["text"]))
                .result(object(
                    &json!({
                        "claims": {"type": "array", "items": {"type": "object"}},
                        "diagnostics": {"type": "array", "items": {"type": "object"}},
                    }),
                    &["claims", "diagnostics"],
                ));
            provider.applies_to = vec!["text".to_owned()];
            provider.capabilities = vec!["safe_preview"];
            provider.config_path = Some(format!(
                "packs.{}",
                id.trim_start_matches("provider.")
                    .split('.')
                    .next()
                    .unwrap_or("")
            ));
            items.push(provider);
        }
        for (name, summary, kinds) in PACKS {
            let mut pack = Descriptor::new(ItemKind::Pack, &format!("pack.{name}"), summary);
            pack.applies_to = kinds.iter().map(|kind| (*kind).to_owned()).collect();
            pack.config_path = Some(format!("plugins.{name}"));
            items.push(pack);
        }
        let mut quote = Descriptor::new(
            ItemKind::Provider,
            "provider.finance.quote",
            "External quote resolver contract; network-capable, opt-in, and never called by dry-run.",
        )
        .request(object(&json!({"symbol": {"type": "string"}}), &["symbol"]))
        .result(object(
            &json!({
                "value": {"type": "object"},
                "source": {"type": "string"},
                "observed_at_ms": {"type": "integer"},
            }),
            &["value", "source", "observed_at_ms"],
        ));
        quote.applies_to = vec!["text".to_owned()];
        quote.capabilities = vec!["network", "pins_value"];
        items.push(quote);
        for spec in BUILTIN_MODIFIERS {
            let mut modifier = Descriptor::new(
                ItemKind::Modifier,
                &format!("modifier.{}", spec.id),
                spec.summary,
            );
            modifier.name = spec.label.to_owned();
            modifier.version = spec.version;
            modifier.applies_to = spec.kinds.iter().map(|kind| (*kind).to_owned()).collect();
            modifier.config_path = Some("modifiers.items".to_owned());
            modifier.modifier = Some(*spec);
            items.push(modifier);
        }
        for (name, summary) in modifiers::BUILTIN_RENDERERS {
            let mut renderer =
                Descriptor::new(ItemKind::Renderer, &format!("renderer.{name}"), summary)
                    .request(object(&json!({"text": {"type": "string"}}), &["text"]))
                    .result(object(
                        &json!({"formats": {"type": "array", "items": {"type": "object"}}}),
                        &["formats"],
                    ));
            renderer.applies_to = vec!["text".to_owned()];
            items.push(renderer);
        }
        for (kind, summary) in [
            ("text", "Plain text preview and text clipboard formats."),
            (
                "image",
                "Image thumbnail preview and image clipboard formats.",
            ),
            ("file", "File list preview and URI clipboard formats."),
        ] {
            let mut renderer =
                Descriptor::new(ItemKind::Renderer, &format!("renderer.{kind}"), summary);
            renderer.applies_to = vec![kind.to_owned()];
            items.push(renderer);
        }
        Self { items }
    }
}

/// Version of every wire format the daemon speaks.
#[must_use]
pub fn versions() -> Value {
    json!({
        "api": crate::api::API_VERSION,
        "registry": REGISTRY_VERSION,
        "config": crate::config::CONFIG_VERSION,
        "event": 1,
        "paste_record": crate::paste::PASTE_RECORD_VERSION,
        "plan_token": modifiers::PLAN_TOKEN_PREFIX.trim_end_matches('.'),
    })
}

/// Release through which deprecated names and legacy envelopes keep working.
pub const COMPATIBILITY_WINDOW: &str = "API version 1";

/// Legacy surfaces kept through adapters, with their canonical replacements.
fn compatibility(registry: &Registry) -> Value {
    let aliases: Vec<Value> = registry
        .items
        .iter()
        .flat_map(|item| {
            item.aliases
                .iter()
                .map(move |alias| json!({"alias": alias, "canonical": item.id}))
        })
        .collect();
    json!({
        "window": COMPATIBILITY_WINDOW,
        "method_aliases": aliases,
        "transform_aliases": [{"alias": "base64", "canonical": "base64_encode"}],
        "control_envelope": "legacy {\"action\", \"payload\"} requests without version",
        "hook_protocol": 1,
        "config_migration": {"from": 1, "to": crate::config::CONFIG_VERSION},
    })
}

fn object(properties: &Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn entry_schema() -> Value {
    json!({
        "type": "object",
        "required": ["id", "revision", "text", "captured_at_ms", "favorite"],
        "properties": {
            "id": {"type": "string"},
            "revision": {"type": "integer", "minimum": 1},
            "metadata": {"type": "object"},
            "text": {"type": "string"},
            "captured_at_ms": {"type": "integer"},
            "favorite": {"type": "boolean"},
            "image": {"type": "object"},
            "file": {"type": "object"},
            "representations": {"type": "array"},
        },
    })
}

fn entry_id_schema() -> Value {
    json!({"type": "string", "minLength": 1, "description": "Stable entry ID; used instead of index when given."})
}

fn modifiers_schema() -> Value {
    json!({
        "type": "array",
        "items": {"type": "string"},
        "description": "Modifier IDs to apply, such as code.pretty.",
    })
}

fn entry_summary_schema() -> Value {
    json!({
        "type": "object",
        "required": ["index", "id", "revision", "kind", "bytes"],
        "properties": {
            "index": {"type": "integer"},
            "id": {"type": "string"},
            "revision": {"type": "integer"},
            "kind": {"type": "string"},
            "subtype": {"type": ["string", "null"]},
            "favorite": {"type": "boolean"},
            "captured_at_ms": {"type": "integer"},
            "bytes": {"type": "integer"},
            "lines": {"type": "integer"},
            "representations": {"type": "array", "items": {"type": "string"}},
        },
    })
}

fn paste_record_schema() -> Value {
    json!({
        "type": "object",
        "required": [
            "record_version", "plan_token", "entry_id", "revision", "metadata", "config_digest",
            "modifiers", "steps", "external_values", "formats", "base", "diagnostics",
        ],
    })
}

fn index_schema() -> Value {
    json!({"type": "integer", "minimum": 0, "description": "Zero-based index in newest-first history."})
}

fn limit_schema() -> Value {
    json!({"type": "integer", "minimum": 0, "maximum": 500, "description": "Maximum entries to return."})
}

fn entries_result() -> Value {
    object(
        &json!({"entries": {"type": "array", "items": entry_schema()}}),
        &["entries"],
    )
}

#[expect(
    clippy::too_many_lines,
    reason = "one builder per registered API action"
)]
fn actions() -> Vec<Descriptor> {
    let kinds: Vec<&str> = ItemKind::ALL.iter().map(|kind| kind.as_str()).collect();
    let transform_names: Vec<&str> = BUILTIN_TRANSFORMS
        .iter()
        .map(|(name, _)| *name)
        .chain(["base64"])
        .collect();
    let id_param = object(
        &json!({"id": {"type": "string", "minLength": 1, "description": "Stable registry ID."}}),
        &["id"],
    );
    let field_errors = json!({"type": "array", "items": {"type": "object"}});
    vec![
        Descriptor::action("history.list", "List recent clipboard history entries, newest first.")
            .request(object(
                &json!({"limit": limit_schema(), "favorites_only": {"type": "boolean"}}),
                &[],
            ))
            .result(entries_result())
            .ctl("history", CtlArgs::Limit),
        Descriptor::action("history.search", "Search clipboard history text, case-insensitively.")
            .request(object(
                &json!({"query": {"type": "string"}, "limit": limit_schema()}),
                &["query"],
            ))
            .result(entries_result())
            .ctl("search", CtlArgs::Query),
        Descriptor::action("history.get", "Read one history entry and its image payload.")
            .request(object(&json!({"index": index_schema()}), &["index"]))
            .result(object(
                &json!({"entry": entry_schema(), "image_base64": {"type": ["string", "null"]}}),
                &["entry"],
            ))
            .ctl("get", CtlArgs::Index),
        Descriptor::action("history.delete", "Remove one history entry.")
            .request(object(&json!({"index": index_schema()}), &["index"]))
            .result(object(&json!({"deleted": {"type": "boolean"}}), &["deleted"]))
            .effect(Effect::WritesHistory)
            .ctl("remove", CtlArgs::Index),
        Descriptor::action(
            "history.favorite",
            "Set or toggle favorite state for one history entry.",
        )
        .request(object(
            &json!({"index": index_schema(), "favorite": {"type": "boolean"}}),
            &["index"],
        ))
        .result(object(
            &json!({"updated": {"type": "boolean"}, "favorite": {"type": "boolean"}}),
            &["updated", "favorite"],
        ))
        .effect(Effect::WritesHistory)
        .ctl("favorite", CtlArgs::Index),
        Descriptor::action("history.clear", "Clear clipboard history.")
            .result(object(&json!({"cleared": {"type": "boolean"}}), &["cleared"]))
            .effect(Effect::WritesHistory)
            .transports(Transport::LOCAL)
            .ctl("clear", CtlArgs::None),
        Descriptor::action("stats.get", "Usage statistics and history totals.")
            .aliases(&["history.stats"])
            .ctl("stats", CtlArgs::None),
        Descriptor::action("stats.reset", "Reset usage statistics.")
            .result(object(&json!({"reset": {"type": "boolean"}}), &["reset"]))
            .effect(Effect::WritesHistory)
            .platforms(&[Platform::Linux])
            .transports(Transport::LOCAL),
        Descriptor::action("clipboard.get", "Read the newest clipboard history entry.")
            .result(object(
                &json!({"entry": {"type": ["object", "null"], "properties": entry_schema()["properties"]}}),
                &["entry"],
            )),
        Descriptor::action("clipboard.set", "Set clipboard text and add it to history.")
            .aliases(&["copy"])
            .request(object(&json!({"text": {"type": "string"}}), &["text"]))
            .result(object(&json!({"copied": {"type": "boolean"}}), &["copied"]))
            .effect(Effect::WritesClipboard)
            .ctl("copy", CtlArgs::StdinText),
        Descriptor::action("paste.entry", "Paste a history entry into the foreground application.")
            .aliases(&["paste"])
            .request(object(&json!({"index": index_schema()}), &["index"]))
            .effect(Effect::Paste)
            .ctl("paste-entry", CtlArgs::Index),
        Descriptor::action(
            "transform.apply",
            "Transform a history entry and copy the result to the clipboard.",
        )
        .request(object(
            &json!({
                "index": index_schema(),
                "transform": {"type": "string", "enum": transform_names},
            }),
            &["index", "transform"],
        ))
        .result(object(
            &json!({"copied": {"type": "boolean"}, "transform": {"type": "string"}}),
            &["copied", "transform"],
        ))
        .effect(Effect::WritesClipboard)
        .route(Route::Local(LocalOp::TransformApply)),
        Descriptor::action(
            "paste.dry_run",
            "Preview a paste plan for an entry and modifiers without writing history or the clipboard.",
        )
        .request(object(
            &json!({
                "index": index_schema(),
                "id": entry_id_schema(),
                "modifiers": modifiers_schema(),
            }),
            &[],
        ))
        .result(object(
            &json!({
                "token": {"type": "string"},
                "entry_id": {"type": "string"},
                "revision": {"type": "integer"},
                "modifiers": {"type": "array", "items": {"type": "string"}},
                "steps": {"type": "array", "items": {"type": "object"}},
                "text": {"type": "string"},
                "formats": {"type": "array", "items": {"type": "object"}},
                "external_values": {"type": "array", "items": {"type": "object"}},
                "diagnostics": {"type": "array", "items": {"type": "object"}},
                "simulated": {"type": "boolean"},
                "blocked": {"type": "boolean"},
            }),
            &["token", "entry_id", "revision", "modifiers", "steps", "text", "formats"],
        ))
        .route(Route::Local(LocalOp::PasteDryRun))
        .ctl("dry-run", CtlArgs::Index),
        Descriptor::action(
            "state.summary",
            "Low-token state: newest entry IDs, revisions, kinds, event cursor, bezel selection, last paste.",
        )
        .request(object(
            &json!({"limit": {"type": "integer", "minimum": 0, "maximum": 50, "description": "Entries to summarize (default 5)."}}),
            &[],
        ))
        .result(object(
            &json!({
                "entries": {"type": "array", "items": entry_summary_schema()},
                "cursor": {"type": ["string", "null"]},
                "bezel": {"type": ["object", "null"]},
                "last_paste": {"type": ["object", "null"]},
            }),
            &["entries", "cursor"],
        ))
        .route(Route::Local(LocalOp::StateSummary))
        .ctl("state", CtlArgs::Limit),
        Descriptor::action(
            "entry.describe",
            "Classification, metadata with provenance, and modifier availability for one entry; text only on request.",
        )
        .request(object(
            &json!({
                "index": index_schema(),
                "id": entry_id_schema(),
                "include_text": {"type": "boolean", "description": "Include the text payload (default false)."},
            }),
            &[],
        ))
        .result({
            let mut schema = entry_summary_schema();
            schema["required"] = json!(["index", "id", "revision", "kind", "metadata", "modifiers"]);
            schema["properties"]["classification"] = json!({"type": ["object", "null"]});
            schema["properties"]["metadata"] = json!({"type": "object", "required": ["digest", "claims", "diagnostics"]});
            schema["properties"]["modifiers"] = json!({"type": "object", "required": ["available", "unavailable"]});
            schema["properties"]["text"] = json!({"type": "string"});
            schema
        })
        .route(Route::Local(LocalOp::EntryDescribe))
        .ctl("describe-entry", CtlArgs::Index),
        Descriptor::action(
            "paste.commit",
            "Commit a reviewed paste.dry_run plan: rejects a stale token, writes the plan text to the clipboard, and stores a paste record.",
        )
        .request(object(
            &json!({
                "index": index_schema(),
                "id": entry_id_schema(),
                "token": {"type": "string", "minLength": 1, "description": "Token of the reviewed paste.dry_run plan."},
                "modifiers": modifiers_schema(),
            }),
            &["token"],
        ))
        .result(object(
            &json!({
                "committed": {"type": "boolean"},
                "copied": {"type": "boolean"},
                "record_id": {"type": ["string", "null"]},
                "record": paste_record_schema(),
            }),
            &["committed", "copied", "record"],
        ))
        .effect(Effect::WritesClipboard)
        .route(Route::Local(LocalOp::PasteCommit)),
        Descriptor::action(
            "paste.records",
            "Stored paste records, newest first, as compact payload-free summaries with a cursor.",
        )
        .request(object(
            &json!({
                "cursor": {"type": "string"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 200},
                "entry_id": {"type": "string"},
            }),
            &[],
        ))
        .result(object(
            &json!({
                "records": {"type": "array", "items": {"type": "object", "required": ["id", "entry_id", "revision", "plan_token"]}},
                "cursor": {"type": ["string", "null"]},
            }),
            &["records", "cursor"],
        ))
        .platforms(&[Platform::Linux, Platform::Macos, Platform::Windows])
        .ctl("paste-records", CtlArgs::Cursor),
        Descriptor::action("paste.record", "One stored paste record; the latest when id is omitted.")
            .request(object(&json!({"id": {"type": "string", "minLength": 1}}), &[]))
            .result(object(
                &json!({
                    "id": {"type": "string"},
                    "seq": {"type": "integer"},
                    "recorded_at_ms": {"type": "integer"},
                    "origin": {"type": "string", "enum": ["live", "api"]},
                    "record": paste_record_schema(),
                }),
                &["id", "seq", "recorded_at_ms", "origin", "record"],
            ))
            .platforms(&[Platform::Linux, Platform::Macos, Platform::Windows])
            .ctl("paste-record", CtlArgs::Id),
        Descriptor::action(
            "paste.replay",
            "Recompute a stored paste record with its external values pinned; reports the logical output and the recorded platform output separately.",
        )
        .request(object(&json!({"id": {"type": "string", "minLength": 1}}), &[]))
        .result(object(
            &json!({
                "record_id": {"type": "string"},
                "reproduced": {"type": "boolean"},
                "mismatches": {"type": "array", "items": {"type": "string"}},
                "plan_token": {"type": "string"},
                "base": {"type": "boolean"},
                "formats": {"type": "array", "items": {"type": "object", "required": ["mime", "bytes", "sha256"]}},
                "pinned": {"type": "array", "items": {"type": "object"}},
                "steps": {"type": "array", "items": {"type": "object"}},
                "platform": {"type": ["object", "null"]},
            }),
            &["record_id", "reproduced", "mismatches", "plan_token", "formats", "platform"],
        ))
        .platforms(&[Platform::Linux, Platform::Macos, Platform::Windows])
        .route(Route::Local(LocalOp::PasteReplay))
        .ctl("replay", CtlArgs::Id),
        Descriptor::action("mcp.resources.recent", "Recent entries for the MCP history resource.")
            .request(object(&json!({"limit": limit_schema()}), &[]))
            .result(entries_result())
            .transports(&[Transport::Socket, Transport::Mcp])
            .resource("flycut://history/recent"),
        {
            let mut subscribe = Descriptor::action(
                "events.subscribe",
                "Subscribe to the sequenced event stream, optionally resuming after a cursor.",
            )
            .request(object(&json!({"cursor": {"type": "string"}}), &[]))
            .result(object(
                &json!({"subscribed": {"type": "boolean"}, "cursor": {"type": "string"}}),
                &["subscribed"],
            ))
            .transports(&[Transport::Socket, Transport::Http]);
            subscribe.streaming = true;
            subscribe
        },
        {
            let mut since = Descriptor::action(
                "events.since",
                "Page through retained events after a cursor without duplicates or gaps.",
            )
            .request(object(
                &json!({
                    "cursor": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 1000},
                }),
                &[],
            ))
            .result(object(
                &json!({
                    "events": {"type": "array", "items": {
                        "type": "object",
                        "required": ["seq", "event_id", "cursor", "timestamp_ms", "event", "entry_id", "revision", "payload"],
                    }},
                    "cursor": {"type": "string"},
                    "more": {"type": "boolean"},
                }),
                &["events", "cursor", "more"],
            ))
            .ctl("events", CtlArgs::Cursor);
            since.requires = vec![Requirement::EventStream];
            since
        },
        Descriptor::action("registry.list", "List registered items with an opaque page cursor.")
            .request(object(
                &json!({
                    "kind": {"type": "string", "enum": kinds},
                    "cursor": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 500},
                }),
                &[],
            ))
            .result(object(
                &json!({
                    "registry_version": {"type": "integer"},
                    "items": {"type": "array", "items": {"type": "object", "required": ["id", "kind", "version"]}},
                    "cursor": {"type": ["string", "null"]},
                }),
                &["items", "cursor"],
            ))
            .route(Route::Local(LocalOp::List))
            .ctl("list", CtlArgs::Kind)
            .resource("flycut://registry"),
        Descriptor::action("registry.describe", "Describe one registered item.")
            .request(id_param.clone())
            .result(json!({"type": "object", "required": ["id", "kind", "version", "request_schema", "result_schema"]}))
            .route(Route::Local(LocalOp::Describe))
            .ctl("describe", CtlArgs::Id),
        Descriptor::action("registry.schema", "Request and result schemas for one registered item.")
            .request(id_param)
            .result(object(
                &json!({
                    "id": {"type": "string"},
                    "version": {"type": "integer"},
                    "request": {"type": "object"},
                    "result": {"type": "object"},
                }),
                &["id", "version", "request", "result"],
            ))
            .route(Route::Local(LocalOp::Schema))
            .ctl("schema", CtlArgs::Id),
        Descriptor::action(
            "capabilities",
            "Enabled transports, platform, operations, and required permissions.",
        )
        .result(json!({"type": "object", "required": ["platform", "transports", "operations"]}))
        .route(Route::Local(LocalOp::Capabilities))
        .ctl("capabilities", CtlArgs::None)
        .resource("flycut://capabilities"),
        Descriptor::action("packs.list", "Compact summaries of declarative plugin packs.")
            .request(object(&json!({"config": {"type": "object"}}), &[]))
            .result(object(
                &json!({
                    "format": {"type": "integer"},
                    "packs": {"type": "array", "items": {"type": "object", "required": ["id", "version", "enabled", "members"]}},
                }),
                &["format", "packs"],
            ))
            .route(Route::Local(LocalOp::PacksList))
            .ctl("packs", CtlArgs::None),
        Descriptor::action(
            "packs.describe",
            "A pack manifest with exact member IDs and versions, constraints, settings, and expansion.",
        )
        .request(object(
            &json!({"id": {"type": "string", "minLength": 1}, "config": {"type": "object"}}),
            &["id"],
        ))
        .result(json!({"type": "object", "required": ["id", "version", "members", "requires", "expansion"]}))
        .route(Route::Local(LocalOp::PacksDescribe))
        .ctl("pack", CtlArgs::Id),
        Descriptor::action(
            "packs.validate",
            "Report missing dependencies, invalid settings, and conflicts without enabling anything.",
        )
        .request(object(
            &json!({
                "config": {"type": "object"},
                "pack": {"type": "string", "description": "Validate as if this pack were also enabled."},
            }),
            &[],
        ))
        .result(object(
            &json!({
                "valid": {"type": "boolean"},
                "errors": field_errors.clone(),
                "expansion": {"type": ["array", "null"]},
            }),
            &["valid", "errors"],
        ))
        .route(Route::Local(LocalOp::PacksValidate))
        .ctl("pack-validate", CtlArgs::StdinConfig),
        Descriptor::action(
            "cleanup.preview",
            "Before/after preview of each cleanup repair over text, without writing anything.",
        )
        .request(object(
            &json!({
                "text": {"type": "string"},
                "ops": {"type": "array", "items": {"type": "string"}},
                "pack": {"type": "object", "description": "packs.cleanup settings to preview with."},
            }),
            &["text"],
        ))
        .result(object(
            &json!({
                "before": {"type": "string"},
                "after": {"type": "string"},
                "repairs": {"type": "array", "items": {
                    "type": "object",
                    "required": ["op", "version", "status", "before", "after"],
                }},
            }),
            &["before", "after", "repairs"],
        ))
        .route(Route::Local(LocalOp::CleanupPreview))
        .ctl("cleanup-preview", CtlArgs::StdinText),
        Descriptor::action("config.schema", "Versioned configuration schema.")
            .result(json!({"type": "object", "required": ["type", "properties"]}))
            .route(Route::Local(LocalOp::ConfigSchema))
            .ctl("config-schema", CtlArgs::None),
        Descriptor::action(
            "config.migrate",
            "Migrate a configuration document to the current config_version, deterministically.",
        )
        .request(object(&json!({"config": {"type": "object"}}), &["config"]))
        .result(object(
            &json!({
                "config": {"type": "object"},
                "from_version": {"type": "integer"},
                "to_version": {"type": "integer"},
                "changes": {"type": "array", "items": {"type": "object", "required": ["path", "code", "message"]}},
            }),
            &["config", "from_version", "to_version", "changes"],
        ))
        .route(Route::Local(LocalOp::ConfigMigrate))
        .ctl("config-migrate", CtlArgs::StdinConfig),
        Descriptor::action("config.validate", "Validate a configuration document.")
            .request(object(&json!({"config": {"type": "object"}}), &["config"]))
            .result(object(
                &json!({"valid": {"type": "boolean"}, "errors": field_errors}),
                &["valid"],
            ))
            .route(Route::Local(LocalOp::ConfigValidate))
            .ctl("config-validate", CtlArgs::StdinConfig),
    ]
}

impl Descriptor {
    fn resource(mut self, uri: &str) -> Self {
        self.mcp_resource = Some(uri.to_owned());
        self
    }
}

fn control_actions() -> Vec<Descriptor> {
    crate::action::ACTIONS
        .iter()
        .filter_map(|action| {
            let (id, effect) = match action.name {
                "history" | "favorite" | "clear" => return None,
                "capture" => ("history.capture", Effect::WritesHistory),
                "paste" => ("bezel.paste", Effect::Paste),
                name => (
                    match name {
                        "show" => "bezel.show",
                        "prev" => "bezel.prev",
                        "hide" => "bezel.hide",
                        "cancel" => "bezel.cancel",
                        "next" => "bezel.next",
                        "previous" => "bezel.previous",
                        "home" => "bezel.home",
                        "end" => "bezel.end",
                        "number" => "bezel.number",
                        "delete" => "bezel.delete",
                        "key" => "bezel.key",
                        _ => return None,
                    },
                    Effect::Bezel,
                ),
            };
            let args = if action.name == "capture" {
                CtlArgs::StdinText
            } else {
                CtlArgs::Legacy
            };
            let mut descriptor = Descriptor::new(ItemKind::Action, id, action.description)
                .effect(effect)
                .transports(&[Transport::Ctl])
                .route(Route::Control(action.name))
                .ctl(action.name, args);
            if action.name == "key" {
                descriptor.platforms = vec![Platform::Macos];
            }
            Some(descriptor)
        })
        .collect()
}

fn schema_from_value(value: &Value) -> Value {
    match value {
        Value::Null => json!({}),
        Value::Bool(_) => json!({"type": "boolean"}),
        Value::Number(number) if number.is_f64() => json!({"type": "number"}),
        Value::Number(_) => json!({"type": "integer"}),
        Value::String(_) => json!({"type": "string"}),
        Value::Array(items) => match items.first() {
            Some(first) => json!({"type": "array", "items": schema_from_value(first)}),
            None => json!({"type": "array"}),
        },
        Value::Object(object) => {
            let properties: Map<String, Value> = object
                .iter()
                .map(|(key, child)| (key.clone(), schema_from_value(child)))
                .collect();
            json!({"type": "object", "properties": properties, "additionalProperties": false})
        }
    }
}

pub(crate) fn key_schema(kind: Kind) -> Value {
    match kind {
        Kind::Bool => json!({ "type": "boolean" }),
        Kind::Int { min, max } => json!({ "type": "integer", "minimum": min, "maximum": max }),
        Kind::Text => json!({ "type": "string" }),
        Kind::Choice { variants } => json!({ "type": "string", "enum": variants }),
        Kind::List => json!({ "type": "array" }),
        Kind::Object => json!({ "type": "object" }),
        Kind::StringList => json!({ "type": "array", "items": { "type": "string" } }),
        Kind::Integer => json!({ "type": "integer" }),
        Kind::OptionalText => json!({ "type": ["string", "null"] }),
        Kind::OptionalBool => json!({ "type": ["boolean", "null"] }),
        Kind::OptionalInteger => json!({ "type": ["integer", "null"] }),
    }
}

/// Navigate to a schema node, creating missing intermediate objects.
fn node_mut<'a>(root: &'a mut Value, path: &str) -> Option<&'a mut Value> {
    let mut node = root;
    for part in path.split('.') {
        let (name, array) = part
            .strip_suffix("[]")
            .map_or((part, false), |name| (name, true));
        let properties = node
            .as_object_mut()?
            .entry("properties")
            .or_insert_with(|| json!({}));
        node = properties.as_object_mut()?.entry(name).or_insert_with(|| {
            if array {
                json!({"type": "array", "items": {"type": "object", "properties": {}}})
            } else {
                json!({"type": "object", "properties": {}})
            }
        });
        if array {
            node = node
                .as_object_mut()?
                .entry("items")
                .or_insert_with(|| json!({"type": "object", "properties": {}}));
        }
    }
    Some(node)
}

/// Configuration schema generated from typed defaults and documented keys.
///
/// The shape (and unknown-field detection) comes from serialized defaults;
/// documented keys add types, bounds, choices, defaults, and descriptions.
#[must_use]
pub fn config_schema() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        let defaults = serde_json::to_value(Config::default()).unwrap_or_default();
        let hook_rule = serde_json::to_value(HookRule::default()).unwrap_or_default();
        let custom = serde_json::to_value(CustomTransform::default()).unwrap_or_default();
        let slot = serde_json::to_value(ModifierSlotConfig::default()).unwrap_or_default();
        let item = serde_json::to_value(ModifierItemConfig::default()).unwrap_or_default();
        let external_provider =
            serde_json::to_value(crate::config::ExternalProviderConfig::default())
                .unwrap_or_default();
        let mut root = schema_from_value(&defaults);
        if let Some(rules) = node_mut(&mut root, "hooks.rules") {
            *rules = json!({"type": "array", "items": schema_from_value(&hook_rule)});
        }
        if let Some(items) = node_mut(&mut root, "transforms.custom") {
            *items = json!({"type": "array", "items": schema_from_value(&custom)});
        }
        if let Some(items) = node_mut(&mut root, "providers.external") {
            *items = json!({"type": "array", "items": schema_from_value(&external_provider)});
        }
        for (path, default) in [("modifiers.slots", &slot), ("modifiers.items", &item)] {
            if let Some(items) = node_mut(&mut root, path) {
                *items = json!({"type": "array", "items": schema_from_value(default)});
            }
        }
        for open in ["bezel.elements", "bezel.styles"] {
            if let Some(map) = node_mut(&mut root, open) {
                *map = json!({"type": "object", "additionalProperties": {"type": "object"}});
            }
        }
        for key in KEYS {
            let default = if let Some((list, tail)) = key.path.split_once("[].") {
                let item = match list {
                    "transforms.custom" => &custom,
                    "modifiers.slots" => &slot,
                    "modifiers.items" => &item,
                    "providers.external" => &external_provider,
                    _ => &hook_rule,
                };
                tail.split('.')
                    .fold(item, |value, part| &value[part])
                    .clone()
            } else {
                key.path
                    .split('.')
                    .fold(&defaults, |value, part| &value[part])
                    .clone()
            };
            let mut schema = key_schema(key.kind);
            schema["default"] = default;
            schema["description"] = json!(key.doc);
            if let Some(node) = node_mut(&mut root, key.path) {
                for structural in ["properties", "additionalProperties", "items"] {
                    if let (Some(existing), None) = (node.get(structural), schema.get(structural)) {
                        schema[structural] = existing.clone();
                    }
                }
                *node = schema;
            }
        }
        if let Some(packs) = node_mut(&mut root, "packs") {
            *packs = crate::packs::config_schema();
        }
        if let Some(object) = root.as_object_mut() {
            object.insert(
                "$schema".into(),
                json!("https://json-schema.org/draft/2020-12/schema"),
            );
            object.insert("title".into(), json!("flycut-rs configuration"));
            object.insert("x-registry-version".into(), json!(REGISTRY_VERSION));
            object.insert(
                "x-config-version".into(),
                json!(crate::config::CONFIG_VERSION),
            );
        }
        root
    })
}
