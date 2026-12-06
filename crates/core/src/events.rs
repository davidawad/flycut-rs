//! Single sequenced event stream with resumable cursors.
//!
//! Events carry a monotonic sequence, event ID, stable entry ID and revision,
//! timestamp, and a compact typed payload. Clipboard content is never included;
//! callers request payloads explicitly through `history.get`.

use crate::api::{ApiError, ErrorCode, API_VERSION};
use crate::history::{Entry, EntryId};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};

/// Number of events retained for cursor resume by default.
pub const DEFAULT_RETENTION: usize = 1024;
/// Largest page returned by one `events.since` request.
pub const MAX_PAGE: usize = 1000;
const CURSOR_PREFIX: &str = "ev1.";

/// Typed event names.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum EventKind {
    /// A new entry was captured.
    #[serde(rename = "entry.added")]
    EntryAdded,
    /// An entry's content revision changed.
    #[serde(rename = "entry.updated")]
    EntryUpdated,
    /// An entry's claims or provider diagnostics changed without a content revision.
    #[serde(rename = "entry.metadata")]
    EntryMetadata,
    /// An entry left history.
    #[serde(rename = "entry.removed")]
    EntryRemoved,
    /// An entry changed position relative to the other surviving entries.
    #[serde(rename = "entry.moved")]
    EntryMoved,
    /// An entry's favorite flag changed.
    #[serde(rename = "entry.favorite")]
    EntryFavorite,
    /// An entry was pasted.
    #[serde(rename = "entry.pasted")]
    EntryPasted,
}

/// One sequenced event.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct StreamEvent {
    /// Protocol version.
    pub version: u32,
    /// Monotonic sequence number, starting at 1 per stream epoch.
    pub seq: u64,
    /// Globally unique event identifier.
    pub event_id: String,
    /// Cursor that resumes immediately after this event.
    pub cursor: String,
    /// Unix time in milliseconds.
    pub timestamp_ms: u64,
    /// Typed event name.
    pub event: EventKind,
    /// Stable entry identity.
    pub entry_id: EntryId,
    /// Entry revision the event describes.
    pub revision: u64,
    /// Compact event-specific payload without clipboard content.
    pub payload: Value,
}

/// One page of events after a cursor.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct EventBatch {
    /// Events in ascending sequence order.
    pub events: Vec<StreamEvent>,
    /// Cursor to pass on the next request.
    pub cursor: String,
    /// Whether more retained events follow this page.
    pub more: bool,
}

#[derive(Clone, Debug)]
struct Snapshot {
    id: EntryId,
    revision: u64,
    favorite: bool,
    metadata: crate::history::EntryMetadata,
}

/// Bounded, sequenced history event log.
#[derive(Clone, Debug)]
pub struct EventLog {
    epoch: String,
    head: u64,
    capacity: usize,
    retained: VecDeque<StreamEvent>,
    snapshot: Vec<Snapshot>,
}

impl Default for EventLog {
    fn default() -> Self {
        Self::new(DEFAULT_RETENTION)
    }
}

