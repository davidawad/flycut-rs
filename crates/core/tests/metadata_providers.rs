use flycut_core::{
    history::{ClaimProvider, ClaimStatus, History, MetadataClaim},
    providers::{
        cache_key, enrich_external, resolve_classification, run_external, BuiltinProvider,
        MetadataProvider, ProviderCache, ProviderInput, ProviderLimits,
    },
};
use serde_json::json;
use std::{fs, time::Duration};

fn detect(text: &str) -> flycut_core::providers::ProviderOutput {
    let mut history = History::new();
    assert!(history.capture(text.into(), 1, 10, false));
    let entry = &history.entries()[0];
    BuiltinProvider.provide(&ProviderInput {
        entry_id: entry.id.as_str(),
        revision: entry.revision,
        input_digest: "digest".into(),
        text,
        source_app: Some("test-editor"),
        source_platform: Some("linux"),
    })
}
fn has(output: &flycut_core::providers::ProviderOutput, key: &str) -> bool {
    output.claims.iter().any(|claim| claim.key == key)
}

struct VersionedProvider(&'static str);
impl MetadataProvider for VersionedProvider {
    fn id(&self) -> &str {
        "test.versioned"
    }
    fn version(&self) -> &str {
        self.0
    }
    fn provide(&self, _: &ProviderInput<'_>) -> flycut_core::providers::ProviderOutput {
        Default::default()
    }
}

/// One positive fixture per initial subtype.
const POSITIVES: [(&str, &str); 11] = [
    ("fn main() { let mut value = 1; }", "content.code"),
    ("example.com/path", "content.url"),
    ("Smith v. Jones, 410 U.S. 113", "content.citation"),
    ("$MSFT", "content.ticker"),
    (
        "This is a clear prose sentence with enough words to identify ordinary written text.",
        "content.prose",
    ),
    ("/home/user/project/file.rs", "content.path"),
    ("person@example.test", "content.email"),
    ("#12aBef", "content.color"),
    ("42.5", "content.number"),
    (r#"{"name":"Ada"}"#, "content.json"),
    ("name,age\nAda,37", "content.csv"),
];

#[test]
fn builtins_classify_each_initial_subtype_and_reject_near_misses() {
    for (text, key) in POSITIVES {
        let output = detect(text);
        assert!(
            has(&output, key),
            "{text:?} missing {key}; got {:?}",
            output.claims.iter().map(|c| &c.key).collect::<Vec<_>>()
        );
    }
    assert!(has(&detect("https://example.com"), "content.url"));
    assert!(!has(&detect("plain words"), "content.url"));
    assert!(!has(&detect("$MSFT"), "content.citation"));
    let negatives = [
        ("ordinary words", "content.code"),
        ("bad domain", "content.url"),
        ("Smith v Jones", "content.citation"),
        ("$Msft", "content.ticker"),
        ("short phrase", "content.prose"),
        ("home/user/file", "content.path"),
        ("person at example dot test", "content.email"),
        ("#12Gxyz", "content.color"),
        ("42 items", "content.number"),
        ("{invalid json}", "content.json"),
        ("a,b\nc", "content.csv"),
    ];
    for (text, key) in negatives {
        assert!(
            !has(&detect(text), key),
            "{text:?} should not produce {key}"
        );
    }
    let ambiguous = detect(
        "Visit example.com and email person@example.test in this ordinary sentence with extra words.",
    );
    assert!(has(&ambiguous, "content.url"));
    assert!(has(&ambiguous, "content.email"));
    assert!(has(&ambiguous, "content.prose"));
    let output = detect("fn main() { let value = 3; }");
    let code = output
        .claims
        .iter()
        .find(|c| c.key == "content.code")
        .unwrap();
    assert!(code.value["range"]["start"].is_u64() && code.value["range"]["end"].is_u64());
    assert_eq!(
        output
            .claims
            .iter()
            .find(|c| c.key == "source.app")
            .unwrap()
            .value["name"],
        "test-editor"
    );
}

/// The documented classifier key order that breaks confidence ties.
const RESOLVER_ORDER: [&str; 11] = [
    "content.code",
    "content.url",
    "content.citation",
    "content.ticker",
    "content.path",
    "content.email",
    "content.json",
    "content.csv",
    "content.color",
    "content.number",
    "content.prose",
];

#[test]
fn competing_provider_claims_resolve_deterministically_for_every_subtype() {
    let claim = |text: &str, key: &str, provider: &str| MetadataClaim {
        confidence: Some(1.0),
        provider: ClaimProvider {
            id: provider.into(),
            version: "1".into(),
        },
        ..detect(text)
            .claims
            .into_iter()
            .find(|c| c.key == key)
            .expect("positive claim")
    };
    for (index, (text, key)) in POSITIVES.into_iter().enumerate() {
        let (other_text, other_key) = POSITIVES[(index + 1) % POSITIVES.len()];
        let rivals = [
            claim(text, key, "test.a"),
            claim(text, key, "test.b"),
            claim(other_text, other_key, "test.c"),
        ];
        let rank = |k: &str| {
            RESOLVER_ORDER
                .iter()
                .position(|o| *o == k)
                .expect("ordered key")
        };
        let expected = if rank(key) < rank(other_key) {
            key
        } else {
            other_key
        };
        let mut resolved = Vec::new();
        for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
            let mut history = History::new();
            assert!(history.capture("plain words".into(), 1, 10, false));
            let mut entry = history.entries()[0].clone();
            for at in order {
                entry.add_claim(rivals[at].clone()).expect("valid claim");
            }
            assert_eq!(
                entry
                    .metadata
                    .claims
                    .iter()
                    .filter(|c| c.key == key)
                    .count(),
                2,
                "{key}: competing claims stay attached"
            );
            resolved.push(resolve_classification(&entry).expect("classified"));
        }
        assert_eq!(resolved[0].claim_key, expected, "{key} vs {other_key}");
        assert!(
            resolved.windows(2).all(|pair| pair[0] == pair[1]),
            "{key}: insertion order is irrelevant"
        );
    }
}

#[test]
fn cache_identity_and_resolver_are_stable_and_revision_sensitive() {
    let mut history = History::new();
    history.capture("example.com".into(), 1, 4, false);
    let entry = history.entries()[0].clone();
    assert!(entry
        .metadata
        .claims
        .iter()
        .any(|claim| claim.key == "content.url"));
    let provider = BuiltinProvider;
    let first = cache_key(&entry, &provider);
    assert_eq!(first, cache_key(&entry, &provider));
    let mut revised = entry.clone();
    revised.revision += 1;
    assert_ne!(first, cache_key(&revised, &provider));
    let mut changed = entry.clone();
    changed.text = "another input".into();
    assert_ne!(first, cache_key(&changed, &provider));
    assert_ne!(
        cache_key(&entry, &VersionedProvider("1")),
        cache_key(&entry, &VersionedProvider("2"))
    );
    let mut cache = ProviderCache::default();
    cache.insert(first.clone(), detect("example.com"));
    assert!(cache.get(&first).is_some());
    cache.invalidate_provider("builtin.classifier", "2");
    assert!(cache.get(&first).is_none());
    let mut enriched = entry.clone();
    for claim in detect("example.com").claims {
        enriched.add_claim(claim).unwrap();
    }
    let a = resolve_classification(&enriched).unwrap();
    let b = resolve_classification(&enriched).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.subtype, "url");
    assert_eq!(a.summary, "URL · missing scheme");
    let mut rust = enriched.clone();
    rust.add_claim(MetadataClaim {
        key: "content.code".into(),
        value: json!({"language":"rust"}),
        confidence: Some(0.99),
        provider: ClaimProvider {
            id: "test".into(),
            version: "1".into(),
        },
        observed_at_ms: 1,
        status: ClaimStatus::Current,
    })
    .unwrap();
    assert_eq!(resolve_classification(&rust).unwrap().subtype, "code/rust");
}

