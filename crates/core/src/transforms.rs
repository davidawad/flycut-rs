//! Built-in text transforms and all-kind configured clipboard transforms.

use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};

use crate::config::Config;
use base64::{engine::general_purpose::STANDARD, Engine};
use regex::Regex;

/// Apply the configured copy or paste pipeline, retaining the input if a named transform fails.
#[must_use]
pub fn apply_pipeline(
    config: &Config,
    text: &str,
    names: &[String],
    source_app: Option<&str>,
    window_class: Option<&str>,
) -> String {
    let entry = TransformEntry {
        kind: "text".into(),
        mime: Some("text/plain".into()),
        text: Some(text.to_owned()),
        ..Default::default()
    };
    match apply_entry_pipeline(config, entry, names, source_app, window_class) {
        TransformOutcome::Keep(result) => result.text.unwrap_or_else(|| text.to_owned()),
        TransformOutcome::Drop => String::new(),
    }
}

/// Apply one named built-in or custom transform. Returns `None` when it is unknown or filtered.
#[must_use]
pub fn apply_named(
    config: &Config,
    name: &str,
    text: &str,
    source_app: Option<&str>,
    window_class: Option<&str>,
) -> Option<String> {
    if let Some(output) = crate::cleanup::apply_transform(config, name, text)
        .or_else(|| crate::finance::apply_transform(config, name, text))
    {
        return Some(output);
    }
    let builtin = match name.to_ascii_lowercase().as_str() {
        "lowercase" | "lower" => Some(text.to_lowercase()),
        "uppercase" | "upper" => Some(text.to_uppercase()),
        "title" => Some(title_case(text)),
        "trim" => Some(text.trim().to_owned()),
        "collapse_whitespace" | "collapse-whitespace" => {
            Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
        }
        "strip_formatting" | "strip-formatting" => Some(strip_formatting(text)),
        "url_clean" | "url-clean" => Some(clean_urls(text)),
        "url.add_https" | "url_add_https" => Some(add_https(text)),
        "code.format" | "code_format" => Some(format_code(text)),
        "json_pretty" | "json-pretty" => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .and_then(|v| serde_json::to_string_pretty(&v).ok()),
        "json_minify" | "json-minify" => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .and_then(|v| serde_json::to_string(&v).ok()),
        "base64_encode" | "base64-encode" => Some(STANDARD.encode(text.as_bytes())),
        "base64_decode" | "base64-decode" => STANDARD
            .decode(text.trim())
            .ok()
            .and_then(|v| String::from_utf8(v).ok()),
        "sort_lines" | "sort-lines" => {
            let mut lines: Vec<_> = text.lines().collect();
            lines.sort_unstable();
            Some(lines.join("\n"))
        }
        "dedupe_lines" | "dedupe-lines" => {
            let mut seen = std::collections::HashSet::new();
            Some(
                text.lines()
                    .filter(|line| seen.insert(*line))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        }
        _ => None,
    };
    if builtin.is_some() {
        return builtin;
    }
    config
        .transforms
        .custom
        .iter()
        .find(|t| t.enabled && t.name == name)?;
    let mut enabled_config = config.clone();
    enabled_config.transforms.enabled = true;
    let entry = TransformEntry {
        kind: "text".into(),
        mime: Some("text/plain".into()),
        text: Some(text.to_owned()),
        ..Default::default()
    };
    match apply_entry_pipeline(
        &enabled_config,
        entry,
        &[name.to_owned()],
        source_app,
        window_class,
    ) {
        TransformOutcome::Keep(result) => result.text,
        TransformOutcome::Drop => None,
    }
}

/// Prefix schemeless URL tokens with `https://`, leaving other text unchanged.
fn add_https(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for piece in text.split_inclusive(char::is_whitespace) {
        let token = piece.trim_end();
        let host = token.split(['/', '?', '#']).next().unwrap_or("");
        let bare = !token.contains("://")
            && !token.contains('@')
            && host.contains('.')
            && !host.starts_with('.')
            && !host.ends_with('.')
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-:".contains(c));
        if bare {
            out.push_str("https://");
        }
        out.push_str(piece);
    }
    out
}

/// Pretty-print JSON documents; otherwise expand tabs, trim trailing
/// whitespace, and drop trailing blank lines.
fn format_code(text: &str) -> String {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
        if value.is_object() || value.is_array() {
            if let Ok(pretty) = serde_json::to_string_pretty(&value) {
                return pretty;
            }
        }
    }
    let mut lines: Vec<String> = text
        .lines()
        .map(|line| line.replace('\t', "    ").trim_end().to_owned())
        .collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// A clipboard item passed through the kind-aware transform pipeline.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TransformEntry {
    /// Lifecycle event name when this item is running as a hook.
    pub event: Option<String>,
    /// Entry kind, for example `text`, `image`, `file`, `pdf`, or `binary`.
    pub kind: String,
    /// MIME type when known.
    pub mime: Option<String>,
    /// Uniform Type Identifier when known.
    pub uti: Option<String>,
    /// Display name or original filename.
    pub name: Option<String>,
    /// Original filesystem path, if this entry represents a file.
    pub path: Option<PathBuf>,
    /// Text payload for text kinds.
    pub text: Option<String>,
    /// Binary payload for image and other byte kinds.
    pub bytes: Option<Vec<u8>>,
    /// Whether the source marked this item as secret.
    pub secret_hint: bool,
}

