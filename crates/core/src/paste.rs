//! Paste output and replay records derived from a modifier plan.
//!
//! The bezel preview and the clipboard write consume the same
//! [`PreviewPlan`]: its `text/plain` format is the preview text, and render
//! modifiers only add rich formats beside it. A [`PasteRecord`] names every
//! input of the paste (entry revision, metadata snapshot, modifiers, transform
//! versions, external values, output formats, diagnostics) so the same logical
//! paste can be explained and replayed. Records carry digests of the output,
//! never clipboard payloads.

use crate::api::{ApiError, ErrorCode};
use crate::config::Config;
use crate::history::{ClaimProvider, ClaimStatus, Entry};
use crate::modifiers::{
    builtin_modifier, config_digest, metadata_digest, Format, PlanDiagnostic, PlanStep,
    PreviewPlan, ResolvedValue,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Paste record format version.
pub const PASTE_RECORD_VERSION: u32 = 1;
/// MIME type of the plain-text representation every text plan carries first.
pub const PLAIN_TEXT: &str = "text/plain";

/// Clipboard formats a backend's paste adapter can offer for a modifier plan.
///
/// The Linux data-control and X11 selection adapters offer text only; rich
/// formats a plan adds there are recorded as unavailable.
#[must_use]
pub fn supported_formats(backend: &str) -> &'static [&'static str] {
    match backend {
        "macos" => &[PLAIN_TEXT, "text/html", "text/rtf"],
        "wayland" | "x11" | "gnome" | "windows" => &[PLAIN_TEXT],
        _ => &[],
    }
}

/// What the platform should write on commit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PasteContent {
    /// No modifier changed the output: paste through the base path, which
    /// re-offers the entry's captured representations unchanged.
    Base,
    /// Write these formats; `text/plain` is first and matches the preview text.
    Formats(Vec<Format>),
    /// A required step failed; nothing is written.
    Blocked,
}

/// Output of committing a plan, with its replay record.
#[derive(Clone, Debug, PartialEq)]
pub struct PasteOutput {
    /// The plan that produced the preview and this output.
    pub plan: PreviewPlan,
    /// What to write.
    pub content: PasteContent,
    /// Replay record for the paste.
    pub record: PasteRecord,
}

impl PasteOutput {
    /// Derive the paste output for `entry` from `plan`.
    #[must_use]
    pub fn from_plan(entry: &Entry, config: &Config, plan: PreviewPlan) -> Self {
        let content = if plan.blocked {
            PasteContent::Blocked
        } else if plan.modifiers.is_empty() {
            PasteContent::Base
        } else {
            PasteContent::Formats(plan.formats.clone())
        };
        let record = PasteRecord::new(entry, config, &plan, &content);
        Self {
            plan,
            content,
            record,
        }
    }

    /// The plain text to paste, when the output carries formats.
    #[must_use]
    pub fn plain_text(&self) -> Option<&str> {
        match &self.content {
            PasteContent::Formats(formats) => formats
                .iter()
                .find(|format| format.mime == PLAIN_TEXT)
                .map(|format| format.data.as_str()),
            PasteContent::Base | PasteContent::Blocked => None,
        }
    }

    /// Record which formats the platform wrote. Formats outside `supported`
    /// are reported unavailable with a diagnostic rather than silently dropped.
    pub fn written_by(&mut self, backend: &str, supported: &[&str]) {
        let PasteContent::Formats(formats) = &self.content else {
            return;
        };
        let mut written = Vec::new();
        let mut unavailable = Vec::new();
        for format in formats {
            if supported.contains(&format.mime.as_str()) {
                written.push(format.mime.clone());
            } else {
                unavailable.push(format.mime.clone());
                self.record.diagnostics.push(PlanDiagnostic {
                    code: "format_unavailable".to_owned(),
                    modifier: String::new(),
                    message: format!(
                        "the {backend} clipboard adapter cannot offer {}; it was not written",
                        format.mime
                    ),
                });
            }
        }
        for format in &mut self.record.formats {
            format.written = Some(written.contains(&format.mime));
        }
        self.record.platform = Some(PlatformOutput {
            backend: backend.to_owned(),
            written,
            unavailable,
        });
    }
}

