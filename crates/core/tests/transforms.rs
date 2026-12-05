use flycut_core::{
    config::Config,
    transforms::{apply_named, apply_pipeline},
};

fn transform(name: &str, text: &str) -> String {
    apply_named(&Config::default(), name, text, None, None).unwrap_or_default()
}

#[test]
fn text_and_line_transforms_cover_expected_rules() {
    assert_eq!(transform("lowercase", "MiXeD"), "mixed");
    assert_eq!(transform("uppercase", "MiXeD"), "MIXED");
    assert_eq!(transform("title", "hELLO  wORLD"), "Hello  World");
    assert_eq!(transform("trim", "  text \n"), "text");
    assert_eq!(transform("collapse_whitespace", "a\t b\n c"), "a b c");
    assert_eq!(
        transform("strip_formatting", "\u{1b}[31mred\u{1b}[0m\u{7}"),
        "red"
    );
    assert_eq!(transform("sort_lines", "z\na\nm"), "a\nm\nz");
    assert_eq!(transform("dedupe_lines", "b\na\nb\n"), "b\na");
}

#[test]
fn structured_and_encoding_transforms_are_safe_on_invalid_input() {
    assert_eq!(transform("json_pretty", "{\"a\":1}"), "{\n  \"a\": 1\n}");
    assert_eq!(transform("json_minify", "{ \"a\": 1 }"), "{\"a\":1}");
    assert_eq!(transform("base64_encode", "hello"), "aGVsbG8=");
    assert_eq!(transform("base64_decode", "aGVsbG8=\n"), "hello");
    assert!(apply_named(&Config::default(), "json_pretty", "not json", None, None).is_none());
    assert!(apply_named(&Config::default(), "base64_decode", "%%%", None, None).is_none());
}

#[test]
fn url_clean_drops_tracking_parameters_and_preserves_other_query_data() {
    assert_eq!(
        transform(
            "url_clean",
            "https://example.test/a?utm_source=x&ok=1&fbclid=z#part text"
        ),
        "https://example.test/a?ok=1#part text"
    );
}

#[test]
fn pipelines_are_ordered_and_disabled_by_default() {
    let mut config = Config::default();
    let names = vec!["trim".into(), "uppercase".into()];
    assert_eq!(apply_pipeline(&config, " hi ", &names, None, None), " hi ");
    config.transforms.enabled = true;
    assert_eq!(apply_pipeline(&config, " hi ", &names, None, None), "HI");
}

#[cfg(unix)]
#[test]
fn custom_json_script_runs_only_when_enabled() {
    let mut config = Config::default();
    config
        .transforms
        .custom
        .push(flycut_core::config::CustomTransform {
            name: "custom_lower".into(),
            executable: "sh".into(),
            args: vec![
                "-c".into(),
                "cat >/dev/null; printf '{\"action\":\"replace\",\"text\":\"changed\"}'".into(),
            ],
            enabled: true,
            ..Default::default()
        });
    assert_eq!(
        apply_named(&config, "custom_lower", "input", None, None).as_deref(),
        Some("changed")
    );
}

#[cfg(unix)]
#[test]
fn kind_aware_pipeline_filters_and_transforms_binary_entries() {
    use flycut_core::transforms::{apply_entry_pipeline, TransformEntry, TransformOutcome};

    let mut config = Config::default();
    config.transforms.enabled = true;
    config
        .transforms
        .custom
        .push(flycut_core::config::CustomTransform {
            name: "image_step".into(),
            executable: "sh".into(),
            args: vec![
                "-c".into(),
                "cat >/dev/null; printf '{\"action\":\"drop\"}'".into(),
            ],
            enabled: true,
            kinds: vec!["image".into()],
            mime: Some("image/*".into()),
            ..Default::default()
        });
    let pipeline = vec!["image_step".into()];
    let input = TransformEntry {
        kind: "image".into(),
        mime: Some("image/png".into()),
        bytes: Some(vec![1, 2, 3]),
        ..Default::default()
    };
    assert_eq!(
        apply_entry_pipeline(&config, input, &pipeline, None, None),
        TransformOutcome::Drop
    );

    let text_input = TransformEntry {
        kind: "text".into(),
        text: Some("hello".into()),
        ..Default::default()
    };
    assert_eq!(
        apply_entry_pipeline(&config, text_input.clone(), &pipeline, None, None),
        TransformOutcome::Keep(text_input)
    );

    config.transforms.custom[0].kinds = vec!["file".into(), "pdf".into(), "binary".into()];
    config.transforms.custom[0].mime = None;
    for kind in ["file", "pdf", "binary"] {
        assert_eq!(
            apply_entry_pipeline(
                &config,
                TransformEntry {
                    kind: kind.into(),
                    bytes: Some(vec![9]),
                    ..Default::default()
                },
                &pipeline,
                None,
                None,
            ),
            TransformOutcome::Drop,
            "the configured step must run for {kind} entries"
        );
    }
}

