//! Law pack provider: structured legal citation metadata.
//!
//! Recognizes one case citation of the form
//! `Name v. Name, <volume> <reporter> <page>[, <pin>] (<court> <year>)`.
//! Anything else that still looks like a citation is reported as ambiguous
//! and produces no claim, so downstream formatting leaves it unchanged.

use crate::history::{ClaimProvider, ClaimStatus, MetadataClaim};
use crate::providers::{MetadataProvider, ProviderDiagnostic, ProviderInput, ProviderOutput};
use regex::Regex;
use serde_json::json;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// Reporters recognized with confidence, and the court they imply.
const REPORTERS: &[(&str, Option<&str>)] = &[
    ("U.S.", Some("U.S. Supreme Court")),
    ("S. Ct.", Some("U.S. Supreme Court")),
    ("L. Ed. 2d", Some("U.S. Supreme Court")),
    ("L. Ed.", Some("U.S. Supreme Court")),
    ("F.4th", None),
    ("F.3d", None),
    ("F.2d", None),
    ("F.", None),
    ("F. Supp. 3d", None),
    ("F. Supp. 2d", None),
    ("F. Supp.", None),
];

fn pattern() -> Option<&'static Regex> {
    static PATTERN: OnceLock<Option<Regex>> = OnceLock::new();
    PATTERN
        .get_or_init(|| {
            let reporters: Vec<String> = REPORTERS
                .iter()
                .map(|(name, _)| regex::escape(name))
                .collect();
            Regex::new(&format!(
                r"^(?P<case>[A-Z][^,;]*? v\. [A-Z][^,;]*?), (?P<volume>\d{{1,4}}) (?P<reporter>{}) (?P<page>\d{{1,5}})(?:, (?P<pin>\d{{1,5}}))?(?: \((?P<court>[^()]*?) ?(?P<year>1[6-9]\d\d|20\d\d)\))?\.?$",
                reporters.join("|")
            ))
            .ok()
        })
        .as_ref()
}

/// Structured citation detector registered as `provider.law.citation`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CitationProvider {
    /// Citation style recorded on claims.
    pub style: String,
    /// Jurisdiction recorded on claims.
    pub jurisdiction: String,
}

impl MetadataProvider for CitationProvider {
    fn id(&self) -> &str {
        "law.citation"
    }

    fn version(&self) -> &str {
        "1"
    }

    fn provide(&self, input: &ProviderInput<'_>) -> ProviderOutput {
        let mut out = ProviderOutput::default();
        let text = input.text.trim();
        let start = input.text.len() - input.text.trim_start().len();
        let citation_like = text.contains(" v. ") || text.contains(" v ");
        if !citation_like {
            return out;
        }
        let ambiguous = |reason: &str| ProviderDiagnostic {
            code: "ambiguous_citation".to_owned(),
            message: reason.to_owned(),
        };
        if text.matches(" v. ").count() > 1 || text.contains(';') {
            out.diagnostics
                .push(ambiguous("more than one citation; none was formatted"));
            return out;
        }
        let Some(caps) = pattern().and_then(|pattern| pattern.captures(text)) else {
            out.diagnostics.push(ambiguous(
                "citation-like text did not match a recognized reporter form; left unchanged",
            ));
            return out;
        };
        let get = |name: &str| caps.name(name).map(|m| m.as_str());
        let Some(case) = caps.name("case") else {
            return out;
        };
        let reporter = get("reporter").unwrap_or_default();
        let implied = REPORTERS
            .iter()
            .find(|(name, _)| *name == reporter)
            .and_then(|(_, court)| *court);
        let court = get("court")
            .map(str::trim)
            .filter(|court| !court.is_empty())
            .or(implied);
        let year = get("year").and_then(|year| year.parse::<u32>().ok());
        out.claims.push(MetadataClaim {
            key: "law.citation".to_owned(),
            value: json!({
                "case_name": case.as_str(),
                "case_range": {"start": start + case.start(), "end": start + case.end()},
                "volume": get("volume").and_then(|v| v.parse::<u32>().ok()),
                "reporter": reporter,
                "page": get("page").and_then(|v| v.parse::<u32>().ok()),
                "pin": get("pin").and_then(|v| v.parse::<u32>().ok()),
                "court": court,
                "year": year,
                "style": self.style,
                "jurisdiction": self.jurisdiction,
                "range": {"representation": "text/plain", "start": start, "end": start + text.len()},
                "input_digest": input.input_digest,
            }),
            confidence: Some(if year.is_some() { 0.97 } else { 0.9 }),
            provider: ClaimProvider {
                id: self.id().to_owned(),
                version: self.version().to_owned(),
            },
            observed_at_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .try_into()
                .unwrap_or(u64::MAX),
            status: ClaimStatus::Current,
        });
        out
    }
}
