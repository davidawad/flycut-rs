//! Configurable JSON-over-stdio clipboard hooks using the shared entry envelope.

use serde::{Deserialize, Serialize};

use crate::{config::Config, history::Entry};

/// Hook lifecycle event.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    /// Before an entry is recorded; can replace or drop it.
    PreCopy,
    /// After an entry is recorded.
    PostCopy,
    /// Before the paste chord is sent; can replace or veto it.
    PrePaste,
    /// After a paste chord has been sent.
    PostPaste,
    /// Content rule matched an entry.
    ContentMatch,
}

impl HookEvent {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::PreCopy => "pre_copy",
            Self::PostCopy => "post_copy",
            Self::PrePaste => "pre_paste",
            Self::PostPaste => "post_paste",
            Self::ContentMatch => "content_match",
        }
    }
}

/// Legacy text hook request retained for clients that serialized the former format.
#[derive(Serialize)]
pub struct HookRequest<'a> {
    /// Lifecycle event name.
    pub event: &'a str,
    /// Clipboard content and metadata.
    pub entry: HookEntry<'a>,
    /// Effective application configuration.
    pub config: &'a Config,
}

/// Legacy hook entry retained for callers of the text compatibility API.
#[derive(Serialize)]
pub struct HookEntry<'a> {
    /// Text content (empty for image-only entries).
    pub text: &'a str,
    /// MIME type, when known.
    pub mime: Option<&'a str>,
    /// Image content reference, when available.
    pub image_ref: Option<&'a str>,
    /// Source application, when reported by the platform.
    pub source_app: Option<&'a str>,
    /// Source window class, when reported by the platform.
    pub window_class: Option<&'a str>,
    /// Whether the source marked this item as secret.
    pub secret_hint: bool,
}

/// Legacy hook reply retained for source compatibility.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct HookReply {
    /// Requested action.
    pub action: String,
    /// Replacement text for the `replace` action.
    #[serde(default)]
    pub text: String,
}

/// Result of applying configured hooks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HookOutcome {
    /// Keep the (possibly transformed) entry.
    Keep(String),
    /// Drop or veto the entry.
    Drop,
}

/// Apply matching rules in order. Hook subprocesses are bounded by their individual timeout.
pub fn apply_hooks(config: &Config, event: HookEvent, entry: &HookEntry<'_>) -> HookOutcome {
    let kind = match entry.mime {
        Some(mime) if mime.starts_with("image/") => "image",
        Some("application/pdf") => "pdf",
        Some(mime) if mime.starts_with("text/") => "text",
        Some(_) if entry.text.is_empty() => "binary",
        _ => "text",
    };
    let input = crate::transforms::TransformEntry {
        kind: kind.to_owned(),
        mime: entry.mime.map(str::to_owned),
        text: (kind == "text").then(|| entry.text.to_owned()),
        secret_hint: entry.secret_hint,
        ..Default::default()
    };
    match crate::transforms::apply_entry_hooks(
        config,
        event,
        input,
        entry.source_app,
        entry.window_class,
    ) {
        crate::transforms::TransformOutcome::Keep(result) => {
            HookOutcome::Keep(result.text.unwrap_or_default())
        }
        crate::transforms::TransformOutcome::Drop => HookOutcome::Drop,
    }
}

/// Build hook metadata from a stored history entry.
pub fn entry_view<'a>(
    entry: &'a Entry,
    source_app: Option<&'a str>,
    secret_hint: bool,
) -> HookEntry<'a> {
    HookEntry {
        text: &entry.text,
        mime: entry.image.as_ref().map(|image| image.mime.as_str()),
        image_ref: entry.image.as_ref().map(|image| image.hash.as_str()),
        source_app,
        window_class: None,
        secret_hint,
    }
}
