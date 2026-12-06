//! Live paste modifiers: registry-backed descriptors, schema-validated slot
//! bindings, per-session input state, preview generations, and plan tokens.
//!
//! Platform adapters translate native key input into normalized [`KeyEvent`]s;
//! nothing here reads platform state. A preview is always recomputed from the
//! immutable entry snapshot, so toggling a modifier off never has to invert a
//! lossy transform. See `docs/design/modifiers.md`.

use crate::api::{ApiError, ErrorCode, FieldError};
use crate::config::{Config, ModifierItemConfig, ReleasePolicy, SelectionPolicy, SlotMode};
use crate::history::{claim_schema, ClaimStatus, Entry, MetadataClaim};
use crate::providers::resolve_classification;
use crate::registry::{Platform, Registry};
use crate::schema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

const PACK_OFF: &str = "turned off by its pack; enable the pack in packs.<id>.enabled";

/// Plan token format version.
pub const PLAN_TOKEN_PREFIX: &str = "pt1.";
/// Field code: two bindings cannot be told apart, or a slot key collides with the chord.
pub const BINDING_CONFLICT: &str = "binding_conflict";
/// Field code: the same ID is defined twice.
pub const DUPLICATE: &str = "duplicate";
/// Field code: the input backend cannot observe the binding.
pub const UNSUPPORTED_BINDING: &str = "unsupported_binding";

/// What a modifier does to the preview.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModifierEffect {
    /// Runs pure text transforms over the entry text.
    Format,
    /// Adds rich clipboard formats; plain text is unchanged.
    Render,
    /// Resolves an external value and pins it into the plan.
    Resolve,
}

/// A built-in modifier registered as `modifier.<id>`.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct ModifierSpec {
    /// Stable ID without the `modifier.` prefix.
    pub id: &'static str,
    /// Version, bumped when output for the same input changes.
    pub version: u32,
    /// Short label shown in the bezel.
    pub label: &'static str,
    /// Purpose.
    pub summary: &'static str,
    /// Effect class.
    pub effect: ModifierEffect,
    /// Suggested slot.
    pub slot: &'static str,
    /// Applicable entry kinds.
    pub kinds: &'static [&'static str],
    /// Applicable resolved subtypes (`code` matches `code/rust`).
    pub subtypes: &'static [&'static str],
    /// Metadata predicates (`claim.key` or `claim.key.field`).
    pub metadata: &'static [&'static str],
    /// Default transform references.
    pub pipeline: &'static [&'static str],
    /// Renderer registered as `renderer.<id>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renderer: Option<&'static str>,
    /// External resolver registered as `provider.<id>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolver: Option<&'static str>,
}

/// Built-in modifiers: code, bare URL, citation, and quote examples.
pub const BUILTIN_MODIFIERS: &[ModifierSpec] = &[
    ModifierSpec {
        id: "code.pretty",
        version: 1,
        label: "Pretty",
        summary: "Pretty-print JSON or normalize code whitespace.",
        effect: ModifierEffect::Format,
        slot: "format",
        kinds: &["text"],
        subtypes: &["code", "json"],
        metadata: &[],
        pipeline: &["code.format"],
        renderer: None,
        resolver: None,
    },
    ModifierSpec {
        id: "code.highlight",
        version: 1,
        label: "Highlight",
        summary: "Publish an HTML code block alongside the plain source.",
        effect: ModifierEffect::Render,
        slot: "format",
        kinds: &["text"],
        subtypes: &["code", "json"],
        metadata: &[],
        pipeline: &[],
        renderer: Some("code.highlight"),
        resolver: None,
    },
    ModifierSpec {
        id: "url.complete_scheme",
        version: 1,
        label: "https://",
        summary: "Add https:// to a bare URL.",
        effect: ModifierEffect::Format,
        slot: "format",
        kinds: &["text"],
        subtypes: &["url"],
        metadata: &["content.url.bare"],
        pipeline: &["url.add_https"],
        renderer: None,
        resolver: None,
    },
    ModifierSpec {
        id: "url.strip_tracking",
        version: 1,
        label: "Clean",
        summary: "Remove URL tracking parameters.",
        effect: ModifierEffect::Format,
        slot: "cleanup",
        kinds: &["text"],
        subtypes: &["url"],
        metadata: &["content.url"],
        pipeline: &["url_clean"],
        renderer: None,
        resolver: None,
    },
    ModifierSpec {
        id: "citation.italicize",
        version: 1,
        label: "Italic case",
        summary: "Italicize only the detected case name in rich formats.",
        effect: ModifierEffect::Render,
        slot: "format",
        kinds: &["text"],
        subtypes: &["citation"],
        metadata: &["content.citation"],
        pipeline: &[],
        renderer: Some("citation.case_italic"),
        resolver: None,
    },
    ModifierSpec {
        id: "finance.quote",
        version: 1,
        label: "Quote",
        summary: "Resolve a ticker quote from an explicitly enabled provider and pin it.",
        effect: ModifierEffect::Resolve,
        slot: "enrichment",
        kinds: &["text"],
        subtypes: &["ticker"],
        metadata: &["content.ticker.symbol"],
        pipeline: &[],
        renderer: None,
        resolver: Some("finance.quote"),
    },
    ModifierSpec {
        id: "json.pretty",
        version: 1,
        label: "JSON",
        summary: "Pretty-print a JSON document deterministically.",
        effect: ModifierEffect::Format,
        slot: "format",
        kinds: &["text"],
        subtypes: &["json"],
        metadata: &["content.json"],
        pipeline: &["json_pretty"],
        renderer: None,
        resolver: None,
    },
    ModifierSpec {
        id: "finance.number_format",
        version: 1,
        label: "Number",
        summary: "Format a number with the finance pack's decimals, grouping, and currency symbol.",
        effect: ModifierEffect::Format,
        slot: "format",
        kinds: &["text"],
        subtypes: &["number"],
        metadata: &["content.number"],
        pipeline: &["finance.number_format"],
        renderer: None,
        resolver: None,
    },
    ModifierSpec {
        id: "cleanup.repair",
        version: 1,
        label: "Repair",
        summary: "Apply the cleanup pack's enabled safe repairs; uncertain text is left unchanged.",
        effect: ModifierEffect::Format,
        slot: "cleanup",
        kinds: &["text"],
        subtypes: &[],
        metadata: &[],
        pipeline: &[
            "cleanup.smart_quotes",
            "cleanup.trailing_whitespace",
            "cleanup.url_scheme",
            "cleanup.tracking_params",
            "cleanup.pdf_unwrap",
            "cleanup.dehyphenate",
            "cleanup.nbsp",
        ],
        renderer: None,
        resolver: None,
    },
];

/// Renderers referenced by built-in modifiers.
pub const BUILTIN_RENDERERS: &[(&str, &str)] = &[
    (
        "code.highlight",
        "HTML code block preview and text/html clipboard format.",
    ),
    (
        "citation.case_italic",
        "HTML and RTF with only the case-name range italicized.",
    ),
];

/// Built-in modifier by ID, with or without the `modifier.` prefix.
#[must_use]
pub fn builtin_modifier(id: &str) -> Option<&'static ModifierSpec> {
    let id = id.strip_prefix("modifier.").unwrap_or(id);
    BUILTIN_MODIFIERS.iter().find(|spec| spec.id == id)
}