/// A metadata claim as it was when the paste was planned.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ClaimSnapshot {
    /// Claim key.
    pub key: String,
    /// Typed value.
    pub value: Value,
    /// Confidence, where meaningful.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    /// Provider and version.
    pub provider: ClaimProvider,
}

/// Effective metadata the plan was computed against.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct MetadataSnapshot {
    /// Digest bound into the plan token.
    pub digest: String,
    /// Current claims, sorted by key and provider.
    pub claims: Vec<ClaimSnapshot>,
}

impl MetadataSnapshot {
    /// Snapshot of `entry`'s current claims.
    #[must_use]
    pub fn of(entry: &Entry) -> Self {
        let mut claims: Vec<ClaimSnapshot> = entry
            .metadata
            .claims
            .iter()
            .filter(|claim| claim.status == ClaimStatus::Current)
            .map(|claim| ClaimSnapshot {
                key: claim.key.clone(),
                value: claim.value.clone(),
                confidence: claim.confidence,
                provider: claim.provider.clone(),
            })
            .collect();
        claims.sort_by(|a, b| (&a.key, &a.provider.id).cmp(&(&b.key, &b.provider.id)));
        Self {
            digest: metadata_digest(entry),
            claims,
        }
    }
}

/// A modifier and the version that ran.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ModifierVersion {
    /// Modifier ID.
    pub id: String,
    /// Modifier version.
    pub version: u32,
}

/// One output format, identified by digest rather than payload.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FormatRecord {
    /// MIME type.
    pub mime: String,
    /// Payload length in bytes.
    pub bytes: usize,
    /// SHA-256 of the payload, lowercase hex.
    pub sha256: String,
    /// Whether the platform wrote it; `None` until the platform reports.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written: Option<bool>,
}

impl FormatRecord {
    fn of(format: &Format) -> Self {
        Self {
            mime: format.mime.clone(),
            bytes: format.data.len(),
            sha256: format!("{:x}", Sha256::digest(format.data.as_bytes())),
            written: None,
        }
    }
}

/// What the platform adapter wrote.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PlatformOutput {
    /// Backend name (`macos`, `wayland`, `x11`).
    pub backend: String,
    /// MIME types written to the clipboard.
    pub written: Vec<String>,
    /// MIME types the plan produced but the platform could not offer.
    pub unavailable: Vec<String>,
}

/// Everything needed to explain and replay one paste.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PasteRecord {
    /// Record format version.
    pub record_version: u32,
    /// Plan token reviewed in the preview.
    pub plan_token: String,
    /// Entry ID.
    pub entry_id: String,
    /// Exact entry revision.
    pub revision: u64,
    /// Effective metadata at planning time.
    pub metadata: MetadataSnapshot,
    /// Digest of the modifier and transform configuration.
    pub config_digest: String,
    /// Applied modifiers and versions, in slot order.
    pub modifiers: Vec<ModifierVersion>,
    /// Operations (transforms, renderers, providers) with versions and outcomes.
    pub steps: Vec<PlanStep>,
    /// External values pinned into the plan; replay reuses them.
    pub external_values: Vec<ResolvedValue>,
    /// Output formats, `text/plain` first; empty for a base or blocked paste.
    pub formats: Vec<FormatRecord>,
    /// Whether the base path pasted the entry's captured representations.
    pub base: bool,
    /// Captured representations kept in history but not offered beside modified output.
    pub base_representations: Vec<String>,
    /// Plan, input, and platform diagnostics.
    pub diagnostics: Vec<PlanDiagnostic>,
    /// What the platform wrote, once known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<PlatformOutput>,
}