/// Result of applying a kind-aware transform pipeline.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransformOutcome {
    /// Preserve the (possibly replaced) entry.
    Keep(TransformEntry),
    /// Remove the entry from history or the paste operation.
    Drop,
}

/// Apply ordered transform names to text, files, images, PDFs, or binary items.
///
/// Built-ins run only on text entries. Custom steps with no kind filter run on every
/// entry kind; MIME filters use `*` glob matching. Failed steps follow their policy.
#[must_use]
pub fn apply_entry_pipeline(
    config: &Config,
    mut entry: TransformEntry,
    names: &[String],
    source_app: Option<&str>,
    window_class: Option<&str>,
) -> TransformOutcome {
    if !config.transforms.enabled {
        return TransformOutcome::Keep(entry);
    }
    let filter_entry = entry.clone();
    for name in names {
        if entry.kind == "text" {
            if let Some(text) = entry.text.as_deref().and_then(|text| {
                crate::cleanup::apply_transform(config, name, text)
                    .or_else(|| crate::finance::apply_transform(config, name, text))
                    .or_else(|| apply_builtin(name, text))
            }) {
                entry.text = Some(text);
                continue;
            }
        }
        let Some(step) = config.transforms.custom.iter().find(|step| {
            step.enabled
                && step.name == *name
                && step_accepts(step, &filter_entry, source_app, window_class)
        }) else {
            continue;
        };
        match run_custom(step, &entry, source_app, window_class) {
            Ok(TransformOutcome::Keep(updated)) => entry = updated,
            Ok(TransformOutcome::Drop) => return TransformOutcome::Drop,
            Err(_) if step.failure_policy == "fail_closed" => return TransformOutcome::Drop,
            Err(_) => (),
        }
    }
    TransformOutcome::Keep(entry)
}

