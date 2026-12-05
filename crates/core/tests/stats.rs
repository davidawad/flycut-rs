use flycut_core::stats::{StatsEvent, StatsStore};

fn event(action: &str, at_ms: u64) -> StatsEvent {
    StatsEvent {
        at_ms,
        action: action.into(),
        item_type: "text".into(),
        source_app: Some("terminal".into()),
        target_app: Some("editor".into()),
        depth: Some(3),
        mode: Some("hotkey".into()),
        hash: Some("sha256:abc".into()),
    }
}

#[test]
fn aggregates_usage_without_content_and_retains_only_recent_days() {
    let mut store = StatsStore::default();
    store.record(&event("copy", 1_000), 2);
    store.record(&event("paste", 1_000), 2);
    store.record(&event("paste", 3 * 86_400_000), 2);
    let snapshot = store.snapshot(7);
    assert_eq!(snapshot["copies"], 0); // first event is discarded when advancing retention window
    assert_eq!(snapshot["pastes"], 1);
    assert_eq!(snapshot["history_size"], 7);
    assert_eq!(snapshot["average_bezel_depth"], 3.0);
    assert_eq!(snapshot["top_targets"][0][0], "editor");
    assert!(!snapshot.to_string().contains("clipboard contents"));
}

#[test]
fn disabled_storage_is_representable_as_an_empty_store_and_reset_clears_everything() {
    let mut store = StatsStore::default();
    store.record(&event("copy", 0), 90);
    store.reset();
    assert_eq!(store.snapshot(0)["copies"], 0);
    assert_eq!(store.snapshot(0)["days"].as_array().map(Vec::len), Some(0));
}
