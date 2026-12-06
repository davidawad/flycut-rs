//! Slice 4 acceptance: modifier state and deterministic preview plans.

use flycut_core::api::{ApiError, ErrorCode, Request};
use flycut_core::config::{
    Config, ModifierItemConfig, ModifierSlotConfig, ReleasePolicy, SelectionPolicy, SlotMode,
};
use flycut_core::history::{ClaimProvider, ClaimStatus, Entry, History, MetadataClaim};
use flycut_core::modifiers::{
    self, Bindings, Chord, ExternalResolver, IgnoreReason, InputCapabilities, Key, KeyEvent,
    ModKey, ModifierSession, PhysicalKey, PreviewMode, PreviewPlan, PreviewRequest, ResolvedValue,
    Side, StaleReason, StepStatus, Transition,
};
use flycut_core::registry::{Platform, Registry, ServiceContext};
use flycut_core::service::dispatch;
use serde_json::{json, Value};
use std::cell::Cell;

const CHORD: &str = "SUPER SHIFT V";

fn entry(text: &str) -> Entry {
    let mut history = History::new();
    assert!(history.capture(text.to_owned(), 1, 10, true), "captured");
    history.entries()[0].clone()
}

fn slot(id: &str, key: &str, allow_chord_modifier: bool) -> ModifierSlotConfig {
    ModifierSlotConfig {
        id: id.into(),
        key: key.into(),
        mode: SlotMode::Exclusive,
        selection_policy: SelectionPolicy::Reset,
        allow_chord_modifier,
    }
}

fn item(id: &str, slot: &str) -> ModifierItemConfig {
    ModifierItemConfig {
        id: id.into(),
        slot: slot.into(),
        ..ModifierItemConfig::default()
    }
}

/// `format` toggled by Shift (also a chord key), `cleanup` by Alt.
fn config() -> Config {
    let mut config = Config::default();
    config.modifiers.enabled = true;
    config.modifiers.slots = vec![slot("format", "shift", true), slot("cleanup", "alt", false)];
    config.modifiers.items = vec![
        item("code.pretty", "format"),
        item("code.highlight", "format"),
        item("url.complete_scheme", "format"),
        item("citation.italicize", "format"),
        item("url.strip_tracking", "cleanup"),
        item("finance.quote", "cleanup"),
    ];
    config
}

fn session(config: &Config, entry: &Entry) -> ModifierSession {
    let bindings = Bindings::from_config(
        config,
        &Chord::parse(CHORD),
        "hotkey.linux",
        &InputCapabilities::portable(),
    )
    .expect("valid bindings");
    let mut session = ModifierSession::start(
        7,
        bindings,
        &InputCapabilities::portable(),
        &[left(ModKey::Super), left(ModKey::Shift)],
    )
    .expect("session starts");
    session.select(entry, config);
    session
}

const fn left(key: ModKey) -> PhysicalKey {
    PhysicalKey {
        key,
        side: Side::Left,
    }
}

fn press(seq: u64, key: ModKey) -> KeyEvent {
    KeyEvent::Pressed {
        seq,
        key: Key::Modifier(left(key)),
    }
}

fn release(seq: u64, key: ModKey) -> KeyEvent {
    KeyEvent::Released {
        seq,
        key: Key::Modifier(left(key)),
    }
}

fn plan(config: &Config, entry: &Entry, modifiers: &[String]) -> PreviewPlan {
    modifiers::preview(&PreviewRequest {
        entry,
        config,
        modifiers,
        mode: PreviewMode::DryRun,
        resolvers: &[],
        pinned: &[],
    })
}