const KINDS: &[&str] = &["text", "image", "file", "binary"];
const SUBTYPES: &[&str] = &[
    "code", "url", "citation", "ticker", "prose", "path", "email", "color", "number", "json", "csv",
];

// --- Keys and bindings ---------------------------------------------------

/// Logical modifier key.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModKey {
    /// Shift.
    Shift,
    /// Control.
    Ctrl,
    /// Alt or Option.
    Alt,
    /// Super, Command, Windows, or Logo.
    Super,
}

impl ModKey {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Shift => "shift",
            Self::Ctrl => "ctrl",
            Self::Alt => "alt",
            Self::Super => "super",
        }
    }
}

/// Which physical key of a left/right pair an event came from.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// Left key.
    Left,
    /// Right key.
    Right,
    /// The backend did not report a side.
    Unknown,
}

/// A physical modifier key reported by an adapter.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct PhysicalKey {
    /// Logical modifier.
    pub key: ModKey,
    /// Side, when the backend reports it.
    pub side: Side,
}

impl PhysicalKey {
    /// Key with an unreported side.
    #[must_use]
    pub const fn any(key: ModKey) -> Self {
        Self {
            key,
            side: Side::Unknown,
        }
    }

    /// Whether two reports may name the same physical key.
    fn same(self, other: Self) -> bool {
        self.key == other.key
            && (self.side == other.side
                || self.side == Side::Unknown
                || other.side == Side::Unknown)
    }
}

/// Normalized key identity carried by input events.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Key {
    /// A modifier key.
    Modifier(PhysicalKey),
    /// Escape cancels the session.
    Escape,
    /// Any other key; bezel navigation handles it.
    Other(String),
}

/// A configured slot key: a modifier, optionally restricted to one side.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Binding {
    /// Logical modifier.
    pub key: ModKey,
    /// Required side; `None` accepts either.
    pub side: Option<Side>,
}

impl Binding {
    /// Parse a configured key name such as `shift`, `left_alt`, or `cmd`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        let lower = name.trim().to_ascii_lowercase();
        let (side, base) = if let Some(rest) = lower.strip_prefix("left_") {
            (Some(Side::Left), rest)
        } else if let Some(rest) = lower.strip_prefix("right_") {
            (Some(Side::Right), rest)
        } else {
            (None, lower.as_str())
        };
        let key = match base {
            "shift" => ModKey::Shift,
            "ctrl" | "control" => ModKey::Ctrl,
            "alt" | "option" | "opt" => ModKey::Alt,
            "super" | "cmd" | "command" | "meta" | "logo" | "win" => ModKey::Super,
            _ => return None,
        };
        Some(Self { key, side })
    }

    /// Canonical name.
    #[must_use]
    pub fn name(self) -> String {
        match self.side {
            Some(Side::Left) => format!("left_{}", self.key.as_str()),
            Some(Side::Right) => format!("right_{}", self.key.as_str()),
            _ => self.key.as_str().to_owned(),
        }
    }

    /// Whether a reported key satisfies this binding.
    #[must_use]
    pub fn matches(self, key: PhysicalKey) -> bool {
        self.key == key.key
            && match self.side {
                None => true,
                Some(side) => key.side == side || key.side == Side::Unknown,
            }
    }

    /// Whether a backend could report one key that satisfies both bindings.
    fn overlaps(self, other: Self, distinguishes_sides: bool) -> bool {
        self.key == other.key
            && match (self.side, other.side) {
                (Some(a), Some(b)) => a == b || !distinguishes_sides,
                _ => true,
            }
    }
}

const KEY_NAMES: &str = "shift, ctrl, alt, super (cmd), or a left_/right_ variant such as left_alt";

/// Activation chord split into held modifiers and its trigger key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Chord {
    /// Configured text, for diagnostics.
    pub text: String,
    /// Modifiers held while the bezel is active.
    pub modifiers: Vec<Binding>,
}

impl Chord {
    /// Parse a hotkey such as `SUPER SHIFT V` or `Cmd+Shift+V`.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let modifiers = text
            .split(|c: char| c.is_whitespace() || c == '+')
            .filter_map(Binding::parse)
            .collect();
        Self {
            text: text.to_owned(),
            modifiers,
        }
    }
}

/// The configured activation chord and its config path for a platform.
#[must_use]
pub fn activation_chord(config: &Config, platform: Platform) -> (Chord, &'static str) {
    let (text, path) = match platform {
        Platform::Macos => (&config.hotkey.macos, "hotkey.macos"),
        Platform::Windows => (&config.hotkey.windows, "hotkey.windows"),
        Platform::Linux | Platform::Other => (&config.hotkey.linux, "hotkey.linux"),
    };
    (Chord::parse(text), path)
}

// --- Backend capabilities ---------------------------------------------------

/// What an input backend can observe while the activation chord is held.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct InputCapabilities {
    /// Backend name.
    pub backend: &'static str,
    /// Key releases are visible as discrete transitions.
    pub release_edges: bool,
    /// Left and right modifiers are reported separately.
    pub distinguishes_sides: bool,
    /// Whether the adapter delivers events to a modifier session in this build.
    pub wired: bool,
    /// Limitation reported to users and capability discovery.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limitation: Option<&'static str>,
}

impl InputCapabilities {
    /// Behavior every supported backend provides; used by config validation.
    #[must_use]
    pub const fn portable() -> Self {
        Self {
            backend: "portable",
            release_edges: true,
            distinguishes_sides: true,
            wired: false,
            limitation: None,
        }
    }

    /// Capabilities of a named backend (`macos`, `wayland`, `x11`, `gnome`, `windows`).
    ///
    /// macOS (`flagsChanged` edges), Wayland (exclusive-keyboard bezel key
    /// press/release), and X11 (keyboard grab) deliver live key transitions
    /// through the adapters in [`crate::input`]. Backends that cannot observe
    /// in-session releases report the limitation rather than guessing.
    #[must_use]
    pub fn for_backend(backend: &str) -> Self {
        match backend {
            "macos" => Self {
                backend: "macos",
                release_edges: true,
                distinguishes_sides: true,
                wired: true,
                limitation: None,
            },
            "wayland" => Self {
                backend: "wayland",
                release_edges: true,
                distinguishes_sides: true,
                wired: true,
                limitation: None,
            },
            "x11" => Self {
                backend: "x11",
                release_edges: true,
                distinguishes_sides: true,
                wired: true,
                limitation: None,
            },
            "gnome" => Self {
                backend: "gnome",
                release_edges: false,
                distinguishes_sides: false,
                wired: false,
                limitation: Some("the GNOME backend does not report in-session key releases"),
            },
            "windows" => Self {
                backend: "windows",
                release_edges: false,
                distinguishes_sides: false,
                wired: false,
                limitation: Some("no Windows modifier input adapter"),
            },
            _ => Self {
                backend: "unknown",
                release_edges: false,
                distinguishes_sides: false,
                wired: false,
                limitation: Some("no modifier input adapter for this backend"),
            },
        }
    }
}

