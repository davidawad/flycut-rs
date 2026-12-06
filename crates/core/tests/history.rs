use flycut_core::history::{
    ClaimProvider, ClaimStatus, EntryMetadata, FileEntry, History, ImageEntry, MetadataClaim,
};

#[test]
fn ordinary_captures_keep_a_recent_image_until_the_history_limit_is_reached() {
    let mut history = History::new();
    let image = ImageEntry {
        hash: "retained-image".into(),
        mime: "image/png".into(),
        width: 32,
        height: 24,
        size_bytes: 128,
        thumbnail_png: Vec::new(),
    };
    assert!(history.capture_image(image, 1, 50, 20, true));
    for index in 0..40 {
        assert!(history.capture(format!("copy {index}"), index + 2, 50, true));
    }
    assert!(
        history.entries().iter().any(|entry| entry
            .image
            .as_ref()
            .is_some_and(|image| image.hash == "retained-image")),
        "normal text copies must not treat a retained image as a duplicate text entry"
    );
}

#[test]
fn capture_deduplicates_and_trims_newest_first() {
    let mut history = History::new();
    assert!(history.capture("one".into(), 1, 2, true));
    assert!(history.capture("two".into(), 2, 2, true));
    assert!(history.capture("one".into(), 3, 2, true));
    assert_eq!(
        history
            .entries()
            .iter()
            .map(|entry| entry.text.as_str())
            .collect::<Vec<_>>(),
        ["one", "two"]
    );
    assert_eq!(history.entries()[0].captured_at_ms, 3);
}

#[test]
fn image_entries_deduplicate_and_keep_payload_out_of_history_json() {
    let mut history = History::new();
    let image = ImageEntry {
        hash: "abc123".into(),
        mime: "image/png".into(),
        width: 640,
        height: 480,
        size_bytes: 4096,
        thumbnail_png: vec![1, 2, 3],
    };
    assert!(history.capture_image(image.clone(), 1, 10, 4, true));
    assert!(history.capture_image(image, 2, 10, 4, true));
    assert_eq!(history.entries().len(), 1);
    let json = serde_json::to_string(&history).expect("history serializes");
    assert!(json.contains("abc123"));
    assert!(!json.contains("thumbnail_png"));
    assert!(!json.contains("AQID"));
    let restored: History =
        serde_json::from_str(&json).expect("legacy-compatible history restores");
    assert_eq!(
        restored.entries()[0]
            .image
            .as_ref()
            .map(|value| value.thumbnail_png.len()),
        Some(0)
    );
}

#[test]
fn image_entries_keep_a_metadata_display_line() {
    let mut history = History::new();
    let image = ImageEntry {
        hash: "metadata-hash".into(),
        mime: "image/png".into(),
        width: 64,
        height: 48,
        size_bytes: 123,
        thumbnail_png: Vec::new(),
    };
    assert!(history.capture_image_with_text(
        "report.pdf · PDF · 12 KiB".into(),
        image,
        1,
        10,
        4,
        true,
    ));
    assert_eq!(history.entries()[0].text, "report.pdf · PDF · 12 KiB");
}

#[test]
fn text_deduplication_does_not_remove_an_image_with_the_same_display_line() {
    let mut history = History::new();
    let image = ImageEntry {
        hash: "metadata-image".into(),
        mime: "image/png".into(),
        width: 64,
        height: 48,
        size_bytes: 123,
        thumbnail_png: Vec::new(),
    };
    history.capture_image_with_text("Screenshot · PNG".into(), image, 1, 10, 4, true);

    history.capture("Screenshot · PNG".into(), 2, 10, true);

    assert_eq!(history.entries().len(), 2);
    assert_eq!(history.entries()[0].text, "Screenshot · PNG");
    assert_eq!(
        history.entries()[1]
            .image
            .as_ref()
            .map(|value| value.hash.as_str()),
        Some("metadata-image")
    );
}

