//! Bounded metadata providers and deterministic text classification.

use crate::{
    config::ExternalProviderConfig,
    history::{ClaimProvider, ClaimStatus, Entry, MetadataClaim},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{Read, Write},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Resource limits for a provider invocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProviderLimits {
    /// Maximum representation bytes passed to a provider.
    pub input_bytes: usize,
    /// Maximum serialized provider output bytes.
    pub output_bytes: usize,
    /// Maximum wall time for an external provider.
    pub timeout: Duration,
}

impl Default for ProviderLimits {
    fn default() -> Self {
        Self {
            input_bytes: 256 * 1024,
            output_bytes: 64 * 1024,
            timeout: Duration::from_millis(250),
        }
    }
}

/// Immutable view supplied to metadata providers.
#[derive(Clone, Debug)]
pub struct ProviderInput<'a> {
    /// Stable entry identifier.
    pub entry_id: &'a str,
    /// Entry content revision.
    pub revision: u64,
    /// Digest for the exact text representation.
    pub input_digest: String,
    /// Clipboard text, capped by the provider runner.
    pub text: &'a str,
    /// Optional source application context.
    pub source_app: Option<&'a str>,
    /// Optional source platform.
    pub source_platform: Option<&'a str>,
}

/// Provider result. Ranges are UTF-8 byte offsets into `text`.
#[derive(Clone, Debug, Default)]
pub struct ProviderOutput {
    /// Typed claims produced by the provider.
    pub claims: Vec<MetadataClaim>,
    /// Non-fatal diagnostics.
    pub diagnostics: Vec<ProviderDiagnostic>,
}

/// Stable diagnostic emitted by a provider runner.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderDiagnostic {
    /// Stable machine-readable diagnostic code.
    pub code: String,
    /// Human-readable diagnostic detail.
    pub message: String,
}

/// Stable metadata provider contract implemented by built-ins and external tools.
pub trait MetadataProvider {
    /// Provider identifier.
    fn id(&self) -> &str;
    /// Provider version used for cache invalidation.
    fn version(&self) -> &str;
    /// Produce claims from an immutable entry snapshot.
    fn provide(&self, input: &ProviderInput<'_>) -> ProviderOutput;
}

/// Cache identity includes entry revision, exact input digest, and provider version.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct ProviderCacheKey {
    /// Entry UUID string.
    pub entry_id: String,
    /// Entry revision.
    pub revision: u64,
    /// SHA-256 digest of provider input bytes.
    pub input_digest: String,
    /// Provider identifier.
    pub provider_id: String,
    /// Provider version.
    pub provider_version: String,
}

/// In-memory provider result cache, keyed by entry content and provider version.
#[derive(Clone, Debug, Default)]
pub struct ProviderCache {
    values: HashMap<ProviderCacheKey, ProviderOutput>,
}

impl ProviderCache {
    /// Return a cached result for this exact input/provider version.
    #[must_use]
    pub fn get(&self, key: &ProviderCacheKey) -> Option<&ProviderOutput> {
        self.values.get(key)
    }

    /// Store the provider result under its cache identity.
    pub fn insert(&mut self, key: ProviderCacheKey, result: ProviderOutput) {
        self.values.insert(key, result);
    }

    /// Remove results associated with an entry after content changes.
    pub fn invalidate_entry(&mut self, entry_id: &str) {
        self.values.retain(|key, _| key.entry_id != entry_id);
    }

    /// Remove results from an older provider version.
    pub fn invalidate_provider(&mut self, provider_id: &str, current_version: &str) {
        self.values.retain(|key, _| {
            key.provider_id != provider_id || key.provider_version == current_version
        });
    }
}

/// Build a cache key for text classification.
#[must_use]
pub fn cache_key(entry: &Entry, provider: &dyn MetadataProvider) -> ProviderCacheKey {
    ProviderCacheKey {
        entry_id: entry.id.as_str().to_owned(),
        revision: entry.revision,
        input_digest: digest(entry.text.as_bytes()),
        provider_id: provider.id().to_owned(),
        provider_version: provider.version().to_owned(),
    }
}