/// Live modifier availability reported by capability discovery.
#[must_use]
pub fn live_support(platform: Platform) -> Value {
    let backends: &[&str] = match platform {
        Platform::Linux => &["wayland", "x11", "gnome"],
        Platform::Macos => &["macos"],
        Platform::Windows => &["windows"],
        Platform::Other => &["unknown"],
    };
    let reports: Vec<InputCapabilities> = backends
        .iter()
        .map(|backend| InputCapabilities::for_backend(backend))
        .collect();
    let paste_formats: serde_json::Map<String, Value> = reports
        .iter()
        .map(|caps| {
            (
                caps.backend.to_owned(),
                json!(crate::paste::supported_formats(caps.backend)),
            )
        })
        .collect();
    let available = reports.iter().any(|caps| caps.wired && caps.release_edges);
    let reason = (!available).then(|| {
        reports
            .iter()
            .filter_map(|caps| {
                caps.limitation
                    .map(|reason| format!("{}: {reason}", caps.backend))
            })
            .collect::<Vec<_>>()
            .join("; ")
    });
    json!({
        "available": available,
        "reason": reason,
        "backends": reports,
        "paste_formats": paste_formats,
        "dry_run": true,
    })
}

// --- Config validation ---------------------------------------------------

fn field(path: String, code: &str, message: String) -> FieldError {
    FieldError {
        path,
        code: code.to_owned(),
        message,
    }
}

/// Resolved slot binding.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlotBinding {
    /// Slot ID.
    pub id: String,
    /// Toggle key.
    pub binding: Binding,
    /// Exclusive or multi-select.
    pub mode: SlotMode,
    /// Reset or carry on selection change.
    pub selection_policy: SelectionPolicy,
}

/// Validated bindings for one activation chord and backend.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bindings {
    /// Slots in configured order.
    pub slots: Vec<SlotBinding>,
    /// Chord modifiers whose release ends the session.
    pub hold: Vec<Binding>,
    /// Outcome of releasing the chord.
    pub release_policy: ReleasePolicy,
}

impl Bindings {
    /// Resolve slot bindings, rejecting conflicts with actionable diagnostics.
    pub fn from_config(
        config: &Config,
        chord: &Chord,
        chord_path: &str,
        caps: &InputCapabilities,
    ) -> Result<Self, Vec<FieldError>> {
        let mut errors = Vec::new();
        let bindings = slot_bindings(config, chord, chord_path, caps, &mut errors);
        if errors.is_empty() {
            Ok(bindings)
        } else {
            Err(errors)
        }
    }
}

fn slot_bindings(
    config: &Config,
    chord: &Chord,
    chord_path: &str,
    caps: &InputCapabilities,
    errors: &mut Vec<FieldError>,
) -> Bindings {
    let mut slots: Vec<SlotBinding> = Vec::new();
    let mut seen_ids: Vec<&str> = Vec::new();
    let mut released_chord: Vec<Binding> = Vec::new();
    let mut last_allow_path = None;
    for (index, slot) in config.modifiers.slots.iter().enumerate() {
        let base = format!("modifiers.slots[{index}]");
        if slot.id.trim().is_empty() {
            errors.push(field(
                format!("{base}.id"),
                schema::REQUIRED,
                "slot id is required".to_owned(),
            ));
        } else if seen_ids.contains(&slot.id.as_str()) {
            errors.push(field(
                format!("{base}.id"),
                DUPLICATE,
                format!(
                    "slot `{}` is defined more than once; give each slot a unique id",
                    slot.id
                ),
            ));
        } else {
            seen_ids.push(&slot.id);
        }
        let Some(binding) = Binding::parse(&slot.key) else {
            errors.push(field(
                format!("{base}.key"),
                schema::INVALID_ENUM,
                format!("`{}` is not a modifier key; use {KEY_NAMES}", slot.key),
            ));
            continue;
        };
        if !caps.release_edges {
            errors.push(field(
                format!("{base}.key"),
                UNSUPPORTED_BINDING,
                format!(
                    "the {} input backend cannot observe key releases ({}); live modifiers are unavailable there",
                    caps.backend,
                    caps.limitation.unwrap_or("no release events"),
                ),
            ));
            continue;
        }
        if binding.side.is_some() && !caps.distinguishes_sides {
            errors.push(field(
                format!("{base}.key"),
                UNSUPPORTED_BINDING,
                format!(
                    "the {} input backend does not report which `{}` key is held; bind `{}` without a side",
                    caps.backend,
                    binding.key.as_str(),
                    binding.key.as_str(),
                ),
            ));
            continue;
        }
        if let Some(other) = slots
            .iter()
            .find(|other| other.binding.overlaps(binding, caps.distinguishes_sides))
        {
            let detail = if other.binding == binding {
                if slot.key.trim().eq_ignore_ascii_case(&other.binding.name()) {
                    "the same key".to_owned()
                } else {
                    format!("the same key as `{}`", other.binding.name())
                }
            } else {
                format!(
                    "`{}`, which a single key press also satisfies",
                    other.binding.name()
                )
            };
            errors.push(field(
                format!("{base}.key"),
                BINDING_CONFLICT,
                format!(
                    "`{}` on slot `{}` cannot be told apart from slot `{}`: it is {detail}; bind each slot to a distinct modifier",
                    slot.key, slot.id, other.id
                ),
            ));
            continue;
        }
        if let Some(held) = chord
            .modifiers
            .iter()
            .find(|held| held.overlaps(binding, caps.distinguishes_sides))
        {
            if slot.allow_chord_modifier {
                released_chord.push(*held);
                last_allow_path = Some(format!("{base}.allow_chord_modifier"));
            } else {
                errors.push(field(
                    format!("{base}.key"),
                    BINDING_CONFLICT,
                    format!(
                        "`{}` is held as part of the activation chord `{}` ({chord_path}); set allow_chord_modifier = true to toggle on an in-session release/re-press, or bind a key outside the chord",
                        slot.key, chord.text
                    ),
                ));
                continue;
            }
        }
        slots.push(SlotBinding {
            id: slot.id.clone(),
            binding,
            mode: slot.mode,
            selection_policy: slot.selection_policy,
        });
    }
    let hold: Vec<Binding> = chord
        .modifiers
        .iter()
        .filter(|held| !released_chord.contains(held))
        .copied()
        .collect();
    if hold.is_empty() && !chord.modifiers.is_empty() {
        if let Some(path) = last_allow_path {
            errors.push(field(
                path,
                BINDING_CONFLICT,
                format!(
                    "every modifier of the activation chord `{}` ({chord_path}) is a slot key, so releasing the chord cannot be told apart from a toggle; keep at least one chord modifier out of modifiers.slots",
                    chord.text
                ),
            ));
        }
    }
    Bindings {
        slots,
        hold,
        release_policy: config.modifiers.release_policy,
    }
}

fn predicate_parts(predicate: &str) -> Option<(&'static str, Option<&str>)> {
    let mut parts = predicate.splitn(3, '.');
    let key = format!("{}.{}", parts.next()?, parts.next()?);
    let schema = claim_schema(&key)?;
    let field = parts.next().filter(|field| !field.is_empty());
    Some((schema.key, field))
}

fn subtype_known(subtype: &str) -> bool {
    let base = subtype.split('/').next().unwrap_or(subtype);
    SUBTYPES.contains(&base)
}

