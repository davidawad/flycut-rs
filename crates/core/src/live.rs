//! Live modifier sessions attached to the bezel.
//!
//! Platform glue owns one [`LiveModifiers`] per daemon. It starts a session
//! when the bezel shows, feeds normalized [`KeyEvent`]s from the platform
//! adapters in [`crate::input`], reports selection changes, and asks for the
//! [`PasteOutput`] on commit. Each toggle recomputes the preview from the
//! entry snapshot; the bezel draws [`BezelPreview::text`] and the paste writes
//! the formats of the same plan.

use crate::api::FieldError;
use crate::config::Config;
use crate::history::Entry;
use crate::input::{Adapted, AdapterNote, ReservedKey};
use crate::modifiers::{
    self, activation_chord, builtin_modifier, verify_token, Bindings, ExternalResolver,
    IgnoreReason, InputCapabilities, KeyEvent, ModifierSession, PhysicalKey, PlanDiagnostic,
    PreviewMode, PreviewPlan, PreviewRequest, StaleReason, Transition, Unavailable,
};
use crate::paste::PasteOutput;
use crate::registry::Platform;
use serde::Serialize;

/// Active modifier shown in the bezel.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ActiveModifier {
    /// Modifier ID.
    pub id: String,
    /// Short label.
    pub label: String,
}

/// What the bezel draws for the current live state.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BezelPreview {
    /// Entry ID.
    pub entry_id: String,
    /// Entry revision.
    pub revision: u64,
    /// Preview generation.
    pub generation: u64,
    /// Plan token the paste will use.
    pub token: String,
    /// Preview text (the plan's `text/plain`).
    pub text: String,
    /// Active modifiers.
    pub modifiers: Vec<ActiveModifier>,
    /// MIME types the paste will offer.
    pub formats: Vec<String>,
    /// Configured modifiers unavailable for this entry, with reasons.
    pub unavailable: Vec<Unavailable>,
    /// Plan diagnostics.
    pub diagnostics: Vec<PlanDiagnostic>,
    /// Whether a required step failed and paste is blocked.
    pub blocked: bool,
}

impl BezelPreview {
    fn new(plan: &PreviewPlan, generation: u64, unavailable: &[Unavailable]) -> Self {
        Self {
            entry_id: plan.entry_id.clone(),
            revision: plan.revision,
            generation,
            token: plan.token.clone(),
            text: plan.text.clone(),
            modifiers: plan
                .modifiers
                .iter()
                .map(|id| ActiveModifier {
                    id: id.clone(),
                    label: builtin_modifier(id)
                        .map_or_else(|| id.clone(), |spec| spec.label.to_owned()),
                })
                .collect(),
            formats: plan
                .formats
                .iter()
                .map(|format| format.mime.clone())
                .collect(),
            unavailable: unavailable.to_vec(),
            diagnostics: plan.diagnostics.clone(),
            blocked: plan.blocked,
        }
    }

    /// Compact label of the active modifiers, such as `Pretty · Highlight`.
    #[must_use]
    pub fn summary(&self) -> Option<String> {
        (!self.modifiers.is_empty()).then(|| {
            self.modifiers
                .iter()
                .map(|modifier| modifier.label.as_str())
                .collect::<Vec<_>>()
                .join(" · ")
        })
    }

    /// A display copy of `entry` showing the preview text. The entry itself,
    /// and so history and its captured representations, is never modified.
    #[must_use]
    pub fn display(&self, entry: &Entry) -> Entry {
        let mut shown = entry.clone();
        if entry.id.as_str() == self.entry_id && entry.revision == self.revision {
            shown.text.clone_from(&self.text);
            shown.metadata.active_modifiers = self
                .modifiers
                .iter()
                .map(|modifier| modifier.id.clone())
                .collect();
        }
        shown
    }
}

/// Result of feeding input to a live session.
#[derive(Clone, Debug, PartialEq)]
pub enum LiveUpdate {
    /// Nothing changed.
    None,
    /// The preview changed; redraw the bezel.
    Preview(BezelPreview),
    /// The chord was released under the paste policy.
    Commit,
    /// Escape, or chord release under the cancel policy.
    Cancel,
    /// The event was dropped by the session.
    Ignored(IgnoreReason),
}