/// Run configured external providers over a newly captured entry and cache their results.
pub fn enrich_external(
    entry: &mut Entry,
    providers: &[ExternalProviderConfig],
    cache: &mut ProviderCache,
) {
    for config in providers.iter().filter(|config| config.enabled) {
        let provider = ClaimProvider {
            id: config.id.clone(),
            version: config.version.clone(),
        };
        if config.id.trim().is_empty()
            || config.version.trim().is_empty()
            || config.command.trim().is_empty()
            || config.claim_keys.is_empty()
        {
            entry.record_provider_failure(
                provider,
                "invalid_config".into(),
                "external provider requires id, version, command, and claim keys".into(),
            );
            continue;
        }
        let key = ProviderCacheKey {
            entry_id: entry.id.as_str().to_owned(),
            revision: entry.revision,
            input_digest: digest(entry.text.as_bytes()),
            provider_id: config.id.clone(),
            provider_version: config.version.clone(),
        };
        let output = if let Some(output) = cache.get(&key) {
            output.clone()
        } else {
            let input = json!({
                "entry_id": entry.id.as_str(),
                "revision": entry.revision,
                "input_digest": key.input_digest,
                "text": entry.text,
                "requested_claim_keys": config.claim_keys,
            });
            let limits = ProviderLimits {
                input_bytes: config.input_bytes,
                output_bytes: config.output_bytes,
                timeout: Duration::from_millis(config.timeout_ms),
            };
            match run_external_with_args(
                &config.command,
                &config.args,
                &input,
                provider.clone(),
                limits,
            ) {
                Ok(value) => {
                    let mut output = ProviderOutput::default();
                    if let Some(claims) = value["claims"].as_array() {
                        for claim_value in claims {
                            match serde_json::from_value::<MetadataClaim>(claim_value.clone()) {
                                Ok(mut claim) if config.claim_keys.contains(&claim.key) => {
                                    claim.provider.clone_from(&provider);
                                    claim.status = ClaimStatus::Current;
                                    output.claims.push(claim);
                                }
                                Ok(_) => output.diagnostics.push(ProviderDiagnostic {
                                    code: "unrequested_claim".into(),
                                    message: "provider returned a claim key that was not requested"
                                        .into(),
                                }),
                                Err(error) => output.diagnostics.push(ProviderDiagnostic {
                                    code: "malformed_output".into(),
                                    message: error.to_string(),
                                }),
                            }
                        }
                    }
                    cache.insert(key, output.clone());
                    output
                }
                Err(diagnostic) => {
                    entry.record_provider_failure(provider, diagnostic.code, diagnostic.message);
                    continue;
                }
            }
        };
        for claim in output.claims {
            if let Err(message) = entry.add_claim(claim) {
                entry.record_provider_failure(provider.clone(), "claim_rejected".into(), message);
            }
        }
        for diagnostic in output.diagnostics {
            entry.record_provider_failure(provider.clone(), diagnostic.code, diagnostic.message);
        }
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

fn claim(key: &str, value: Value, confidence: f64, start: usize, end: usize) -> MetadataClaim {
    let mut value = value;
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "range".into(),
            json!({"representation":"text/plain", "start":start, "end":end}),
        );
        object.insert("input_digest".into(), json!(""));
    }
    MetadataClaim {
        key: key.into(),
        value,
        confidence: Some(confidence),
        provider: ClaimProvider {
            id: "builtin.classifier".into(),
            version: "1".into(),
        },
        observed_at_ms: now_ms(),
        status: ClaimStatus::Current,
    }
}

/// Built-in initial text classifiers, plus trusted source context claims.
#[derive(Clone, Copy, Debug, Default)]
pub struct BuiltinProvider;