fn ids(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

const CODE: &str = "fn main() {\n\tlet mut x = 1;   \n}\n\n";
const BARE_URL: &str = "example.com/page?utm_source=news&id=3";
const CITATION: &str = "Brown v. Board of Education, 347 U.S. 483 (1954)";

// --- Releasing/re-pressing a slot key toggles state without ending the chord;
// --- releasing the activation chord follows paste/cancel policy.

#[test]
fn slot_key_release_and_repress_toggles_without_ending_the_chord() {
    let config = config();
    let code = entry(CODE);
    let mut session = session(&config, &code);
    assert_eq!(session.active(), Vec::<String>::new());

    assert_eq!(
        session.handle(&release(1, ModKey::Shift)),
        Transition::None,
        "releasing the chord's Shift does not end the session"
    );
    assert!(!session.ended());
    let Transition::Toggled { slot, ticket } = session.handle(&press(2, ModKey::Shift)) else {
        panic!("re-press toggles");
    };
    assert_eq!(slot, "format");
    assert_eq!(ticket.modifiers, ids(&["code.pretty"]));
    assert_eq!(
        session.handle(&press(3, ModKey::Shift)),
        Transition::Ignored(IgnoreReason::Repeat),
        "auto-repeat does not toggle"
    );
    session.handle(&release(4, ModKey::Shift));
    session.handle(&press(5, ModKey::Shift));
    assert_eq!(
        session.active(),
        ids(&["code.highlight"]),
        "exclusive slot cycles"
    );
    session.handle(&release(6, ModKey::Shift));
    session.handle(&press(7, ModKey::Shift));
    assert!(session.active().is_empty(), "cycle returns to none");
    session.handle(&release(8, ModKey::Shift));
    session.handle(&press(9, ModKey::Shift));
    assert_eq!(
        session.handle(&release(9, ModKey::Shift)),
        Transition::Ignored(IgnoreReason::OutOfOrder),
        "non-increasing sequence numbers are dropped"
    );
    assert!(!session.ended(), "toggling never ended the chord");

    let Transition::Commit(ticket) = session.handle(&release(10, ModKey::Super)) else {
        panic!("releasing the chord pastes by default");
    };
    assert_eq!(ticket.modifiers, ids(&["code.pretty"]));
    assert!(session.ended());
    assert_eq!(
        session.handle(&press(11, ModKey::Shift)),
        Transition::Ignored(IgnoreReason::SessionEnded),
        "toggles after session end are ignored"
    );
}

#[test]
fn chord_release_follows_cancel_policy_and_escape_cancels() {
    let mut config = config();
    config.modifiers.release_policy = ReleasePolicy::Cancel;
    let code = entry(CODE);
    let mut cancel = session(&config, &code);
    cancel.handle(&release(1, ModKey::Shift));
    cancel.handle(&press(2, ModKey::Shift));
    assert_eq!(
        cancel.handle(&release(3, ModKey::Super)),
        Transition::Cancel
    );

    let mut escape = session(&self::config(), &code);
    assert_eq!(
        escape.handle(&KeyEvent::Pressed {
            seq: 1,
            key: Key::Escape
        }),
        Transition::Cancel
    );
    assert!(escape.ended());
}

#[test]
fn flags_changed_edges_and_non_chord_slot_keys_toggle() {
    let config = config();
    let url = entry(BARE_URL);
    let mut session = session(&config, &url);
    let flags = |seq, held: &[ModKey]| KeyEvent::FlagsChanged {
        seq,
        held: held.iter().map(|key| left(*key)).collect(),
    };
    // macOS reports the full modifier set; Shift up then down is one toggle.
    assert_eq!(
        session.handle(&flags(1, &[ModKey::Super])),
        Transition::None
    );
    assert!(matches!(
        session.handle(&flags(2, &[ModKey::Super, ModKey::Shift])),
        Transition::Toggled { ref slot, .. } if slot == "format"
    ));
    assert_eq!(session.active(), ids(&["url.complete_scheme"]));
    // Alt is outside the chord: a press edge toggles the cleanup slot.
    assert!(matches!(
        session.handle(&flags(3, &[ModKey::Super, ModKey::Shift, ModKey::Alt])),
        Transition::Toggled { ref slot, .. } if slot == "cleanup"
    ));
    assert_eq!(
        session.active(),
        ids(&["url.complete_scheme", "url.strip_tracking"])
    );
    assert!(matches!(
        session.handle(&flags(4, &[])),
        Transition::Commit(ref ticket)
            if ticket.modifiers == ids(&["url.complete_scheme", "url.strip_tracking"])
    ));
}

#[test]
fn selection_change_resets_or_carries_and_reports_unavailable_modifiers() {
    let mut config = config();
    let first = entry(BARE_URL);
    let second = entry("other.example.org/x?utm_medium=y");
    let mut session = session(&config, &first);
    session.handle(&press(1, ModKey::Alt));
    assert_eq!(session.active(), ids(&["url.strip_tracking"]));
    session.select(&second, &config);
    assert!(
        session.active().is_empty(),
        "default selection_policy resets"
    );
    assert!(
        session
            .unavailable()
            .iter()
            .any(|item| item.id == "code.pretty" && item.reason.contains("subtype")),
        "unavailable modifiers carry a visible reason: {:?}",
        session.unavailable()
    );

    config.modifiers.slots[1].selection_policy = SelectionPolicy::Carry;
    let mut carry = self::session(&config, &first);
    carry.handle(&press(1, ModKey::Alt));
    carry.select(&second, &config);
    assert_eq!(carry.active(), ids(&["url.strip_tracking"]), "carry keeps");
    carry.select(&entry(CODE), &config);
    assert!(
        carry.active().is_empty(),
        "carry drops what no longer applies"
    );
}

#[test]
fn backends_without_release_visibility_are_reported_not_guessed() {
    let config = config();
    let mut no_modifiers = Config::default();
    no_modifiers.modifiers.slots.clear();
    no_modifiers.modifiers.items.clear();
    for backend in ["gnome", "windows", "beos"] {
        let caps = InputCapabilities::for_backend(backend);
        let bindings = Bindings::from_config(&no_modifiers, &Chord::parse(CHORD), "", &caps)
            .expect("no slots, nothing to reject");
        let error = ModifierSession::start(1, bindings, &caps, &[]).expect_err("unsupported");
        assert!(error.contains("unavailable"), "{backend}: {error}");
        let errors = Bindings::from_config(&config, &Chord::parse(CHORD), "hotkey.linux", &caps)
            .expect_err("slots rejected");
        assert!(errors
            .iter()
            .all(|error| error.code == modifiers::UNSUPPORTED_BINDING));
    }
    let caps = Registry::builtin().capabilities(&ServiceContext {
        platform: Platform::Linux,
        http: false,
        mcp: false,
        mcp_write: false,
        event_stream: true,
    });
    // Slice 5 wires Wayland and X11, so Linux is available while the GNOME
    // backend keeps reporting its limitation.
    let live = &caps["features"]["live_modifiers"];
    assert_eq!(live["available"], true, "wayland and x11 are wired");
    let gnome = live["backends"]
        .as_array()
        .expect("backends")
        .iter()
        .find(|backend| backend["backend"] == "gnome")
        .expect("gnome reported");
    assert_eq!(gnome["wired"], false);
    assert!(gnome["limitation"]
        .as_str()
        .expect("limitation")
        .contains("key releases"));
    assert_eq!(live["dry_run"], true);
    let windows = Registry::builtin().capabilities(&ServiceContext {
        platform: Platform::Windows,
        http: false,
        mcp: false,
        mcp_write: false,
        event_stream: true,
    });
    let live = &windows["features"]["live_modifiers"];
    assert_eq!(live["available"], false, "no Windows adapter");
    assert!(live["reason"]
        .as_str()
        .expect("reason")
        .contains("no Windows modifier input adapter"));
}

// --- Conflicting or indistinguishable bindings fail config validation.

fn validate(modifiers: &Value) -> Vec<(String, String, String)> {
    let mut modifiers = modifiers.clone();
    if let Some(object) = modifiers.as_object_mut() {
        object.entry("slots").or_insert_with(|| json!([]));
        object.entry("items").or_insert_with(|| json!([]));
    }
    let document = json!({
        "hotkey": {"linux": CHORD, "macos": "CMD SHIFT V", "windows": "CTRL SHIFT V"},
        "modifiers": modifiers,
    });
    match Registry::builtin().validate_config(&document) {
        Ok(()) => Vec::new(),
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidConfig);
            error
                .fields
                .into_iter()
                .map(|field| (field.path, field.code, field.message))
                .collect()
        }
    }
}

