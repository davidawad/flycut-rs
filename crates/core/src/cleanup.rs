//! Conservative cleanup repairs shipped by the `cleanup` pack.
//!
//! Each repair is a registered transform (`transform.cleanup.<name>`) with a
//! documented precondition. A repair is idempotent and changes text only when
//! the evidence is unambiguous; otherwise it reports `uncertain` and returns
//! the input unchanged. [`preview`] shows the before/after of every repair.

use crate::api::{ApiError, ErrorCode};
use crate::config::{Config, PackConfig};
use crate::packs;
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::OnceLock;

/// One named cleanup repair.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct CleanupOp {
    /// Transform name (`cleanup.<name>`); the registry ID adds `transform.`.
    pub name: &'static str,
    /// Version, bumped when output for the same input changes.
    pub version: u32,
    /// When the repair changes text.
    pub precondition: &'static str,
}

/// Cleanup repairs in pipeline order.
pub const OPS: &[CleanupOp] = &[
    CleanupOp {
        name: "cleanup.smart_quotes",
        version: 1,
        precondition: "packs.cleanup.settings.quotes names a target convention; typographic conversion needs unambiguous quote pairs and intra-word apostrophes, and never runs on code.",
    },
    CleanupOp {
        name: "cleanup.trailing_whitespace",
        version: 1,
        precondition: "Removes trailing spaces and tabs; blank lines and two-space Markdown line breaks are kept.",
    },
    CleanupOp {
        name: "cleanup.url_scheme",
        version: 1,
        precondition: "The whole entry is one bare URL whose host starts with www. or ends in a well-known web suffix.",
    },
    CleanupOp {
        name: "cleanup.tracking_params",
        version: 1,
        precondition: "Removes known tracking parameters from http(s) URLs; other parameters, order, and fragments are kept.",
    },
    CleanupOp {
        name: "cleanup.pdf_unwrap",
        version: 1,
        precondition: "Joins a paragraph of three or more lines only when every line but the last fills the column and some break continues a sentence.",
    },
    CleanupOp {
        name: "cleanup.dehyphenate",
        version: 1,
        precondition: "Joins a word split across a line break only when the text or a derivational suffix makes the join unambiguous.",
    },
    CleanupOp {
        name: "cleanup.nbsp",
        version: 1,
        precondition: "Normalizes non-breaking spaces only in contexts listed in packs.cleanup.settings.nbsp_contexts.",
    },
];

/// Cleanup repair by transform name, with or without the `transform.` prefix.
#[must_use]
pub fn op(name: &str) -> Option<&'static CleanupOp> {
    let name = name.strip_prefix("transform.").unwrap_or(name);
    let canonical = name.to_ascii_lowercase().replace('-', "_");
    OPS.iter().find(|op| op.name == canonical)
}

/// Outcome of one repair.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairStatus {
    /// Text was changed.
    Repaired,
    /// Nothing to repair.
    Unchanged,
    /// Evidence was insufficient; text was left unchanged.
    Uncertain,
    /// The repair is turned off in the cleanup pack.
    Disabled,
}

/// Before/after record for one repair.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Repair {
    /// Registry ID (`transform.cleanup.<name>`).
    pub op: String,
    /// Repair version.
    pub version: u32,
    /// Outcome.
    pub status: RepairStatus,
    /// Input text.
    pub before: String,
    /// Output text; equal to `before` unless repaired.
    pub after: String,
    /// Why the text was left unchanged, if it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Cleanup settings resolved from the pack configuration.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Settings {
    /// Smart-quote target: `none`, `ascii`, or `typographic`.
    pub quotes: String,
    /// Non-breaking space contexts: `code`, `numbers`, or `all`.
    pub nbsp_contexts: Vec<String>,
}