impl MetadataProvider for BuiltinProvider {
    fn id(&self) -> &str {
        "builtin.classifier"
    }
    fn version(&self) -> &str {
        "1"
    }

    fn provide(&self, input: &ProviderInput<'_>) -> ProviderOutput {
        let mut out = ProviderOutput::default();
        if input.text.len() > ProviderLimits::default().input_bytes {
            out.diagnostics.push(ProviderDiagnostic {
                code: "input_too_large".into(),
                message: "built-in classifier input exceeds its byte limit".into(),
            });
            return out;
        }
        let text = input.text.trim();
        if let (Some(app), Some(platform)) = (input.source_app, input.source_platform) {
            out.claims.push(claim(
                "source.app",
                json!({"name":app,"platform":platform}),
                1.0,
                0,
                0,
            ));
        }
        if text.is_empty() {
            for claim in &mut out.claims {
                if let Some(object) = claim.value.as_object_mut() {
                    object.insert("input_digest".into(), json!(input.input_digest));
                }
            }
            return out;
        }
        let start = input.text.find(text).unwrap_or(0);
        let end = start + text.len();
        let confidence = |value| value;

        // Structured formats take precedence over their generic text characteristics.
        // Scalars such as `42.5` or `true` are numbers or words, not JSON documents.
        if let Some(value) = serde_json::from_str::<Value>(text)
            .ok()
            .filter(|value| value.is_object() || value.is_array())
        {
            let (objects, arrays) = json_shape(&value);
            out.claims.push(claim("content.json", json!({"parse_status":"valid","root_type":json_type(&value),"object_count":objects,"array_count":arrays}), confidence(0.99), start, end));
        } else if looks_csv(text) {
            let rows = text.lines().count();
            let columns = text
                .lines()
                .next()
                .map_or(0, |line| line.split(',').count());
            out.claims.push(claim(
                "content.csv",
                json!({"parse_status":"valid","row_count":rows,"column_count":columns}),
                0.88,
                start,
                end,
            ));
        }

        if let Some((address, a, b)) = find_email(text) {
            out.claims.push(claim("content.email", json!({"address":address,"local":address.split('@').next().unwrap_or(""),"domain":address.split('@').nth(1).unwrap_or(""),"validation":"syntactic"}), 0.97, start+a, start+b));
        }
        if let Some((url, a, b, bare)) = find_url(text) {
            let canonical = if bare {
                format!("https://{url}")
            } else {
                url.to_owned()
            };
            let host = canonical
                .split_once("://")
                .map_or("", |(_, rest)| rest.split('/').next().unwrap_or(""));
            out.claims.push(claim(
                "content.url",
                json!({"canonical":canonical,"host":host,"scheme_present":!bare,"bare":bare}),
                0.96,
                start + a,
                start + b,
            ));
        }
        if is_color(text) {
            out.claims.push(claim(
                "content.color",
                json!({"color_space":"srgb","normalized":text.to_ascii_lowercase()}),
                0.95,
                start,
                end,
            ));
        }
        if let Some(value) = parse_number(text) {
            out.claims.push(claim(
                "content.number",
                json!({"value":value,"locale":"und"}),
                0.9,
                start,
                end,
            ));
        }
        if let Some((language, score)) = detect_code(text) {
            out.claims.push(claim(
                "content.code",
                json!({"language":language}),
                score,
                start,
                end,
            ));
        }
        if let Some((path, flavor)) = detect_path(text) {
            out.claims.push(claim(
                "content.path",
                json!({"normalized":path,"flavor":flavor}),
                0.92,
                start,
                end,
            ));
        }
        if looks_citation(text) {
            out.claims.push(claim(
                "content.citation",
                json!({"citation":text}),
                0.78,
                start,
                end,
            ));
        }
        if looks_ticker(text) {
            out.claims.push(claim(
                "content.ticker",
                json!({"symbol":text.trim_start_matches('$')}),
                0.7,
                start,
                end,
            ));
        }
        if looks_prose(text) {
            let words = text.split_whitespace().count().max(1);
            let sentences = text.matches(['.', '!', '?']).count().max(1);
            let syllables = text
                .split_whitespace()
                .map(estimate_syllables)
                .sum::<usize>()
                .max(words);
            let score = (206.835
                - 1.015 * words as f64 / sentences as f64
                - 84.6 * syllables as f64 / words as f64)
                .clamp(0.0, 100.0);
            out.claims.push(claim(
                "content.prose",
                json!({"language":"en","readability":score,"algorithm":"flesch-en-1"}),
                0.72,
                start,
                end,
            ));
        }
        for claim in &mut out.claims {
            if let Some(object) = claim.value.as_object_mut() {
                object.insert("input_digest".into(), json!(input.input_digest));
            }
        }
        out
    }
}

