//! Declarative plugin packs: named, versioned bundles of registry references.
//!
//! A pack is not a second execution system. Its manifest lists the exact
//! provider, modifier, transform, and renderer IDs it enables, the versions it
//! was written against, dependency constraints, declared conflicts, suggested
//! modifier slots, external effects, and a settings schema. Introspection
//! (`packs.list`, `packs.describe`), the `packs` configuration schema, and the
//! settings window sections are all generated from these manifests.
//! Validation reports problems without enabling anything; enablement is an
//! explicit config edit. See `docs/design/plugin-packs.md`.

use crate::api::{ApiError, ErrorCode, FieldError};
use crate::config::{Config, Kind, ModifierItemConfig, PackConfig};
use crate::registry::{ItemKind, Registry};
use crate::schema;
use serde::{Serialize, Serializer};
use serde_json::{json, Map, Value};

/// Pack manifest format version reported by introspection.
pub const PACK_FORMAT_VERSION: u32 = 1;
/// Field code: a member or dependency is not registered, or a required setting is missing.
pub const MISSING_DEPENDENCY: &str = "missing_dependency";
/// Field code: a registered member has a different version than the manifest pins.
pub const VERSION_MISMATCH: &str = "version_mismatch";
/// Field code: two enabled packs declare a conflict or disagree on a default.
pub const PACK_CONFLICT: &str = "pack_conflict";
/// Field code: configuration uses a pack member that is turned off.
pub const DISABLED_MEMBER_REFERENCED: &str = "disabled_member_referenced";

/// One registry item enabled by a pack.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Member {
    /// Exact registry ID, such as `transform.cleanup.trailing_whitespace`.
    pub id: &'static str,
    /// Registry version the pack was written against.
    pub version: u32,
    /// Whether the item runs only through this pack. Shared items (for
    /// example the built-in classifier) stay usable when the pack is off.
    pub owned: bool,
}

/// A registry item the pack needs at a minimum version.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Dependency {
    /// Exact registry ID.
    pub id: &'static str,
    /// Minimum registry version.
    pub min_version: u32,
}

/// Slot suggested for a pack modifier when the pack is explicitly enabled.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct SlotDefault {
    /// Modifier ID without the `modifier.` prefix.
    pub modifier: &'static str,
    /// Slot ID from `modifiers.slots`.
    pub slot: &'static str,
}

/// One manifest-declared setting under `packs.<id>.settings`.
#[derive(Clone, Copy, Debug)]
pub struct Setting {
    /// Setting key.
    pub key: &'static str,
    /// Value kind, shared with the settings window.
    pub kind: Kind,
    /// Default as a JSON literal.
    pub default: &'static str,
    /// Human-readable purpose.
    pub doc: &'static str,
    /// Allowed list items for string-list settings; empty allows any string.
    pub items: &'static [&'static str],
}

/// A declarative pack manifest.
#[derive(Clone, Copy, Debug)]
pub struct PackManifest {
    /// Pack ID without the `pack.` prefix.
    pub id: &'static str,
    /// Pack version, bumped when membership or defaults change.
    pub version: u32,
    /// Display title.
    pub title: &'static str,
    /// Purpose.
    pub summary: &'static str,
    /// Whether the pack is on without an explicit `enabled` setting.
    pub default_enabled: bool,
    /// Registry items enabled by the pack.
    pub members: &'static [Member],
    /// Registry items the pack needs.
    pub requires: &'static [Dependency],
    /// Pack IDs that cannot be enabled together with this one.
    pub conflicts: &'static [&'static str],
    /// Suggested modifier slots, applied only when the pack is explicitly enabled.
    pub slot_defaults: &'static [SlotDefault],
    /// Whether any member may use the network.
    pub network: bool,
    /// External effects members may have.
    pub external_effects: &'static [&'static str],
    /// Permissions that must be granted in settings before such effects run.
    pub permissions: &'static [&'static str],
    /// Settings schema.
    pub settings: &'static [Setting],
}

const fn member(id: &'static str) -> Member {
    Member {
        id,
        version: 1,
        owned: false,
    }
}

const fn owned(id: &'static str) -> Member {
    Member {
        id,
        version: 1,
        owned: true,
    }
}

const fn requires(id: &'static str) -> Dependency {
    Dependency { id, min_version: 1 }
}

