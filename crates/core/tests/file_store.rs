use flycut_core::file_store::{FileStore, RepresentationStore, StoragePolicy};

fn temp_dir(label: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("flycut-{label}-{}", std::process::id()))
}

#[test]
fn small_files_are_snapshotted_and_large_files_remain_path_references() {
    let root = temp_dir("file-store");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test directory");
    let source = root.join("source.txt");
    std::fs::write(&source, b"small clipboard file").expect("write source file");
    let store = FileStore::new(root.join("objects"));

    let small = store
        .capture(
            &source,
            Some("text/plain".to_owned()),
            StoragePolicy::SnapshotUpTo(64),
        )
        .expect("snapshot small file");
    assert!(
        small.snapshot.is_some(),
        "small files should have durable snapshots"
    );
    std::fs::write(&source, b"source changed").expect("mutate source file");
    assert_eq!(
        store.read(&small).expect("read snapshot"),
        b"small clipboard file"
    );

    let referenced = store
        .capture(&source, None, StoragePolicy::SnapshotUpTo(1))
        .expect("reference oversized file");
    assert!(
        referenced.snapshot.is_none(),
        "oversized files should remain path references"
    );
    assert_eq!(
        store.read(&referenced).expect("read path reference"),
        b"source changed"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn reference_policy_does_not_copy_the_source() {
    let root = temp_dir("file-reference");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test directory");
    let source = root.join("document.txt");
    std::fs::write(&source, b"document").expect("write source file");
    let entry = FileStore::new(root.join("objects"))
        .capture(&source, None, StoragePolicy::Reference)
        .expect("capture file path");
    assert!(
        entry.snapshot.is_none(),
        "reference mode must not copy file contents"
    );
    assert_eq!(entry.name, "document.txt");
    assert_eq!(entry.size_bytes, 8);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn rich_clipboard_bytes_keep_the_original_mime_and_reject_oversized_payloads() {
    let root = temp_dir("representation-store");
    let _ = std::fs::remove_dir_all(&root);
    let store = RepresentationStore::new(&root);
    let html = b"<b>hello</b>";
    let entry = store
        .put("text/html", html, html.len())
        .expect("store original HTML representation");
    assert_eq!(entry.mime, "text/html");
    assert_eq!(store.get(&entry).expect("read original HTML"), html);
    assert!(store.put("text/rtf", b"{\\rtf1}", 1).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn attached_rich_representation_survives_history_serialization() {
    let root = temp_dir("representation-history");
    let _ = std::fs::remove_dir_all(&root);
    let store = RepresentationStore::new(&root);
    let representation = store
        .put("text/html", b"<b>rich</b>", 64)
        .expect("store original HTML representation");
    let mut history = flycut_core::history::History::new();
    assert!(history.capture("rich".into(), 1, 10, true));
    assert!(history.attach_representation(0, representation));
    let encoded = serde_json::to_string(&history).expect("serialize history");
    let restored: flycut_core::history::History =
        serde_json::from_str(&encoded).expect("restore history");
    let stored = &restored.entries()[0].representations[0];
    assert_eq!(stored.mime, "text/html");
    assert_eq!(
        store.get(stored).expect("read retained HTML"),
        b"<b>rich</b>"
    );
    let _ = std::fs::remove_dir_all(root);
}