fn json_type(v: &Value) -> &'static str {
    match v {
        Value::Object(_) => "object",
        Value::Array(_) => "array",
        Value::String(_) => "string",
        Value::Number(_) => "number",
        Value::Bool(_) => "boolean",
        Value::Null => "null",
    }
}
fn json_shape(v: &Value) -> (usize, usize) {
    match v {
        Value::Object(m) => {
            let mut n = (1, 0);
            for v in m.values() {
                let x = json_shape(v);
                n.0 += x.0;
                n.1 += x.1;
            }
            n
        }
        Value::Array(a) => {
            let mut n = (0, 1);
            for v in a {
                let x = json_shape(v);
                n.0 += x.0;
                n.1 += x.1;
            }
            n
        }
        _ => (0, 0),
    }
}
fn looks_csv(s: &str) -> bool {
    let lines: Vec<_> = s.lines().collect();
    lines.len() >= 2
        && lines.iter().all(|l| l.contains(','))
        && lines.iter().map(|l| l.split(',').count()).all_equal()
}
trait AllEqual: Iterator + Sized {
    fn all_equal(mut self) -> bool
    where
        Self::Item: PartialEq,
    {
        let Some(first) = self.next() else {
            return true;
        };
        self.all(|v| v == first)
    }
}
impl<I: Iterator> AllEqual for I {}
fn find_email(s: &str) -> Option<(&str, usize, usize)> {
    let mut offset = 0;
    for raw in s.split_inclusive(char::is_whitespace) {
        let token = raw
            .trim()
            .trim_matches(|c: char| "<>()[]{}\"',;".contains(c));
        let start = offset + raw.find(token).unwrap_or(0);
        let Some((local, domain)) = token.split_once('@') else {
            offset += raw.len();
            continue;
        };
        if !local.is_empty()
            && domain.contains('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
            && domain
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))
        {
            return Some((token, start, start + token.len()));
        }
        offset += raw.len();
    }
    None
}
fn find_url(s: &str) -> Option<(&str, usize, usize, bool)> {
    let mut offset = 0;
    for raw in s.split_inclusive(char::is_whitespace) {
        let token = raw
            .trim()
            .trim_matches(|c: char| "<>()[]{}\"',;".contains(c));
        let leading = raw.find(token).unwrap_or(0);
        let bare = !token.contains("://");
        let candidate = token
            .strip_prefix("https://")
            .or_else(|| token.strip_prefix("http://"))
            .unwrap_or(token);
        let host = candidate.split('/').next().unwrap_or("");
        // A bare decimal such as `42.5` is a number, not a host.
        let named_host = host
            .rsplit('.')
            .next()
            .is_some_and(|tld| tld.chars().any(|c| c.is_ascii_alphabetic()));
        if host.contains('.')
            && !host.starts_with('.')
            && !host.ends_with('.')
            && (!bare || named_host)
            && (bare || token.starts_with("http://") || token.starts_with("https://"))
        {
            let a = offset + leading;
            return Some((token, a, a + token.len(), bare));
        }
        offset += raw.len();
    }
    None
}
fn is_color(s: &str) -> bool {
    let t = s.trim();
    (t.len() == 7 || t.len() == 9)
        && t.starts_with('#')
        && t[1..].bytes().all(|b| b.is_ascii_hexdigit())
        || matches!(
            t.to_ascii_lowercase().as_str(),
            "red" | "green" | "blue" | "black" | "white" | "transparent"
        )
}
fn parse_number(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() || t.contains(char::is_whitespace) {
        return None;
    }
    let n = t.parse::<f64>().ok()?;
    n.is_finite().then_some(n)
}
pub(crate) fn detect_code(s: &str) -> Option<(&'static str, f64)> {
    let t = s.trim();
    let (lang, score) =
        if t.contains("fn main(") || t.contains("let mut ") || t.contains("use std::") {
            ("rust", 0.94)
        } else if t.contains("#include") || t.contains("int main(") {
            ("c", 0.93)
        } else if t.contains("def ") && t.contains(':') || t.starts_with("import ") {
            ("python", 0.86)
        } else if t.contains("function ") || t.contains("const ") && t.contains("=>") {
            ("javascript", 0.82)
        } else if t.contains("<html") || t.contains("<!DOCTYPE html") {
            ("html", 0.9)
        } else {
            return None;
        };
    Some((lang, score))
}
fn detect_path(s: &str) -> Option<(String, &'static str)> {
    let t = s.trim();
    let valid = t.starts_with('/')
        || t.starts_with("./")
        || t.starts_with("../")
        || t.starts_with("~/")
        || t.starts_with("\\\\")
        || (t.len() > 2
            && t.as_bytes()[1] == b':'
            && (t.as_bytes()[2] == b'\\' || t.as_bytes()[2] == b'/'));
    if valid && !t.contains('\n') && (t.contains('/') || t.contains('\\')) {
        Some((
            t.replace('\\', "/"),
            if t.as_bytes().get(1) == Some(&b':') {
                "windows"
            } else {
                "posix"
            },
        ))
    } else {
        None
    }
}
fn looks_citation(s: &str) -> bool {
    let t = s.trim();
    (t.contains(" v. ") || t.contains(" v "))
        && t.chars().any(|c| c.is_ascii_digit())
        && t.contains(['F', 'U', 'S'])
        && t.len() < 240
}
fn looks_ticker(s: &str) -> bool {
    let t = s.trim();
    let t = t.strip_prefix('$').unwrap_or(t);
    !t.is_empty() && t.len() <= 5 && t.bytes().all(|b| b.is_ascii_uppercase())
}
fn looks_prose(s: &str) -> bool {
    let words = s.split_whitespace().count();
    words >= 8 && s.chars().any(char::is_alphabetic) && !s.contains("fn main(")
}
fn estimate_syllables(word: &str) -> usize {
    let w = word.to_ascii_lowercase();
    let mut count = 0;
    let mut vowel = false;
    for c in w.chars() {
        let now = "aeiouy".contains(c);
        if now && !vowel {
            count += 1
        }
        vowel = now;
    }
    count.max(1)
}