/// Built-in packs, in listing order.
pub const BUILTIN_PACKS: &[PackManifest] = &[
    PackManifest {
        id: "engineering",
        version: 1,
        title: "Engineering",
        summary: "Code and JSON detection, pretty-printing, and highlighted rich paste.",
        default_enabled: false,
        members: &[
            member("provider.builtin.classifier"),
            member("modifier.code.pretty"),
            member("modifier.code.highlight"),
            owned("modifier.json.pretty"),
            member("transform.code.format"),
            member("transform.json_pretty"),
            member("transform.json_minify"),
            member("renderer.code.highlight"),
        ],
        requires: &[requires("provider.builtin.classifier")],
        conflicts: &[],
        slot_defaults: &[
            SlotDefault { modifier: "code.pretty", slot: "format" },
            SlotDefault { modifier: "json.pretty", slot: "format" },
            SlotDefault { modifier: "code.highlight", slot: "format" },
        ],
        network: false,
        external_effects: &[],
        permissions: &[],
        settings: &[Setting {
            key: "formatters",
            kind: Kind::StringList,
            default: "[]",
            doc: "Language formatter adapters: names of enabled transforms.custom entries (explicit, bounded executables).",
            items: &[],
        }],
    },
    PackManifest {
        id: "law",
        version: 1,
        title: "Law",
        summary: "Legal citation metadata and Bluebook-style case-name italics scoped to recognized ranges.",
        default_enabled: false,
        members: &[
            member("provider.builtin.classifier"),
            owned("provider.law.citation"),
            member("modifier.citation.italicize"),
            member("renderer.citation.case_italic"),
        ],
        requires: &[requires("provider.builtin.classifier")],
        conflicts: &[],
        slot_defaults: &[SlotDefault { modifier: "citation.italicize", slot: "format" }],
        network: false,
        external_effects: &[],
        permissions: &[],
        settings: &[
            Setting {
                key: "style",
                kind: Kind::Choice { variants: &["bluebook"] },
                default: "\"bluebook\"",
                doc: "Citation style recorded on law.citation claims.",
                items: &[],
            },
            Setting {
                key: "jurisdiction",
                kind: Kind::Choice { variants: &["us", "us-federal", "us-state"] },
                default: "\"us\"",
                doc: "Jurisdiction recorded on law.citation claims.",
                items: &[],
            },
        ],
    },
    PackManifest {
        id: "finance",
        version: 1,
        title: "Finance",
        summary: "Ticker metadata, opt-in pinned quote lookup, and number formatting.",
        default_enabled: false,
        members: &[
            member("provider.builtin.classifier"),
            owned("provider.finance.ticker"),
            member("provider.finance.quote"),
            member("modifier.finance.quote"),
            owned("modifier.finance.number_format"),
            owned("transform.finance.number_format"),
        ],
        requires: &[
            requires("provider.builtin.classifier"),
            requires("provider.finance.quote"),
        ],
        conflicts: &[],
        slot_defaults: &[
            SlotDefault { modifier: "finance.quote", slot: "enrichment" },
            SlotDefault { modifier: "finance.number_format", slot: "format" },
        ],
        network: true,
        external_effects: &["network"],
        permissions: &["packs.finance.settings.allow_network"],
        settings: &[
            Setting {
                key: "quote_provider",
                kind: Kind::Choice { variants: &["none", "command"] },
                default: "\"none\"",
                doc: "Quote source: none, or an explicit executable that prints one JSON quote.",
                items: &[],
            },
            Setting {
                key: "quote_command",
                kind: Kind::StringList,
                default: "[]",
                doc: "Quote executable and arguments; receives {\"symbol\"} on stdin, prints {\"price\",\"currency\",\"source\"}.",
                items: &[],
            },
            Setting {
                key: "allow_network",
                kind: Kind::Bool,
                default: "false",
                doc: "Permit the quote provider to run; it may use the network. Off by default.",
                items: &[],
            },
            Setting {
                key: "quote_timeout_ms",
                kind: Kind::Int { min: 100, max: 30_000 },
                default: "2000",
                doc: "Quote lookup time limit in milliseconds.",
                items: &[],
            },
            Setting {
                key: "quote_refresh_ms",
                kind: Kind::Int { min: 0, max: 86_400_000 },
                default: "60000",
                doc: "Reuse a cached quote younger than this; zero always refreshes on paste.",
                items: &[],
            },
            Setting {
                key: "decimals",
                kind: Kind::Int { min: 0, max: 8 },
                default: "2",
                doc: "Decimal places for number formatting.",
                items: &[],
            },
            Setting {
                key: "grouping",
                kind: Kind::Bool,
                default: "true",
                doc: "Group integer digits in thousands with commas.",
                items: &[],
            },
            Setting {
                key: "currency_symbol",
                kind: Kind::Text,
                default: "\"\"",
                doc: "Symbol prefixed to formatted numbers, such as $; empty adds none.",
                items: &[],
            },
        ],
    },
    PackManifest {
        id: "cleanup",
        version: 1,
        title: "Cleanup",
        summary: "Conservative, idempotent accidental-copy repairs; uncertain text is left unchanged.",
        default_enabled: true,
        members: &[
            owned("modifier.cleanup.repair"),
            owned("transform.cleanup.smart_quotes"),
            owned("transform.cleanup.trailing_whitespace"),
            owned("transform.cleanup.url_scheme"),
            owned("transform.cleanup.tracking_params"),
            owned("transform.cleanup.pdf_unwrap"),
            owned("transform.cleanup.dehyphenate"),
            owned("transform.cleanup.nbsp"),
        ],
        requires: &[],
        conflicts: &[],
        slot_defaults: &[SlotDefault { modifier: "cleanup.repair", slot: "cleanup" }],
        network: false,
        external_effects: &[],
        permissions: &[],
        settings: &[
            Setting {
                key: "quotes",
                kind: Kind::Choice { variants: &["none", "ascii", "typographic"] },
                default: "\"none\"",
                doc: "Smart-quote target convention; none leaves quotes untouched.",
                items: &[],
            },
            Setting {
                key: "nbsp_contexts",
                kind: Kind::StringList,
                default: "[]",
                doc: "Where non-breaking spaces become spaces: code, numbers, or all. Empty leaves them.",
                items: &["code", "numbers", "all"],
            },
        ],
    },
];

