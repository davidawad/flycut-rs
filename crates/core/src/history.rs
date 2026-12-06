//! Clipboard history with deduplication and bounded retention.

use crate::file_store::RepresentationEntry;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Stable opaque identity for a captured history entry.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(transparent)]
pub struct EntryId(String);

impl EntryId {
    /// Generate a globally unique opaque entry identity.
    #[must_use]
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }

    /// Borrow the serialized identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for EntryId {
    fn default() -> Self {
        Self::new()
    }
}

/// Provider and version that produced a metadata claim.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ClaimProvider {
    /// Stable provider identifier.
    pub id: String,
    /// Provider version used for this observation.
    pub version: String,
}

/// Lifecycle state of a metadata observation.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimStatus {
    /// Observation matches the current entry revision.
    Current,
    /// Observation belongs to an earlier revision.
    Stale,
    /// Provider output failed schema or policy validation.
    Rejected,
    /// Provider failed before producing a claim.
    Failed,
}

/// A typed metadata claim associated with an entry revision.
#[derive(Clone, Debug, Serialize)]
pub struct MetadataClaim {
    /// Registered schema key, or an unknown key retained opaquely.
    pub key: String,
    /// JSON value governed by the registered key schema when known.
    pub value: Value,
    /// Optional provider confidence in the closed interval 0..=1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    /// Provider provenance.
    pub provider: ClaimProvider,
    /// UTC Unix observation time in milliseconds.
    pub observed_at_ms: u64,
    /// Claim state.
    pub status: ClaimStatus,
}

impl PartialEq for MetadataClaim {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.value == other.value
            && self.confidence.map(f64::to_bits) == other.confidence.map(f64::to_bits)
            && self.provider == other.provider
            && self.observed_at_ms == other.observed_at_ms
            && self.status == other.status
    }
}

impl Eq for MetadataClaim {}

impl<'de> Deserialize<'de> for MetadataClaim {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct WireClaim {
            key: String,
            value: Value,
            #[serde(default)]
            confidence: Option<f64>,
            provider: ClaimProvider,
            observed_at_ms: u64,
            status: ClaimStatus,
        }
        let wire = WireClaim::deserialize(deserializer)?;
        let claim = Self {
            key: wire.key,
            value: wire.value,
            confidence: wire.confidence,
            provider: wire.provider,
            observed_at_ms: wire.observed_at_ms,
            status: wire.status,
        };
        validate_claim(&claim).map_err(serde::de::Error::custom)?;
        Ok(claim)
    }
}

/// Diagnostic from a metadata provider that did not produce a claim.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MetadataDiagnostic {
    /// Provider that reported the diagnostic.
    pub provider: ClaimProvider,
    /// Stable diagnostic code.
    pub code: String,
    /// Human-readable diagnostic detail.
    pub message: String,
}

/// Metadata envelope attached to an entry revision.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct EntryMetadata {
    /// Current and historical claims, including unknown keys.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claims: Vec<MetadataClaim>,
    /// Provider failures and other non-claim diagnostics.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<MetadataDiagnostic>,
    /// Ephemeral modifier state for bezel rendering; never persisted or exposed as metadata.
    #[serde(skip)]
    pub active_modifiers: Vec<String>,
}

/// JSON value class accepted by a claim schema.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClaimValueType {
    /// JSON object.
    Object,
    /// JSON string.
    String,
    /// JSON number.
    Number,
    /// JSON boolean.
    Boolean,
    /// JSON array.
    Array,
}

/// Schema descriptor for a known claim key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClaimSchema {
    /// Stable claim key.
    pub key: &'static str,
    /// Required top-level JSON value class.
    pub value_type: ClaimValueType,
    /// Required object fields (empty for non-object claims).
    pub required_fields: &'static [&'static str],
}