fn codes(errors: &[(String, String, String)]) -> Vec<(&str, &str)> {
    errors
        .iter()
        .map(|(path, code, _)| (path.as_str(), code.as_str()))
        .collect()
}

#[test]
fn conflicting_and_indistinguishable_bindings_fail_validation() {
    assert!(
        validate(&serde_json::to_value(config().modifiers).expect("serializes")).is_empty(),
        "the example configuration is valid"
    );

    let chord = validate(&json!({"slots": [{"id": "format", "key": "shift"}]}));
    assert_eq!(
        codes(&chord),
        [("modifiers.slots[0].key", "binding_conflict")]
    );
    assert!(
        chord[0].2.contains("allow_chord_modifier"),
        "actionable: {}",
        chord[0].2
    );
    assert!(chord[0].2.contains("hotkey."), "names the chord setting");

    let alias = validate(&json!({"slots": [
        {"id": "a", "key": "alt"},
        {"id": "b", "key": "option"},
    ]}));
    assert_eq!(
        codes(&alias),
        [("modifiers.slots[1].key", "binding_conflict")]
    );
    assert!(
        alias[0].2.contains("cannot be told apart"),
        "{}",
        alias[0].2
    );

    let sided = validate(&json!({"slots": [
        {"id": "a", "key": "left_alt"},
        {"id": "b", "key": "alt"},
    ]}));
    assert_eq!(
        codes(&sided),
        [("modifiers.slots[1].key", "binding_conflict")]
    );

    assert!(
        validate(&json!({"slots": [
            {"id": "a", "key": "left_alt"},
            {"id": "b", "key": "right_alt"},
        ]}))
        .is_empty(),
        "sides are distinct where every backend reports them"
    );
    let mut sides = Config::default();
    sides.modifiers.slots = vec![slot("a", "left_alt", false), slot("b", "right_alt", false)];
    let no_sides = InputCapabilities {
        distinguishes_sides: false,
        ..InputCapabilities::portable()
    };
    let errors = Bindings::from_config(&sides, &Chord::parse(CHORD), "hotkey.linux", &no_sides)
        .expect_err("a backend without sides cannot tell them apart");
    assert!(errors
        .iter()
        .all(|error| error.code == modifiers::UNSUPPORTED_BINDING));

    let everything = validate(&json!({"slots": [
        {"id": "a", "key": "shift", "allow_chord_modifier": true},
        {"id": "b", "key": "super", "allow_chord_modifier": true},
    ]}));
    assert_eq!(
        codes(&everything),
        [(
            "modifiers.slots[1].allow_chord_modifier",
            "binding_conflict"
        )],
        "some chord modifier must remain to end the session"
    );

    let mut found = validate(&json!({
        "slots": [
            {"id": "format", "key": "alt"},
            {"id": "format", "key": "hyper"},
        ],
        "items": [
            {"id": "code.pretty", "slot": "format", "pipeline": ["code.format", "explode"]},
            {"id": "code.pretty", "slot": "format"},
            {"id": "nope", "slot": "missing", "when_kind": ["video"],
             "when_subtype": ["poem"], "when_metadata": ["content.bogus"]},
        ],
        "mode": "exclusive",
    }));
    found.sort();
    let mut expected = vec![
        ("modifiers.items[0].pipeline[1]", "unknown_reference"),
        ("modifiers.items[1].id", "duplicate"),
        ("modifiers.items[2].id", "unknown_reference"),
        ("modifiers.items[2].slot", "unknown_reference"),
        ("modifiers.items[2].when_kind[0]", "invalid_enum"),
        ("modifiers.items[2].when_metadata[0]", "unknown_reference"),
        ("modifiers.items[2].when_subtype[0]", "invalid_enum"),
        ("modifiers.mode", "unknown_field"),
    ];
    expected.sort_unstable();
    // Schema errors (unknown fields) are reported before semantic checks.
    assert_eq!(codes(&found), [("modifiers.mode", "unknown_field")]);
    found = validate(&json!({
        "slots": [
            {"id": "format", "key": "alt"},
            {"id": "format", "key": "hyper"},
        ],
        "items": [
            {"id": "code.pretty", "slot": "format", "pipeline": ["code.format", "explode"]},
            {"id": "code.pretty", "slot": "format"},
            {"id": "nope", "slot": "missing", "when_kind": ["video"],
             "when_subtype": ["poem"], "when_metadata": ["content.bogus"]},
        ],
    }));
    found.sort();
    expected.retain(|(path, _)| *path != "modifiers.mode");
    expected.extend([
        ("modifiers.slots[1].id", "duplicate"),
        ("modifiers.slots[1].key", "invalid_enum"),
    ]);
    expected.sort_unstable();
    assert_eq!(codes(&found), expected);
    assert!(found
        .iter()
        .all(|(_, _, message)| !message.is_empty() && message.len() < 300));

    let invalid_enum = validate(&json!({"slots": [{"id": "x", "key": "alt", "mode": "radio"}]}));
    assert_eq!(
        codes(&invalid_enum),
        [("modifiers.slots[0].mode", "invalid_enum")]
    );
}

