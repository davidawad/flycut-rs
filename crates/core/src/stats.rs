//! Local aggregate usage statistics. Clipboard contents are never stored here.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Hash content for opt-in repeated-entry counting without retaining the content itself.
#[must_use]
pub fn content_hash(content: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(content))
}

/// Statistics event supplied by a daemon after a copy, paste, or transform.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StatsEvent {
    /// Unix time in milliseconds.
    pub at_ms: u64,
    /// `copy`, `paste`, `transform`, or `hook`.
    pub action: String,
    /// `text` or `image` when applicable.
    pub item_type: String,
    /// Source application name, when supplied by the platform.
    pub source_app: Option<String>,
    /// Paste target application name, when supplied by the platform.
    pub target_app: Option<String>,
    /// Zero-based bezel index when the paste came from history.
    pub depth: Option<u32>,
    /// `hotkey`, `sticky`, or `tray`.
    pub mode: Option<String>,
    /// Opaque content digest. Raw clipboard contents are never accepted.
    pub hash: Option<String>,
}

/// Aggregate counters for a UTC day.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct DayStats {
    /// Clipboard captures.
    pub copies: u64,
    /// Successful paste operations.
    pub pastes: u64,
    /// Text item operations.
    pub text: u64,
    /// Image item operations.
    pub images: u64,
    /// Sum of selected zero-based history positions.
    pub bezel_depth_total: u64,
    /// Number of paste events with known selection positions.
    pub bezel_depth_samples: u64,
    /// Pastes initiated by the global hotkey.
    pub hotkey: u64,
    /// Pastes made while the bezel is sticky.
    pub sticky: u64,
    /// Pastes selected from the tray.
    pub tray: u64,
    /// Transform hook executions.
    pub transforms: u64,
    /// Other hook executions.
    pub hooks: u64,
}

/// Persistable statistics database, containing aggregates and salted identifiers only.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct StatsStore {
    days: BTreeMap<String, DayStats>,
    sources: HashMap<String, u64>,
    targets: HashMap<String, u64>,
    repeated: HashMap<String, u64>,
}

impl StatsStore {
    /// Record one event and discard aggregates older than the retention window.
    pub fn record(&mut self, event: &StatsEvent, retention_days: u16) {
        let day = event.at_ms / 86_400_000;
        let date = format!("{day:08}");
        let stats = self.days.entry(date).or_default();
        match event.action.as_str() {
            "copy" => stats.copies = stats.copies.saturating_add(1),
            "paste" => stats.pastes = stats.pastes.saturating_add(1),
            "transform" => stats.transforms = stats.transforms.saturating_add(1),
            "hook" => stats.hooks = stats.hooks.saturating_add(1),
            _ => return,
        }
        if event.action == "copy" || event.action == "paste" {
            match event.item_type.as_str() {
                "image" => stats.images = stats.images.saturating_add(1),
                _ => stats.text = stats.text.saturating_add(1),
            }
        }
        if event.action == "paste" {
            if let Some(depth) = event.depth {
                stats.bezel_depth_total = stats.bezel_depth_total.saturating_add(u64::from(depth));
                stats.bezel_depth_samples = stats.bezel_depth_samples.saturating_add(1);
            }
            match event.mode.as_deref() {
                Some("sticky") => stats.sticky = stats.sticky.saturating_add(1),
                Some("tray") => stats.tray = stats.tray.saturating_add(1),
                _ => stats.hotkey = stats.hotkey.saturating_add(1),
            }
            if let Some(target) = &event.target_app {
                bump(&mut self.targets, target);
            }
            if let Some(hash) = &event.hash {
                bump(&mut self.repeated, hash);
            }
        }
        if event.action == "copy" {
            if let Some(source) = &event.source_app {
                bump(&mut self.sources, source);
            }
        }
        let oldest = day.saturating_sub(u64::from(retention_days.max(1)) - 1);
        self.days
            .retain(|date, _| date.parse::<u64>().is_ok_and(|value| value >= oldest));
    }

    /// Number of retained entries in clipboard history, supplied by the daemon.
    pub fn snapshot(&self, history_size: usize) -> serde_json::Value {
        let days: Vec<_> = self
            .days
            .iter()
            .map(|(date, counts)| serde_json::json!({"date":date,"counts":counts}))
            .collect();
        let total = |field: fn(&DayStats) -> u64| {
            self.days
                .values()
                .fold(0_u64, |sum, day| sum.saturating_add(field(day)))
        };
        let depths = self
            .days
            .values()
            .map(|value| value.bezel_depth_samples)
            .sum::<u64>();
        let depth_total = self
            .days
            .values()
            .map(|value| value.bezel_depth_total)
            .sum::<u64>();
        let week = self
            .days
            .values()
            .rev()
            .take(7)
            .fold(DayStats::default(), |mut sum, day| {
                sum.copies = sum.copies.saturating_add(day.copies);
                sum.pastes = sum.pastes.saturating_add(day.pastes);
                sum.text = sum.text.saturating_add(day.text);
                sum.images = sum.images.saturating_add(day.images);
                sum.hotkey = sum.hotkey.saturating_add(day.hotkey);
                sum.sticky = sum.sticky.saturating_add(day.sticky);
                sum.tray = sum.tray.saturating_add(day.tray);
                sum.transforms = sum.transforms.saturating_add(day.transforms);
                sum.hooks = sum.hooks.saturating_add(day.hooks);
                sum
            });
        serde_json::json!({
            "days": days,
            "week": week,
            "copies": total(|v| v.copies), "pastes": total(|v| v.pastes),
            "text": total(|v| v.text), "images": total(|v| v.images),
            "average_bezel_depth": if depths == 0 { 0.0 } else { depth_total as f64 / depths as f64 },
            "hotkey": total(|v| v.hotkey), "sticky": total(|v| v.sticky), "tray": total(|v| v.tray),
            "transforms": total(|v| v.transforms), "hooks": total(|v| v.hooks), "history_size": history_size,
            "top_sources": top(&self.sources), "top_targets": top(&self.targets),
            "most_re_pasted": top(&self.repeated)
        })
    }

    /// Clear all retained counters and aggregates.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

fn bump(map: &mut HashMap<String, u64>, value: &str) {
    if !value.is_empty() {
        let count = map.entry(value.to_owned()).or_default();
        *count = count.saturating_add(1);
    }
}

fn top(map: &HashMap<String, u64>) -> Vec<(&str, u64)> {
    let mut values: Vec<_> = map
        .iter()
        .map(|(key, count)| (key.as_str(), *count))
        .collect();
    values.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(right.0)));
    values.truncate(10);
    values
}