impl Settings {
    /// Effective cleanup settings for `config`.
    #[must_use]
    pub fn from_config(config: &Config) -> Self {
        let values = packs::pack_settings(config, "cleanup");
        Self {
            quotes: values["quotes"].as_str().unwrap_or("none").to_owned(),
            nbsp_contexts: values["nbsp_contexts"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

enum Fix {
    Done(String),
    Skip(String),
    Unsure(String),
}

/// Run one repair against `text`.
#[must_use]
pub fn repair(op: &CleanupOp, text: &str, settings: &Settings) -> Repair {
    let fix = match op.name {
        "cleanup.smart_quotes" => smart_quotes(text, &settings.quotes),
        "cleanup.trailing_whitespace" => trailing_whitespace(text),
        "cleanup.url_scheme" => url_scheme(text),
        "cleanup.tracking_params" => tracking_params(text),
        "cleanup.pdf_unwrap" => pdf_unwrap(text),
        "cleanup.dehyphenate" => dehyphenate(text),
        "cleanup.nbsp" => nbsp(text, &settings.nbsp_contexts),
        _ => Fix::Skip("not a cleanup repair".to_owned()),
    };
    let (status, after, reason) = match fix {
        Fix::Done(after) if after != text => (RepairStatus::Repaired, after, None),
        Fix::Done(_) => (RepairStatus::Unchanged, text.to_owned(), None),
        Fix::Skip(reason) => (RepairStatus::Unchanged, text.to_owned(), Some(reason)),
        Fix::Unsure(reason) => (RepairStatus::Uncertain, text.to_owned(), Some(reason)),
    };
    Repair {
        op: format!("transform.{}", op.name),
        version: op.version,
        status,
        before: text.to_owned(),
        after,
        reason,
    }
}

/// Apply a cleanup transform by name under `config`. Returns `None` for
/// names that are not cleanup repairs; a turned-off repair returns the input.
#[must_use]
pub fn apply_transform(config: &Config, name: &str, text: &str) -> Option<String> {
    let op = op(name)?;
    if !packs::operation_enabled(config, &format!("transform.{}", op.name)) {
        return Some(text.to_owned());
    }
    Some(repair(op, text, &Settings::from_config(config)).after)
}

/// Before/after preview of cleanup repairs run in order.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Preview {
    /// Original text.
    pub before: String,
    /// Text after every enabled repair.
    pub after: String,
    /// One record per repair, in order.
    pub repairs: Vec<Repair>,
}

/// Preview `ops` (or every repair) over `text` under `config`.
#[must_use]
pub fn preview(config: &Config, text: &str, ops: Option<&[&str]>) -> Preview {
    let settings = Settings::from_config(config);
    let mut current = text.to_owned();
    let mut repairs = Vec::new();
    for op in OPS {
        if ops.is_some_and(|ops| {
            !ops.iter()
                .any(|name| self::op(name).is_some_and(|o| o.name == op.name))
        }) {
            continue;
        }
        let id = format!("transform.{}", op.name);
        if !packs::operation_enabled(config, &id) {
            repairs.push(Repair {
                op: id,
                version: op.version,
                status: RepairStatus::Disabled,
                before: current.clone(),
                after: current.clone(),
                reason: Some("turned off in the cleanup pack".to_owned()),
            });
            continue;
        }
        let record = repair(op, &current, &settings);
        current.clone_from(&record.after);
        repairs.push(record);
    }
    Preview {
        before: text.to_owned(),
        after: current,
        repairs,
    }
}

/// Serve `cleanup.preview`.
pub fn preview_request(params: &Value) -> Result<Value, ApiError> {
    let text = params["text"].as_str().unwrap_or_default();
    let mut config = Config::default();
    if !params["pack"].is_null() {
        let pack: PackConfig = serde_json::from_value(params["pack"].clone())
            .map_err(|error| ApiError::new(ErrorCode::InvalidParams, error.to_string()))?;
        let candidate = json!({"packs": {"cleanup": params["pack"]}});
        let errors = packs::validate(&candidate, None);
        if !errors.is_empty() {
            return Err(ApiError::new(
                ErrorCode::InvalidParams,
                "cleanup pack settings are invalid",
            )
            .with_fields(errors));
        }
        config.packs.insert("cleanup".to_owned(), pack);
    }
    let names: Option<Vec<&str>> = params["ops"]
        .as_array()
        .map(|ops| ops.iter().filter_map(Value::as_str).collect());
    if let Some(unknown) = names.iter().flatten().find(|name| op(name).is_none()) {
        return Err(ApiError::new(
            ErrorCode::InvalidParams,
            format!("{unknown} is not a cleanup repair"),
        ));
    }
    serde_json::to_value(preview(&config, text, names.as_deref()))
        .map_err(|error| ApiError::new(ErrorCode::ActionFailed, error.to_string()))
}

// --- Repairs -------------------------------------------------------------------

fn looks_like_code(text: &str) -> bool {
    crate::providers::detect_code(text).is_some()
        || serde_json::from_str::<Value>(text.trim()).is_ok_and(|v| v.is_object() || v.is_array())
}

fn smart_quotes(text: &str, quotes: &str) -> Fix {
    match quotes {
        "ascii" => {
            let out: String = text
                .chars()
                .map(|c| match c {
                    '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' => '"',
                    '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => '\'',
                    c => c,
                })
                .collect();
            Fix::Done(out)
        }
        "typographic" => typographic(text),
        _ => Fix::Skip("no quote convention configured (packs.cleanup.settings.quotes)".to_owned()),
    }
}

fn typographic(text: &str) -> Fix {
    if !text.contains(['"', '\'']) {
        return Fix::Done(text.to_owned());
    }
    if looks_like_code(text) {
        return Fix::Unsure("quotes in code are syntax".to_owned());
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut open = false;
    for (index, &c) in chars.iter().enumerate() {
        let prev = index.checked_sub(1).map(|i| chars[i]);
        let next = chars.get(index + 1).copied();
        match c {
            '"' => {
                let opens = prev.is_none_or(|p| p.is_whitespace() || "([{".contains(p))
                    && next.is_some_and(|n| !n.is_whitespace());
                let closes = prev.is_some_and(|p| !p.is_whitespace())
                    && next.is_none_or(|n| n.is_whitespace() || ".,;:!?)]}".contains(n));
                if !open && opens {
                    out.push('\u{201C}');
                    open = true;
                } else if open && closes {
                    out.push('\u{201D}');
                    open = false;
                } else {
                    return Fix::Unsure("a double quote has no unambiguous partner".to_owned());
                }
            }
            '\'' => {
                if prev.is_some_and(char::is_alphanumeric) && next.is_some_and(char::is_alphabetic)
                {
                    out.push('\u{2019}');
                } else {
                    return Fix::Unsure(
                        "a single quote is not an intra-word apostrophe".to_owned(),
                    );
                }
            }
            c => out.push(c),
        }
    }
    if open {
        return Fix::Unsure("a double quote is never closed".to_owned());
    }
    Fix::Done(out)
}

fn trailing_whitespace(text: &str) -> Fix {
    let lines: Vec<&str> = text.split('\n').collect();
    let last = lines.len() - 1;
    let mut out = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        let (body, cr) = line
            .strip_suffix('\r')
            .map_or((*line, ""), |body| (body, "\r"));
        let content = body.trim_end_matches([' ', '\t']);
        let removed = &body[content.len()..];
        let hard_break = removed == "  " && !content.trim().is_empty() && index < last;
        if hard_break {
            out.push((*line).to_owned());
        } else {
            out.push(format!("{content}{cr}"));
        }
    }
    Fix::Done(out.join("\n"))
}

const WEB_SUFFIXES: &[&str] = &[
    "com", "org", "net", "edu", "gov", "mil", "int", "io", "dev", "app", "ai", "co", "uk", "us",
    "ca", "de", "fr", "jp", "au", "nl", "eu", "info", "biz",
];

fn url_scheme(text: &str) -> Fix {
    let token = text.trim();
    if token.is_empty() || token.contains(char::is_whitespace) {
        return Fix::Skip("not a single URL".to_owned());
    }
    if token.contains("://") || token.contains('@') || token.starts_with("mailto:") {
        return Fix::Skip("already has a scheme or is not a web URL".to_owned());
    }
    let host_port = token.split(['/', '?', '#']).next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("");
    let labels: Vec<&str> = host.split('.').collect();
    let shaped = labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        });
    let suffix = labels.last().copied().unwrap_or("").to_ascii_lowercase();
    if !shaped || suffix.len() < 2 || !suffix.chars().all(|c| c.is_ascii_alphabetic()) {
        return Fix::Skip("not a URL".to_owned());
    }
    let confident =
        host.to_ascii_lowercase().starts_with("www.") || WEB_SUFFIXES.contains(&suffix.as_str());
    if !confident {
        return Fix::Unsure(format!(
            ".{suffix} may be a file name rather than a web host"
        ));
    }
    let start = text.len() - text.trim_start().len();
    Fix::Done(format!(
        "{}https://{token}{}",
        &text[..start],
        &text[start + token.len()..]
    ))
}

fn tracking_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.starts_with("utm_")
        || [
            "fbclid", "gclid", "dclid", "gbraid", "wbraid", "msclkid", "igshid", "mc_cid",
            "mc_eid", "yclid", "_hsenc", "_hsmi", "mkt_tok", "ref_src", "ref_url",
        ]
        .contains(&key.as_str())
}

