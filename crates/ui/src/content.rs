//! Platform-neutral bezel content model from docs/design/visual.md
//! ("Bezel anatomy" and "Content rules"): entry classification, the body
//! text to lay out, the meta line, the history rail window, and key hints.

/// Entry type shown in the header chip.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryKind {
    /// Prose or anything else.
    Text,
    /// A URL.
    Link,
    /// A filesystem path.
    Path,
    /// An email address.
    Email,
    /// A hexadecimal color value.
    Color,
    /// A standalone numeric value.
    Number,
    /// Source code.
    Code,
    /// Non-empty, but only whitespace.
    Whitespace,
    /// Zero length.
    Empty,
    /// Raster image clipboard entry.
    Image,
}

impl EntryKind {
    /// Chip label, sentence case.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Link => "link",
            Self::Path => "path",
            Self::Email => "email",
            Self::Color => "color",
            Self::Number => "number",
            Self::Code => "code",
            Self::Whitespace => "whitespace",
            Self::Empty => "empty",
            Self::Image => "image",
        }
    }
}

/// Classify raw entry text: empty, whitespace-only, link, code, then text.
#[must_use]
pub fn classify(text: &str, code_detect: bool) -> EntryKind {
    if text.is_empty() {
        return EntryKind::Empty;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return EntryKind::Whitespace;
    }
    if is_path(trimmed) {
        return EntryKind::Path;
    }
    if is_link(trimmed) {
        return EntryKind::Link;
    }
    if is_email(trimmed) {
        return EntryKind::Email;
    }
    if is_color(trimmed) {
        return EntryKind::Color;
    }
    if trimmed.parse::<f64>().is_ok() {
        return EntryKind::Number;
    }
    if code_detect && is_code(text) {
        return EntryKind::Code;
    }
    EntryKind::Text
}

fn is_path(text: &str) -> bool {
    text.starts_with('/')
        || text.starts_with("./")
        || text.starts_with("../")
        || text.starts_with("~/")
        || (text.as_bytes().get(1) == Some(&b':') && text.as_bytes().get(2) == Some(&b'\\'))
}

fn is_email(text: &str) -> bool {
    let Some((local, domain)) = text.split_once('@') else {
        return false;
    };
    !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.')
}