// --- Rapid toggles discard stale previews; toggling off recomputes from original bytes.

#[test]
fn rapid_toggles_discard_stale_previews() {
    let config = config();
    let url = entry(BARE_URL);
    let mut session = session(&config, &url);
    let mut tickets = Vec::new();
    for (seq, key) in [(1, ModKey::Alt), (2, ModKey::Alt), (3, ModKey::Alt)] {
        let event = if seq % 2 == 1 {
            press(seq, key)
        } else {
            release(seq, key)
        };
        if let Transition::Toggled { ticket, .. } = session.handle(&event) {
            tickets.push(ticket);
        }
    }
    session.handle(&release(4, ModKey::Shift));
    if let Transition::Toggled { ticket, .. } = session.handle(&press(5, ModKey::Shift)) {
        tickets.push(ticket);
    }
    assert_eq!(tickets.len(), 3, "three toggles: {tickets:?}");
    let generations: Vec<u64> = tickets.iter().map(|ticket| ticket.generation).collect();
    assert!(
        generations.windows(2).all(|pair| pair[0] < pair[1]),
        "generations increase: {generations:?}"
    );
    let plans: Vec<PreviewPlan> = tickets
        .iter()
        .map(|ticket| plan(&config, &url, &ticket.modifiers))
        .collect();
    let latest = tickets.last().expect("latest").clone();
    assert!(
        session.offer(&latest, plans[2].clone()),
        "latest is accepted"
    );
    assert!(
        !session.offer(&tickets[0], plans[0].clone()),
        "a late older generation is discarded"
    );
    assert!(!session.offer(&tickets[1], plans[1].clone()));
    assert_eq!(session.current_plan(), Some(&plans[2]));
    assert_eq!(tickets[0].modifiers, ids(&["url.strip_tracking"]));
    assert!(
        tickets[1].modifiers.is_empty(),
        "second Alt press toggles off"
    );
    assert_eq!(tickets[2].modifiers, ids(&["url.complete_scheme"]));
    assert_eq!(
        plans[2].text,
        "https://example.com/page?utm_source=news&id=3"
    );

    let other = entry(CITATION);
    session.select(&other, &config);
    assert!(
        !session.offer(&latest, plans[2].clone()),
        "a plan for the previous selection is discarded"
    );
    assert_eq!(session.current_plan(), None);
}