fn clean_url(url: &str) -> String {
    let (rest, fragment) = url
        .split_once('#')
        .map_or((url, None), |(r, f)| (r, Some(f)));
    let Some((head, query)) = rest.split_once('?') else {
        return url.to_owned();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|param| !tracking_key(param.split('=').next().unwrap_or(param)))
        .collect();
    if kept.len() == query.split('&').count() {
        return url.to_owned();
    }
    let mut out = head.to_owned();
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(fragment) = fragment {
        out.push('#');
        out.push_str(fragment);
    }
    out
}

fn tracking_params(text: &str) -> Fix {
    let mut out = String::with_capacity(text.len());
    for piece in text.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end_matches(char::is_whitespace);
        let space = &piece[word.len()..];
        // Opening punctuation before a URL is not part of it.
        let token = word.trim_start_matches(['(', '[', '<', '"', '\'']);
        let lead = &word[..word.len() - token.len()];
        let lower = token.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            out.push_str(piece);
            continue;
        }
        out.push_str(lead);
        // Sentence punctuation after a URL is not part of it.
        let mut end = token.len();
        while let Some(last) = token[..end].chars().last() {
            let balanced = last == ')'
                && token[..end].matches('(').count() >= token[..end].matches(')').count();
            if ".,;:!".contains(last) || (last == ')' && !balanced) {
                end -= last.len_utf8();
            } else {
                break;
            }
        }
        out.push_str(&clean_url(&token[..end]));
        out.push_str(&token[end..]);
        out.push_str(space);
    }
    Fix::Done(out)
}