fn is_color(text: &str) -> bool {
    let digits = text.strip_prefix('#').unwrap_or("");
    matches!(digits.len(), 3 | 4 | 6 | 8) && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_link(trimmed: &str) -> bool {
    if trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    if let Some(rest) = trimmed.strip_prefix("www.") {
        return !rest.is_empty();
    }
    let Some((scheme, rest)) = trimmed.split_once(':') else {
        return false;
    };
    !rest.is_empty()
        && scheme.len() > 1
        && scheme
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn is_code(text: &str) -> bool {
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.len() < 3 {
        return false;
    }
    let indented = lines
        .iter()
        .filter(|line| line.starts_with("  ") || line.starts_with('\t'))
        .count();
    let braces = lines[..2]
        .iter()
        .all(|line| line.trim_end().ends_with(['{', '}', ';']));
    indented >= 2 || braces
}

/// Split a link into (scheme and separator, host, rest) for styled drawing.
#[must_use]
pub fn split_link(link: &str) -> (&str, &str, &str) {
    let link = link.trim();
    let after_scheme = link
        .find("://")
        .map(|index| index + 3)
        .or_else(|| (!link.starts_with("www.")).then(|| link.find(':').map_or(0, |i| i + 1)))
        .unwrap_or(0);
    let (prefix, rest) = link.split_at(after_scheme);
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, tail) = rest.split_at(host_end);
    (prefix, host, tail)
}

/// The text to lay out: capped at `max_chars`, tabs expanded, and runs of two
/// or more blank lines collapsed to one (text and links only). Whitespace
/// entries become visible glyphs when `show_whitespace` is set.
#[must_use]
pub fn body_text(
    text: &str,
    kind: EntryKind,
    max_chars: usize,
    tab_width: usize,
    show_whitespace: bool,
) -> String {
    let capped: String = text.chars().take(max_chars).collect();
    let tab = " ".repeat(tab_width.max(1));
    match kind {
        EntryKind::Empty => "Empty entry".to_owned(),
        EntryKind::Image => String::new(),
        EntryKind::Whitespace if show_whitespace => capped
            .chars()
            .map(|c| match c {
                ' ' => "·".to_owned(),
                '\t' => "→".to_owned(),
                '\n' => "↵\n".to_owned(),
                other => other.to_string(),
            })
            .collect(),
        EntryKind::Whitespace => capped,
        EntryKind::Code => capped.replace('\t', &tab),
        EntryKind::Text
        | EntryKind::Link
        | EntryKind::Path
        | EntryKind::Email
        | EntryKind::Color
        | EntryKind::Number => {
            let expanded = capped.replace('\t', &tab);
            let mut out = String::with_capacity(expanded.len());
            let mut blank_run = 0;
            for (index, line) in expanded.split('\n').enumerate() {
                if line.trim().is_empty() {
                    blank_run += 1;
                    if blank_run > 1 {
                        continue;
                    }
                } else {
                    blank_run = 0;
                }
                if index > 0 {
                    out.push('\n');
                }
                out.push_str(line);
            }
            out.trim_end_matches('\n').to_owned()
        }
    }
}

/// Render entry text using configured copy for empty entries.
#[must_use]
pub fn body_text_with_label(
    text: &str,
    kind: EntryKind,
    max_chars: usize,
    tab_width: usize,
    show_whitespace: bool,
    empty_label: &str,
) -> String {
    if kind == EntryKind::Empty {
        return empty_label.to_owned();
    }
    body_text(text, kind, max_chars, tab_width, show_whitespace)
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// Left side of the meta line: size of the whole entry.
#[must_use]
pub fn meta_left(text: &str, kind: EntryKind) -> String {
    match kind {
        EntryKind::Empty => "0 chars".to_owned(),
        EntryKind::Image => "image".to_owned(),
        EntryKind::Whitespace => {
            let spaces = text.chars().filter(|c| *c == ' ').count();
            let tabs = text.chars().filter(|c| *c == '\t').count();
            let newlines = text.chars().filter(|c| *c == '\n').count();
            [
                (spaces, "space", "spaces"),
                (tabs, "tab", "tabs"),
                (newlines, "newline", "newlines"),
            ]
            .iter()
            .filter(|(count, ..)| *count > 0)
            .map(|(count, one, many)| plural(*count, one, many))
            .collect::<Vec<_>>()
            .join(", ")
        }
        _ => {
            let lines = text.split('\n').count();
            let chars = plural(text.chars().count(), "char", "chars");
            if lines > 1 {
                format!("{chars}, {}", plural(lines, "line", "lines"))
            } else {
                chars
            }
        }
    }
}

/// Format entry metadata using configurable singular and plural templates.
#[must_use]
pub fn meta_left_configured(
    text: &str,
    kind: EntryKind,
    labels: &flycut_core::config::LabelsConfig,
) -> String {
    let format_count = |template: &str, count: usize, one: &str, many: &str| {
        template
            .replace("{n}", &count.to_string())
            .replace("{unit}", if count == 1 { one } else { many })
    };
    match kind {
        EntryKind::Empty => format_count(&labels.chars_meta, 0, "char", "chars"),
        EntryKind::Image => labels.image_meta.clone(),
        EntryKind::Whitespace => [
            (
                text.chars().filter(|c| *c == ' ').count(),
                &labels.spaces_meta,
                "space",
                "spaces",
            ),
            (
                text.chars().filter(|c| *c == '\t').count(),
                &labels.tabs_meta,
                "tab",
                "tabs",
            ),
            (
                text.chars().filter(|c| *c == '\n').count(),
                &labels.newlines_meta,
                "newline",
                "newlines",
            ),
        ]
        .into_iter()
        .filter(|(count, ..)| *count > 0)
        .map(|(count, template, one, many)| format_count(template, count, one, many))
        .collect::<Vec<_>>()
        .join(", "),
        _ => {
            let chars = text.chars().count();
            let lines = text.split('\n').count();
            let chars = format_count(&labels.chars_meta, chars, "char", "chars");
            if lines > 1 {
                format!(
                    "{chars}, {}",
                    format_count(&labels.lines_meta, lines, "line", "lines")
                )
            } else {
                chars
            }
        }
    }
}

/// Right side of the meta line when the body was truncated after
/// `shown_chars` characters of the source: "+N lines" for multi-line
/// sources, else "+N chars".
#[must_use]
pub fn meta_hidden(text: &str, shown_chars: usize) -> Option<String> {
    let total = text.chars().count();
    if shown_chars >= total {
        return None;
    }
    let source_lines = text.split('\n').count();
    if source_lines > 1 {
        let shown_lines = text
            .chars()
            .take(shown_chars)
            .filter(|c| *c == '\n')
            .count()
            + 1;
        let hidden = source_lines.saturating_sub(shown_lines);
        if hidden > 0 {
            return Some(format!("+{}", plural(hidden, "line", "lines")));
        }
    }
    Some(format!("+{}", plural(total - shown_chars, "char", "chars")))
}

/// Format hidden-content metadata using configured character and line labels.
#[must_use]
pub fn meta_hidden_configured(
    text: &str,
    shown_chars: usize,
    labels: &flycut_core::config::LabelsConfig,
) -> Option<String> {
    let total = text.chars().count();
    if shown_chars >= total {
        return None;
    }
    let source_lines = text.split('\n').count();
    if source_lines > 1 {
        let shown_lines = text
            .chars()
            .take(shown_chars)
            .filter(|c| *c == '\n')
            .count()
            + 1;
        let hidden = source_lines.saturating_sub(shown_lines);
        if hidden > 0 {
            return Some(format!(
                "+{}",
                labels
                    .lines_meta
                    .replace("{n}", &hidden.to_string())
                    .replace("{unit}", if hidden == 1 { "line" } else { "lines" })
            ));
        }
    }
    let hidden = total - shown_chars;
    Some(format!(
        "+{}",
        labels
            .chars_meta
            .replace("{n}", &hidden.to_string())
            .replace("{unit}", if hidden == 1 { "char" } else { "chars" })
    ))
}

/// Visible slice of the history rail.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RailWindow {
    /// Index of the first drawn tick (0 is the newest entry).
    pub first: usize,
    /// Number of drawn ticks.
    pub count: usize,
    /// Entries lie before `first`: draw the first tick dimmed.
    pub more_before: bool,
    /// Entries lie after the last drawn tick: draw it dimmed.
    pub more_after: bool,
    /// Draw a wall at the newest end (no wraparound, window reaches index 0).
    pub wall_start: bool,
    /// Draw a wall at the oldest end.
    pub wall_end: bool,
}

/// Choose the ticks to draw: everything when it fits, else a window centred on `selected`.
#[must_use]
pub fn rail_window(total: usize, selected: usize, capacity: usize, wraparound: bool) -> RailWindow {
    let capacity = capacity.max(1);
    let count = total.min(capacity);
    let first = if total <= capacity {
        0
    } else {
        selected.saturating_sub(capacity / 2).min(total - capacity)
    };
    let more_before = first > 0;
    let more_after = first + count < total;
    let walls = !wraparound && total > 1;
    RailWindow {
        first,
        count,
        more_before,
        more_after,
        wall_start: walls && !more_before,
        wall_end: walls && !more_after,
    }
}

/// One keycap hint: key labels, the action, and whether it can act now.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hint {
    /// Keycaps, drawn as bordered boxes; empty for plain text hints.
    pub keys: Vec<String>,
    /// What the keys do.
    pub label: String,
    /// False draws the hint at 45% opacity.
    pub enabled: bool,
}

