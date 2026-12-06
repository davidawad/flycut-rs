//! Routine logs never include clipboard payloads.
//!
//! Audits every `tracing` call site in the daemon and platform crates: no
//! field or argument may name clipboard text, payloads, or format data, except
//! through a size (`.len()`, `.is_empty()`, `.count()`). The Wayland
//! end-to-end test checks the same property on a running daemon's log.

use std::path::{Path, PathBuf};

const LEVELS: [&str; 5] = ["trace!", "debug!", "info!", "warn!", "error!"];
const PAYLOAD_NAMES: [&str; 7] = [
    "text",
    "payload",
    "data",
    "contents",
    "plain_text",
    "image_base64",
    "clipboard",
];
const SIZE_SUFFIXES: [&str; 4] = [
    ".len()",
    ".is_empty()",
    ".chars().count()",
    ".lines().count()",
];

fn sources(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![root.join("src")];
    if let Ok(crates) = std::fs::read_dir(root.join("crates")) {
        pending.extend(crates.flatten().map(|entry| entry.path().join("src")));
    }
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for path in entries.flatten().map(|entry| entry.path()) {
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// Arguments of each `tracing::<level>!(…)` call, with string literals blanked.
fn calls(source: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for level in LEVELS {
        let needle = format!("tracing::{level}(");
        let mut from = 0;
        while let Some(offset) = source[from..].find(&needle) {
            let start = from + offset + needle.len();
            let line = source[..start].lines().count();
            let mut depth = 1;
            let mut in_string = false;
            let mut escaped = false;
            let mut arguments = String::new();
            for character in source[start..].chars() {
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if character == '\\' {
                        escaped = true;
                    } else if character == '"' {
                        in_string = false;
                    }
                    continue;
                }
                match character {
                    '"' => {
                        in_string = true;
                        arguments.push_str("\"\"");
                        continue;
                    }
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                arguments.push(character);
            }
            found.push((line, arguments));
            from = start;
        }
    }
    found
}

/// Payload names used other than through a size accessor.
fn leaks(arguments: &str) -> Vec<String> {
    let mut leaked = Vec::new();
    let bytes = arguments.as_bytes();
    let word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    for name in PAYLOAD_NAMES {
        let mut from = 0;
        while let Some(offset) = arguments[from..].find(name) {
            let start = from + offset;
            let end = start + name.len();
            from = end;
            let bounded = (start == 0 || !word(bytes[start - 1]))
                && (end == bytes.len() || !word(bytes[end]));
            if !bounded {
                continue;
            }
            let rest = &arguments[end..];
            if SIZE_SUFFIXES.iter().any(|suffix| rest.starts_with(suffix)) {
                continue;
            }
            leaked.push(name.to_owned());
        }
    }
    leaked
}

#[test]
fn tracing_call_sites_never_log_clipboard_payloads() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut audited = 0;
    let mut offenders = Vec::new();
    for path in sources(root) {
        let source = std::fs::read_to_string(&path).expect("source");
        for (line, arguments) in calls(&source) {
            audited += 1;
            let leaked = leaks(&arguments);
            if !leaked.is_empty() {
                offenders.push(format!(
                    "{}:{line}: {leaked:?} in ({})",
                    path.strip_prefix(root).unwrap_or(&path).display(),
                    arguments.split_whitespace().collect::<Vec<_>>().join(" ")
                ));
            }
        }
    }
    assert!(
        audited > 50,
        "the audit found the tracing call sites ({audited})"
    );
    assert!(
        offenders.is_empty(),
        "log call sites name clipboard payloads:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_audit_flags_payload_fields_and_allows_sizes() {
    let source = r#"
        tracing::info!(text = %entry.text, "captured");
        tracing::debug!(bytes = text.len(), empty = text.is_empty(), "sized");
        tracing::warn!(?payload, "raw");
        tracing::info!(mime, "the text \"word\" in a message is fine");
    "#;
    let found: Vec<Vec<String>> = calls(source)
        .iter()
        .map(|(_, arguments)| leaks(arguments))
        .collect();
    let mut flagged: Vec<&String> = found.iter().flatten().collect();
    flagged.sort();
    assert_eq!(flagged, ["payload", "text", "text"]);
}