const CLAIM_SCHEMAS: &[ClaimSchema] = &[
    ClaimSchema {
        key: "source.app",
        value_type: ClaimValueType::Object,
        required_fields: &["platform"],
    },
    ClaimSchema {
        key: "source.window",
        value_type: ClaimValueType::Object,
        required_fields: &[],
    },
    ClaimSchema {
        key: "capture.time",
        value_type: ClaimValueType::Object,
        required_fields: &["utc_ms"],
    },
    ClaimSchema {
        key: "content.size",
        value_type: ClaimValueType::Object,
        required_fields: &["byte_count"],
    },
    ClaimSchema {
        key: "content.code",
        value_type: ClaimValueType::Object,
        required_fields: &["language"],
    },
    ClaimSchema {
        key: "content.url",
        value_type: ClaimValueType::Object,
        required_fields: &["canonical"],
    },
    ClaimSchema {
        key: "content.citation",
        value_type: ClaimValueType::Object,
        required_fields: &[],
    },
    ClaimSchema {
        key: "content.ticker",
        value_type: ClaimValueType::Object,
        required_fields: &["symbol"],
    },
    ClaimSchema {
        key: "content.prose",
        value_type: ClaimValueType::Object,
        required_fields: &["language"],
    },
    ClaimSchema {
        key: "content.path",
        value_type: ClaimValueType::Object,
        required_fields: &["normalized"],
    },
    ClaimSchema {
        key: "content.email",
        value_type: ClaimValueType::Object,
        required_fields: &["address"],
    },
    ClaimSchema {
        key: "content.color",
        value_type: ClaimValueType::Object,
        required_fields: &["color_space"],
    },
    ClaimSchema {
        key: "content.number",
        value_type: ClaimValueType::Object,
        required_fields: &["value"],
    },
    ClaimSchema {
        key: "content.json",
        value_type: ClaimValueType::Object,
        required_fields: &["parse_status"],
    },
    ClaimSchema {
        key: "content.csv",
        value_type: ClaimValueType::Object,
        required_fields: &["parse_status"],
    },
];

/// Return the schema for a built-in claim key.
#[must_use]
pub fn claim_schema(key: &str) -> Option<&'static ClaimSchema> {
    CLAIM_SCHEMAS.iter().find(|schema| schema.key == key)
}

/// Validate a claim's confidence and known-key payload. Unknown keys are accepted and retained.
pub fn validate_claim(claim: &MetadataClaim) -> Result<(), String> {
    if claim
        .confidence
        .is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value))
    {
        return Err("confidence must be between 0 and 1".into());
    }
    let Some(schema) = claim_schema(&claim.key) else {
        return Ok(());
    };
    let valid_type = match schema.value_type {
        ClaimValueType::Object => claim.value.is_object(),
        ClaimValueType::String => claim.value.is_string(),
        ClaimValueType::Number => claim.value.is_number(),
        ClaimValueType::Boolean => claim.value.is_boolean(),
        ClaimValueType::Array => claim.value.is_array(),
    };
    if !valid_type {
        return Err(format!(
            "{} requires a {:?} value",
            schema.key, schema.value_type
        ));
    }
    if let Some(object) = claim.value.as_object() {
        for field in schema.required_fields {
            let Some(value) = object.get(*field) else {
                return Err(format!("{} requires field {field}", schema.key));
            };
            let field_is_valid = match (*field, schema.key) {
                ("utc_ms" | "byte_count" | "character_count", _) => value.is_u64(),
                (
                    "canonical" | "language" | "symbol" | "normalized" | "address" | "color_space"
                    | "parse_status" | "platform",
                    _,
                ) => value.is_string(),
                ("value", "content.number") => value.is_number() || value.is_string(),
                _ => true,
            };
            if !field_is_valid {
                return Err(format!(
                    "{}.{} has an invalid value type",
                    schema.key, field
                ));
            }
        }
    }
    Ok(())
}

fn stale_claims(metadata: &mut EntryMetadata) {
    for claim in &mut metadata.claims {
        if claim.status == ClaimStatus::Current {
            claim.status = ClaimStatus::Stale;
        }
    }
}