impl PasteRecord {
    fn new(entry: &Entry, config: &Config, plan: &PreviewPlan, content: &PasteContent) -> Self {
        let formats = match content {
            PasteContent::Formats(formats) => formats.iter().map(FormatRecord::of).collect(),
            PasteContent::Base | PasteContent::Blocked => Vec::new(),
        };
        let base_representations = match content {
            PasteContent::Formats(_) => entry
                .representations
                .iter()
                .map(|representation| representation.mime.clone())
                .collect(),
            PasteContent::Base | PasteContent::Blocked => Vec::new(),
        };
        Self {
            record_version: PASTE_RECORD_VERSION,
            plan_token: plan.token.clone(),
            entry_id: plan.entry_id.clone(),
            revision: plan.revision,
            metadata: MetadataSnapshot::of(entry),
            config_digest: config_digest(config),
            modifiers: plan
                .modifiers
                .iter()
                .map(|id| ModifierVersion {
                    id: id.clone(),
                    version: builtin_modifier(id).map_or(0, |spec| spec.version),
                })
                .collect(),
            steps: plan.steps.clone(),
            external_values: plan.external_values.clone(),
            formats,
            base: matches!(content, PasteContent::Base),
            base_representations,
            diagnostics: plan.diagnostics.clone(),
            platform: None,
        }
    }

    /// Modifier IDs to request when replaying this record.
    #[must_use]
    pub fn modifier_ids(&self) -> Vec<String> {
        self.modifiers
            .iter()
            .map(|modifier| modifier.id.clone())
            .collect()
    }

    /// Check that a plan recomputed for replay reproduces this record's
    /// logical output. Returns the mismatched fields.
    pub fn verify_replay(&self, plan: &PreviewPlan) -> Result<(), Vec<&'static str>> {
        let mut mismatches = Vec::new();
        if plan.entry_id != self.entry_id || plan.revision != self.revision {
            mismatches.push("revision");
        }
        if plan.token != self.plan_token {
            mismatches.push("plan_token");
        }
        // Steps compare by operation and version: a replay reuses pinned
        // values, so a resolver step reads `pinned` where it was `applied`.
        let operations = |steps: &[PlanStep]| -> Vec<(String, String, u32)> {
            steps
                .iter()
                .map(|step| (step.modifier.clone(), step.operation.clone(), step.version))
                .collect()
        };
        if operations(&plan.steps) != operations(&self.steps) {
            mismatches.push("steps");
        }
        if !self.base {
            let formats: Vec<FormatRecord> = plan.formats.iter().map(FormatRecord::of).collect();
            let same = formats.len() == self.formats.len()
                && formats
                    .iter()
                    .zip(&self.formats)
                    .all(|(a, b)| a.mime == b.mime && a.bytes == b.bytes && a.sha256 == b.sha256);
            if !same {
                mismatches.push("formats");
            }
        }
        if mismatches.is_empty() {
            Ok(())
        } else {
            Err(mismatches)
        }
    }
}

// --- Stored records and replay ----------------------------------------------

/// Stored paste record ID prefix.
pub const RECORD_ID_PREFIX: &str = "pr1.";
/// Records kept by a [`RecordStore`]; older records are dropped first.
pub const RECORD_RETENTION: usize = 200;
const RECORD_STORE_FORMAT: u32 = 1;
const DEFAULT_RECORD_PAGE: usize = 20;

/// A paste record as kept by the daemon.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct StoredRecord {
    /// Stable record ID (`pr1.<seq>`).
    pub id: String,
    /// Monotonic sequence within the store.
    pub seq: u64,
    /// When the record was stored (UTC milliseconds).
    pub recorded_at_ms: u64,
    /// What produced the paste: `live` (bezel session) or `api` (`paste.commit`).
    pub origin: String,
    /// The record itself.
    pub record: PasteRecord,
}

impl StoredRecord {
    /// Compact, payload-free listing form.
    #[must_use]
    pub fn summary(&self) -> Value {
        let record = &self.record;
        serde_json::json!({
            "id": self.id,
            "seq": self.seq,
            "recorded_at_ms": self.recorded_at_ms,
            "origin": self.origin,
            "entry_id": record.entry_id,
            "revision": record.revision,
            "plan_token": record.plan_token,
            "modifiers": record
                .modifiers
                .iter()
                .map(|modifier| format!("{}@{}", modifier.id, modifier.version))
                .collect::<Vec<_>>(),
            "formats": record.formats.iter().map(|format| &format.mime).collect::<Vec<_>>(),
            "base": record.base,
            "backend": record.platform.as_ref().map(|platform| &platform.backend),
            "unavailable": record
                .platform
                .as_ref()
                .map_or(&[][..], |platform| platform.unavailable.as_slice()),
            "diagnostics": record
                .diagnostics
                .iter()
                .map(|diagnostic| &diagnostic.code)
                .collect::<Vec<_>>(),
        })
    }
}