/// Apply lifecycle hook rules to any entry kind through the shared JSON envelope.
#[must_use]
pub fn apply_entry_hooks(
    config: &Config,
    event: crate::hooks::HookEvent,
    mut entry: TransformEntry,
    source_app: Option<&str>,
    window_class: Option<&str>,
) -> TransformOutcome {
    entry.event = Some(event.as_str().to_owned());
    if event == crate::hooks::HookEvent::PreCopy {
        crate::plugins::apply_pre_copy(config, &mut entry);
    }
    let filter_entry = entry.clone();
    let mut rules: Vec<_> = config
        .hooks
        .rules
        .iter()
        .filter(|rule| {
            rule.enabled
                && (rule.event == event.as_str()
                    || rule.event == "content_match" && event == crate::hooks::HookEvent::PreCopy)
        })
        .collect();
    rules.sort_by_key(|rule| rule.order);
    for rule in rules {
        let step = crate::config::CustomTransform {
            name: format!("hook:{}", rule.order),
            executable: rule.executable.clone(),
            args: rule.args.clone(),
            enabled: true,
            timeout_ms: rule.timeout_ms,
            regex: rule.regex.clone(),
            source_app: rule.source_app.clone(),
            window_class: rule.window_class.clone(),
            kinds: Vec::new(),
            mime: rule.mime.clone(),
            failure_policy: rule.failure_policy.clone(),
        };
        if rule.min_length.is_some_and(|min| {
            filter_entry
                .text
                .as_ref()
                .map_or(0, |text| text.chars().count())
                < min
        }) || rule.max_length.is_some_and(|max| {
            filter_entry
                .text
                .as_ref()
                .map_or(0, |text| text.chars().count())
                > max
        }) || rule
            .secret_hint
            .is_some_and(|secret| filter_entry.secret_hint != secret)
            || !step_accepts(&step, &filter_entry, source_app, window_class)
        {
            continue;
        }
        if rule.executable.trim().is_empty() {
            if rule.failure_policy == "fail_closed" {
                return TransformOutcome::Drop;
            }
            continue;
        }
        let mut hook_entry = entry.clone();
        hook_entry.event = Some(
            if rule.event == "content_match" {
                "content_match"
            } else {
                event.as_str()
            }
            .to_owned(),
        );
        match run_custom(&step, &hook_entry, source_app, window_class) {
            Ok(TransformOutcome::Keep(updated)) => entry = updated,
            Ok(TransformOutcome::Drop) => return TransformOutcome::Drop,
            Err(_) if rule.failure_policy == "fail_closed" => return TransformOutcome::Drop,
            Err(_) => (),
        }
    }
    TransformOutcome::Keep(entry)
}