/// Image metadata stored in history. Image bytes live in the content-addressed image store.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ImageEntry {
    /// SHA-256 digest used as the content address.
    pub hash: String,
    /// Clipboard MIME representation used when captured.
    pub mime: String,
    /// Original image width in pixels.
    pub width: u32,
    /// Original image height in pixels.
    pub height: u32,
    /// Original payload size in bytes.
    pub size_bytes: u64,
    /// Decoded thumbnail PNG, loaded from the image store and never serialized.
    #[serde(skip)]
    pub thumbnail_png: Vec<u8>,
}

/// A copied file represented by its original path and an optional OS preview.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FileEntry {
    /// Original filesystem path, used to restore file paste semantics.
    pub paths: Vec<String>,
    /// Human-readable name of the first file or folder.
    pub name: String,
    /// File kind description, usually a UTI or extension.
    pub kind: String,
    /// Sum of the copied file sizes in bytes.
    pub size_bytes: u64,
    /// Quick Look thumbnail PNG, loaded at runtime and omitted from history JSON.
    #[serde(skip)]
    pub preview_png: Vec<u8>,
}

/// One clipboard item.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Entry {
    /// Stable identity independent of history position and favorite state.
    #[serde(default)]
    pub id: EntryId,
    /// Monotonically increasing content revision.
    #[serde(default = "initial_revision")]
    pub revision: u64,
    /// Typed claims and provider diagnostics for this entry.
    #[serde(default)]
    pub metadata: EntryMetadata,
    /// Clipboard content.
    pub text: String,
    /// Unix time in milliseconds when first captured.
    pub captured_at_ms: u64,
    /// Whether this item is pinned as a favorite.
    pub favorite: bool,
    /// Image metadata; the image payload itself is stored outside history JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageEntry>,
    /// Copied file metadata; original files remain at their paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<FileEntry>,
    /// Opaque original clipboard representations such as HTML or RTF.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub representations: Vec<RepresentationEntry>,
}

fn initial_revision() -> u64 {
    1
}

/// Ordered clipboard history, newest first.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct History {
    entries: Vec<Entry>,
}