#[derive(Default, Deserialize, Serialize)]
struct StoreFile {
    format: u32,
    next_seq: u64,
    records: Vec<StoredRecord>,
}

/// Bounded paste record store, persisted as one JSON document when it has a path.
///
/// Records carry digests and metadata snapshots, never clipboard payloads.
#[derive(Debug, Default)]
pub struct RecordStore {
    path: Option<std::path::PathBuf>,
    records: Vec<StoredRecord>,
    next_seq: u64,
}

impl RecordStore {
    /// A store that is not persisted.
    #[must_use]
    pub fn in_memory() -> Self {
        Self {
            path: None,
            records: Vec::new(),
            next_seq: 1,
        }
    }

    /// Open the store at `path`. A missing or unreadable file starts empty; an
    /// unreadable one is replaced on the next write.
    #[must_use]
    pub fn open(path: std::path::PathBuf) -> Self {
        let file: StoreFile = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .filter(|file: &StoreFile| file.format == RECORD_STORE_FORMAT)
            .unwrap_or_default();
        let next_seq = file
            .records
            .iter()
            .map(|record| record.seq + 1)
            .chain([file.next_seq, 1])
            .max()
            .unwrap_or(1);
        Self {
            path: Some(path),
            records: file.records,
            next_seq,
        }
    }

    /// Stored records, oldest first.
    #[must_use]
    pub fn records(&self) -> &[StoredRecord] {
        &self.records
    }

    /// Record by ID.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&StoredRecord> {
        self.records.iter().find(|record| record.id == id)
    }

    /// Most recent record.
    #[must_use]
    pub fn latest(&self) -> Option<&StoredRecord> {
        self.records.last()
    }

    /// Store `record`, dropping the oldest beyond [`RECORD_RETENTION`].
    ///
    /// # Errors
    /// Returns the I/O error when the store cannot be persisted; the record is
    /// still kept in memory.
    pub fn append(
        &mut self,
        origin: &str,
        record: PasteRecord,
        now_ms: u64,
    ) -> std::io::Result<StoredRecord> {
        let seq = self.next_seq;
        self.next_seq += 1;
        let stored = StoredRecord {
            id: format!("{RECORD_ID_PREFIX}{seq}"),
            seq,
            recorded_at_ms: now_ms,
            origin: origin.to_owned(),
            record,
        };
        self.records.push(stored.clone());
        let excess = self.records.len().saturating_sub(RECORD_RETENTION);
        self.records.drain(..excess);
        self.persist()?;
        Ok(stored)
    }

    /// Drop records whose entry no longer exists in history.
    ///
    /// # Errors
    /// Returns the I/O error when the store cannot be persisted.
    pub fn retain_entries(&mut self, exists: impl Fn(&str) -> bool) -> std::io::Result<()> {
        let before = self.records.len();
        self.records
            .retain(|stored| exists(&stored.record.entry_id));
        if self.records.len() == before {
            Ok(())
        } else {
            self.persist()
        }
    }

    fn persist(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = StoreFile {
            format: RECORD_STORE_FORMAT,
            next_seq: self.next_seq,
            records: self.records.clone(),
        };
        let bytes = serde_json::to_vec(&file).map_err(std::io::Error::other)?;
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, bytes)?;
        std::fs::rename(&temporary, path)
    }

    /// Serve `paste.records`: compact summaries, newest first, with a cursor.
    ///
    /// # Errors
    /// Returns `invalid_cursor` for a malformed cursor.
    pub fn list(&self, params: &Value) -> Result<Value, ApiError> {
        let limit = params["limit"]
            .as_u64()
            .and_then(|limit| usize::try_from(limit).ok())
            .unwrap_or(DEFAULT_RECORD_PAGE)
            .max(1);
        let before = match params["cursor"].as_str() {
            None => u64::MAX,
            Some(cursor) => cursor
                .strip_prefix(RECORD_ID_PREFIX)
                .and_then(|seq| seq.parse::<u64>().ok())
                .ok_or_else(|| ApiError::new(ErrorCode::InvalidCursor, "cursor is malformed"))?,
        };
        let entry_id = params["entry_id"].as_str();
        let matching: Vec<&StoredRecord> = self
            .records
            .iter()
            .rev()
            .filter(|stored| stored.seq < before)
            .filter(|stored| entry_id.is_none_or(|id| stored.record.entry_id == id))
            .collect();
        let page: Vec<&StoredRecord> = matching.iter().take(limit).copied().collect();
        let cursor = (matching.len() > page.len())
            .then(|| page.last().map(|stored| stored.id.clone()))
            .flatten();
        Ok(serde_json::json!({
            "records": page.iter().map(|stored| stored.summary()).collect::<Vec<_>>(),
            "cursor": cursor,
        }))
    }

    /// Serve the record operations a daemon owns: `paste.records`,
    /// `paste.record`, and the internal `paste.records.append`. Returns `None`
    /// for any other method.
    pub fn serve(
        &mut self,
        method: &str,
        params: &Value,
        now_ms: u64,
    ) -> Option<Result<Value, ApiError>> {
        Some(match method {
            "paste.records" => self.list(params),
            "paste.record" => {
                let found = match params["id"].as_str() {
                    Some(id) => self.get(id),
                    None => self.latest(),
                };
                found
                    .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "no such paste record"))
                    .and_then(|stored| {
                        serde_json::to_value(stored).map_err(|error| {
                            ApiError::new(ErrorCode::ActionFailed, error.to_string())
                        })
                    })
            }
            "paste.records.append" => {
                serde_json::from_value::<PasteRecord>(params["record"].clone())
                    .map_err(|error| ApiError::new(ErrorCode::InvalidParams, error.to_string()))
                    .and_then(|record| {
                        let origin = params["origin"].as_str().unwrap_or("api");
                        self.append(origin, record, now_ms).map_err(|error| {
                            ApiError::new(ErrorCode::ActionFailed, error.to_string())
                        })
                    })
                    .map(|stored| serde_json::json!({"id": stored.id, "seq": stored.seq}))
            }
            _ => return None,
        })
    }
}