impl PackManifest {
    /// Registry ID (`pack.<id>`).
    #[must_use]
    pub fn registry_id(&self) -> String {
        format!("pack.{}", self.id)
    }

    /// Declared default settings.
    #[must_use]
    pub fn default_settings(&self) -> Map<String, Value> {
        self.settings
            .iter()
            .map(|setting| {
                let default = serde_json::from_str(setting.default).unwrap_or(Value::Null);
                (setting.key.to_owned(), default)
            })
            .collect()
    }

    /// JSON Schema for `packs.<id>`.
    #[must_use]
    pub fn config_schema(&self) -> Value {
        let settings: Map<String, Value> = self
            .settings
            .iter()
            .map(|setting| {
                let mut node = crate::registry::key_schema(setting.kind);
                if !setting.items.is_empty() {
                    node["items"] = json!({"type": "string", "enum": setting.items});
                }
                node["default"] = serde_json::from_str(setting.default).unwrap_or(Value::Null);
                node["description"] = json!(setting.doc);
                (setting.key.to_owned(), node)
            })
            .collect();
        let members: Vec<&str> = self.members.iter().map(|member| member.id).collect();
        json!({
            "type": "object",
            "description": self.summary,
            "additionalProperties": false,
            "properties": {
                "enabled": {
                    "type": ["boolean", "null"],
                    "default": self.default_enabled,
                    "description": format!("Enable the {} pack; unset uses the default.", self.title),
                },
                "disabled": {
                    "type": "array",
                    "items": {"type": "string", "enum": members},
                    "default": [],
                    "description": "Member registry IDs turned off individually.",
                },
                "settings": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": settings,
                },
            },
        })
    }

    /// Full manifest as introspection data.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let settings: Vec<Value> = self
            .settings
            .iter()
            .map(|setting| {
                json!({
                    "key": setting.key,
                    "path": format!("packs.{}.settings.{}", self.id, setting.key),
                    "default": serde_json::from_str::<Value>(setting.default).unwrap_or(Value::Null),
                    "description": setting.doc,
                })
            })
            .collect();
        json!({
            "format": PACK_FORMAT_VERSION,
            "id": self.registry_id(),
            "version": self.version,
            "title": self.title,
            "summary": self.summary,
            "default_enabled": self.default_enabled,
            "members": self.members,
            "requires": self.requires,
            "conflicts": self.conflicts.iter().map(|id| format!("pack.{id}")).collect::<Vec<_>>(),
            "slot_defaults": self.slot_defaults,
            "network": self.network,
            "external_effects": self.external_effects,
            "permissions": self.permissions,
            "settings": settings,
            "config_schema": self.config_schema(),
        })
    }
}