fn rank(update: &LiveUpdate) -> u8 {
    match update {
        LiveUpdate::Commit | LiveUpdate::Cancel => 3,
        LiveUpdate::Preview(_) => 2,
        LiveUpdate::None => 1,
        LiveUpdate::Ignored(_) => 0,
    }
}

/// External value providers a live session may call.
///
/// Built from configuration: the finance quote resolver is present only when
/// the finance pack, a quote command, and `allow_network` are all configured.
/// Previews never call a provider without safe preview; the paste resolves
/// and pins the value, and replay reuses the pinned value.
#[derive(Default)]
pub struct Resolvers(Vec<Box<dyn ExternalResolver + Send>>);

impl Resolvers {
    /// Providers enabled by `config`; empty by default.
    #[must_use]
    pub fn configured(config: &Config) -> Self {
        let mut resolvers = Self::default();
        if let Ok(quote) = crate::finance::configured_quote_resolver(config) {
            resolvers.0.push(Box::new(quote));
        }
        resolvers
    }

    /// Add or replace (by ID) one provider.
    pub fn insert(&mut self, resolver: Box<dyn ExternalResolver + Send>) {
        self.0.retain(|existing| existing.id() != resolver.id());
        self.0.push(resolver);
    }

    /// IDs of the configured providers.
    #[must_use]
    pub fn ids(&self) -> Vec<&str> {
        self.0.iter().map(|resolver| resolver.id()).collect()
    }

    /// Borrowed providers in the form [`PreviewRequest`] takes.
    #[must_use]
    pub fn as_refs(&self) -> Vec<&dyn ExternalResolver> {
        self.0
            .iter()
            .map(|resolver| resolver.as_ref() as &dyn ExternalResolver)
            .collect()
    }
}

impl std::fmt::Debug for Resolvers {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_list().entries(self.ids()).finish()
    }
}

/// Live modifier state for one daemon.
#[derive(Debug)]
pub struct LiveModifiers {
    config: Config,
    resolvers: Resolvers,
    bindings: Bindings,
    caps: InputCapabilities,
    session: Option<ModifierSession>,
    sessions: u64,
    preview: Option<PreviewPlan>,
    notes: Vec<PlanDiagnostic>,
    frozen: bool,
}

impl LiveModifiers {
    /// Validate bindings for `platform`'s chord on the backend described by
    /// `caps`. Slot keys the desktop reserves are rejected too.
    ///
    /// # Errors
    /// Returns field diagnostics when live modifiers cannot run on this backend.
    pub fn new(
        config: &Config,
        platform: Platform,
        caps: InputCapabilities,
        reserved: &[ReservedKey],
    ) -> Result<Self, Vec<FieldError>> {
        if !caps.wired {
            return Err(vec![FieldError {
                path: "modifiers.enabled".to_owned(),
                code: modifiers::UNSUPPORTED_BINDING.to_owned(),
                message: format!(
                    "live modifiers are unavailable on the {} backend: {}",
                    caps.backend,
                    caps.limitation.unwrap_or("no input adapter")
                ),
            }]);
        }
        let (chord, path) = activation_chord(config, platform);
        let bindings = Bindings::from_config(config, &chord, path, &caps);
        let mut reserved =
            crate::input::reserved_conflicts(config, reserved, caps.distinguishes_sides);
        match bindings {
            Ok(bindings) if reserved.is_empty() => Ok(Self {
                config: config.clone(),
                resolvers: Resolvers::configured(config),
                bindings,
                caps,
                session: None,
                sessions: 0,
                preview: None,
                notes: Vec::new(),
                frozen: false,
            }),
            Ok(_) => Err(reserved),
            Err(mut errors) => {
                errors.append(&mut reserved);
                Err(errors)
            }
        }
    }

    /// Use `resolver` for its ID instead of the configured one.
    #[must_use]
    pub fn with_resolver(mut self, resolver: Box<dyn ExternalResolver + Send>) -> Self {
        self.resolvers.insert(resolver);
        self
    }