#[cfg(unix)]
#[test]
fn lifecycle_hooks_receive_the_kind_aware_envelope() {
    use flycut_core::{
        hooks::HookEvent,
        transforms::{apply_entry_hooks, TransformEntry, TransformOutcome},
    };

    let mut config = Config::default();
    config.hooks.rules.push(flycut_core::config::HookRule {
        event: "pre_copy".into(),
        executable: "sh".into(),
        args: vec![
            "-c".into(),
            "input=$(cat); printf '%s' \"$input\" | grep -q '\"kind\":\"pdf\"' && printf '%s' \"$input\" | grep -q '\"mime\":\"application/pdf\"' && printf '{\"action\":\"drop\"}' || printf '{\"action\":\"keep\"}'".into(),
        ],
        enabled: true,
        ..Default::default()
    });
    let outcome = apply_entry_hooks(
        &config,
        HookEvent::PreCopy,
        TransformEntry {
            kind: "pdf".into(),
            mime: Some("application/pdf".into()),
            bytes: Some(vec![1, 2, 3]),
            ..Default::default()
        },
        None,
        None,
    );
    assert_eq!(outcome, TransformOutcome::Drop);
}

#[cfg(unix)]
#[test]
fn hook_replies_are_honored_when_the_process_does_not_read_stdin() {
    use flycut_core::{
        hooks::HookEvent,
        transforms::{apply_entry_hooks, TransformEntry, TransformOutcome},
    };

    let mut config = Config::default();
    config.hooks.rules.push(flycut_core::config::HookRule {
        event: "pre_copy".into(),
        executable: "sh".into(),
        args: vec![
            "-c".into(),
            "printf '{\"action\":\"replace\",\"text\":\"reply\"}'".into(),
        ],
        enabled: true,
        ..Default::default()
    });
    assert_eq!(
        apply_entry_hooks(
            &config,
            HookEvent::PreCopy,
            TransformEntry {
                kind: "text".into(),
                text: Some("input".into()),
                ..Default::default()
            },
            None,
            None
        ),
        TransformOutcome::Keep(TransformEntry {
            kind: "text".into(),
            text: Some("reply".into()),
            event: Some("pre_copy".into()),
            ..Default::default()
        })
    );
}

#[cfg(unix)]
#[test]
fn binary_transform_replaces_bytes_and_mime_from_its_output_path() {
    use flycut_core::transforms::{apply_entry_pipeline, TransformEntry, TransformOutcome};

    let output = std::env::temp_dir().join(format!("flycut-transform-test-{}", std::process::id()));
    let mut config = Config::default();
    config.transforms.enabled = true;
    config.transforms.custom.push(flycut_core::config::CustomTransform {
        name: "replace_image".into(),
        executable: "sh".into(),
        args: vec![
            "-c".into(),
            r#"cat >/dev/null; printf replacement > "$1"; printf '{"action":"replace","path":"%s","mime":"image/png"}' "$1""#.into(),
            "sh".into(),
            output.to_string_lossy().into_owned(),
        ],
        enabled: true,
        kinds: vec!["image".into()],
        mime: Some("image/*".into()),
        ..Default::default()
    });
    let result = apply_entry_pipeline(
        &config,
        TransformEntry {
            kind: "image".into(),
            mime: Some("image/jpeg".into()),
            bytes: Some(vec![1, 2, 3]),
            ..Default::default()
        },
        &["replace_image".into()],
        None,
        None,
    );
    let _ = std::fs::remove_file(&output);
    assert_eq!(
        result,
        TransformOutcome::Keep(TransformEntry {
            kind: "image".into(),
            mime: Some("image/png".into()),
            bytes: Some(b"replacement".to_vec()),
            ..Default::default()
        })
    );
}