impl Serialize for PackManifest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

/// Built-in manifest by ID, with or without the `pack.` prefix.
#[must_use]
pub fn manifest(id: &str) -> Option<&'static PackManifest> {
    let id = id.strip_prefix("pack.").unwrap_or(id);
    BUILTIN_PACKS.iter().find(|pack| pack.id == id)
}

/// JSON Schema for the whole `packs` configuration section.
#[must_use]
pub fn config_schema() -> Value {
    schema_for(BUILTIN_PACKS)
}

fn schema_for(manifests: &[PackManifest]) -> Value {
    let properties: Map<String, Value> = manifests
        .iter()
        .map(|pack| (pack.id.to_owned(), pack.config_schema()))
        .collect();
    json!({
        "type": "object",
        "description": "Declarative plugin packs. Each pack lists exact registry members; see packs.describe.",
        "additionalProperties": false,
        "properties": properties,
    })
}

// --- Effective state ----------------------------------------------------------

fn pack_config<'a>(config: &'a Config, pack: &PackManifest) -> Option<&'a PackConfig> {
    config.packs.get(pack.id)
}

/// Whether `pack` is enabled under `config`.
#[must_use]
pub fn pack_enabled(config: &Config, pack: &PackManifest) -> bool {
    pack_config(config, pack)
        .and_then(|pack| pack.enabled)
        .unwrap_or(pack.default_enabled)
}

/// Whether `pack` is enabled by an explicit config edit.
#[must_use]
pub fn explicitly_enabled(config: &Config, pack: &PackManifest) -> bool {
    pack_config(config, pack).and_then(|pack| pack.enabled) == Some(true)
}

fn member_disabled(config: &Config, pack: &PackManifest, id: &str) -> bool {
    pack_config(config, pack).is_some_and(|pack| pack.disabled.iter().any(|item| item == id))
}

/// Whether the pack member `id` is on: the pack is enabled and the member is not turned off.
#[must_use]
pub fn member_active(config: &Config, pack: &PackManifest, id: &str) -> bool {
    pack_enabled(config, pack) && !member_disabled(config, pack, id)
}

/// Whether a registry item may run under `config`.
///
/// Items owned by packs run only while some pack enabling them is on and
/// has not turned them off. Other items run unless an enabled pack lists
/// them as individually disabled.
#[must_use]
pub fn operation_enabled(config: &Config, id: &str) -> bool {
    let mut owners = BUILTIN_PACKS
        .iter()
        .filter(|pack| pack.members.iter().any(|m| m.id == id && m.owned))
        .peekable();
    if owners.peek().is_some() {
        return owners.any(|pack| member_active(config, pack, id));
    }
    !BUILTIN_PACKS
        .iter()
        .any(|pack| pack_enabled(config, pack) && member_disabled(config, pack, id))
}

/// Effective pack settings: manifest defaults overlaid with configured values.
#[must_use]
pub fn settings(config: &Config, pack: &PackManifest) -> Map<String, Value> {
    let mut values = pack.default_settings();
    if let Some(configured) = pack_config(config, pack) {
        for (key, value) in &configured.settings {
            if values.contains_key(key) {
                values.insert(key.clone(), value.clone());
            }
        }
    }
    values
}

/// Effective settings for a built-in pack by ID.
#[must_use]
pub fn pack_settings(config: &Config, id: &str) -> Map<String, Value> {
    manifest(id)
        .map(|pack| settings(config, pack))
        .unwrap_or_default()
}

/// One member as resolved for a configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ExpandedMember {
    /// Exact registry ID.
    pub id: String,
    /// Registry item kind.
    pub kind: Option<ItemKind>,
    /// Registered version, or `None` when the registry lacks the item.
    pub version: Option<u32>,
    /// Version the manifest pins.
    pub pinned_version: u32,
    /// Whether the item runs only through the pack.
    pub owned: bool,
    /// Whether the member is on under this configuration.
    pub enabled: bool,
}