fn apply_builtin(name: &str, text: &str) -> Option<String> {
    match name.to_ascii_lowercase().as_str() {
        "lowercase" | "lower" => Some(text.to_lowercase()),
        "uppercase" | "upper" => Some(text.to_uppercase()),
        "title" => Some(title_case(text)),
        "trim" => Some(text.trim().to_owned()),
        "collapse_whitespace" | "collapse-whitespace" => {
            Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
        }
        "strip_formatting" | "strip-formatting" => Some(strip_formatting(text)),
        "url_clean" | "url-clean" => Some(clean_urls(text)),
        "json_pretty" | "json-pretty" => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .and_then(|v| serde_json::to_string_pretty(&v).ok()),
        "json_minify" | "json-minify" => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .and_then(|v| serde_json::to_string(&v).ok()),
        "base64_encode" | "base64-encode" => Some(STANDARD.encode(text.as_bytes())),
        "base64_decode" | "base64-decode" => STANDARD
            .decode(text.trim())
            .ok()
            .and_then(|v| String::from_utf8(v).ok()),
        "sort_lines" | "sort-lines" => {
            let mut lines: Vec<_> = text.lines().collect();
            lines.sort_unstable();
            Some(lines.join("\n"))
        }
        "dedupe_lines" | "dedupe-lines" => {
            let mut seen = std::collections::HashSet::new();
            Some(
                text.lines()
                    .filter(|line| seen.insert(*line))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        }
        _ => None,
    }
}

fn step_accepts(
    step: &crate::config::CustomTransform,
    entry: &TransformEntry,
    source_app: Option<&str>,
    window_class: Option<&str>,
) -> bool {
    (step.kinds.is_empty() || step.kinds.iter().any(|kind| kind == &entry.kind))
        && step.mime.as_deref().is_none_or(|pattern| {
            entry
                .mime
                .as_deref()
                .is_some_and(|mime| mime_glob_matches(pattern, mime))
        })
        && step.source_app.as_deref().is_none_or(|filter| {
            source_app.is_some_and(|app| app.to_lowercase().contains(&filter.to_lowercase()))
        })
        && step.window_class.as_deref().is_none_or(|filter| {
            window_class.is_some_and(|class| class.to_lowercase().contains(&filter.to_lowercase()))
        })
        && step.regex.as_deref().is_none_or(|pattern| {
            entry
                .text
                .as_deref()
                .is_some_and(|text| Regex::new(pattern).is_ok_and(|regex| regex.is_match(text)))
        })
}

fn mime_glob_matches(pattern: &str, value: &str) -> bool {
    let pattern = pattern.to_ascii_lowercase();
    let value = value.to_ascii_lowercase();
    let (mut p, mut v, mut star, mut retry) = (0, 0, None, 0);
    let (pattern, value) = (pattern.as_bytes(), value.as_bytes());
    while v < value.len() {
        if pattern.get(p) == Some(&value[v]) {
            p += 1;
            v += 1;
        } else if pattern.get(p) == Some(&b'*') {
            star = Some(p);
            p += 1;
            retry = v;
        } else if let Some(index) = star {
            p = index + 1;
            retry += 1;
            v = retry;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|byte| *byte == b'*')
}

#[derive(serde::Serialize)]
struct TransformRequest<'a> {
    event: Option<&'a str>,
    kind: &'a str,
    mime: Option<&'a str>,
    uti: Option<&'a str>,
    size: usize,
    name: Option<&'a str>,
    path: Option<&'a str>,
    text: Option<&'a str>,
    secret_hint: bool,
    source_app: Option<&'a str>,
    window_class: Option<&'a str>,
}

#[derive(serde::Deserialize)]
struct TransformReply {
    action: String,
    #[serde(default)]
    text: String,
    path: Option<PathBuf>,
    mime: Option<String>,
}

fn run_custom(
    step: &crate::config::CustomTransform,
    entry: &TransformEntry,
    source_app: Option<&str>,
    window_class: Option<&str>,
) -> Result<TransformOutcome, String> {
    const LIMIT: usize = 100 * 1024 * 1024;
    const REPLY_LIMIT: usize = 1_048_576;
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let size = if let Some(bytes) = entry.bytes.as_ref() {
        bytes.len()
    } else if let Some(text) = entry.text.as_ref() {
        text.len()
    } else if let Some(path) = entry.path.as_deref() {
        usize::try_from(fs::metadata(path).map_err(|error| error.to_string())?.len())
            .map_err(|error| error.to_string())?
    } else {
        0
    };
    if size > LIMIT {
        return Err("transform input too large".into());
    }
    let temporary = if entry.path.is_some() || entry.bytes.is_some() {
        let path = std::env::temp_dir().join(format!(
            "flycut-transform-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        if let Some(bytes) = entry.bytes.as_deref() {
            fs::write(&path, bytes).map_err(|error| error.to_string())?;
        } else if let Some(original) = entry.path.as_deref() {
            let metadata = fs::metadata(original).map_err(|error| error.to_string())?;
            if metadata.len() > LIMIT as u64 {
                return Err("transform input too large".into());
            }
            fs::copy(original, &path).map_err(|error| error.to_string())?;
        }
        Some(path)
    } else {
        None
    };
    let path = temporary.as_deref().or(entry.path.as_deref());
    let request = TransformRequest {
        kind: &entry.kind,
        event: entry.event.as_deref(),
        mime: entry.mime.as_deref(),
        uti: entry.uti.as_deref(),
        size,
        name: entry.name.as_deref(),
        path: path.and_then(Path::to_str),
        text: entry.text.as_deref(),
        secret_hint: entry.secret_hint,
        source_app,
        window_class,
    };
    let result = invoke_transform(step, &request, entry, LIMIT, REPLY_LIMIT);
    if let Some(path) = temporary {
        let _ = fs::remove_file(path);
    }
    result
}

fn invoke_transform(
    step: &crate::config::CustomTransform,
    request: &TransformRequest<'_>,
    entry: &TransformEntry,
    limit: usize,
    reply_limit: usize,
) -> Result<TransformOutcome, String> {
    let mut child = Command::new(&step.executable)
        .args(&step.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| error.to_string())?;
    let input = serde_json::to_vec(request).map_err(|error| error.to_string())?;
    let mut stdin = child.stdin.take().ok_or("transform stdin unavailable")?;
    let input_thread = thread::spawn(move || match stdin.write_all(&input) {
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(error) => Err(error.to_string()),
        Ok(()) => Ok(()),
    });
    let stdout = child.stdout.take().ok_or("transform stdout unavailable")?;
    let (output_tx, output_rx) = std::sync::mpsc::channel();
    let output_thread = thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout
            .take((reply_limit + 1) as u64)
            .read_to_end(&mut bytes);
        let _ = output_tx.send(result.map(|_| bytes));
    });
    let timeout = Duration::from_millis(step.timeout_ms.max(1));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            break status;
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err("transform timed out".into());
        }
        thread::sleep(Duration::from_millis(5));
    };
    if !status.success() {
        return Err(format!("transform exited with {status}"));
    }
    input_thread
        .join()
        .map_err(|_| "transform input thread failed")??;
    let bytes = output_rx
        .recv_timeout(timeout.saturating_sub(started.elapsed()))
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    output_thread
        .join()
        .map_err(|_| "transform output thread failed")?;
    if bytes.len() > reply_limit {
        return Err("transform output too large".into());
    }
    let reply: TransformReply =
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    match reply.action.as_str() {
        "keep" => Ok(TransformOutcome::Keep(entry.clone())),
        "drop" => Ok(TransformOutcome::Drop),
        "replace" if entry.text.is_some() => {
            let mut updated = entry.clone();
            updated.text = Some(reply.text);
            Ok(TransformOutcome::Keep(updated))
        }
        "replace" => {
            let path = reply.path.ok_or("binary replacement requires a path")?;
            let mut bytes = Vec::new();
            fs::File::open(path)
                .map_err(|error| error.to_string())?
                .take((limit + 1) as u64)
                .read_to_end(&mut bytes)
                .map_err(|error| error.to_string())?;
            if bytes.len() > limit {
                return Err("transform replacement too large".into());
            }
            let mut updated = entry.clone();
            updated.bytes = Some(bytes);
            updated.path = None;
            updated.mime = reply.mime.or(updated.mime);
            Ok(TransformOutcome::Keep(updated))
        }
        _ => Err("invalid transform action".into()),
    }
}