/// Validate `modifiers` against the activation chord, backend, and registry.
#[must_use]
pub fn validate_config(
    config: &Config,
    chord: &Chord,
    chord_path: &str,
    caps: &InputCapabilities,
    registry: &Registry,
) -> Vec<FieldError> {
    let mut errors = Vec::new();
    slot_bindings(config, chord, chord_path, caps, &mut errors);
    let slot_ids: Vec<&str> = config
        .modifiers
        .slots
        .iter()
        .map(|slot| slot.id.as_str())
        .collect();
    let mut seen: Vec<&str> = Vec::new();
    for (index, item) in config.modifiers.items.iter().enumerate() {
        let base = format!("modifiers.items[{index}]");
        let id = item.id.strip_prefix("modifier.").unwrap_or(&item.id);
        if id.is_empty() {
            errors.push(field(
                format!("{base}.id"),
                schema::REQUIRED,
                "modifier id is required".to_owned(),
            ));
        } else if registry.get(&format!("modifier.{id}")).is_none() {
            errors.push(field(
                format!("{base}.id"),
                schema::UNKNOWN_REFERENCE,
                format!(
                    "`{id}` is not a registered modifier; see `registry.list` with kind = modifier"
                ),
            ));
        } else if seen.contains(&id) {
            errors.push(field(
                format!("{base}.id"),
                DUPLICATE,
                format!("modifier `{id}` is configured more than once; keep one item per modifier"),
            ));
        } else {
            seen.push(id);
        }
        if !slot_ids.contains(&item.slot.as_str()) {
            errors.push(field(
                format!("{base}.slot"),
                schema::UNKNOWN_REFERENCE,
                format!(
                    "slot `{}` is not defined in modifiers.slots (defined: {})",
                    item.slot,
                    if slot_ids.is_empty() {
                        "none".to_owned()
                    } else {
                        slot_ids.join(", ")
                    }
                ),
            ));
        }
        for (position, kind) in item.when_kind.iter().enumerate() {
            if !KINDS.contains(&kind.as_str()) {
                errors.push(field(
                    format!("{base}.when_kind[{position}]"),
                    schema::INVALID_ENUM,
                    format!(
                        "`{kind}` is not an entry kind; use one of {}",
                        KINDS.join(", ")
                    ),
                ));
            }
        }
        for (position, subtype) in item.when_subtype.iter().enumerate() {
            if !subtype_known(subtype) {
                errors.push(field(
                    format!("{base}.when_subtype[{position}]"),
                    schema::INVALID_ENUM,
                    format!(
                        "`{subtype}` is not a resolved subtype; use one of {}",
                        SUBTYPES.join(", ")
                    ),
                ));
            }
        }
        for (position, predicate) in item.when_metadata.iter().enumerate() {
            if predicate_parts(predicate).is_none() {
                errors.push(field(
                    format!("{base}.when_metadata[{position}]"),
                    schema::UNKNOWN_REFERENCE,
                    format!("`{predicate}` does not name a registered claim key such as content.url or content.url.bare"),
                ));
            }
        }
        for (position, name) in item.pipeline.iter().enumerate() {
            let canonical = name.to_ascii_lowercase().replace('-', "_");
            let known = registry.get(&format!("transform.{canonical}")).is_some()
                || config
                    .transforms
                    .custom
                    .iter()
                    .any(|custom| &custom.name == name);
            if !known {
                errors.push(field(
                    format!("{base}.pipeline[{position}]"),
                    schema::UNKNOWN_REFERENCE,
                    format!("{name} is not a registered or custom transform"),
                ));
            }
        }
    }
    errors
}

// --- Availability ---------------------------------------------------------

/// Kind of an entry: `image`, `file`, or `text`.
#[must_use]
pub fn entry_kind(entry: &Entry) -> &'static str {
    if entry.image.is_some() {
        "image"
    } else if entry.file.is_some() {
        "file"
    } else {
        "text"
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(_) => true,
    }
}

fn current_claim<'a>(entry: &'a Entry, key: &str) -> Option<&'a MetadataClaim> {
    entry
        .metadata
        .claims
        .iter()
        .filter(|claim| claim.status == ClaimStatus::Current && claim.key == key)
        .max_by(|a, b| {
            a.confidence
                .unwrap_or(0.0)
                .total_cmp(&b.confidence.unwrap_or(0.0))
        })
}

fn predicate_holds(entry: &Entry, predicate: &str) -> bool {
    let Some((key, field)) = predicate_parts(predicate) else {
        return false;
    };
    current_claim(entry, key)
        .is_some_and(|claim| field.is_none_or(|field| truthy(&claim.value[field])))
}

fn as_strs(values: &[String]) -> Vec<&str> {
    values.iter().map(String::as_str).collect()
}

/// Configured values when present, otherwise the registered defaults.
fn pick<'a>(configured: Option<&'a Vec<String>>, default: &'static [&'static str]) -> Vec<&'a str> {
    configured
        .filter(|values| !values.is_empty())
        .map_or_else(|| default.to_vec(), |values| as_strs(values))
}

/// Why a modifier is unavailable for an entry, or `None` when it applies.
#[must_use]
pub fn unavailable_reason(
    spec: &ModifierSpec,
    item: Option<&ModifierItemConfig>,
    entry: &Entry,
) -> Option<String> {
    if item.is_some_and(|item| !item.enabled) {
        return Some("disabled in modifiers.items".to_owned());
    }
    let kinds = pick(item.map(|item| &item.when_kind), spec.kinds);
    let kind = entry_kind(entry);
    if !kinds.is_empty() && !kinds.contains(&kind) {
        return Some(format!(
            "applies to {} entries, not {kind}",
            kinds.join("/")
        ));
    }
    let subtypes = pick(item.map(|item| &item.when_subtype), spec.subtypes);
    if !subtypes.is_empty() {
        let resolved = resolve_classification(entry).map(|class| class.subtype);
        let matched = resolved.as_deref().is_some_and(|subtype| {
            subtypes.iter().any(|wanted| {
                subtype == *wanted
                    || subtype
                        .strip_prefix(*wanted)
                        .is_some_and(|rest| rest.starts_with('/'))
            })
        });
        if !matched {
            return Some(format!(
                "needs subtype {}, entry is {}",
                subtypes.join("/"),
                resolved.as_deref().unwrap_or("unclassified")
            ));
        }
    }
    let predicates = pick(item.map(|item| &item.when_metadata), spec.metadata);
    if let Some(missing) = predicates
        .iter()
        .find(|predicate| !predicate_holds(entry, predicate))
    {
        return Some(format!("metadata {missing} does not hold"));
    }
    None
}

/// A configured modifier that cannot be offered for the selected entry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Unavailable {
    /// Modifier ID.
    pub id: String,
    /// Visible reason.
    pub reason: String,
}

fn configured_item<'a>(config: &'a Config, spec: &ModifierSpec) -> Option<&'a ModifierItemConfig> {
    config
        .modifiers
        .items
        .iter()
        .find(|item| item.id.strip_prefix("modifier.").unwrap_or(&item.id) == spec.id)
}

/// Why `spec` cannot apply to `entry` in a plan under `config`, or `None`
/// when a preview would apply it. This is the check `paste.dry_run` runs.
#[must_use]
pub fn modifier_unavailable(config: &Config, spec: &ModifierSpec, entry: &Entry) -> Option<String> {
    if crate::packs::operation_enabled(config, &format!("modifier.{}", spec.id)) {
        unavailable_reason(spec, configured_item(config, spec), entry)
    } else {
        Some(PACK_OFF.to_owned())
    }
}