#[test]
fn toggling_off_recomputes_from_original_entry_bytes() {
    let config = config();
    let code = entry(CODE);
    let mut session = session(&config, &code);
    session.handle(&release(1, ModKey::Shift));
    let Transition::Toggled { ticket, .. } = session.handle(&press(2, ModKey::Shift)) else {
        panic!("toggle on");
    };
    let on = plan(&config, &code, &ticket.modifiers);
    assert_eq!(
        on.text, "fn main() {\n    let mut x = 1;\n}\n",
        "lossy format"
    );
    assert!(session.offer(&ticket, on.clone()));

    // Cycle back to none: highlight, then off.
    for seq in [3, 5] {
        session.handle(&release(seq, ModKey::Shift));
        session.handle(&press(seq + 1, ModKey::Shift));
    }
    let off_ticket = session.ticket();
    assert!(off_ticket.modifiers.is_empty());
    let off = plan(&config, &code, &off_ticket.modifiers);
    assert_eq!(
        off.text.as_bytes(),
        CODE.as_bytes(),
        "original bytes, not an inverse"
    );
    assert_eq!(off.formats.len(), 1);
    assert_eq!(off.formats[0].mime, "text/plain");
    assert_eq!(off.formats[0].data.as_bytes(), CODE.as_bytes());
    assert_eq!(code.text, CODE, "the entry itself never changed");
    assert_ne!(on.token, off.token);
}