#[test]
fn image_limit_does_not_reduce_text_history_capacity() {
    let mut history = History::new();
    history.capture("older text".into(), 1, 4, true);
    let image = ImageEntry {
        hash: "image-a".into(),
        mime: "image/png".into(),
        width: 1,
        height: 1,
        size_bytes: 1,
        thumbnail_png: Vec::new(),
    };
    history.capture_image(image, 2, 4, 1, true);
    history.capture("newer text".into(), 3, 4, true);
    assert_eq!(history.entries().len(), 3);
    assert_eq!(
        history
            .entries()
            .iter()
            .filter(|entry| entry.image.is_some())
            .count(),
        1
    );
}

#[test]
fn file_entries_deduplicate_and_preserve_paths_without_serializing_previews() {
    let mut history = History::new();
    let file = FileEntry {
        paths: vec!["/tmp/Quarterly.xlsx".into(), "/tmp/Notes.pages".into()],
        name: "Quarterly.xlsx".into(),
        kind: "Spreadsheet".into(),
        size_bytes: 4096,
        preview_png: vec![1, 2, 3],
    };
    assert!(history.capture_files(file.clone(), 1, 10, 2, true));
    assert!(history.capture_files(file, 2, 10, 2, true));
    assert_eq!(history.entries().len(), 1);
    assert_eq!(history.entries()[0].text, "Quarterly.xlsx");
    assert_eq!(
        history.entries()[0]
            .file
            .as_ref()
            .map(|value| value.paths.len()),
        Some(2)
    );
    let json = serde_json::to_string(&history).expect("history serializes");
    assert!(json.contains("/tmp/Quarterly.xlsx"));
    assert!(!json.contains("preview_png"));
    let restored: History = serde_json::from_str(&json).expect("history restores");
    assert!(restored.entries()[0]
        .file
        .as_ref()
        .is_some_and(|value| value.preview_png.is_empty()));
}

#[test]
fn capture_can_preserve_duplicates_and_reject_empty_or_zero_capacity() {
    let mut history = History::new();
    assert!(!history.capture(String::new(), 1, 3, true));
    assert!(!history.capture("one".into(), 1, 0, true));
    history.capture("one".into(), 1, 3, false);
    history.capture("one".into(), 2, 3, false);
    assert_eq!(history.entries().len(), 2);
}

#[test]
fn paste_promotes_selected_entry_and_remove_is_checked() {
    let mut history = History::new();
    for (time, word) in [(1, "one"), (2, "two"), (3, "three")] {
        history.capture(word.into(), time, 5, true);
    }
    assert_eq!(
        history.pasted(2, true).map(|entry| entry.text.as_str()),
        Some("one")
    );
    assert_eq!(history.entries()[0].text, "one");
    assert_eq!(history.remove(20), None);
    assert_eq!(
        history.remove(0).map(|entry| entry.text),
        Some("one".into())
    );
}

#[test]
fn legacy_history_migrates_with_stable_identity_and_empty_metadata() {
    let legacy = r#"{"entries":[{"text":"legacy text","captured_at_ms":7,"favorite":false,"image":null,"file":null,"representations":[{"mime":"text/html","path":"rich.payload","size_bytes":5}]},{"text":"legacy image","captured_at_ms":8,"favorite":true,"image":{"hash":"abc","mime":"image/png","width":1,"height":1,"size_bytes":3},"file":null,"representations":[]},{"text":"legacy-file.txt","captured_at_ms":9,"favorite":false,"image":null,"file":{"paths":["/tmp/legacy-file.txt"],"name":"legacy-file.txt","kind":"Text","size_bytes":12},"representations":[]}] }"#;
    let mut history: History = serde_json::from_str(legacy).expect("legacy history migrates");
    assert_eq!(history.entries()[0].text, "legacy text");
    assert_eq!(history.entries()[1].image.as_ref().unwrap().hash, "abc");
    assert_eq!(history.entries()[0].representations[0].mime, "text/html");
    assert_eq!(
        history.entries()[2].file.as_ref().unwrap().paths,
        ["/tmp/legacy-file.txt"]
    );
    assert_ne!(history.entries()[0].id, history.entries()[1].id);
    assert_eq!(history.entries()[0].revision, 1);
    assert_eq!(history.entries()[0].metadata, EntryMetadata::default());
    let id = history.entries()[0].id.clone();
    history.set_favorite(0, true);
    history.pasted(1, true);
    assert_eq!(
        history.entries()[1].id,
        id,
        "reorder and favorite preserve identity"
    );
}