/// Configured modifiers available for `entry`, grouped by slot in configured order.
#[must_use]
pub fn available_modifiers(
    config: &Config,
    entry: &Entry,
) -> (Vec<(String, Vec<String>)>, Vec<Unavailable>) {
    let mut slots: Vec<(String, Vec<String>)> = config
        .modifiers
        .slots
        .iter()
        .map(|slot| (slot.id.clone(), Vec::new()))
        .collect();
    let mut unavailable = Vec::new();
    for item in &crate::packs::effective_modifier_items(config) {
        let Some(spec) = builtin_modifier(&item.id) else {
            unavailable.push(Unavailable {
                id: item.id.clone(),
                reason: "not a registered modifier".to_owned(),
            });
            continue;
        };
        let reason = if crate::packs::operation_enabled(config, &format!("modifier.{}", spec.id)) {
            unavailable_reason(spec, Some(item), entry)
        } else {
            Some(PACK_OFF.to_owned())
        };
        if let Some(reason) = reason {
            unavailable.push(Unavailable {
                id: spec.id.to_owned(),
                reason,
            });
            continue;
        }
        if let Some((_, ids)) = slots.iter_mut().find(|(slot, _)| *slot == item.slot) {
            ids.push(spec.id.to_owned());
        }
    }
    (slots, unavailable)
}

// --- Preview plans ----------------------------------------------------------

/// Whether a preview may cause external effects.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreviewMode {
    /// Compute against the snapshot; call only providers that advertise safe preview.
    DryRun,
    /// Paste-time plan; external values may be resolved and pinned.
    Commit,
}

/// A resolved external value pinned into a plan.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ResolvedValue {
    /// Resolver ID.
    pub resolver: String,
    /// Resolver version.
    pub version: String,
    /// What was resolved, such as a ticker symbol.
    pub key: String,
    /// Typed value.
    pub value: Value,
    /// Source attribution.
    pub source: String,
    /// When the value was observed (UTC milliseconds).
    pub observed_at_ms: u64,
}

/// Contract for resolver-backed modifiers such as `finance.quote`.
pub trait ExternalResolver {
    /// Resolver ID (`finance.quote`).
    fn id(&self) -> &str;
    /// Resolver version.
    fn version(&self) -> &str;
    /// Whether dry-run previews may call it (no network, cost, or side effects).
    fn safe_preview(&self) -> bool;
    /// Resolve `key`.
    fn resolve(&self, key: &str) -> Result<ResolvedValue, String>;
}

/// Inputs to one preview computation.
pub struct PreviewRequest<'a> {
    /// Immutable entry snapshot.
    pub entry: &'a Entry,
    /// Effective configuration.
    pub config: &'a Config,
    /// Active modifier IDs, in slot order.
    pub modifiers: &'a [String],
    /// Dry-run or commit.
    pub mode: PreviewMode,
    /// Configured external resolvers.
    pub resolvers: &'a [&'a dyn ExternalResolver],
    /// Values pinned earlier in this session; reused instead of resolving again.
    pub pinned: &'a [ResolvedValue],
}

/// One clipboard representation produced by a plan.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Format {
    /// MIME type.
    pub mime: String,
    /// Representation data.
    pub data: String,
}

/// Status of one plan step.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    /// Ran and contributed output.
    Applied,
    /// Not run because the modifier is unavailable.
    Skipped,
    /// Ran and failed; the unmodified preview was kept.
    Failed,
    /// Not run in dry-run; the value is resolved on paste.
    Simulated,
    /// Reused a value pinned earlier in the session.
    Pinned,
}

/// One executed or simulated operation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PlanStep {
    /// Modifier that issued the step.
    pub modifier: String,
    /// Registry ID of the operation.
    pub operation: String,
    /// Operation version.
    pub version: u32,
    /// Outcome.
    pub status: StepStatus,
}

/// A typed diagnostic attached to a plan.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PlanDiagnostic {
    /// Stable code.
    pub code: String,
    /// Modifier the diagnostic concerns.
    pub modifier: String,
    /// Explanation; never contains clipboard text.
    pub message: String,
}

/// A deterministic preview and paste plan.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PreviewPlan {
    /// Opaque token binding every input of this plan.
    pub token: String,
    /// Entry ID.
    pub entry_id: String,
    /// Entry revision.
    pub revision: u64,
    /// Applied modifiers and versions.
    pub modifiers: Vec<String>,
    /// Steps in execution order.
    pub steps: Vec<PlanStep>,
    /// Preview and plain-text paste output.
    pub text: String,
    /// Clipboard representations; `text/plain` is always first.
    pub formats: Vec<Format>,
    /// External values resolved or reused for this plan.
    pub external_values: Vec<ResolvedValue>,
    /// Warnings and failures.
    pub diagnostics: Vec<PlanDiagnostic>,
    /// Whether some value was simulated rather than resolved.
    pub simulated: bool,
    /// Whether a required step failed, blocking paste.
    pub blocked: bool,
}

fn short_digest(value: &Value) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    format!("{:x}", Sha256::digest(bytes))[..12].to_owned()
}

/// Digest of the entry's effective (current) metadata.
#[must_use]
pub fn metadata_digest(entry: &Entry) -> String {
    let mut claims: Vec<&MetadataClaim> = entry
        .metadata
        .claims
        .iter()
        .filter(|claim| claim.status == ClaimStatus::Current)
        .collect();
    claims.sort_by(|a, b| (&a.key, &a.provider.id).cmp(&(&b.key, &b.provider.id)));
    // Observation time is provenance, not effective metadata: re-observing the
    // same value does not stale a plan.
    let effective: Vec<Value> = claims
        .iter()
        .map(|claim| json!([claim.key, claim.value, claim.confidence, claim.provider]))
        .collect();
    short_digest(&json!(effective))
}

/// Digest of the configuration that affects modifier output.
#[must_use]
pub fn config_digest(config: &Config) -> String {
    short_digest(&json!({
        "modifiers": config.modifiers,
        "transforms": config.transforms,
        "packs": config.packs,
    }))
}

fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn rtf_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\par "),
            c if c.is_ascii() => out.push(c),
            c => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{}?", *unit as i16));
                }
            }
        }
    }
    out
}

/// Byte range of the case name in a citation such as `Brown v. Board, 347 U.S. 483`.
#[must_use]
pub fn case_name_range(text: &str) -> Option<(usize, usize)> {
    let start = text.len() - text.trim_start().len();
    let versus = text.find(" v. ").or_else(|| text.find(" v "))?;
    let end = text[versus..]
        .find(',')
        .map(|offset| versus + offset)
        .or_else(|| {
            text[versus..]
                .find(|c: char| c.is_ascii_digit())
                .map(|offset| versus + offset)
        })?;
    let end = start + text[start..end].trim_end().len();
    (end > start).then_some((start, end))
}