/// Add current built-in claims and source context to an entry, retaining failures as diagnostics.
pub fn enrich_entry(entry: &mut Entry, source_app: Option<&str>, source_platform: Option<&str>) {
    enrich_with(entry, &BuiltinProvider, source_app, source_platform);
}

/// Run one provider over an entry snapshot, adding its claims and recording
/// rejected claims and diagnostics as provider failures.
pub fn enrich_with(
    entry: &mut Entry,
    provider: &dyn MetadataProvider,
    source_app: Option<&str>,
    source_platform: Option<&str>,
) {
    let input = ProviderInput {
        entry_id: entry.id.as_str(),
        revision: entry.revision,
        input_digest: digest(entry.text.as_bytes()),
        text: &entry.text,
        source_app,
        source_platform,
    };
    let output = provider.provide(&input);
    let identity = || ClaimProvider {
        id: provider.id().into(),
        version: provider.version().into(),
    };
    for claim in output.claims {
        if let Err(message) = entry.add_claim(claim) {
            entry.record_provider_failure(identity(), "claim_rejected".into(), message);
        }
    }
    for diagnostic in output.diagnostics {
        entry.record_provider_failure(identity(), diagnostic.code, diagnostic.message);
    }
}

/// Effective subtype resolved from current claims using confidence then key/provider ordering.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Classification {
    /// Stable subtype identifier.
    pub subtype: String,
    /// Human-readable bezel summary.
    pub summary: String,
    /// Resolver version.
    pub resolver_version: &'static str,
    /// Claim key used to resolve the subtype.
    pub claim_key: String,
}