/// A pack expanded into explicit members and effective settings.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Expansion {
    /// Registry ID (`pack.<id>`).
    pub id: String,
    /// Pack version.
    pub version: u32,
    /// Whether the pack is on.
    pub enabled: bool,
    /// Whether `enabled` came from configuration rather than the default.
    pub explicit: bool,
    /// Whether any member may use the network.
    pub network: bool,
    /// Members in manifest order.
    pub members: Vec<ExpandedMember>,
    /// Effective settings.
    pub settings: Map<String, Value>,
}

/// Expand every built-in pack for `config`, in manifest order.
#[must_use]
pub fn expand(config: &Config) -> Vec<Expansion> {
    expand_with(BUILTIN_PACKS, Registry::builtin(), config)
}

/// Expand `manifests` against `registry` for `config`, in manifest order.
#[must_use]
pub fn expand_with(
    manifests: &[PackManifest],
    registry: &Registry,
    config: &Config,
) -> Vec<Expansion> {
    manifests
        .iter()
        .map(|pack| expand_one(pack, registry, config))
        .collect()
}

fn expand_one(pack: &PackManifest, registry: &Registry, config: &Config) -> Expansion {
    let members = pack
        .members
        .iter()
        .map(|member| {
            let descriptor = registry.get(member.id);
            ExpandedMember {
                id: member.id.to_owned(),
                kind: descriptor.map(|item| item.kind),
                version: descriptor.map(|item| item.version),
                pinned_version: member.version,
                owned: member.owned,
                enabled: member_active(config, pack, member.id),
            }
        })
        .collect();
    Expansion {
        id: pack.registry_id(),
        version: pack.version,
        enabled: pack_enabled(config, pack),
        explicit: pack_config(config, pack).is_some_and(|pack| pack.enabled.is_some()),
        network: pack.network,
        members,
        settings: settings(config, pack),
    }
}

/// Configured modifier items plus slot defaults from explicitly enabled packs.
///
/// User items always win: a modifier the user configured (even disabled) is
/// never re-added, and defaults naming a slot that is not configured are skipped.
#[must_use]
pub fn effective_modifier_items(config: &Config) -> Vec<ModifierItemConfig> {
    let mut items = config.modifiers.items.clone();
    for pack in BUILTIN_PACKS {
        if !explicitly_enabled(config, pack) {
            continue;
        }
        for default in pack.slot_defaults {
            let id = format!("modifier.{}", default.modifier);
            let configured = items.iter().any(|item| {
                item.id.strip_prefix("modifier.").unwrap_or(&item.id) == default.modifier
            });
            let slot_exists = config
                .modifiers
                .slots
                .iter()
                .any(|slot| slot.id == default.slot);
            if configured || !slot_exists || !member_active(config, pack, &id) {
                continue;
            }
            items.push(ModifierItemConfig {
                id: default.modifier.to_owned(),
                slot: default.slot.to_owned(),
                ..ModifierItemConfig::default()
            });
        }
    }
    items
}

// --- Validation ---------------------------------------------------------------

fn error(path: String, code: &str, message: String) -> FieldError {
    FieldError {
        path,
        code: code.to_owned(),
        message,
    }
}

/// Validate the `packs` section and pack rules of a configuration document.
///
/// `enable` validates as if that pack were also enabled, so a pack can be
/// checked before the config edit that turns it on. Nothing is applied.
#[must_use]
pub fn validate(config: &Value, enable: Option<&str>) -> Vec<FieldError> {
    validate_with(BUILTIN_PACKS, Registry::builtin(), config, enable)
}

/// [`validate`] against explicit manifests and registry.
#[must_use]
pub fn validate_with(
    manifests: &[PackManifest],
    registry: &Registry,
    config: &Value,
    enable: Option<&str>,
) -> Vec<FieldError> {
    let section = &config["packs"];
    let mut errors = if section.is_null() {
        Vec::new()
    } else {
        schema::validate(&schema_for(manifests), section, "packs")
    };
    let enable = enable.map(|id| id.strip_prefix("pack.").unwrap_or(id));
    if let Some(id) = enable {
        if !manifests.iter().any(|pack| pack.id == id) {
            errors.push(error(
                "pack".to_owned(),
                schema::UNKNOWN_REFERENCE,
                format!("pack.{id} is not a registered pack; see packs.list"),
            ));
        }
    }
    if !errors.is_empty() {
        return errors;
    }
    errors.extend(semantic_errors(manifests, registry, config, enable));
    errors
}