fn render(renderer: &str, text: &str, entry: &Entry) -> Result<Vec<Format>, String> {
    match renderer {
        "code.highlight" => {
            let language = current_claim(entry, "content.code")
                .and_then(|claim| claim.value["language"].as_str())
                .unwrap_or(if current_claim(entry, "content.json").is_some() {
                    "json"
                } else {
                    "text"
                });
            Ok(vec![Format {
                mime: "text/html".to_owned(),
                data: format!(
                    "<pre><code class=\"language-{}\">{}</code></pre>",
                    html_escape(language),
                    html_escape(text)
                ),
            }])
        }
        "citation.case_italic" => {
            // Prefer the law pack's recognized case-name range when the text is unmodified.
            let recognized = current_claim(entry, "law.citation")
                .filter(|_| text == entry.text)
                .and_then(|claim| {
                    let range = &claim.value["case_range"];
                    let start = usize::try_from(range["start"].as_u64()?).ok()?;
                    let end = usize::try_from(range["end"].as_u64()?).ok()?;
                    (start < end && text.get(start..end).is_some()).then_some((start, end))
                });
            let ambiguous = entry.metadata.diagnostics.iter().any(|diagnostic| {
                diagnostic.provider.id == "law.citation" && diagnostic.code == "ambiguous_citation"
            });
            if recognized.is_none() && ambiguous {
                return Err(
                    "the law pack found the citation ambiguous; it is left unchanged".to_owned(),
                );
            }
            let (start, end) = recognized
                .or_else(|| case_name_range(text))
                .ok_or_else(|| "no case name range detected".to_owned())?;
            let (before, name, after) = (&text[..start], &text[start..end], &text[end..]);
            Ok(vec![
                Format {
                    mime: "text/html".to_owned(),
                    data: format!(
                        "{}<i>{}</i>{}",
                        html_escape(before),
                        html_escape(name),
                        html_escape(after)
                    ),
                },
                Format {
                    mime: "text/rtf".to_owned(),
                    data: format!(
                        "{{\\rtf1\\ansi {}{{\\i {}}}{}}}",
                        rtf_escape(before),
                        rtf_escape(name),
                        rtf_escape(after)
                    ),
                },
            ])
        }
        other => Err(format!("renderer {other} is not registered")),
    }
}

fn quote_text(text: &str, value: &ResolvedValue) -> String {
    let price = value.value["price"]
        .as_str()
        .map_or_else(|| value.value["price"].to_string(), str::to_owned);
    let currency = value.value["currency"].as_str().unwrap_or("");
    let quote = format!("{} {price} {currency}", value.key);
    format!(
        "{} ({}, {})",
        text.trim_end(),
        quote.trim_end(),
        value.source
    )
}

struct PlanBuilder {
    steps: Vec<PlanStep>,
    diagnostics: Vec<PlanDiagnostic>,
    external: Vec<ResolvedValue>,
    simulated: bool,
    blocked: bool,
}

impl PlanBuilder {
    fn step(&mut self, modifier: &str, operation: String, status: StepStatus) {
        self.steps.push(PlanStep {
            modifier: modifier.to_owned(),
            operation,
            version: 1,
            status,
        });
    }

    fn diagnose(&mut self, modifier: &str, code: &str, message: String) {
        self.diagnostics.push(PlanDiagnostic {
            code: code.to_owned(),
            modifier: modifier.to_owned(),
            message,
        });
    }

    /// Record a failed step; a required modifier blocks paste.
    fn fail(&mut self, modifier: &str, required: bool, code: &str, message: String) {
        self.diagnose(modifier, code, message);
        if required {
            self.blocked = true;
        }
    }
}

/// Compute a deterministic preview plan from the original entry text.
///
/// Every call starts from `entry.text`, never from a prior preview, so turning a
/// modifier off restores the original bytes even after a lossy transform. The
/// entry is borrowed immutably and nothing writes the clipboard; in
/// [`PreviewMode::DryRun`] a resolver is called only if it advertises safe preview.
#[must_use]
pub fn preview(request: &PreviewRequest<'_>) -> PreviewPlan {
    let entry = request.entry;
    let mut text = entry.text.clone();
    let mut plan = PlanBuilder {
        steps: Vec::new(),
        diagnostics: Vec::new(),
        external: Vec::new(),
        simulated: false,
        blocked: false,
    };
    let mut applied: Vec<String> = Vec::new();
    let mut renderers: Vec<(&str, &str, bool)> = Vec::new();
    for requested in request.modifiers {
        let Some(spec) = builtin_modifier(requested) else {
            plan.diagnose(
                requested,
                "unknown_modifier",
                format!("{requested} is not a registered modifier"),
            );
            continue;
        };
        if applied.iter().any(|id| id == spec.id) {
            continue;
        }
        let item = configured_item(request.config, spec);
        let required = item.is_some_and(|item| item.required);
        let reason = modifier_unavailable(request.config, spec, entry);
        if let Some(reason) = reason {
            plan.step(
                spec.id,
                format!("modifier.{}", spec.id),
                StepStatus::Skipped,
            );
            plan.fail(spec.id, required, "modifier_unavailable", reason);
            continue;
        }
        applied.push(spec.id.to_owned());
        let pipeline: Vec<&str> = match item.filter(|item| !item.pipeline.is_empty()) {
            Some(item) => as_strs(&item.pipeline),
            None => spec.pipeline.to_vec(),
        };
        let before = text.clone();
        for name in pipeline {
            let canonical = name.to_ascii_lowercase().replace('-', "_");
            let operation = format!("transform.{canonical}");
            if let Some(output) =
                crate::transforms::apply_named(request.config, name, &text, None, None)
            {
                text = output;
                plan.step(spec.id, operation, StepStatus::Applied);
            } else {
                text.clone_from(&before);
                plan.step(spec.id, operation, StepStatus::Failed);
                plan.fail(
                    spec.id,
                    required,
                    "transform_failed",
                    format!("{name} produced no output; the unmodified preview is kept"),
                );
                break;
            }
        }
        if let Some(resolver) = spec.resolver {
            text = resolve_step(request, &mut plan, spec, resolver, required, text);
        }
        if let Some(renderer) = spec.renderer {
            renderers.push((spec.id, renderer, required));
        }
    }
    let mut formats = vec![Format {
        mime: "text/plain".to_owned(),
        data: text.clone(),
    }];
    for (modifier, renderer, required) in renderers {
        let operation = format!("renderer.{renderer}");
        match render(renderer, &text, entry) {
            Ok(rendered) => {
                for format in rendered {
                    formats.retain(|existing| existing.mime != format.mime);
                    formats.push(format);
                }
                plan.step(modifier, operation, StepStatus::Applied);
            }
            Err(message) => {
                plan.step(modifier, operation, StepStatus::Failed);
                plan.fail(modifier, required, "render_failed", message);
            }
        }
    }
    let config = config_digest(request.config);
    let metadata = metadata_digest(entry);
    // Choices bind operations and versions; how a value was obtained (fresh or
    // pinned) is covered by the external-value digest.
    let operations: Vec<Value> = plan
        .steps
        .iter()
        .map(|step| json!([step.modifier, step.operation, step.version]))
        .collect();
    let choices = short_digest(&json!({"modifiers": applied, "steps": operations}));
    let external = short_digest(&json!({"values": plan.external, "simulated": plan.simulated}));
    let identity = short_digest(&json!([entry.id.as_str(), entry.revision]));
    PreviewPlan {
        token: format!("{PLAN_TOKEN_PREFIX}{identity}.{metadata}.{config}.{choices}.{external}"),
        entry_id: entry.id.as_str().to_owned(),
        revision: entry.revision,
        modifiers: applied,
        steps: plan.steps,
        text,
        formats,
        external_values: plan.external,
        diagnostics: plan.diagnostics,
        simulated: plan.simulated,
        blocked: plan.blocked,
    }
}