impl EventLog {
    /// Create an empty log with a fresh epoch.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self::with_epoch(&uuid::Uuid::new_v4().simple().to_string(), capacity)
    }

    /// Create an empty log with a caller-chosen epoch (alphanumeric).
    #[must_use]
    pub fn with_epoch(epoch: &str, capacity: usize) -> Self {
        Self {
            epoch: epoch.chars().filter(char::is_ascii_alphanumeric).collect(),
            head: 0,
            capacity: capacity.max(1),
            retained: VecDeque::new(),
            snapshot: Vec::new(),
        }
    }

    /// Remember current history without emitting events.
    pub fn seed(&mut self, entries: &[Entry]) {
        self.snapshot = snapshot(entries);
    }

    /// Cursor positioned after the newest event.
    #[must_use]
    pub fn head_cursor(&self) -> String {
        self.cursor_for(self.head)
    }

    /// Diff history against the previous observation and append events.
    pub fn observe(&mut self, entries: &[Entry], now_ms: u64) -> Vec<StreamEvent> {
        let current = snapshot(entries);
        let previous = std::mem::take(&mut self.snapshot);
        let old_index: HashMap<&EntryId, usize> = previous
            .iter()
            .enumerate()
            .map(|(index, item)| (&item.id, index))
            .collect();
        let new_ids: HashMap<&EntryId, usize> = current
            .iter()
            .enumerate()
            .map(|(index, item)| (&item.id, index))
            .collect();
        let mut pending = Vec::new();
        for (index, item) in previous.iter().enumerate() {
            if !new_ids.contains_key(&item.id) {
                pending.push((
                    EventKind::EntryRemoved,
                    item.id.clone(),
                    item.revision,
                    json!({"previous_index": index}),
                ));
            }
        }
        let survivors: Vec<(usize, usize)> = current
            .iter()
            .enumerate()
            .filter_map(|(index, item)| old_index.get(&item.id).map(|old| (index, *old)))
            .collect();
        let stable = longest_increasing(&survivors);
        for (index, item) in current.iter().enumerate() {
            let Some(&old) = old_index.get(&item.id) else {
                let kind = entries.get(index).map_or("text", entry_kind);
                pending.push((
                    EventKind::EntryAdded,
                    item.id.clone(),
                    item.revision,
                    json!({"index": index, "kind": kind}),
                ));
                continue;
            };
            let before = &previous[old];
            if before.revision != item.revision {
                pending.push((
                    EventKind::EntryUpdated,
                    item.id.clone(),
                    item.revision,
                    json!({"index": index, "previous_revision": before.revision}),
                ));
            }
            if before.metadata != item.metadata {
                pending.push((
                    EventKind::EntryMetadata,
                    item.id.clone(),
                    item.revision,
                    json!({"index": index}),
                ));
            }
            if before.favorite != item.favorite {
                pending.push((
                    EventKind::EntryFavorite,
                    item.id.clone(),
                    item.revision,
                    json!({"index": index, "favorite": item.favorite}),
                ));
            }
            if !stable.contains(&index) {
                pending.push((
                    EventKind::EntryMoved,
                    item.id.clone(),
                    item.revision,
                    json!({"from": old, "to": index}),
                ));
            }
        }
        self.snapshot = current;
        pending
            .into_iter()
            .map(|(kind, id, revision, payload)| self.append(kind, id, revision, payload, now_ms))
            .collect()
    }

    /// Record a paste of the entry at `index`.
    pub fn record_paste(&mut self, entry: &Entry, index: usize, now_ms: u64) -> StreamEvent {
        self.append(
            EventKind::EntryPasted,
            entry.id.clone(),
            entry.revision,
            json!({"index": index}),
            now_ms,
        )
    }

    /// Events after `cursor` (or none after the head when `cursor` is `None`).
    pub fn since(&self, cursor: Option<&str>, limit: usize) -> Result<EventBatch, ApiError> {
        let after = match cursor {
            Some(cursor) => self.parse_cursor(cursor)?,
            None => self.head,
        };
        let limit = limit.clamp(1, MAX_PAGE);
        let events: Vec<StreamEvent> = self
            .retained
            .iter()
            .filter(|event| event.seq > after)
            .take(limit)
            .cloned()
            .collect();
        let last = events.last().map_or(after, |event| event.seq);
        Ok(EventBatch {
            more: last < self.head,
            cursor: self.cursor_for(last),
            events,
        })
    }

    /// Serve `events.since` parameters (`cursor`, `limit`).
    pub fn since_params(&self, params: &Value) -> Result<Value, ApiError> {
        let limit = params["limit"]
            .as_u64()
            .and_then(|limit| usize::try_from(limit).ok())
            .unwrap_or(100);
        let batch = self.since(params["cursor"].as_str(), limit)?;
        serde_json::to_value(batch)
            .map_err(|error| ApiError::new(ErrorCode::ActionFailed, error.to_string()))
    }

    fn parse_cursor(&self, cursor: &str) -> Result<u64, ApiError> {
        let invalid = || ApiError::new(ErrorCode::InvalidCursor, "cursor is malformed");
        let (epoch, seq) = cursor
            .strip_prefix(CURSOR_PREFIX)
            .and_then(|rest| rest.split_once('.'))
            .ok_or_else(invalid)?;
        let seq: u64 = seq.parse().map_err(|_| invalid())?;
        if epoch != self.epoch {
            return Err(ApiError::new(
                ErrorCode::CursorExpired,
                "event stream restarted; request state and a new cursor",
            ));
        }
        if seq > self.head {
            return Err(ApiError::new(
                ErrorCode::InvalidCursor,
                "cursor is ahead of the event stream",
            ));
        }
        let oldest = self
            .retained
            .front()
            .map_or(self.head + 1, |event| event.seq);
        if seq + 1 < oldest {
            return Err(ApiError::new(
                ErrorCode::CursorExpired,
                "cursor is older than retained events; request state and a new cursor",
            ));
        }
        Ok(seq)
    }

    fn cursor_for(&self, seq: u64) -> String {
        format!("{CURSOR_PREFIX}{}.{seq}", self.epoch)
    }

    fn append(
        &mut self,
        event: EventKind,
        entry_id: EntryId,
        revision: u64,
        payload: Value,
        timestamp_ms: u64,
    ) -> StreamEvent {
        self.head += 1;
        let seq = self.head;
        let record = StreamEvent {
            version: API_VERSION,
            seq,
            event_id: format!("{}-{seq}", self.epoch),
            cursor: self.cursor_for(seq),
            timestamp_ms,
            event,
            entry_id,
            revision,
            payload,
        };
        self.retained.push_back(record.clone());
        while self.retained.len() > self.capacity {
            self.retained.pop_front();
        }
        record
    }
}

fn snapshot(entries: &[Entry]) -> Vec<Snapshot> {
    entries
        .iter()
        .map(|entry| Snapshot {
            id: entry.id.clone(),
            revision: entry.revision,
            favorite: entry.favorite,
            metadata: entry.metadata.clone(),
        })
        .collect()
}

fn entry_kind(entry: &Entry) -> &'static str {
    if entry.image.is_some() {
        "image"
    } else if entry.file.is_some() {
        "file"
    } else {
        "text"
    }
}

/// New-order indexes whose old positions form a longest increasing run; others moved.
fn longest_increasing(pairs: &[(usize, usize)]) -> std::collections::HashSet<usize> {
    let mut tails: Vec<usize> = Vec::new();
    let mut parents: Vec<Option<usize>> = vec![None; pairs.len()];
    for (position, (_, old)) in pairs.iter().enumerate() {
        let slot = tails.partition_point(|&tail| pairs[tail].1 < *old);
        parents[position] = slot.checked_sub(1).map(|previous| tails[previous]);
        if slot == tails.len() {
            tails.push(position);
        } else {
            tails[slot] = position;
        }
    }
    let mut stable = std::collections::HashSet::new();
    let mut cursor = tails.last().copied();
    while let Some(position) = cursor {
        stable.insert(pairs[position].0);
        cursor = parents[position];
    }
    stable
}