#[test]
fn code_citation_and_url_examples_render_from_the_registry() {
    let config = config();
    let code = entry(CODE);
    let highlighted = plan(&config, &code, &ids(&["code.highlight"]));
    assert_eq!(highlighted.text, CODE, "highlight keeps plain source");
    let html = highlighted
        .formats
        .iter()
        .find(|format| format.mime == "text/html")
        .expect("html");
    assert!(html.data.starts_with("<pre><code class=\"language-rust\">"));

    let citation = entry(CITATION);
    let italic = plan(&config, &citation, &ids(&["citation.italicize"]));
    assert_eq!(italic.text, CITATION);
    let html = italic
        .formats
        .iter()
        .find(|format| format.mime == "text/html")
        .expect("html");
    assert_eq!(
        html.data,
        "<i>Brown v. Board of Education</i>, 347 U.S. 483 (1954)"
    );
    assert!(italic
        .formats
        .iter()
        .any(|format| format.mime == "text/rtf" && format.data.contains("{\\i Brown v. Board")));

    let url = entry(BARE_URL);
    let skipped = plan(&config, &url, &ids(&["citation.italicize"]));
    assert_eq!(skipped.text, BARE_URL);
    assert_eq!(skipped.steps[0].status, StepStatus::Skipped);
    assert_eq!(skipped.diagnostics[0].code, "modifier_unavailable");

    let registry = Registry::builtin();
    for id in [
        "modifier.code.pretty",
        "modifier.url.complete_scheme",
        "modifier.citation.italicize",
        "modifier.finance.quote",
    ] {
        let described = registry.describe(&json!({"id": id})).expect("describe");
        assert_eq!(described["kind"], "modifier");
        assert!(described["modifier"]["subtypes"].is_array(), "{id}");
    }
    let quote = registry
        .describe(&json!({"id": "provider.finance.quote"}))
        .expect("quote provider");
    assert!(quote["capabilities"]
        .as_array()
        .expect("capabilities")
        .iter()
        .all(|capability| capability != "safe_preview"));
    assert!(registry.get("transform.url.add_https").is_some());
    assert!(registry.get("renderer.citation.case_italic").is_some());
}

// --- Plan tokens become stale when entry revision, metadata, config, or
// --- resolved external value changes.

struct Quotes {
    price: &'static str,
    safe: bool,
    calls: Cell<u32>,
}

impl Quotes {
    const fn new(price: &'static str, safe: bool) -> Self {
        Self {
            price,
            safe,
            calls: Cell::new(0),
        }
    }
}