/// Pack rule checks for a schema-valid document: dependencies, conflicts, and references.
#[must_use]
pub fn semantic_errors(
    manifests: &[PackManifest],
    registry: &Registry,
    config: &Value,
    enable: Option<&str>,
) -> Vec<FieldError> {
    let typed: Config = match serde_json::from_value(config.clone()) {
        Ok(typed) => typed,
        Err(error) => {
            return vec![FieldError {
                path: "packs".to_owned(),
                code: schema::INVALID_TYPE.to_owned(),
                message: error.to_string(),
            }]
        }
    };
    let enabled = |pack: &PackManifest| {
        enable == Some(pack.id)
            || typed
                .packs
                .get(pack.id)
                .and_then(|pack| pack.enabled)
                .unwrap_or(pack.default_enabled)
    };
    let mut errors = Vec::new();
    for pack in manifests.iter().filter(|pack| enabled(pack)) {
        let path = format!("packs.{}", pack.id);
        dependency_errors(pack, registry, &path, &mut errors);
        let values = {
            let mut values = pack.default_settings();
            if let Some(configured) = typed.packs.get(pack.id) {
                for (key, value) in &configured.settings {
                    values.insert(key.clone(), value.clone());
                }
            }
            values
        };
        setting_rule_errors(pack, &values, &typed, &path, &mut errors);
        for other in pack.conflicts {
            if manifests
                .iter()
                .any(|candidate| candidate.id == *other && enabled(candidate))
            {
                errors.push(error(
                    format!("{path}.enabled"),
                    PACK_CONFLICT,
                    format!(
                        "pack.{} conflicts with enabled pack.{other}; enable only one",
                        pack.id
                    ),
                ));
            }
        }
    }
    slot_conflicts(manifests, &enabled, &mut errors);
    reference_errors(manifests, &typed, &enabled, &mut errors);
    errors
}

fn dependency_errors(
    pack: &PackManifest,
    registry: &Registry,
    path: &str,
    errors: &mut Vec<FieldError>,
) {
    for member in pack.members {
        match registry.get(member.id) {
            None => errors.push(error(
                format!("{path}.members"),
                MISSING_DEPENDENCY,
                format!("member {} is not registered", member.id),
            )),
            Some(item) if item.version != member.version => errors.push(error(
                format!("{path}.members"),
                VERSION_MISMATCH,
                format!(
                    "member {} is version {}, pack.{} pins version {}",
                    member.id, item.version, pack.id, member.version
                ),
            )),
            Some(_) => {}
        }
    }
    for dependency in pack.requires {
        match registry.get(dependency.id) {
            None => errors.push(error(
                format!("{path}.requires"),
                MISSING_DEPENDENCY,
                format!("dependency {} is not registered", dependency.id),
            )),
            Some(item) if item.version < dependency.min_version => errors.push(error(
                format!("{path}.requires"),
                MISSING_DEPENDENCY,
                format!(
                    "dependency {} is version {}, needs at least {}",
                    dependency.id, item.version, dependency.min_version
                ),
            )),
            Some(_) => {}
        }
    }
}

