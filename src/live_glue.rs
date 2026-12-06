//! Live paste modifier wiring shared by the Linux and macOS daemons.
//!
//! Policy lives in `flycut_core::{input, live, paste}`; this module only
//! builds the per-backend controller, stores paste records, and logs them
//! without payloads.

use flycut_core::{
    bezel::State,
    config::Config,
    history::{Entry, History},
    input::Adapted,
    live::{LiveModifiers, LiveUpdate},
    modifiers::{InputCapabilities, PhysicalKey},
    paste::{PasteOutput, PasteRecord, RecordStore},
    registry::Platform,
};
use serde_json::{json, Value};

/// Paste record store in the daemon's data directory.
pub(crate) fn record_store() -> RecordStore {
    RecordStore::open(crate::data_dir().join("paste-records.json"))
}

/// Drop stored records whose entry left `history`; logs, never fails the caller.
pub(crate) fn prune_records(records: &mut RecordStore, history: &History) {
    let ids: std::collections::BTreeSet<&str> = history
        .entries()
        .iter()
        .map(|entry| entry.id.as_str())
        .collect();
    if let Err(error) = records.retain_entries(|id| ids.contains(id)) {
        tracing::warn!(%error, "paste records not persisted");
    }
}

/// Internal `bezel.state` read for `state.summary`: selection identity and
/// active modifiers, never entry text.
pub(crate) fn bezel_state<A>(
    state: State,
    history: &History,
    live: Option<&LiveBezel<A>>,
) -> Value {
    let State::Visible { selected, .. } = state else {
        return json!({"visible": false});
    };
    let entry = history.entries().get(selected);
    let plan = live.and_then(|live| live.shown.then(|| live.live.plan()).flatten());
    json!({
        "visible": true,
        "index": selected,
        "entry_id": entry.map(|entry| entry.id.as_str()),
        "revision": entry.map(|entry| entry.revision),
        "modifiers": plan.map_or_else(Vec::new, |plan| plan.modifiers.clone()),
        "plan_token": plan.map(|plan| &plan.token),
    })
}

/// Live modifier state attached to one daemon's bezel, with the platform
/// adapter `A` that turns native reports into normalized events.
pub(crate) struct LiveBezel<A> {
    live: LiveModifiers,
    /// Native report adapter for the current bezel session.
    pub(crate) adapter: A,
    backend: &'static str,
    shown: bool,
    /// Record of the most recent paste that ran through a live session.
    pub(crate) last_paste: Option<PasteRecord>,
}

impl<A> LiveBezel<A> {
    /// Wrap a controller; `adapter` is replaced at every bezel show.
    pub(crate) const fn new(live: LiveModifiers, adapter: A, backend: &'static str) -> Self {
        Self {
            live,
            adapter,
            backend,
            shown: false,
            last_paste: None,
        }
    }

    /// Follow the bezel: start a session when it shows (`fresh` builds the
    /// adapter and initial held keys), re-select on selection change, and
    /// cancel when it hides.
    pub(crate) fn sync(
        &mut self,
        selected: Option<&Entry>,
        fresh: impl FnOnce() -> (A, Vec<PhysicalKey>),
    ) {
        match selected {
            Some(entry) if !self.shown => {
                let (adapter, held) = fresh();
                self.adapter = adapter;
                self.shown = true;
                self.live.begin(entry, &held);
            }
            Some(entry) => {
                let current = self.live.plan().is_some_and(|plan| {
                    plan.entry_id == entry.id.as_str() && plan.revision == entry.revision
                });
                if !current {
                    self.live.select(entry);
                }
            }
            None if self.shown => {
                self.shown = false;
                self.live.cancel();
            }
            None => {}
        }
    }

    /// Feed adapter output for the selected entry; true when the preview changed.
    pub(crate) fn apply(&mut self, entry: &Entry, adapted: &Adapted) -> bool {
        if !self.shown {
            return false;
        }
        let update = self.live.apply(entry, adapted);
        tracing::debug!(
            backend = self.backend,
            notes = ?adapted.notes,
            update = match &update {
                LiveUpdate::None => "none",
                LiveUpdate::Preview(_) => "preview",
                LiveUpdate::Commit => "commit",
                LiveUpdate::Cancel => "cancel",
                LiveUpdate::Ignored(_) => "ignored",
            },
            "live modifier input"
        );
        matches!(update, LiveUpdate::Preview(_))
    }

    /// Key transitions are no longer visible; keep the reviewed preview.
    /// (macOS `flagsChanged` reports carry full state, so only Linux loses them.)
    #[cfg(target_os = "linux")]
    pub(crate) fn input_lost(&mut self, reason: &str) {
        if self.shown {
            self.live.input_lost(reason);
        }
    }

    /// What the bezel draws for `entry`: the plan text while a session runs.
    pub(crate) fn display(&self, entry: &Entry) -> Entry {
        if self.shown {
            self.live.display(entry)
        } else {
            entry.clone()
        }
    }

    /// End the session and derive the paste for `entry` from the reviewed plan.
    pub(crate) fn commit(&mut self, entry: &Entry) -> Option<PasteOutput> {
        if !std::mem::take(&mut self.shown) {
            return None;
        }
        self.live.commit(entry)
    }

    /// Record, store, and log the paste the backend performed.
    pub(crate) fn finish(&mut self, output: &mut PasteOutput, records: &mut RecordStore) {
        let record = finish(output, self.backend);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| {
                u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
            });
        if let Err(error) = records.append("live", record.clone(), now) {
            tracing::warn!(%error, "paste record not persisted");
        }
        self.last_paste = Some(record);
    }
}

/// Build the live modifier controller for `backend`, or `None` when live
/// modifiers are disabled or the backend/config cannot support them.
pub(crate) fn start(config: &Config, platform: Platform, backend: &str) -> Option<LiveModifiers> {
    if !config.modifiers.enabled {
        return None;
    }
    match LiveModifiers::new(
        config,
        platform,
        InputCapabilities::for_backend(backend),
        &[],
    ) {
        Ok(live) => {
            tracing::info!(backend, "live paste modifiers enabled");
            Some(live)
        }
        Err(errors) => {
            for error in errors {
                tracing::warn!(
                    backend,
                    path = error.path,
                    code = error.code,
                    message = error.message,
                    "live paste modifiers unavailable"
                );
            }
            None
        }
    }
}

/// Record which formats the backend wrote and log the paste record. Logs carry
/// identities, versions, digests, and diagnostic codes, never clipboard text.
pub(crate) fn finish(output: &mut PasteOutput, backend: &str) -> PasteRecord {
    output.written_by(backend, flycut_core::paste::supported_formats(backend));
    let record = &output.record;
    tracing::info!(
        entry_id = record.entry_id,
        revision = record.revision,
        token = record.plan_token,
        modifiers = ?record
            .modifiers
            .iter()
            .map(|modifier| format!("{}@{}", modifier.id, modifier.version))
            .collect::<Vec<_>>(),
        formats = ?record
            .formats
            .iter()
            .map(|format| format!("{}:{}", format.mime, &format.sha256[..12]))
            .collect::<Vec<_>>(),
        diagnostics = ?record
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.code.as_str())
            .collect::<Vec<_>>(),
        "pasting live modifier plan"
    );
    record.clone()
}