impl ExternalResolver for Quotes {
    fn id(&self) -> &str {
        "finance.quote"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn safe_preview(&self) -> bool {
        self.safe
    }
    fn resolve(&self, key: &str) -> Result<ResolvedValue, String> {
        self.calls.set(self.calls.get() + 1);
        Ok(ResolvedValue {
            resolver: "finance.quote".into(),
            version: "1".into(),
            key: key.into(),
            value: json!({"price": self.price, "currency": "USD"}),
            source: "Test Feed".into(),
            observed_at_ms: 1_760_000_000_000,
        })
    }
}

fn quote_plan(
    config: &Config,
    entry: &Entry,
    resolver: &Quotes,
    mode: PreviewMode,
    pinned: &[ResolvedValue],
) -> PreviewPlan {
    let resolvers: [&dyn ExternalResolver; 1] = [resolver];
    modifiers::preview(&PreviewRequest {
        entry,
        config,
        modifiers: &ids(&["finance.quote"]),
        mode,
        resolvers: &resolvers,
        pinned,
    })
}

fn stale(token: &str, current: &PreviewPlan) -> Vec<StaleReason> {
    modifiers::verify_token(token, current)
        .err()
        .map(|stale| stale.reasons)
        .unwrap_or_default()
}

#[test]
fn plan_tokens_go_stale_when_any_bound_input_changes() {
    let config = config();
    let url = entry(BARE_URL);
    let chosen = ids(&["url.complete_scheme"]);
    let reviewed = plan(&config, &url, &chosen);
    let again = plan(&config, &url, &chosen);
    assert_eq!(reviewed, again, "plans are deterministic");
    assert!(modifiers::verify_token(&reviewed.token, &again).is_ok());

    let mut revised = url.clone();
    revised.replace_text(format!("{BARE_URL}&x=1"));
    assert!(stale(&reviewed.token, &plan(&config, &revised, &chosen))
        .contains(&StaleReason::EntryRevision));

    let mut annotated = url.clone();
    annotated
        .add_claim(MetadataClaim {
            key: "content.size".into(),
            value: json!({"byte_count": 37}),
            confidence: None,
            provider: ClaimProvider {
                id: "test".into(),
                version: "1".into(),
            },
            observed_at_ms: 5,
            status: ClaimStatus::Current,
        })
        .expect("valid claim");
    assert_eq!(
        stale(&reviewed.token, &plan(&config, &annotated, &chosen)),
        [StaleReason::Metadata]
    );

    let mut reconfigured = config.clone();
    reconfigured.modifiers.items[2].pipeline = ids(&["url.add_https", "trim"]);
    assert_eq!(
        stale(&reviewed.token, &plan(&reconfigured, &url, &chosen)),
        [StaleReason::Config, StaleReason::Modifiers]
    );
    let mut unrelated = config.clone();
    unrelated.modifiers.release_policy = ReleasePolicy::Cancel;
    assert_eq!(
        stale(&reviewed.token, &plan(&unrelated, &url, &chosen)),
        [StaleReason::Config]
    );

    let ticker = entry("$MSFT");
    let first = Quotes::new("412.30", false);
    let resolved = quote_plan(&config, &ticker, &first, PreviewMode::Commit, &[]);
    assert_eq!(resolved.text, "$MSFT (MSFT 412.30 USD, Test Feed)");
    let moved = Quotes::new("413.00", false);
    let fresh = quote_plan(&config, &ticker, &moved, PreviewMode::Commit, &[]);
    assert_eq!(stale(&resolved.token, &fresh), [StaleReason::ExternalValue]);
    let replay = quote_plan(
        &config,
        &ticker,
        &moved,
        PreviewMode::Commit,
        &resolved.external_values,
    );
    assert!(
        modifiers::verify_token(&resolved.token, &replay).is_ok(),
        "a pinned value is reused, not fetched again"
    );
    assert_eq!(moved.calls.get(), 1, "only the unpinned plan resolved");

    let error: ApiError =
        modifiers::verify_token(&reviewed.token, &plan(&config, &revised, &chosen))
            .expect_err("stale")
            .into();
    assert_eq!(error.code, ErrorCode::StalePlan);
    assert_eq!(error.code.as_str(), "stale_plan");
    assert!(error
        .fields
        .iter()
        .any(|field| field.path == "params.token" && field.code == "stale_entry_revision"));
    assert_eq!(
        stale("garbage", &reviewed),
        [StaleReason::Malformed],
        "foreign tokens are rejected"
    );
}

// --- Dry-run does not mutate history/clipboard or call a provider lacking
// --- safe-preview capability.

#[test]
fn dry_run_never_calls_providers_without_safe_preview() {
    let config = config();
    let ticker = entry("$MSFT");
    let snapshot = ticker.clone();
    let unsafe_provider = Quotes::new("412.30", false);
    let dry = quote_plan(&config, &ticker, &unsafe_provider, PreviewMode::DryRun, &[]);
    assert_eq!(unsafe_provider.calls.get(), 0, "not called during dry-run");
    assert!(dry.simulated);
    assert_eq!(dry.text, "$MSFT", "simulated values are not invented");
    assert_eq!(dry.steps[0].status, StepStatus::Simulated);
    assert_eq!(dry.diagnostics[0].code, "resolver_not_called");
    assert!(dry.external_values.is_empty());
    assert_eq!(ticker, snapshot, "the entry snapshot is untouched");

    let safe_provider = Quotes::new("412.30", true);
    let safe = quote_plan(&config, &ticker, &safe_provider, PreviewMode::DryRun, &[]);
    assert_eq!(
        safe_provider.calls.get(),
        1,
        "safe-preview providers may run"
    );
    assert!(!safe.simulated);

    // Commit resolves and pins; later dry-runs in the session reuse the pin.
    let mut session = session(&config, &ticker);
    session.handle(&press(1, ModKey::Alt));
    let ticket = session.ticket();
    assert_eq!(ticket.modifiers, ids(&["finance.quote"]));
    let committed = quote_plan(
        &config,
        &ticker,
        &unsafe_provider,
        PreviewMode::Commit,
        session.pinned(),
    );
    assert_eq!(unsafe_provider.calls.get(), 1);
    assert!(session.offer(&ticket, committed.clone()));
    let pinned = quote_plan(
        &config,
        &ticker,
        &unsafe_provider,
        PreviewMode::DryRun,
        session.pinned(),
    );
    assert_eq!(unsafe_provider.calls.get(), 1, "pinned value reused");
    assert_eq!(pinned.steps[0].status, StepStatus::Pinned);
    assert_eq!(pinned.token, committed.token);

    let unconfigured = plan(&config, &ticker, &ids(&["finance.quote"]));
    assert_eq!(unconfigured.diagnostics[0].code, "resolver_unavailable");
    assert_eq!(unconfigured.text, "$MSFT");
}

#[test]
fn paste_dry_run_reads_history_without_writing_it_or_the_clipboard() {
    let mut history = History::new();
    history.capture(BARE_URL.to_owned(), 1, 10, true);
    history.capture("$MSFT".to_owned(), 2, 10, true);
    let before = history.clone();
    let mut calls = Vec::new();
    let context = ServiceContext {
        platform: Platform::Linux,
        http: false,
        mcp: true,
        mcp_write: false,
        event_stream: true,
    };
    let mut run = |params: Value| {
        dispatch(
            &context,
            &Request {
                version: 1,
                method: "paste.dry_run".into(),
                params,
                id: None,
            },
            |method, params| {
                calls.push(method.to_owned());
                match method {
                    "history.get" => {
                        let index = params["index"].as_u64().unwrap_or_default() as usize;
                        Ok(json!({"entry": history.entries()[index], "image_base64": null}))
                    }
                    other => Err(ApiError::new(
                        ErrorCode::ActionFailed,
                        format!("dry-run must not call {other}"),
                    )),
                }
            },
        )
    };
    let url = run(json!({"index": 1, "modifiers": ["url.complete_scheme", "url.strip_tracking"]}))
        .into_result()
        .expect("dry-run");
    assert_eq!(url["text"], "https://example.com/page?id=3");
    assert_eq!(
        url["modifiers"],
        json!(["url.complete_scheme", "url.strip_tracking"])
    );
    assert!(url["token"].as_str().expect("token").starts_with("pt1."));
    let quote = run(json!({"index": 0, "modifiers": ["finance.quote"]}))
        .into_result()
        .expect("dry-run");
    assert_eq!(quote["text"], "$MSFT");
    assert_eq!(quote["diagnostics"][0]["code"], "resolver_unavailable");
    let missing = run(json!({"modifiers": []}));
    assert_eq!(missing.code, Some(ErrorCode::InvalidParams));
    drop(run);
    assert_eq!(calls, ["history.get", "history.get"], "only reads");
    assert_eq!(history, before, "history is unchanged");
    assert!(
        flycut_core::api::is_read_only("paste.dry_run"),
        "MCP may call it without allow_write"
    );
}