fn line_ending(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn list_marker(line: &str) -> bool {
    let trimmed = line.trim_start();
    line.starts_with([' ', '\t'])
        || ["- ", "* ", "• ", "> "]
            .iter()
            .any(|m| trimmed.starts_with(m))
        || trimmed.split_once([' ']).is_some_and(|(head, _)| {
            head.len() > 1
                && head.ends_with(['.', ')'])
                && head[..head.len() - 1].chars().all(|c| c.is_ascii_digit())
        })
}

enum Block {
    Join(String),
    Leave,
    Unsure(String),
}

fn unwrap_block(lines: &[&str]) -> Block {
    // Two filled lines are the minimum layout evidence of a text column.
    if lines.len() < 3 {
        return Block::Leave;
    }
    let widths: Vec<usize> = lines
        .iter()
        .map(|line| line.trim_end().chars().count())
        .collect();
    let max = widths.iter().copied().max().unwrap_or(0);
    if max < 40 {
        return Block::Leave;
    }
    if lines.iter().any(|line| list_marker(line)) {
        return Block::Unsure("indented or list lines are intentional layout".to_owned());
    }
    let mut evidence = false;
    for index in 0..lines.len() - 1 {
        let line = lines[index].trim_end();
        let next = lines[index + 1];
        if line.ends_with('-') {
            return Block::Unsure("a hyphenated break needs cleanup.dehyphenate".to_owned());
        }
        if widths[index] * 10 < max * 6 || line.ends_with(':') {
            return Block::Unsure("line lengths do not show a wrapped paragraph".to_owned());
        }
        if line.ends_with(['.', '!', '?']) && widths[index] * 100 < max * 85 {
            return Block::Unsure("a short line ending a sentence may end a paragraph".to_owned());
        }
        if next.chars().next().is_some_and(char::is_lowercase) {
            evidence = true;
        }
    }
    if !evidence {
        return Block::Unsure("no line break continues a sentence".to_owned());
    }
    let joined: Vec<&str> = lines.iter().map(|line| line.trim_end()).collect();
    Block::Join(joined.join(" "))
}

fn pdf_unwrap(text: &str) -> Fix {
    let eol = line_ending(text);
    let lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let mut out: Vec<String> = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    let mut joined = false;
    let mut doubt: Option<String> = None;
    let mut flush = |block: &mut Vec<&str>, out: &mut Vec<String>| {
        match unwrap_block(block) {
            Block::Join(line) => {
                joined = true;
                out.push(line);
            }
            Block::Leave => out.extend(block.iter().map(|line| (*line).to_owned())),
            Block::Unsure(reason) => {
                doubt.get_or_insert(reason);
                out.extend(block.iter().map(|line| (*line).to_owned()));
            }
        }
        block.clear();
    };
    for line in lines {
        if line.trim().is_empty() {
            flush(&mut block, &mut out);
            out.push(line.to_owned());
        } else {
            block.push(line);
        }
    }
    flush(&mut block, &mut out);
    if joined {
        Fix::Done(out.join(eol))
    } else if let Some(reason) = doubt {
        Fix::Unsure(reason)
    } else {
        Fix::Skip("no wrapped paragraphs".to_owned())
    }
}

const COMPOUND_PREFIXES: &[&str] = &[
    "self", "non", "well", "co", "re", "pre", "anti", "multi", "cross", "ex", "post", "semi",
    "sub", "over", "under", "high", "low", "long", "short", "full", "half", "all", "mid", "de",
    "un", "inter", "intra", "ultra", "micro", "macro", "meta", "quasi", "pseudo", "vice", "part",
    "open", "one", "two", "three", "first", "second", "third", "state", "user", "end", "built",
];
const SUFFIXES: &[&str] = &[
    "tion", "sion", "ment", "ness", "ity", "ance", "ence", "able", "ible", "ally", "ical", "ious",
    "ous", "ive", "ure", "ology", "ism", "ist", "ize", "ise", "ship", "ful", "less", "ing",
];

fn hyphen_break() -> Option<&'static Regex> {
    static PATTERN: OnceLock<Option<Regex>> = OnceLock::new();
    PATTERN
        .get_or_init(|| Regex::new(r"([A-Za-z]*[a-z])-(\r?\n)([ \t]*)([a-z]+)(\S*)").ok())
        .as_ref()
}