/// Outcome of replaying a stored record against current history.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ReplayReport {
    /// Replayed record ID.
    pub record_id: String,
    /// Whether the recomputed plan reproduces the recorded logical output.
    pub reproduced: bool,
    /// Record fields the replay did not reproduce (`revision`, `plan_token`, `steps`, `formats`).
    pub mismatches: Vec<&'static str>,
    /// Token of the recomputed plan.
    pub plan_token: String,
    /// Whether the record was a base (unmodified) paste.
    pub base: bool,
    /// Logical output of the replayed plan, by digest, `text/plain` first.
    pub formats: Vec<FormatRecord>,
    /// External values reused from the record instead of resolving again.
    pub pinned: Vec<ResolvedValue>,
    /// Steps of the replayed plan.
    pub steps: Vec<PlanStep>,
    /// What the platform wrote and could not offer at the original paste,
    /// kept apart from the logical output above.
    pub platform: Option<PlatformOutput>,
}

/// Replay `stored` against `entry` under `config`.
///
/// The plan is recomputed in commit mode with the record's external values
/// pinned and no resolvers, so nothing is fetched again and nothing is
/// written. Platform output stays as recorded.
#[must_use]
pub fn replay(stored: &StoredRecord, entry: &Entry, config: &Config) -> ReplayReport {
    let record = &stored.record;
    let modifiers = record.modifier_ids();
    let plan = crate::modifiers::preview(&crate::modifiers::PreviewRequest {
        entry,
        config,
        modifiers: &modifiers,
        mode: crate::modifiers::PreviewMode::Commit,
        resolvers: &[],
        pinned: &record.external_values,
    });
    let mismatches = record.verify_replay(&plan).err().unwrap_or_default();
    ReplayReport {
        record_id: stored.id.clone(),
        reproduced: mismatches.is_empty(),
        mismatches,
        plan_token: plan.token.clone(),
        base: record.base,
        formats: if record.base {
            Vec::new()
        } else {
            plan.formats.iter().map(FormatRecord::of).collect()
        },
        pinned: plan.external_values,
        steps: plan.steps,
        platform: record.platform.clone(),
    }
}