fn title_case(text: &str) -> String {
    let mut word_start = true;
    text.chars()
        .map(|ch| {
            if ch.is_alphanumeric() {
                let result = if word_start {
                    ch.to_uppercase().collect::<String>()
                } else {
                    ch.to_lowercase().collect::<String>()
                };
                word_start = false;
                result
            } else {
                word_start = ch.is_whitespace();
                ch.to_string()
            }
        })
        .collect()
}

fn strip_formatting(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        } else if !ch.is_control() || ch == '\n' || ch == '\t' || ch == '\r' {
            out.push(ch);
        }
    }
    out
}

fn clean_urls(text: &str) -> String {
    text.split_inclusive(char::is_whitespace)
        .map(|part| {
            let url = part.trim_end_matches(char::is_whitespace);
            let trailing = &part[url.len()..];
            let Some((head, query)) = url.split_once('?') else {
                return part.to_owned();
            };
            let (query, fragment) = query.split_once('#').map_or((query, ""), |(q, f)| (q, f));
            let kept: Vec<_> = query
                .split('&')
                .filter(|p| {
                    let key = p.split('=').next().unwrap_or(p).to_ascii_lowercase();
                    !key.starts_with("utm_")
                        && ![
                            "fbclid", "gclid", "dclid", "msclkid", "igshid", "mc_cid", "mc_eid",
                            "ref_src", "ref_url",
                        ]
                        .contains(&key.as_str())
                })
                .collect();
            let mut result = head.to_owned();
            if !kept.is_empty() {
                result.push('?');
                result.push_str(&kept.join("&"));
            }
            if !fragment.is_empty() {
                result.push('#');
                result.push_str(fragment);
            }
            result.push_str(trailing);
            result
        })
        .collect()
}