    /// External value providers this controller calls on paste.
    #[must_use]
    pub const fn resolvers(&self) -> &Resolvers {
        &self.resolvers
    }

    /// Input capabilities of the backend.
    #[must_use]
    pub const fn capabilities(&self) -> &InputCapabilities {
        &self.caps
    }

    /// Whether a session is running and accepting toggles.
    #[must_use]
    pub fn active(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| !session.ended())
            && !self.frozen
    }

    /// The current preview plan, if any.
    #[must_use]
    pub const fn plan(&self) -> Option<&PreviewPlan> {
        self.preview.as_ref()
    }

    /// The bezel preview for the current plan.
    #[must_use]
    pub fn bezel_preview(&self) -> Option<BezelPreview> {
        let session = self.session.as_ref()?;
        let plan = self.preview.as_ref()?;
        Some(BezelPreview::new(
            plan,
            session.ticket().generation,
            session.unavailable(),
        ))
    }

    /// A display copy of `entry` with the preview text, or the entry itself.
    #[must_use]
    pub fn display(&self, entry: &Entry) -> Entry {
        self.bezel_preview()
            .map_or_else(|| entry.clone(), |preview| preview.display(entry))
    }

    /// Start a session when the bezel shows `entry`. `held` is the adapter's
    /// initial modifier state; empty assumes the chord modifiers are held.
    pub fn begin(&mut self, entry: &Entry, held: &[PhysicalKey]) -> LiveUpdate {
        self.sessions += 1;
        self.preview = None;
        self.notes.clear();
        self.frozen = false;
        match ModifierSession::start(self.sessions, self.bindings.clone(), &self.caps, held) {
            Ok(session) => {
                self.session = Some(session);
                self.select(entry)
            }
            Err(message) => {
                self.session = None;
                self.notes.push(PlanDiagnostic {
                    code: "live_unavailable".to_owned(),
                    modifier: String::new(),
                    message,
                });
                LiveUpdate::None
            }
        }
    }

    /// The bezel selected `entry`; applies each slot's selection policy.
    pub fn select(&mut self, entry: &Entry) -> LiveUpdate {
        let Some(session) = self.session.as_mut() else {
            return LiveUpdate::None;
        };
        session.select(entry, &self.config);
        self.recompute(entry)
    }

    /// Feed one normalized event while `entry` is selected.
    pub fn handle(&mut self, entry: &Entry, event: &KeyEvent) -> LiveUpdate {
        if self.frozen {
            return LiveUpdate::Ignored(IgnoreReason::SessionEnded);
        }
        let Some(session) = self.session.as_mut() else {
            return LiveUpdate::Ignored(IgnoreReason::SessionEnded);
        };
        match session.handle(event) {
            Transition::None => LiveUpdate::None,
            Transition::Ignored(reason) => LiveUpdate::Ignored(reason),
            Transition::Toggled { .. } => self.recompute(entry),
            Transition::Commit(_) => LiveUpdate::Commit,
            Transition::Cancel => LiveUpdate::Cancel,
        }
    }

    /// Feed an adapter's output; notes become paste-record diagnostics.
    pub fn apply(&mut self, entry: &Entry, adapted: &Adapted) -> LiveUpdate {
        for note in &adapted.notes {
            if matches!(
                note,
                AdapterNote::MissedPress
                    | AdapterNote::MissedRelease
                    | AdapterNote::UnobservedPress
            ) {
                self.notes.push(PlanDiagnostic {
                    code: "input_".to_owned() + note_code(*note),
                    modifier: String::new(),
                    message: format!(
                        "the {} adapter repaired a {} transition; no toggle was guessed",
                        self.caps.backend,
                        note_code(*note).replace('_', " ")
                    ),
                });
            }
        }
        let mut outcome: Option<LiveUpdate> = None;
        for event in &adapted.events {
            let update = self.handle(entry, event);
            if outcome
                .as_ref()
                .is_none_or(|outcome| rank(&update) >= rank(outcome))
            {
                outcome = Some(update);
            }
        }
        outcome.unwrap_or(LiveUpdate::None)
    }

    /// Keyboard visibility was lost (focus left the bezel). Toggles stop and
    /// the last preview is kept; the bezel's own release path decides paste.
    pub fn input_lost(&mut self, reason: &str) {
        if self.session.is_some() && !self.frozen {
            self.frozen = true;
            self.notes.push(PlanDiagnostic {
                code: "input_lost".to_owned(),
                modifier: String::new(),
                message: format!("{reason}; modifier toggles stopped"),
            });
        }
    }

    /// End the session without pasting.
    pub fn cancel(&mut self) {
        self.session = None;
        self.preview = None;
        self.notes.clear();
        self.frozen = false;
    }

    /// End the session and derive the paste for `entry` from the reviewed plan.
    ///
    /// The plan is recomputed in commit mode. If its token still matches the
    /// reviewed preview, the reviewed plan is pasted; otherwise (entry,
    /// metadata, or config changed) the fresh plan is pasted and the record
    /// says why. Returns `None` when no session is attached to `entry`.
    pub fn commit(&mut self, entry: &Entry) -> Option<PasteOutput> {
        let session = self.session.take()?;
        let reviewed = self.preview.take();
        self.frozen = false;
        let mut notes = std::mem::take(&mut self.notes);
        let ticket = session.ticket();
        if ticket.entry_id != entry.id.as_str() {
            return None;
        }
        let fresh = modifiers::preview(&PreviewRequest {
            entry,
            config: &self.config,
            modifiers: &ticket.modifiers,
            mode: PreviewMode::Commit,
            resolvers: &self.resolvers.as_refs(),
            pinned: session.pinned(),
        });
        let plan = match reviewed {
            Some(reviewed) => match verify_token(&reviewed.token, &fresh) {
                Ok(()) => reviewed,
                Err(stale)
                    if reviewed.simulated && stale.reasons == [StaleReason::ExternalValue] =>
                {
                    notes.push(external_value_resolved());
                    fresh
                }
                Err(stale) => {
                    notes.push(PlanDiagnostic {
                        code: "plan_recomputed".to_owned(),
                        modifier: String::new(),
                        message: format!(
                            "the reviewed preview was stale ({}); the paste used a fresh plan",
                            stale
                                .reasons
                                .iter()
                                .map(|reason| reason.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    });
                    fresh
                }
            },
            None => fresh,
        };
        let mut output = PasteOutput::from_plan(entry, &self.config, plan);
        output.record.diagnostics.extend(notes);
        Some(output)
    }

    fn recompute(&mut self, entry: &Entry) -> LiveUpdate {
        let Some(session) = self.session.as_mut() else {
            return LiveUpdate::None;
        };
        let ticket = session.ticket();
        if ticket.entry_id != entry.id.as_str() || ticket.revision != entry.revision {
            // The caller's entry is not the session's selection; keep the old preview.
            return LiveUpdate::None;
        }
        let plan = modifiers::preview(&PreviewRequest {
            entry,
            config: &self.config,
            modifiers: &ticket.modifiers,
            mode: PreviewMode::DryRun,
            resolvers: &self.resolvers.as_refs(),
            pinned: session.pinned(),
        });
        if !session.offer(&ticket, plan.clone()) {
            return LiveUpdate::None;
        }
        let preview = BezelPreview::new(&plan, ticket.generation, session.unavailable());
        self.preview = Some(plan);
        LiveUpdate::Preview(preview)
    }
}

/// Diagnostic for a paste that resolved a value the preview simulated.
#[must_use]
pub fn external_value_resolved() -> PlanDiagnostic {
    PlanDiagnostic {
        code: "external_value_resolved".to_owned(),
        modifier: String::new(),
        message: "the preview simulated an external value; the paste resolved and pinned it"
            .to_owned(),
    }
}

const fn note_code(note: AdapterNote) -> &'static str {
    match note {
        AdapterNote::Duplicate => "duplicate",
        AdapterNote::Stale => "stale",
        AdapterNote::Repeat => "repeat",
        AdapterNote::MissedPress => "missed_press",
        AdapterNote::MissedRelease => "missed_release",
        AdapterNote::UnobservedPress => "unobserved_press",
        AdapterNote::Unmapped => "unmapped",
    }
}