/// Resolve one classification deterministically from the entry's current claims.
#[must_use]
pub fn resolve_classification(entry: &Entry) -> Option<Classification> {
    let priority = [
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
    let winner = entry
        .metadata
        .claims
        .iter()
        .filter(|c| c.status == ClaimStatus::Current && priority.contains(&c.key.as_str()))
        .max_by(|a, b| {
            a.confidence
                .unwrap_or(0.0)
                .total_cmp(&b.confidence.unwrap_or(0.0))
                .then_with(|| {
                    priority
                        .iter()
                        .position(|k| *k == b.key)
                        .cmp(&priority.iter().position(|k| *k == a.key))
                })
                .then_with(|| b.provider.id.cmp(&a.provider.id))
        })?;
    let subtype = match winner.key.as_str() {
        "content.code" => format!(
            "code/{}",
            winner.value["language"].as_str().unwrap_or("unknown")
        ),
        "content.url" => "url".into(),
        "content.citation" => "citation".into(),
        "content.ticker" => "ticker".into(),
        "content.prose" => "prose".into(),
        "content.path" => "path".into(),
        "content.email" => "email".into(),
        "content.color" => "color".into(),
        "content.number" => "number".into(),
        "content.json" => "json".into(),
        "content.csv" => "csv".into(),
        _ => return None,
    };
    let summary = match winner.key.as_str() {
        "content.code" => format!(
            "Code · {} · {:.0}%",
            winner.value["language"].as_str().unwrap_or("text"),
            winner.confidence.unwrap_or(0.0) * 100.0
        ),
        "content.url" if winner.value["bare"] == true => "URL · missing scheme".into(),
        _ => format!(
            "{} · {:.0}%",
            subtype[..1].to_uppercase() + &subtype[1..],
            winner.confidence.unwrap_or(0.0) * 100.0
        ),
    };
    Some(Classification {
        subtype,
        summary,
        resolver_version: "1",
        claim_key: winner.key.clone(),
    })
}

/// Execute a JSON-lines external provider with input/output/time bounds and typed failure results.
pub fn run_external(
    command: &str,
    input: &Value,
    provider: ClaimProvider,
    limits: ProviderLimits,
) -> Result<Value, ProviderDiagnostic> {
    run_external_with_args(command, &[], input, provider, limits)
}

/// Execute an external provider with arguments and validate its claim envelopes.
pub fn run_external_with_args(
    command: &str,
    args: &[String],
    input: &Value,
    provider: ClaimProvider,
    limits: ProviderLimits,
) -> Result<Value, ProviderDiagnostic> {
    let value = run_json_command(command, args, input, Some(&provider), limits)?;
    let Some(claims) = value.get("claims").and_then(Value::as_array) else {
        return Err(ProviderDiagnostic {
            code: "malformed_output".into(),
            message: "provider output must contain a claims array".into(),
        });
    };
    for claim_value in claims {
        serde_json::from_value::<MetadataClaim>(claim_value.clone()).map_err(|error| {
            ProviderDiagnostic {
                code: "malformed_output".into(),
                message: format!("provider returned an invalid claim: {error}"),
            }
        })?;
    }
    Ok(value)
}

/// Run an executable (no shell) with one JSON object on stdin and read one
/// JSON object from stdout, under the input, output, and time bounds.
pub fn run_json_command(
    program: &str,
    args: &[String],
    input: &Value,
    provider: Option<&ClaimProvider>,
    limits: ProviderLimits,
) -> Result<Value, ProviderDiagnostic> {
    let mut request = input.clone();
    let Some(request) = request.as_object_mut() else {
        return Err(ProviderDiagnostic {
            code: "malformed_input".into(),
            message: "provider input must be a JSON object".into(),
        });
    };
    if let Some(provider) = provider {
        request.insert(
            "provider".into(),
            json!({"id":provider.id,"version":provider.version}),
        );
    }
    let encoded = serde_json::to_vec(&request).map_err(|e| ProviderDiagnostic {
        code: "serialize_input".into(),
        message: e.to_string(),
    })?;
    if encoded.len() > limits.input_bytes {
        return Err(ProviderDiagnostic {
            code: "input_too_large".into(),
            message: "provider input exceeds configured byte limit".into(),
        });
    }
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| ProviderDiagnostic {
            code: "launch_failed".into(),
            message: e.to_string(),
        })?;
    let stdout = child.stdout.take().ok_or_else(|| ProviderDiagnostic {
        code: "read_failed".into(),
        message: "provider stdout was not captured".into(),
    })?;
    let output_limit = limits.output_bytes;
    let (reader_tx, reader_rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let result = (|| {
            let mut stdout = stdout;
            let mut retained = Vec::with_capacity(output_limit.min(8192));
            let mut buffer = [0; 8192];
            loop {
                let count = stdout.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                let remaining = output_limit
                    .saturating_add(1)
                    .saturating_sub(retained.len());
                retained.extend_from_slice(&buffer[..count.min(remaining)]);
            }
            Ok::<_, std::io::Error>(retained)
        })();
        let _ = reader_tx.send(result);
    });
    let started = Instant::now();
    let writer = child
        .stdin
        .take()
        .map(|mut stdin| std::thread::spawn(move || stdin.write_all(&encoded)));
    loop {
        if let Some(status) = child.try_wait().map_err(|e| ProviderDiagnostic {
            code: "wait_failed".into(),
            message: e.to_string(),
        })? {
            if !status.success() {
                return Err(ProviderDiagnostic {
                    code: "provider_failed".into(),
                    message: format!("provider exited with {status}"),
                });
            }
            break;
        }
        if started.elapsed() >= limits.timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ProviderDiagnostic {
                code: "timeout".into(),
                message: "provider exceeded its time limit".into(),
            });
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    if let Some(writer) = writer {
        writer
            .join()
            .map_err(|_| ProviderDiagnostic {
                code: "write_failed".into(),
                message: "provider input writer failed".into(),
            })?
            .map_err(|e| ProviderDiagnostic {
                code: "write_failed".into(),
                message: e.to_string(),
            })?;
    }
    let stdout = reader_rx
        .recv_timeout(limits.timeout.saturating_sub(started.elapsed()))
        .map_err(|_| ProviderDiagnostic {
            code: "timeout".into(),
            message: "provider output did not close within its time limit".into(),
        })?
        .map_err(|e| ProviderDiagnostic {
            code: "read_failed".into(),
            message: e.to_string(),
        })?;
    let _ = reader.join();
    if stdout.len() > limits.output_bytes {
        return Err(ProviderDiagnostic {
            code: "output_too_large".into(),
            message: "provider output exceeds configured byte limit".into(),
        });
    }
    let value: Value = serde_json::from_slice(&stdout).map_err(|e| ProviderDiagnostic {
        code: "malformed_output".into(),
        message: e.to_string(),
    })?;
    if !value.is_object() {
        return Err(ProviderDiagnostic {
            code: "malformed_output".into(),
            message: "provider output must be a JSON object".into(),
        });
    }
    Ok(value)
}