/// Hint row for the current state.
#[must_use]
pub fn hints(total: usize, selected: usize, wraparound: bool, sticky: bool) -> Vec<Hint> {
    let can_older = total > 1 && (wraparound || selected + 1 < total);
    let can_newer = total > 1 && (wraparound || selected > 0);
    let mut row = vec![
        Hint {
            keys: vec!["V".into()],
            label: "older".into(),
            enabled: can_older,
        },
        Hint {
            keys: vec!["Shift".into(), "V".into()],
            label: "newer".into(),
            enabled: can_newer,
        },
    ];
    if sticky {
        row.push(Hint {
            keys: vec!["Enter".into()],
            label: "paste".into(),
            enabled: true,
        });
        row.push(Hint {
            keys: vec!["Esc".into()],
            label: "close".into(),
            enabled: true,
        });
    } else {
        row.push(Hint {
            keys: vec![],
            label: "release to paste".into(),
            enabled: true,
        });
        row.push(Hint {
            keys: vec!["Esc".into()],
            label: "cancel".into(),
            enabled: true,
        });
    }
    row
}

/// Build footer hints from configured actions and configured labels.
#[must_use]
pub fn configured_hints(
    total: usize,
    selected: usize,
    wraparound: bool,
    sticky: bool,
    keys: &flycut_core::config::KeysConfig,
    hints: &[flycut_core::config::HintConfig],
    labels: &flycut_core::config::LabelsConfig,
) -> Vec<Hint> {
    let can_older = total > 1 && (wraparound || selected + 1 < total);
    let can_newer = total > 1 && (wraparound || selected > 0);
    hints
        .iter()
        .map(|hint| {
            let mut keycaps = Vec::new();
            let mut enabled = true;
            let mut label = hint.label.clone();
            for token in hint
                .keys
                .split(',')
                .map(str::trim)
                .filter(|token| !token.is_empty())
            {
                let binding = match token.to_ascii_lowercase().as_str() {
                    "older" => {
                        enabled &= can_older;
                        Some(&keys.older)
                    }
                    "newer" => {
                        enabled &= can_newer;
                        Some(&keys.newer)
                    }
                    "page_older" => Some(&keys.page_older),
                    "page_newer" => Some(&keys.page_newer),
                    "first" => Some(&keys.first),
                    "last" => Some(&keys.last),
                    "delete" => Some(&keys.delete),
                    "paste" if sticky => Some(&keys.paste),
                    "paste" => {
                        label = labels.release_to_paste.clone();
                        None
                    }
                    "cancel" if sticky => {
                        label = labels.close.clone();
                        Some(&keys.cancel)
                    }
                    "cancel" => Some(&keys.cancel),
                    literal => {
                        keycaps.push(literal.to_owned());
                        None
                    }
                };
                if let Some(binding) = binding {
                    if let Some(first) = binding.split(',').next() {
                        keycaps.extend(first.split('+').map(|key| {
                            match key.trim().to_ascii_uppercase().as_str() {
                                "ESCAPE" => "Esc".into(),
                                "ENTER" | "RETURN" => "Enter".into(),
                                "PAGEDOWN" => "PgDn".into(),
                                "PAGEUP" => "PgUp".into(),
                                key => key.to_owned(),
                            }
                        }));
                    }
                }
            }
            Hint {
                keys: keycaps,
                label,
                enabled,
            }
        })
        .collect()
}