fn resolve_step(
    request: &PreviewRequest<'_>,
    plan: &mut PlanBuilder,
    spec: &ModifierSpec,
    resolver_id: &str,
    required: bool,
    text: String,
) -> String {
    let operation = format!("provider.{resolver_id}");
    let key = current_claim(request.entry, "content.ticker")
        .and_then(|claim| claim.value["symbol"].as_str())
        .unwrap_or_default()
        .to_owned();
    if let Some(pinned) = request
        .pinned
        .iter()
        .find(|value| value.resolver == resolver_id && value.key == key)
    {
        plan.step(spec.id, operation, StepStatus::Pinned);
        plan.external.push(pinned.clone());
        return quote_text(&text, pinned);
    }
    let Some(resolver) = request
        .resolvers
        .iter()
        .find(|resolver| resolver.id() == resolver_id)
    else {
        plan.step(spec.id, operation, StepStatus::Skipped);
        plan.fail(
            spec.id,
            required,
            "resolver_unavailable",
            format!("no {resolver_id} provider is configured; network providers are opt-in"),
        );
        return text;
    };
    if request.mode == PreviewMode::DryRun && !resolver.safe_preview() {
        plan.simulated = true;
        plan.step(spec.id, operation, StepStatus::Simulated);
        plan.diagnose(
            spec.id,
            "resolver_not_called",
            format!(
                "{resolver_id} does not advertise safe preview; the value is resolved and pinned on paste"
            ),
        );
        return text;
    }
    match resolver.resolve(&key) {
        Ok(value) => {
            plan.step(spec.id, operation, StepStatus::Applied);
            let output = quote_text(&text, &value);
            plan.external.push(value);
            output
        }
        Err(message) => {
            plan.step(spec.id, operation, StepStatus::Failed);
            plan.fail(spec.id, required, "resolver_failed", message);
            text
        }
    }
}

/// Plan input that changed since a token was issued.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StaleReason {
    /// Different entry or entry revision.
    EntryRevision,
    /// Effective metadata changed.
    Metadata,
    /// Modifier or transform configuration changed.
    Config,
    /// Modifier choices or step versions changed.
    Modifiers,
    /// A resolved external value changed or was not yet resolved.
    ExternalValue,
    /// The token is not a plan token.
    Malformed,
}

impl StaleReason {
    /// Stable snake-case name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EntryRevision => "entry_revision",
            Self::Metadata => "metadata",
            Self::Config => "config",
            Self::Modifiers => "modifiers",
            Self::ExternalValue => "external_value",
            Self::Malformed => "malformed",
        }
    }
}

/// Inputs a token no longer matches.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StalePlan {
    /// Changed inputs, in token order.
    pub reasons: Vec<StaleReason>,
}

impl From<StalePlan> for ApiError {
    fn from(stale: StalePlan) -> Self {
        let fields = stale
            .reasons
            .iter()
            .map(|reason| FieldError {
                path: "params.token".to_owned(),
                code: format!("stale_{}", reason.as_str()),
                message: format!(
                    "{} changed; preview again",
                    reason.as_str().replace('_', " ")
                ),
            })
            .collect();
        Self::new(ErrorCode::StalePlan, "plan is stale; preview again").with_fields(fields)
    }
}

/// Check a reviewed token against a plan recomputed from current state.
pub fn verify_token(token: &str, current: &PreviewPlan) -> Result<(), StalePlan> {
    const ORDER: [StaleReason; 5] = [
        StaleReason::EntryRevision,
        StaleReason::Metadata,
        StaleReason::Config,
        StaleReason::Modifiers,
        StaleReason::ExternalValue,
    ];
    let parse = |token: &str| -> Option<Vec<String>> {
        let parts: Vec<String> = token
            .strip_prefix(PLAN_TOKEN_PREFIX)?
            .split('.')
            .map(str::to_owned)
            .collect();
        (parts.len() == ORDER.len()).then_some(parts)
    };
    let (Some(reviewed), Some(now)) = (parse(token), parse(&current.token)) else {
        return Err(StalePlan {
            reasons: vec![StaleReason::Malformed],
        });
    };
    let reasons: Vec<StaleReason> = ORDER
        .iter()
        .zip(reviewed.iter().zip(&now))
        .filter(|(_, (a, b))| a != b)
        .map(|(reason, _)| *reason)
        .collect();
    if reasons.is_empty() {
        Ok(())
    } else {
        Err(StalePlan { reasons })
    }
}

// --- Session state ---------------------------------------------------------

/// A normalized key transition from a platform adapter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyEvent {
    /// Key went down.
    Pressed {
        /// Monotonic adapter sequence.
        seq: u64,
        /// Key.
        key: Key,
    },
    /// Key went up.
    Released {
        /// Monotonic adapter sequence.
        seq: u64,
        /// Key.
        key: Key,
    },
    /// Full set of held modifiers (macOS `flagsChanged`); diffed against the prior set.
    FlagsChanged {
        /// Monotonic adapter sequence.
        seq: u64,
        /// Modifiers held after the change.
        held: Vec<PhysicalKey>,
    },
}

impl KeyEvent {
    const fn seq(&self) -> u64 {
        match self {
            Self::Pressed { seq, .. }
            | Self::Released { seq, .. }
            | Self::FlagsChanged { seq, .. } => *seq,
        }
    }
}

/// Why an event changed nothing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IgnoreReason {
    /// The session already ended.
    SessionEnded,
    /// Sequence number did not increase.
    OutOfOrder,
    /// Key was already down (auto-repeat or missed release).
    Repeat,
    /// Key was not down (missed press).
    NotHeld,
    /// The slot has no modifier available for the selected entry.
    NothingToToggle,
}

/// Identity of one preview computation; stale results are discarded by it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct PreviewTicket {
    /// Session ID.
    pub session: u64,
    /// Selected entry ID.
    pub entry_id: String,
    /// Selected entry revision.
    pub revision: u64,
    /// Increasing preview generation.
    pub generation: u64,
    /// Active modifiers, in slot order.
    pub modifiers: Vec<String>,
}

/// Result of feeding one event to a session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Transition {
    /// Nothing to do.
    None,
    /// A slot changed; compute a preview for the ticket.
    Toggled {
        /// Slot ID.
        slot: String,
        /// Ticket for the new preview.
        ticket: PreviewTicket,
    },
    /// The chord was released under the paste policy; commit the current plan.
    Commit(PreviewTicket),
    /// Escape, or chord release under the cancel policy.
    Cancel,
    /// The event was dropped.
    Ignored(IgnoreReason),
}

#[derive(Clone, Debug)]
struct SlotState {
    binding: SlotBinding,
    available: Vec<String>,
    active: Vec<String>,
}

/// The selected entry's live modifier state while the activation chord is held.
#[derive(Clone, Debug)]
pub struct ModifierSession {
    id: u64,
    hold: Vec<Binding>,
    release_policy: ReleasePolicy,
    slots: Vec<SlotState>,
    held: BTreeSet<PhysicalKey>,
    last_seq: Option<u64>,
    ended: bool,
    generation: u64,
    entry: Option<(String, u64)>,
    unavailable: Vec<Unavailable>,
    accepted: Option<(PreviewTicket, PreviewPlan)>,
    pinned: Vec<ResolvedValue>,
}

impl ModifierSession {
    /// Start a session for an active chord. `held` is the adapter's initial
    /// modifier state; when empty the chord modifiers are assumed held.
    pub fn start(
        id: u64,
        bindings: Bindings,
        caps: &InputCapabilities,
        held: &[PhysicalKey],
    ) -> Result<Self, String> {
        if !caps.release_edges {
            return Err(format!(
                "live modifiers are unavailable on the {} backend: {}",
                caps.backend,
                caps.limitation.unwrap_or("key releases are not observable")
            ));
        }
        let held = if held.is_empty() {
            bindings
                .hold
                .iter()
                .map(|binding| PhysicalKey {
                    key: binding.key,
                    side: binding.side.unwrap_or(Side::Unknown),
                })
                .collect()
        } else {
            held.iter().copied().collect()
        };
        Ok(Self {
            id,
            hold: bindings.hold,
            release_policy: bindings.release_policy,
            slots: bindings
                .slots
                .into_iter()
                .map(|binding| SlotState {
                    binding,
                    available: Vec::new(),
                    active: Vec::new(),
                })
                .collect(),
            held,
            last_seq: None,
            ended: false,
            generation: 0,
            entry: None,
            unavailable: Vec::new(),
            accepted: None,
            pinned: Vec::new(),
        })
    }