impl History {
    /// Create empty history.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Borrow entries newest first.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Find a mutable entry by stable identity.
    pub fn entry_mut(&mut self, id: &EntryId) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|entry| &entry.id == id)
    }

    /// Attach a stored original representation to an existing clipboard entry.
    pub fn attach_representation(
        &mut self,
        index: usize,
        representation: RepresentationEntry,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(index) else {
            return false;
        };
        if entry.representations.contains(&representation) {
            return true;
        }
        entry
            .representations
            .retain(|stored| stored.mime != representation.mime);
        entry.representations.push(representation);
        entry.bump_revision();
        true
    }

    /// Is history empty?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Capture clipboard text unless it is empty or marked sensitive by the platform.
    pub fn capture(
        &mut self,
        text: String,
        captured_at_ms: u64,
        limit: usize,
        remove_duplicates: bool,
    ) -> bool {
        if text.is_empty() || limit == 0 {
            return false;
        }
        if remove_duplicates {
            self.entries.retain(|entry| {
                entry.image.is_some() || entry.file.is_some() || entry.text != text
            });
        }
        self.entries.insert(
            0,
            Entry {
                id: EntryId::new(),
                revision: 1,
                metadata: EntryMetadata::default(),
                text,
                captured_at_ms,
                favorite: false,
                image: None,
                file: None,
                representations: Vec::new(),
            },
        );
        self.entries.truncate(limit);
        if let Some(entry) = self.entries.first_mut() {
            crate::providers::enrich_entry(entry, None, None);
        }
        true
    }

    /// Capture an image unless it exceeds configured limits or history capacity is zero.
    pub fn capture_image(
        &mut self,
        image: ImageEntry,
        captured_at_ms: u64,
        limit: usize,
        max_entries: usize,
        remove_duplicates: bool,
    ) -> bool {
        self.capture_image_with_text(
            String::new(),
            image,
            captured_at_ms,
            limit,
            max_entries,
            remove_duplicates,
        )
    }

    /// Capture an image with a display line describing its source and metadata.
    pub fn capture_image_with_text(
        &mut self,
        text: String,
        image: ImageEntry,
        captured_at_ms: u64,
        limit: usize,
        max_entries: usize,
        remove_duplicates: bool,
    ) -> bool {
        if limit == 0 || max_entries == 0 {
            return false;
        }
        if remove_duplicates {
            self.entries
                .retain(|entry| entry.image.as_ref().map(|value| &value.hash) != Some(&image.hash));
        }
        self.entries.insert(
            0,
            Entry {
                id: EntryId::new(),
                revision: 1,
                metadata: EntryMetadata::default(),
                text,
                captured_at_ms,
                favorite: false,
                image: Some(image),
                file: None,
                representations: Vec::new(),
            },
        );
        self.entries.truncate(limit);
        let mut image_count = 0;
        self.entries.retain(|entry| {
            if entry.image.is_none() {
                return true;
            }
            image_count += 1;
            image_count <= max_entries
        });
        true
    }

    /// Capture a file copy unless the history capacity or file-entry limit is zero.
    pub fn capture_files(
        &mut self,
        file: FileEntry,
        captured_at_ms: u64,
        limit: usize,
        max_entries: usize,
        remove_duplicates: bool,
    ) -> bool {
        if limit == 0 || max_entries == 0 || file.paths.is_empty() {
            return false;
        }
        if remove_duplicates {
            self.entries
                .retain(|entry| entry.file.as_ref().map(|value| &value.paths) != Some(&file.paths));
        }
        self.entries.insert(
            0,
            Entry {
                id: EntryId::new(),
                revision: 1,
                metadata: EntryMetadata::default(),
                text: file.name.clone(),
                captured_at_ms,
                favorite: false,
                image: None,
                file: Some(file),
                representations: Vec::new(),
            },
        );
        self.entries.truncate(limit);
        let mut file_count = 0;
        self.entries.retain(|entry| {
            if entry.file.is_none() {
                return true;
            }
            file_count += 1;
            file_count <= max_entries
        });
        true
    }

    /// Remove and return an entry at a zero-based index.
    pub fn remove(&mut self, index: usize) -> Option<Entry> {
        (index < self.entries.len()).then(|| self.entries.remove(index))
    }

    /// Promote a selected entry to newest position after paste.
    pub fn pasted(&mut self, index: usize, move_to_top: bool) -> Option<&Entry> {
        if index >= self.entries.len() {
            return None;
        }
        if move_to_top && index != 0 {
            let entry = self.entries.remove(index);
            self.entries.insert(0, entry);
        }
        self.entries.first()
    }

    /// Set favorite state for an entry.
    pub fn set_favorite(&mut self, index: usize, favorite: bool) -> bool {
        if let Some(entry) = self.entries.get_mut(index) {
            entry.favorite = favorite;
            true
        } else {
            false
        }
    }
}

impl Entry {
    /// Replace captured text and advance its content revision, staling prior claims.
    pub fn replace_text(&mut self, text: String) {
        if self.text != text {
            self.text = text;
            self.bump_revision();
        }
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.saturating_add(1);
        stale_claims(&mut self.metadata);
    }

    /// Record a provider failure without changing the usable clipboard entry.
    pub fn record_provider_failure(
        &mut self,
        provider: ClaimProvider,
        code: String,
        message: String,
    ) {
        self.metadata.diagnostics.push(MetadataDiagnostic {
            provider,
            code,
            message,
        });
    }

    /// Add a schema-checked claim, preserving any existing claim with the same key/provider.
    pub fn add_claim(&mut self, claim: MetadataClaim) -> Result<(), String> {
        validate_claim(&claim)?;
        self.metadata
            .claims
            .retain(|existing| existing.key != claim.key || existing.provider != claim.provider);
        self.metadata.claims.push(claim);
        Ok(())
    }
}