fn strings(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn setting_rule_errors(
    pack: &PackManifest,
    values: &Map<String, Value>,
    config: &Config,
    path: &str,
    errors: &mut Vec<FieldError>,
) {
    match pack.id {
        "engineering" => {
            for (index, name) in strings(&values["formatters"]).into_iter().enumerate() {
                let defined = config
                    .transforms
                    .custom
                    .iter()
                    .any(|custom| custom.name == name && custom.enabled);
                if !defined {
                    errors.push(error(
                        format!("{path}.settings.formatters[{index}]"),
                        MISSING_DEPENDENCY,
                        format!("formatter {name} is not an enabled transforms.custom entry"),
                    ));
                }
            }
        }
        "finance"
            if values["quote_provider"] == "command"
                && strings(&values["quote_command"]).is_empty() =>
        {
            errors.push(error(
                format!("{path}.settings.quote_command"),
                MISSING_DEPENDENCY,
                "quote_provider = command needs an executable in quote_command".to_owned(),
            ));
        }
        _ => {}
    }
}

fn slot_conflicts(
    manifests: &[PackManifest],
    enabled: &dyn Fn(&PackManifest) -> bool,
    errors: &mut Vec<FieldError>,
) {
    let active: Vec<&PackManifest> = manifests.iter().filter(|pack| enabled(pack)).collect();
    for (index, pack) in active.iter().enumerate() {
        for other in &active[index + 1..] {
            for default in pack.slot_defaults {
                if let Some(theirs) = other.slot_defaults.iter().find(|theirs| {
                    theirs.modifier == default.modifier && theirs.slot != default.slot
                }) {
                    errors.push(error(
                        format!("packs.{}.enabled", other.id),
                        PACK_CONFLICT,
                        format!(
                            "pack.{} puts {} in slot {}, pack.{} in slot {}; set modifiers.items explicitly",
                            pack.id, default.modifier, default.slot, other.id, theirs.slot
                        ),
                    ));
                }
            }
        }
    }
}

fn reference_errors(
    manifests: &[PackManifest],
    config: &Config,
    enabled: &dyn Fn(&PackManifest) -> bool,
    errors: &mut Vec<FieldError>,
) {
    // A member is off when every pack owning it is off or opts it out, or
    // when an enabled pack lists it as individually disabled.
    let off = |id: &str| {
        let opted_out = |pack: &PackManifest| {
            config
                .packs
                .get(pack.id)
                .is_some_and(|pack| pack.disabled.iter().any(|item| item == id))
        };
        let owners: Vec<&PackManifest> = manifests
            .iter()
            .filter(|pack| pack.members.iter().any(|m| m.id == id && m.owned))
            .collect();
        if owners.is_empty() {
            manifests
                .iter()
                .any(|pack| enabled(pack) && opted_out(pack))
        } else {
            owners.iter().all(|pack| !enabled(pack) || opted_out(pack))
        }
    };
    for pipeline in ["copy_pipeline", "paste_pipeline"] {
        let names = if pipeline == "copy_pipeline" {
            &config.transforms.copy_pipeline
        } else {
            &config.transforms.paste_pipeline
        };
        for (index, name) in names.iter().enumerate() {
            let id = format!("transform.{}", name.to_ascii_lowercase().replace('-', "_"));
            if off(&id) {
                errors.push(error(
                    format!("transforms.{pipeline}[{index}]"),
                    DISABLED_MEMBER_REFERENCED,
                    format!("{id} is turned off by its pack; enable the pack or remove the step"),
                ));
            }
        }
    }
    for (index, item) in config.modifiers.items.iter().enumerate() {
        let id = format!(
            "modifier.{}",
            item.id.strip_prefix("modifier.").unwrap_or(&item.id)
        );
        if item.enabled && off(&id) {
            errors.push(error(
                format!("modifiers.items[{index}].id"),
                DISABLED_MEMBER_REFERENCED,
                format!("{id} is turned off by its pack; enable the pack or disable the item"),
            ));
        }
    }
}

// --- Introspection --------------------------------------------------------------

fn candidate_config(params: &Value) -> Result<Config, ApiError> {
    let document = if params["config"].is_null() {
        json!({})
    } else {
        params["config"].clone()
    };
    serde_json::from_value(document).map_err(|error| {
        ApiError::new(ErrorCode::InvalidConfig, "configuration is invalid").with_fields(vec![
            FieldError {
                path: String::new(),
                code: schema::INVALID_TYPE.to_owned(),
                message: error.to_string(),
            },
        ])
    })
}

/// Serve `packs.list`: compact summaries in manifest order.
pub fn list(params: &Value) -> Result<Value, ApiError> {
    let config = candidate_config(params)?;
    let packs: Vec<Value> = BUILTIN_PACKS
        .iter()
        .map(|pack| {
            json!({
                "id": pack.registry_id(),
                "version": pack.version,
                "title": pack.title,
                "summary": pack.summary,
                "enabled": pack_enabled(&config, pack),
                "default_enabled": pack.default_enabled,
                "network": pack.network,
                "members": pack.members.len(),
            })
        })
        .collect();
    Ok(json!({"format": PACK_FORMAT_VERSION, "packs": packs}))
}

/// Serve `packs.describe`: manifest, constraints, and expanded members.
pub fn describe(params: &Value) -> Result<Value, ApiError> {
    let id = params["id"].as_str().unwrap_or_default();
    let pack = manifest(id)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, format!("no registered pack {id}")))?;
    let config = candidate_config(params)?;
    let mut value = pack.to_value();
    value["expansion"] = serde_json::to_value(expand_one(pack, Registry::builtin(), &config))
        .map_err(|error| ApiError::new(ErrorCode::ActionFailed, error.to_string()))?;
    Ok(value)
}