#[test]
fn content_revisions_stale_claims_but_favorites_do_not() {
    let mut history = History::new();
    history.capture("https://example.test".into(), 1, 4, true);
    let id = history.entries()[0].id.clone();
    history
        .entry_mut(&id)
        .unwrap()
        .add_claim(MetadataClaim {
            key: "content.url".into(),
            value: serde_json::json!({"canonical":"https://example.test","bare":false}),
            confidence: Some(0.9),
            provider: ClaimProvider {
                id: "builtin.url".into(),
                version: "1".into(),
            },
            observed_at_ms: 2,
            status: ClaimStatus::Current,
        })
        .unwrap();
    history.set_favorite(0, true);
    assert_eq!(history.entries()[0].revision, 1);
    history
        .entry_mut(&id)
        .unwrap()
        .replace_text("https://other.test".into());
    assert_eq!(history.entries()[0].id, id);
    assert_eq!(history.entries()[0].revision, 2);
    assert_eq!(
        history.entries()[0].metadata.claims[0].status,
        ClaimStatus::Stale
    );
}

#[test]
fn metadata_validation_rejects_bad_known_values_and_roundtrips_unknown_claims() {
    let provider = ClaimProvider {
        id: "external.test".into(),
        version: "2".into(),
    };
    let mut history = History::new();
    history.capture("kept entry".into(), 1, 4, true);
    let id = history.entries()[0].id.clone();
    let entry = history.entry_mut(&id).unwrap();
    assert!(entry
        .add_claim(MetadataClaim {
            key: "content.url".into(),
            value: serde_json::json!({"host":"missing canonical"}),
            confidence: None,
            provider: provider.clone(),
            observed_at_ms: 3,
            status: ClaimStatus::Current,
        })
        .is_err());
    assert!(entry
        .add_claim(MetadataClaim {
            key: "content.url".into(),
            value: serde_json::json!({"canonical":42}),
            confidence: None,
            provider: provider.clone(),
            observed_at_ms: 3,
            status: ClaimStatus::Current,
        })
        .is_err());
    entry
        .add_claim(MetadataClaim {
            key: "future.custom".into(),
            value: serde_json::json!({"version":9,"payload":[1,"x"]}),
            confidence: Some(0.5),
            provider,
            observed_at_ms: 4,
            status: ClaimStatus::Current,
        })
        .unwrap();
    let encoded = serde_json::to_string(&history).unwrap();
    let restored: History = serde_json::from_str(&encoded).unwrap();
    assert_eq!(restored.entries()[0].text, "kept entry");
    assert_eq!(
        restored.entries()[0].metadata.claims[0].key,
        "future.custom"
    );
    assert_eq!(restored.entries()[0].metadata.claims[0].value["version"], 9);
    let invalid = r#"{"key":"content.url","value":{"host":"missing canonical"},"provider":{"id":"p","version":"1"},"observed_at_ms":1,"status":"current"}"#;
    assert!(serde_json::from_str::<MetadataClaim>(invalid).is_err());
}

#[test]
fn provider_failure_is_a_diagnostic_and_does_not_drop_the_entry() {
    let mut history = History::new();
    history.capture("still usable".into(), 1, 4, true);
    let id = history.entries()[0].id.clone();
    history.entry_mut(&id).unwrap().record_provider_failure(
        ClaimProvider {
            id: "builtin.url".into(),
            version: "1".into(),
        },
        "provider_failed".into(),
        "timeout".into(),
    );
    assert_eq!(history.entries()[0].text, "still usable");
    assert_eq!(history.entries()[0].metadata.diagnostics.len(), 1);
}