fn contains_word(text: &str, word: &str) -> bool {
    let lower = text.to_lowercase();
    let word = word.to_lowercase();
    lower.match_indices(&word).any(|(at, _)| {
        let before = lower[..at].chars().last();
        let after = lower[at + word.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphanumeric() || c == '-')
            && !after.is_some_and(|c| c.is_alphanumeric() || c == '-')
    })
}

fn dehyphenate(text: &str) -> Fix {
    let Some(pattern) = hyphen_break() else {
        return Fix::Skip("hyphenation pattern unavailable".to_owned());
    };
    let unbroken = pattern.replace_all(text, " ");
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut joined = false;
    let mut doubt: Option<String> = None;
    for caps in pattern.captures_iter(text) {
        let (Some(whole), Some(prefix), Some(eol), Some(indent), Some(suffix), Some(trail)) = (
            caps.get(0),
            caps.get(1),
            caps.get(2),
            caps.get(3),
            caps.get(4),
            caps.get(5),
        ) else {
            continue;
        };
        let prefix_start = prefix.start();
        let (prefix, suffix) = (prefix.as_str(), suffix.as_str());
        let word = format!("{prefix}{suffix}");
        let compound = format!("{prefix}-{suffix}");
        let as_word = contains_word(&unbroken, &word);
        let as_compound = contains_word(&unbroken, &compound);
        let lower_prefix = prefix.to_ascii_lowercase();
        let decision = match (as_word, as_compound) {
            (true, true) => Err("the text uses both the joined and hyphenated forms".to_owned()),
            (true, false) => Ok(word),
            (false, true) => Ok(compound),
            (false, false) if COMPOUND_PREFIXES.contains(&lower_prefix.as_str()) => {
                Err(format!("{prefix}- may start a hyphenated compound"))
            }
            (false, false)
                if prefix.len() >= 2 && SUFFIXES.iter().any(|end| suffix.ends_with(end)) =>
            {
                Ok(word)
            }
            (false, false) => Err(format!(
                "{prefix}-{suffix} could be a compound or a split word"
            )),
        };
        out.push_str(&text[last..prefix_start]);
        match decision {
            Ok(repaired) => {
                joined = true;
                out.push_str(&repaired);
                out.push_str(trail.as_str());
                // Keep the line break before the rest of the second line.
                let rest = &text[whole.end()..];
                let rest_trimmed = rest.trim_start_matches([' ', '\t']);
                let line_continues = !(rest_trimmed.is_empty()
                    || rest_trimmed.starts_with('\n')
                    || rest_trimmed.starts_with("\r\n"));
                if line_continues {
                    out.push_str(eol.as_str());
                    out.push_str(indent.as_str());
                }
                last =
                    whole.end() + (rest.len() - rest_trimmed.len()) * usize::from(line_continues);
            }
            Err(reason) => {
                doubt.get_or_insert(reason);
                out.push_str(whole.as_str());
                last = whole.end();
            }
        }
    }
    out.push_str(&text[last..]);
    if joined {
        Fix::Done(out)
    } else if let Some(reason) = doubt {
        Fix::Unsure(reason)
    } else {
        Fix::Skip("no hyphenated line breaks".to_owned())
    }
}

const NBSP: [char; 3] = ['\u{00A0}', '\u{202F}', '\u{2007}'];

fn nbsp(text: &str, contexts: &[String]) -> Fix {
    if !text.contains(NBSP) {
        return Fix::Skip("no non-breaking spaces".to_owned());
    }
    let has = |context: &str| contexts.iter().any(|c| c == context);
    if has("all") || (has("code") && looks_like_code(text)) {
        return Fix::Done(text.replace(NBSP, " "));
    }
    if has("numbers") {
        let chars: Vec<char> = text.chars().collect();
        let out: String = chars
            .iter()
            .enumerate()
            .map(|(index, &c)| {
                let between_digits = index > 0
                    && chars[index - 1].is_ascii_digit()
                    && chars.get(index + 1).is_some_and(char::is_ascii_digit);
                if NBSP.contains(&c) && between_digits {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        if out != text {
            return Fix::Done(out);
        }
    }
    Fix::Skip("non-breaking spaces outside configured contexts are kept".to_owned())
}