/// Serve `packs.validate`: report problems without enabling anything.
pub fn validate_request(params: &Value) -> Result<Value, ApiError> {
    let document = if params["config"].is_null() {
        json!({})
    } else {
        params["config"].clone()
    };
    let enable = params["pack"].as_str();
    let errors = validate(&document, enable);
    let expansion = if errors.is_empty() {
        let mut config: Config = serde_json::from_value(document).unwrap_or_default();
        if let Some(id) = enable.and_then(manifest) {
            config.packs.entry(id.id.to_owned()).or_default().enabled = Some(true);
        }
        serde_json::to_value(expand(&config)).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    Ok(json!({
        "valid": errors.is_empty(),
        "errors": errors,
        "expansion": expansion,
    }))
}

// --- Settings sections --------------------------------------------------------

/// One generated settings field.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsField {
    /// Dotted config path.
    pub path: String,
    /// Value kind.
    pub kind: Kind,
    /// Purpose.
    pub doc: String,
    /// Default value.
    pub default: Value,
}

/// Settings window section generated from one manifest.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsSection {
    /// Pack registry ID.
    pub id: String,
    /// Section title.
    pub title: String,
    /// Section summary.
    pub summary: String,
    /// Fields in manifest order, starting with `enabled`.
    pub fields: Vec<SettingsField>,
}

/// Settings sections generated from the built-in manifests.
#[must_use]
pub fn settings_sections() -> Vec<SettingsSection> {
    BUILTIN_PACKS
        .iter()
        .map(|pack| {
            let mut fields = vec![SettingsField {
                path: format!("packs.{}.enabled", pack.id),
                kind: Kind::Bool,
                doc: format!("Enable the {} pack.", pack.title),
                default: json!(pack.default_enabled),
            }];
            fields.extend(pack.settings.iter().map(|setting| SettingsField {
                path: format!("packs.{}.settings.{}", pack.id, setting.key),
                kind: setting.kind,
                doc: setting.doc.to_owned(),
                default: serde_json::from_str(setting.default).unwrap_or(Value::Null),
            }));
            SettingsSection {
                id: pack.registry_id(),
                title: format!("{} pack", pack.title),
                summary: pack.summary.to_owned(),
                fields,
            }
        })
        .collect()
}

/// Default values for every generated pack field, shaped like the `packs` section.
#[must_use]
pub fn defaults_value() -> Value {
    let mut root = json!({});
    for pack in BUILTIN_PACKS {
        root[pack.id] = json!({
            "enabled": pack.default_enabled,
            "disabled": [],
            "settings": pack.default_settings(),
        });
    }
    root
}

/// Run metadata providers owned by enabled packs over an entry.
pub fn enrich_entry(entry: &mut crate::history::Entry, config: &Config) {
    if let Some(law) =
        manifest("law").filter(|pack| member_active(config, pack, "provider.law.citation"))
    {
        let values = settings(config, law);
        let provider = crate::law::CitationProvider {
            style: values["style"].as_str().unwrap_or("bluebook").to_owned(),
            jurisdiction: values["jurisdiction"].as_str().unwrap_or("us").to_owned(),
        };
        crate::providers::enrich_with(entry, &provider, None, None);
    }
    if manifest("finance")
        .is_some_and(|pack| member_active(config, pack, "provider.finance.ticker"))
    {
        crate::providers::enrich_with(entry, &crate::finance::TickerProvider, None, None);
    }
}

/// Enrich a freshly captured entry: record the platform's source application
/// as a trusted `source.app` claim, then run the enabled packs' providers.
pub fn enrich_capture(
    entry: &mut crate::history::Entry,
    config: &Config,
    source_app: Option<&str>,
    platform: crate::registry::Platform,
) {
    if source_app.is_some() {
        crate::providers::enrich_entry(entry, source_app, Some(platform.as_str()));
    }
    enrich_entry(entry, config);
}