/// Accessible name: "N of M, type: first 80 characters".
#[must_use]
pub fn accessible_name(text: &str, kind: EntryKind, position: usize, total: usize) -> String {
    let preview: String = text.chars().take(80).collect();
    format!("{position} of {total}, {}: {preview}", kind.label())
}

/// Build an accessible name from configured kind and position labels.
#[must_use]
pub fn accessible_name_configured(
    text: &str,
    kind: EntryKind,
    position: usize,
    total: usize,
    labels: &flycut_core::config::LabelsConfig,
) -> String {
    let preview: String = text.chars().take(80).collect();
    let kind_label = match kind {
        EntryKind::Text => &labels.kind.text,
        EntryKind::Link => &labels.kind.url,
        EntryKind::Code => &labels.kind.code,
        EntryKind::Image => &labels.kind.image,
        EntryKind::Empty => &labels.kind.empty,
        EntryKind::Whitespace => &labels.kind.whitespace,
        EntryKind::Path => &labels.kind.path,
        EntryKind::Email => &labels.kind.email,
        EntryKind::Color => &labels.kind.color,
        EntryKind::Number => &labels.kind.number,
    };
    format!(
        "{}, {kind_label}: {preview}",
        labels
            .position
            .replace("{n}", &position.to_string())
            .replace("{total}", &total.to_string())
    )
}