    /// Whether the session has ended.
    #[must_use]
    pub const fn ended(&self) -> bool {
        self.ended
    }

    /// Active modifiers in slot order.
    #[must_use]
    pub fn active(&self) -> Vec<String> {
        self.slots
            .iter()
            .flat_map(|slot| slot.active.iter().cloned())
            .collect()
    }

    /// Configured modifiers unavailable for the selected entry, with reasons.
    #[must_use]
    pub fn unavailable(&self) -> &[Unavailable] {
        &self.unavailable
    }

    /// Values pinned by accepted commit-mode previews.
    #[must_use]
    pub fn pinned(&self) -> &[ResolvedValue] {
        &self.pinned
    }

    /// Ticket for the current state.
    #[must_use]
    pub fn ticket(&self) -> PreviewTicket {
        let (entry_id, revision) = self.entry.clone().unwrap_or_default();
        PreviewTicket {
            session: self.id,
            entry_id,
            revision,
            generation: self.generation,
            modifiers: self.active(),
        }
    }

    /// Select an entry, resolving availability and applying each slot's
    /// selection policy. Returns the ticket for the new preview.
    pub fn select(&mut self, entry: &Entry, config: &Config) -> PreviewTicket {
        let (available, unavailable) = available_modifiers(config, entry);
        let changed = self
            .entry
            .as_ref()
            .is_none_or(|(id, revision)| id != entry.id.as_str() || *revision != entry.revision);
        for slot in &mut self.slots {
            slot.available = available
                .iter()
                .find(|(id, _)| *id == slot.binding.id)
                .map(|(_, ids)| ids.clone())
                .unwrap_or_default();
            if changed && slot.binding.selection_policy == SelectionPolicy::Reset {
                slot.active.clear();
            } else {
                let available = &slot.available;
                slot.active.retain(|id| available.contains(id));
            }
        }
        self.unavailable = unavailable;
        self.entry = Some((entry.id.as_str().to_owned(), entry.revision));
        self.generation += 1;
        self.ticket()
    }

    /// Accept a computed preview if its ticket is still current; stale
    /// generations, sessions, and entry revisions are discarded.
    pub fn offer(&mut self, ticket: &PreviewTicket, plan: PreviewPlan) -> bool {
        if self.ended || *ticket != self.ticket() {
            return false;
        }
        for value in &plan.external_values {
            if !self.pinned.contains(value) {
                self.pinned.push(value.clone());
            }
        }
        self.accepted = Some((ticket.clone(), plan));
        true
    }

    /// The accepted preview for the current state, if one has arrived.
    #[must_use]
    pub fn current_plan(&self) -> Option<&PreviewPlan> {
        self.accepted
            .as_ref()
            .filter(|(ticket, _)| *ticket == self.ticket())
            .map(|(_, plan)| plan)
    }

    /// Feed one normalized key transition.
    pub fn handle(&mut self, event: &KeyEvent) -> Transition {
        if self.ended {
            return Transition::Ignored(IgnoreReason::SessionEnded);
        }
        let seq = event.seq();
        if self.last_seq.is_some_and(|last| seq <= last) {
            return Transition::Ignored(IgnoreReason::OutOfOrder);
        }
        self.last_seq = Some(seq);
        match event {
            KeyEvent::Pressed { key, .. } => match key {
                Key::Escape => self.finish(false),
                Key::Modifier(key) => self.press(*key),
                Key::Other(_) => Transition::None,
            },
            KeyEvent::Released { key, .. } => match key {
                Key::Modifier(key) => self.release(*key),
                Key::Escape | Key::Other(_) => Transition::None,
            },
            KeyEvent::FlagsChanged { held, .. } => {
                let now: BTreeSet<PhysicalKey> = held.iter().copied().collect();
                let released: Vec<PhysicalKey> = self
                    .held
                    .iter()
                    .filter(|key| !now.iter().any(|other| other.same(**key)))
                    .copied()
                    .collect();
                let pressed: Vec<PhysicalKey> = now
                    .iter()
                    .filter(|key| !self.held.iter().any(|other| other.same(**key)))
                    .copied()
                    .collect();
                let mut outcome = Transition::None;
                for key in released {
                    outcome = strongest(outcome, self.release(key));
                }
                for key in pressed {
                    if self.ended {
                        break;
                    }
                    outcome = strongest(outcome, self.press(key));
                }
                outcome
            }
        }
    }

    fn press(&mut self, key: PhysicalKey) -> Transition {
        if self.held.iter().any(|held| held.same(key)) {
            return Transition::Ignored(IgnoreReason::Repeat);
        }
        let Some(index) = self
            .slots
            .iter()
            .position(|slot| slot.binding.binding.matches(key))
        else {
            self.held.insert(key);
            return Transition::None;
        };
        let binding = self.slots[index].binding.binding;
        let was_down = self.held.iter().any(|held| binding.matches(*held));
        self.held.insert(key);
        if was_down {
            return Transition::None;
        }
        let slot = &mut self.slots[index];
        if slot.available.is_empty() {
            return Transition::Ignored(IgnoreReason::NothingToToggle);
        }
        slot.active = match slot.binding.mode {
            SlotMode::Exclusive => {
                let next = slot.active.first().map_or(0, |current| {
                    slot.available
                        .iter()
                        .position(|id| id == current)
                        .map_or(0, |position| position + 1)
                });
                slot.available.get(next).cloned().into_iter().collect()
            }
            SlotMode::Multi if slot.active.is_empty() => slot.available.clone(),
            SlotMode::Multi => Vec::new(),
        };
        let id = slot.binding.id.clone();
        self.generation += 1;
        Transition::Toggled {
            slot: id,
            ticket: self.ticket(),
        }
    }

    fn release(&mut self, key: PhysicalKey) -> Transition {
        let before = self.held.len();
        self.held.retain(|held| !held.same(key));
        if self.held.len() == before {
            return Transition::Ignored(IgnoreReason::NotHeld);
        }
        let chord_held = self
            .hold
            .iter()
            .any(|binding| self.held.iter().any(|held| binding.matches(*held)));
        if self.hold.is_empty() || chord_held {
            return Transition::None;
        }
        self.finish(self.release_policy == ReleasePolicy::Paste)
    }

    fn finish(&mut self, paste: bool) -> Transition {
        self.ended = true;
        if paste {
            Transition::Commit(self.ticket())
        } else {
            Transition::Cancel
        }
    }
}

const fn rank(transition: &Transition) -> u8 {
    match transition {
        Transition::Commit(_) | Transition::Cancel => 3,
        Transition::Toggled { .. } => 2,
        Transition::None => 1,
        Transition::Ignored(_) => 0,
    }
}

fn strongest(a: Transition, b: Transition) -> Transition {
    if rank(&b) >= rank(&a) {
        b
    } else {
        a
    }
}