#[test]
fn external_provider_bounds_and_malformed_output_are_diagnostics() {
    let dir = std::env::temp_dir().join(format!("flycut-provider-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let command = dir.join("provider.sh");
    fs::write(
        &command,
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"claims\":[]}'\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&command, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let provider = ClaimProvider {
        id: "external.test".into(),
        version: "4".into(),
    };
    let result = run_external(
        command.to_str().unwrap(),
        &json!({"text":"x"}),
        provider.clone(),
        ProviderLimits::default(),
    )
    .unwrap();
    assert_eq!(result["claims"], json!([]));
    let too_small = ProviderLimits {
        input_bytes: 1,
        ..ProviderLimits::default()
    };
    assert_eq!(
        run_external(
            command.to_str().unwrap(),
            &json!({"text":"x"}),
            provider.clone(),
            too_small
        )
        .unwrap_err()
        .code,
        "input_too_large"
    );
    fs::write(&command, "#!/bin/sh\ncat >/dev/null\nprintf 'nope'\n").unwrap();
    assert_eq!(
        run_external(
            command.to_str().unwrap(),
            &json!({}),
            provider.clone(),
            ProviderLimits::default()
        )
        .unwrap_err()
        .code,
        "malformed_output"
    );
    fs::write(
        &command,
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"claims\":[{\"key\":\"content.url\"}]}'\n",
    )
    .unwrap();
    assert_eq!(
        run_external(
            command.to_str().unwrap(),
            &json!({}),
            provider.clone(),
            ProviderLimits::default()
        )
        .unwrap_err()
        .code,
        "malformed_output"
    );
    fs::write(
        &command,
        "#!/bin/sh\ncat >/dev/null\nhead -c 100000 /dev/zero | tr '\\000' x\n",
    )
    .unwrap();
    let limited_output = ProviderLimits {
        output_bytes: 64,
        ..ProviderLimits::default()
    };
    assert_eq!(
        run_external(
            command.to_str().unwrap(),
            &json!({}),
            provider.clone(),
            limited_output
        )
        .unwrap_err()
        .code,
        "output_too_large"
    );
    fs::write(&command, "#!/bin/sh\ncat >/dev/null\nsleep 1\n").unwrap();
    let timeout = ProviderLimits {
        timeout: Duration::from_millis(10),
        ..ProviderLimits::default()
    };
    assert_eq!(
        run_external(command.to_str().unwrap(), &json!({}), provider, timeout)
            .unwrap_err()
            .code,
        "timeout"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn provider_failures_do_not_mutate_or_discard_entry() {
    let mut history = History::new();
    history.capture("usable".into(), 1, 2, false);
    let mut entry = history.entries()[0].clone();
    entry.record_provider_failure(
        ClaimProvider {
            id: "external.test".into(),
            version: "1".into(),
        },
        "timeout".into(),
        "provider timed out".into(),
    );
    assert_eq!(entry.text, "usable");
    assert_eq!(entry.metadata.diagnostics.len(), 1);
}

#[cfg(unix)]
#[test]
fn configured_external_provider_adds_requested_claims_without_advancing_revision() {
    use flycut_core::config::ExternalProviderConfig;
    use std::os::unix::fs::PermissionsExt;

    let dir =
        std::env::temp_dir().join(format!("flycut-configured-provider-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("create provider test directory");
    let command = dir.join("provider.sh");
    fs::write(
        &command,
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"claims\":[{\"key\":\"external.example\",\"value\":{\"ok\":true},\"provider\":{\"id\":\"wrong\",\"version\":\"wrong\"},\"observed_at_ms\":1,\"status\":\"current\"}]}'\n",
    )
    .expect("write provider command");
    fs::set_permissions(&command, fs::Permissions::from_mode(0o700))
        .expect("make provider executable");

    let mut history = History::new();
    assert!(history.capture("captured text".into(), 1, 10, false));
    let id = history.entries()[0].id.clone();
    let revision = history.entries()[0].revision;
    let provider = ExternalProviderConfig {
        id: "external.example".into(),
        command: command.to_string_lossy().into_owned(),
        enabled: true,
        claim_keys: vec!["external.example".into()],
        ..ExternalProviderConfig::default()
    };
    let mut cache = ProviderCache::default();
    let entry = history.entry_mut(&id).expect("captured entry");
    enrich_external(entry, &[provider], &mut cache);

    assert_eq!(
        entry.revision, revision,
        "metadata does not change content revision"
    );
    assert_eq!(entry.metadata.claims.len(), 1);
    assert_eq!(entry.metadata.claims[0].provider.id, "external.example");
    assert!(entry.metadata.diagnostics.is_empty());
    let _ = fs::remove_dir_all(dir);
}
