//! Slice 5 acceptance: platform input adapters, the live bezel session, and
//! render/paste integration with replay records.

use flycut_core::config::{
    Config, ModifierItemConfig, ModifierSlotConfig, ReleasePolicy, SelectionPolicy, SlotMode,
};
use flycut_core::history::{Entry, History};
use flycut_core::input::{
    self, evdev, mac, mac_held_keys, AdapterNote, DepressedKeys, MacFlagsAdapter, ReservedKey,
};
use flycut_core::live::{LiveModifiers, LiveUpdate};
use flycut_core::modifiers::{
    self, Binding, ExternalResolver, IgnoreReason, InputCapabilities, Key, KeyEvent, ModKey,
    PhysicalKey, PreviewMode, PreviewRequest, ResolvedValue, Side, StepStatus,
};
use flycut_core::paste::{PasteContent, PasteOutput, PasteRecord, PLAIN_TEXT};
use flycut_core::registry::Platform;
use serde_json::json;
use std::cell::Cell;

const CODE: &str = "fn main() {\n\tlet mut x = 1;   \n}\n\n";
const BARE_URL: &str = "example.com/page?utm_source=news&id=3";
const CITATION: &str = "Brown v. Board of Education, 347 U.S. 483 (1954)";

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

/// `format` toggled by Shift (a chord key), `cleanup` by Alt.
fn config() -> Config {
    let mut config = Config::default();
    config.hotkey.linux = "SUPER SHIFT V".into();
    config.hotkey.macos = "CMD SHIFT V".into();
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

fn live(config: &Config, backend: &str) -> LiveModifiers {
    let platform = if backend == "macos" {
        Platform::Macos
    } else {
        Platform::Linux
    };
    LiveModifiers::new(
        config,
        platform,
        InputCapabilities::for_backend(backend),
        &[],
    )
    .expect("valid live bindings")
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

fn preview(update: LiveUpdate) -> flycut_core::live::BezelPreview {
    match update {
        LiveUpdate::Preview(preview) => preview,
        other => panic!("expected a preview, got {other:?}"),
    }
}

fn labels(preview: &flycut_core::live::BezelPreview) -> Vec<&str> {
    preview
        .modifiers
        .iter()
        .map(|modifier| modifier.id.as_str())
        .collect()
}

// --- Platform-independent state machine: chord hold, repeated toggles,
// --- selection change, cancellation, and release-to-paste.

#[test]
fn chord_hold_and_repeated_toggles_redraw_the_preview_without_ending() {
    let config = config();
    let code = entry(CODE);
    let mut live = live(&config, "wayland");
    let first = preview(live.begin(&code, &[left(ModKey::Super), left(ModKey::Shift)]));
    assert_eq!(first.text, CODE, "the bezel opens on the original entry");
    assert!(first.modifiers.is_empty());

    let mut generations = vec![first.generation];
    let mut seen = Vec::new();
    for round in 0..3u64 {
        assert_eq!(
            live.handle(&code, &release(round * 2 + 1, ModKey::Shift)),
            LiveUpdate::None,
            "releasing the slot key while Super is held keeps the chord"
        );
        let shown = preview(live.handle(&code, &press(round * 2 + 2, ModKey::Shift)));
        generations.push(shown.generation);
        seen.push((labels(&shown).join(","), shown.text.clone()));
        assert!(live.active(), "toggling never ends the chord");
    }
    assert_eq!(seen[0].0, "code.pretty");
    assert_ne!(seen[0].1, CODE, "pretty changes the preview text");
    assert_eq!(seen[1].0, "code.highlight");
    assert_eq!(seen[1].1, CODE, "highlight keeps the plain source");
    assert_eq!(seen[2].0, "", "the exclusive slot cycles back to none");
    assert_eq!(seen[2].1, CODE, "toggling off restores the original bytes");
    assert!(
        generations.windows(2).all(|pair| pair[0] < pair[1]),
        "every toggle is a new generation: {generations:?}"
    );
    assert_eq!(
        live.handle(&code, &press(7, ModKey::Shift)),
        LiveUpdate::Ignored(IgnoreReason::Repeat),
        "auto-repeat does not toggle"
    );
}

#[test]
fn selection_change_resets_or_carries_and_recomputes_the_preview() {
    let config = config();
    let (code, url) = (entry(CODE), entry(BARE_URL));
    let mut live = live(&config, "x11");
    live.begin(&code, &[]);
    live.handle(&code, &release(1, ModKey::Shift));
    preview(live.handle(&code, &press(2, ModKey::Shift)));
    assert_eq!(
        live.handle(&code, &press(3, ModKey::Alt)),
        LiveUpdate::Ignored(IgnoreReason::NothingToToggle),
        "the cleanup slot has nothing for code"
    );
    let moved = preview(live.select(&url));
    assert!(
        moved.modifiers.is_empty(),
        "reset clears slots on selection"
    );
    assert_eq!(moved.text, BARE_URL);
    assert_eq!(moved.entry_id, url.id.as_str());
    assert!(
        moved
            .unavailable
            .iter()
            .any(|unavailable| unavailable.id == "code.pretty"),
        "unavailable modifiers carry a visible reason"
    );
    live.handle(&url, &release(4, ModKey::Alt));
    let cleaned = preview(live.handle(&url, &press(5, ModKey::Alt)));
    assert_eq!(labels(&cleaned), ["url.strip_tracking"]);
    assert_eq!(cleaned.text, "example.com/page?id=3");
    assert_eq!(
        live.display(&url).text,
        cleaned.text,
        "the bezel draws the plan text"
    );
    assert_eq!(
        live.display(&code).text,
        CODE,
        "other entries are untouched"
    );

    let mut carry = config.clone();
    carry.modifiers.slots[1].selection_policy = SelectionPolicy::Carry;
    let other = entry("https://example.org/a?utm_medium=x&q=1");
    let mut live = self::live(&carry, "wayland");
    live.begin(&url, &[]);
    preview(live.handle(&url, &press(1, ModKey::Alt)));
    let carried = preview(live.select(&other));
    assert_eq!(labels(&carried), ["url.strip_tracking"], "carry keeps");
    assert_eq!(carried.text, "https://example.org/a?q=1");
}

#[test]
fn escape_and_cancel_policy_end_the_session_without_a_paste() {
    let config = config();
    let code = entry(CODE);
    let mut live = live(&config, "wayland");
    live.begin(&code, &[]);
    live.handle(&code, &release(1, ModKey::Shift));
    preview(live.handle(&code, &press(2, ModKey::Shift)));
    assert_eq!(
        live.handle(
            &code,
            &KeyEvent::Pressed {
                seq: 3,
                key: Key::Escape
            }
        ),
        LiveUpdate::Cancel
    );
    assert!(!live.active());
    assert_eq!(
        live.handle(&code, &press(4, ModKey::Alt)),
        LiveUpdate::Ignored(IgnoreReason::SessionEnded),
        "toggles after the session ends are ignored"
    );
    live.cancel();
    assert!(
        live.commit(&code).is_none(),
        "a cancelled session pastes nothing"
    );

    let mut cancel_policy = config;
    cancel_policy.modifiers.release_policy = ReleasePolicy::Cancel;
    let mut live = self::live(&cancel_policy, "x11");
    live.begin(&code, &[left(ModKey::Super), left(ModKey::Shift)]);
    assert_eq!(
        live.handle(&code, &release(1, ModKey::Shift)),
        LiveUpdate::None,
        "Shift is a slot key, so Super alone holds the chord"
    );
    assert_eq!(
        live.handle(&code, &release(2, ModKey::Super)),
        LiveUpdate::Cancel,
        "releasing the chord follows the cancel policy"
    );
}

#[test]
fn release_to_paste_commits_the_reviewed_plan() {
    let config = config();
    let code = entry(CODE);
    let mut live = live(&config, "wayland");
    live.begin(&code, &[]);
    live.handle(&code, &release(1, ModKey::Shift));
    let shown = preview(live.handle(&code, &press(2, ModKey::Shift)));
    let reviewed = live.plan().cloned().expect("reviewed plan");
    assert_eq!(
        live.handle(&code, &release(3, ModKey::Super)),
        LiveUpdate::Commit,
        "releasing the chord pastes by default"
    );
    let output = live.commit(&code).expect("paste output");
    assert_eq!(output.plan, reviewed, "paste uses the reviewed plan");
    assert_eq!(output.record.plan_token, shown.token);
    assert_eq!(output.plain_text(), Some(shown.text.as_str()));
    assert!(output.record.diagnostics.is_empty());
    assert!(live.commit(&code).is_none(), "a session commits once");
}

// --- Adapter policy: macOS modifier transitions.

#[test]
fn mac_flags_decode_sides_and_trust_the_device_independent_bit() {
    assert_eq!(
        mac_held_keys(mac::COMMAND | mac::LEFT_COMMAND | mac::SHIFT | mac::RIGHT_SHIFT),
        [
            PhysicalKey {
                key: ModKey::Shift,
                side: Side::Right
            },
            left(ModKey::Super)
        ]
    );
    assert_eq!(
        mac_held_keys(mac::OPTION),
        [PhysicalKey::any(ModKey::Alt)],
        "no side bit reports an unknown side"
    );
    assert!(
        mac_held_keys(mac::LEFT_SHIFT | mac::RIGHT_CONTROL).is_empty(),
        "side bits without the independent bit are not held"
    );
    assert_eq!(
        mac_held_keys(mac::SHIFT | mac::LEFT_SHIFT | mac::RIGHT_SHIFT).len(),
        2,
        "both Shift keys are tracked"
    );
    const CAPS_LOCK: u64 = 1 << 16;
    assert_eq!(
        mac_held_keys(CAPS_LOCK | mac::CONTROL | mac::LEFT_CONTROL),
        [left(ModKey::Ctrl)]
    );
}

const CMD: u64 = mac::COMMAND | mac::LEFT_COMMAND;
const SHIFT: u64 = mac::SHIFT | mac::LEFT_SHIFT;

#[test]
fn mac_flags_changed_edges_toggle_and_release_while_command_is_held() {
    let config = config();
    let code = entry(CODE);
    let mut adapter = MacFlagsAdapter::new(CMD | SHIFT);
    let mut live = live(&config, "macos");
    live.begin(&code, adapter.held());

    let up = adapter.flags_changed(CMD, 100);
    assert_eq!(up.events.len(), 1);
    assert_eq!(
        live.apply(&code, &up),
        LiveUpdate::None,
        "Shift up keeps Cmd"
    );
    let down = adapter.flags_changed(CMD | SHIFT, 110);
    assert_eq!(labels(&preview(live.apply(&code, &down))), ["code.pretty"]);

    let duplicate = adapter.flags_changed(CMD | SHIFT | (1 << 16), 115);
    assert_eq!(
        duplicate.notes,
        [AdapterNote::Duplicate],
        "Caps Lock is not an edge"
    );
    assert!(duplicate.events.is_empty());

    let stale = adapter.flags_changed(CMD, 105);
    assert_eq!(
        stale.notes,
        [AdapterNote::Stale],
        "reordered report dropped"
    );
    assert!(live.active());

    // The right Shift joining the left one is not a new edge for `shift`.
    let both = adapter.flags_changed(CMD | SHIFT | mac::RIGHT_SHIFT, 120);
    assert_eq!(
        live.apply(&code, &both),
        LiveUpdate::None,
        "a second key satisfying the held binding does not toggle"
    );
    let right_only = adapter.flags_changed(CMD | mac::SHIFT | mac::RIGHT_SHIFT, 130);
    assert_eq!(live.apply(&code, &right_only), LiveUpdate::None);
    assert_eq!(
        live.plan().expect("plan").modifiers,
        ["code.pretty"],
        "state is unchanged while any Shift stays down"
    );

    let escape = adapter.key_down(mac::ESCAPE_KEY_CODE, 140);
    assert_eq!(live.apply(&code, &escape), LiveUpdate::Cancel);
    assert_eq!(
        live.apply(&code, &adapter.flags_changed(CMD | SHIFT, 150)),
        LiveUpdate::Ignored(IgnoreReason::SessionEnded),
        "flags after session end are ignored"
    );
}

#[test]
fn mac_missed_reports_heal_from_full_state_without_guessing_toggles() {
    let config = config();
    let code = entry(CODE);
    let mut adapter = MacFlagsAdapter::new(CMD | SHIFT);
    let mut live = live(&config, "macos");
    live.begin(&code, adapter.held());

    // A Shift release and re-press both missed: the next report shows the
    // same state, so no edge is invented.
    let same = adapter.flags_changed(CMD | SHIFT, 100);
    assert_eq!(same.notes, [AdapterNote::Duplicate]);
    assert!(live.plan().expect("plan").modifiers.is_empty());

    // Cmd and Shift released in one report (an intermediate report missed):
    // the diff still ends the chord and pastes.
    let gone = adapter.flags_changed(0, 110);
    assert_eq!(live.apply(&code, &gone), LiveUpdate::Commit);
    let output = live.commit(&code).expect("commit");
    assert_eq!(output.content, PasteContent::Base, "nothing toggled");
}

// --- Adapter policy: Wayland and X11 key down/up sequences.

#[test]
fn linux_key_down_up_sequences_toggle_and_release_to_paste() {
    let config = config();
    let url = entry(BARE_URL);
    let mut keys = DepressedKeys::new(&[evdev::LEFT_META, evdev::LEFT_SHIFT]);
    assert_eq!(keys.held(), [left(ModKey::Shift), left(ModKey::Super)]);
    let mut live = live(&config, "wayland");
    live.begin(&url, &keys.held());

    assert_eq!(
        live.apply(&url, &keys.key(evdev::LEFT_SHIFT, false, 10)),
        LiveUpdate::None
    );
    let on = preview(live.apply(&url, &keys.key(evdev::LEFT_SHIFT, true, 20)));
    assert_eq!(on.text, "https://example.com/page?utm_source=news&id=3");
    let repeat = keys.key(evdev::LEFT_SHIFT, true, 25);
    assert_eq!(repeat.notes, [AdapterNote::Repeat]);
    assert!(repeat.events.is_empty(), "held key repeats are not edges");

    let alt = preview(live.apply(&url, &keys.key(evdev::LEFT_ALT, true, 30)));
    assert_eq!(labels(&alt), ["url.complete_scheme", "url.strip_tracking"]);
    assert_eq!(alt.text, "https://example.com/page?id=3");
    live.apply(&url, &keys.key(evdev::LEFT_ALT, false, 35));

    let other = keys.key(47, true, 36);
    assert_eq!(other.notes, [AdapterNote::Unmapped]);
    assert_eq!(
        live.apply(&url, &other),
        LiveUpdate::None,
        "V cycles in the bezel"
    );

    assert_eq!(
        live.apply(&url, &keys.key(evdev::LEFT_META, false, 40)),
        LiveUpdate::Commit,
        "releasing Super ends the chord; Shift is a slot key"
    );
    let output = live.commit(&url).expect("paste");
    assert_eq!(output.plain_text(), Some("https://example.com/page?id=3"));

    // X11 keycodes are evdev codes plus 8 on evdev-based servers.
    assert_eq!(input::x11_to_evdev(50), evdev::LEFT_SHIFT);
    let mut keymap = [0u8; 32];
    keymap[50 / 8] |= 1 << (50 % 8);
    keymap[133 / 8] |= 1 << (133 % 8);
    assert_eq!(
        input::x11_keymap_keys(&keymap),
        [evdev::LEFT_SHIFT, evdev::LEFT_META],
        "QueryKeymap bits become the keys held at grab time"
    );
    assert_eq!(
        input::evdev_key(input::x11_to_evdev(9)),
        Key::Escape,
        "X11 keycode 9 is Escape"
    );
}

#[test]
fn linux_missed_and_reordered_events_never_guess_a_toggle() {
    let config = config();
    let code = entry(CODE);
    let mut keys = DepressedKeys::new(&[evdev::LEFT_META, evdev::LEFT_SHIFT]);
    let mut live = live(&config, "x11");
    live.begin(&code, &keys.held());

    // Reordered: the release (t=40) arrives before an older press (t=30).
    live.apply(&code, &keys.key(evdev::LEFT_SHIFT, false, 40));
    let late = keys.key(evdev::LEFT_SHIFT, true, 30);
    assert_eq!(late.notes, [AdapterNote::Stale]);
    assert!(late.events.is_empty(), "a stale press cannot toggle");
    assert!(live.plan().expect("plan").modifiers.is_empty());

    // Wrapping millisecond clocks still order correctly.
    let mut wrap = DepressedKeys::new(&[]);
    wrap.key(evdev::LEFT_ALT, true, u32::MAX - 5);
    assert_eq!(wrap.key(evdev::LEFT_ALT, false, 3).notes, Vec::new());

    // Missed release: Shift goes down, its release is lost, and the next
    // modifier snapshot shows it up. The adapter releases it; only a real
    // press afterwards toggles again.
    preview(live.apply(&code, &keys.key(evdev::LEFT_SHIFT, true, 50)));
    let healed = keys.modifiers(input::mask::MOD4);
    assert_eq!(healed.notes, [AdapterNote::MissedRelease]);
    assert_eq!(live.apply(&code, &healed), LiveUpdate::None);
    let again = preview(live.apply(&code, &keys.key(evdev::LEFT_SHIFT, true, 60)));
    assert_eq!(labels(&again), ["code.highlight"]);

    // Missed press: a release of a key never seen down is forwarded but
    // changes nothing; a snapshot showing an unseen key never presses it.
    let ghost = keys.key(evdev::RIGHT_CTRL, false, 70);
    assert_eq!(ghost.notes, [AdapterNote::MissedPress]);
    assert_eq!(
        live.apply(&code, &ghost),
        LiveUpdate::Ignored(IgnoreReason::NotHeld)
    );
    let unseen = keys.modifiers(input::mask::MOD4 | input::mask::SHIFT | input::mask::MOD1);
    assert_eq!(unseen.notes, [AdapterNote::UnobservedPress]);
    assert!(unseen.events.is_empty());
    assert_eq!(live.apply(&code, &unseen), LiveUpdate::None);
    assert_eq!(
        live.plan().expect("plan").modifiers,
        ["code.highlight"],
        "no toggle is guessed from a snapshot"
    );

    // Focus loss stops toggles but keeps the reviewed preview.
    live.input_lost("keyboard focus left the bezel");
    assert_eq!(
        live.apply(&code, &keys.key(evdev::LEFT_ALT, true, 80)),
        LiveUpdate::Ignored(IgnoreReason::SessionEnded)
    );
    let output = live.commit(&code).expect("paste");
    let codes: Vec<&str> = output
        .record
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.as_str())
        .collect();
    assert_eq!(
        codes,
        [
            "input_missed_release",
            "input_missed_press",
            "input_unobserved_press",
            "input_lost"
        ],
        "repairs are recorded for replay"
    );
}

#[test]
fn conflicting_keys_and_reserved_bindings_are_detected() {
    let config = config();
    let code = entry(CODE);

    // Two physical keys satisfying one binding: only the first edge toggles.
    let mut keys = DepressedKeys::new(&[evdev::LEFT_META, evdev::LEFT_SHIFT]);
    let mut live = live(&config, "wayland");
    live.begin(&code, &keys.held());
    assert_eq!(
        live.apply(&code, &keys.key(evdev::RIGHT_SHIFT, true, 10)),
        LiveUpdate::None,
        "right Shift while left Shift is down is not an edge"
    );
    live.apply(&code, &keys.key(evdev::LEFT_SHIFT, false, 20));
    assert_eq!(
        live.apply(&code, &keys.key(evdev::LEFT_SHIFT, true, 30)),
        LiveUpdate::None,
        "re-pressing left Shift while right Shift is held is not an edge"
    );
    assert!(live.plan().expect("plan").modifiers.is_empty());

    // A side-specific slot ignores the other side.
    let mut sided = config.clone();
    sided.modifiers.slots[1].key = "left_alt".into();
    let mut live = self::live(&sided, "x11");
    live.begin(&code, &[]);
    let mut keys = DepressedKeys::new(&[]);
    assert_eq!(
        live.apply(&code, &keys.key(evdev::RIGHT_ALT, true, 1)),
        LiveUpdate::None
    );

    // A compositor-reserved key rejects the slot with an actionable diagnostic.
    let reserved = [ReservedKey {
        binding: Binding::parse("alt").expect("alt"),
        owner: "the compositor".into(),
    }];
    let errors = LiveModifiers::new(
        &config,
        Platform::Linux,
        InputCapabilities::for_backend("wayland"),
        &reserved,
    )
    .expect_err("reserved");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].path, "modifiers.slots[1].key");
    assert_eq!(errors[0].code, input::RESERVED_KEY);
    assert!(errors[0].message.contains("reserved by the compositor"));
    let left_reserved = [ReservedKey {
        binding: Binding::parse("right_alt").expect("right_alt"),
        owner: "AltGr".into(),
    }];
    assert!(
        LiveModifiers::new(
            &sided,
            Platform::Linux,
            InputCapabilities::for_backend("wayland"),
            &left_reserved,
        )
        .is_ok(),
        "a reservation on the other side does not conflict when sides are reported"
    );

    // A chord key without allow_chord_modifier conflicts.
    let mut clash = config.clone();
    clash.modifiers.slots[0].allow_chord_modifier = false;
    let errors = LiveModifiers::new(
        &clash,
        Platform::Macos,
        InputCapabilities::for_backend("macos"),
        &[],
    )
    .expect_err("chord clash");
    assert_eq!(errors[0].code, modifiers::BINDING_CONFLICT);
    assert!(errors[0].message.contains("hotkey.macos"));

    // Backends without an adapter report their limitation.
    for backend in ["gnome", "windows"] {
        let errors = LiveModifiers::new(
            &config,
            Platform::Linux,
            InputCapabilities::for_backend(backend),
            &[],
        )
        .expect_err("unsupported");
        assert_eq!(errors[0].code, modifiers::UNSUPPORTED_BINDING, "{backend}");
        assert!(errors[0].message.contains(backend), "{backend}");
    }
}

// --- Preview and paste derive from the same plan and preserve plain text.

#[test]
fn preview_and_paste_share_one_plan_and_keep_plain_text_beside_rich_formats() {
    let config = config();
    let citation = entry(CITATION);
    let before = citation.clone();
    let mut live = live(&config, "macos");
    let mut adapter = MacFlagsAdapter::new(CMD | SHIFT);
    live.begin(&citation, adapter.held());
    live.apply(&citation, &adapter.flags_changed(CMD, 1));
    let shown = preview(live.apply(&citation, &adapter.flags_changed(CMD | SHIFT, 2)));
    assert_eq!(labels(&shown), ["citation.italicize"]);
    assert_eq!(shown.text, CITATION, "render modifiers keep the plain text");
    assert_eq!(shown.formats, [PLAIN_TEXT, "text/html", "text/rtf"]);

    live.apply(&citation, &adapter.flags_changed(0, 3));
    let mut output = live.commit(&citation).expect("paste");
    let PasteContent::Formats(formats) = &output.content else {
        panic!("rich paste writes formats");
    };
    assert_eq!(
        formats, &output.plan.formats,
        "paste writes exactly the previewed plan's formats"
    );
    assert_eq!(formats[0].mime, PLAIN_TEXT, "plain text first");
    assert_eq!(formats[0].data, CITATION, "plain text is preserved");
    assert_eq!(output.plan.token, shown.token);
    assert_eq!(
        citation, before,
        "the entry and its representations are untouched"
    );

    output.written_by("macos", flycut_core::paste::supported_formats("macos"));
    let platform = output.record.platform.as_ref().expect("platform output");
    assert_eq!(platform.written, [PLAIN_TEXT, "text/html", "text/rtf"]);
    assert!(platform.unavailable.is_empty());

    let mut linux = PasteOutput::from_plan(&citation, &config, output.plan.clone());
    linux.written_by("wayland", flycut_core::paste::supported_formats("wayland"));
    let platform = linux.record.platform.as_ref().expect("platform output");
    assert_eq!(platform.written, [PLAIN_TEXT]);
    assert_eq!(platform.unavailable, ["text/html", "text/rtf"]);
    assert_eq!(
        linux
            .record
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "format_unavailable")
            .count(),
        2,
        "rich formats the backend cannot offer are reported, not dropped silently"
    );
    assert_eq!(
        linux.record.formats[0].written,
        Some(true),
        "plain text is always written"
    );

    // With nothing toggled, paste takes the base path and its captured representations.
    let mut idle = self::live(&config, "macos");
    idle.begin(&citation, &[]);
    let base = idle.commit(&citation).expect("base");
    assert_eq!(base.content, PasteContent::Base);
    assert!(base.record.base);
    assert!(base.record.formats.is_empty());
}

#[test]
fn commit_replans_when_the_entry_changed_after_review() {
    let config = config();
    let url = entry(BARE_URL);
    let mut live = live(&config, "wayland");
    live.begin(&url, &[]);
    preview(live.handle(&url, &press(1, ModKey::Alt)));
    let mut revised = url.clone();
    revised.replace_text("example.com/other?utm_campaign=z".into());
    flycut_core::providers::enrich_entry(&mut revised, None, None);
    let output = live.commit(&revised).expect("paste");
    assert_eq!(output.record.revision, revised.revision);
    assert_eq!(output.plain_text(), Some("example.com/other"));
    assert!(output
        .record
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "plan_recomputed"
            && diagnostic.message.contains("entry_revision")));
}

// --- Paste records name everything replay needs.

#[test]
fn paste_record_names_revision_metadata_modifiers_versions_formats_and_diagnostics() {
    let config = config();
    let url = entry(BARE_URL);
    let mut live = live(&config, "x11");
    let mut keys = DepressedKeys::new(&[evdev::LEFT_META, evdev::LEFT_SHIFT]);
    live.begin(&url, &keys.held());
    live.apply(&url, &keys.key(evdev::LEFT_SHIFT, false, 1));
    live.apply(&url, &keys.key(evdev::LEFT_SHIFT, true, 2));
    live.apply(&url, &keys.key(evdev::LEFT_ALT, true, 3));
    live.apply(
        &url,
        &keys.modifiers(input::mask::MOD4 | input::mask::SHIFT),
    );
    let mut output = live.commit(&url).expect("paste");
    output.written_by("x11", flycut_core::paste::supported_formats("x11"));
    let record = &output.record;

    assert_eq!(record.entry_id, url.id.as_str());
    assert_eq!(record.revision, url.revision);
    assert_eq!(record.metadata.digest, modifiers::metadata_digest(&url));
    assert!(record
        .metadata
        .claims
        .iter()
        .any(|claim| claim.key == "content.url" && !claim.provider.version.is_empty()));
    assert_eq!(record.config_digest, modifiers::config_digest(&config));
    let modifier_versions: Vec<(&str, u32)> = record
        .modifiers
        .iter()
        .map(|modifier| (modifier.id.as_str(), modifier.version))
        .collect();
    assert_eq!(
        modifier_versions,
        [("url.complete_scheme", 1), ("url.strip_tracking", 1)]
    );
    let steps: Vec<(&str, u32, StepStatus)> = record
        .steps
        .iter()
        .map(|step| (step.operation.as_str(), step.version, step.status))
        .collect();
    assert_eq!(
        steps,
        [
            ("transform.url.add_https", 1, StepStatus::Applied),
            ("transform.url_clean", 1, StepStatus::Applied)
        ]
    );
    assert_eq!(record.formats.len(), 1);
    assert_eq!(record.formats[0].mime, PLAIN_TEXT);
    assert_eq!(
        record.formats[0].bytes,
        "https://example.com/page?id=3".len()
    );
    assert_eq!(record.formats[0].sha256.len(), 64);
    assert_eq!(record.formats[0].written, Some(true));
    assert_eq!(record.diagnostics[0].code, "input_missed_release");
    assert_eq!(record.platform.as_ref().expect("platform").backend, "x11");

    let json = serde_json::to_value(record).expect("serialize");
    assert!(
        json["formats"][0].get("data").is_none(),
        "records carry digests, not output payloads"
    );
    let restored: PasteRecord = serde_json::from_value(json).expect("round trip");
    assert_eq!(&restored, record);
}

struct Quotes {
    calls: Cell<u32>,
}

impl ExternalResolver for Quotes {
    fn id(&self) -> &str {
        "finance.quote"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn safe_preview(&self) -> bool {
        false
    }
    fn resolve(&self, key: &str) -> Result<ResolvedValue, String> {
        self.calls.set(self.calls.get() + 1);
        Ok(ResolvedValue {
            resolver: "finance.quote".into(),
            version: "1".into(),
            key: key.into(),
            value: json!({"price": format!("41{}.00", self.calls.get()), "currency": "USD"}),
            source: "Test Feed".into(),
            observed_at_ms: 1_760_000_000_000,
        })
    }
}

#[test]
fn paste_record_replays_with_pinned_values_and_detects_drift() {
    let config = config();
    let ticker = entry("$MSFT");
    let quotes = Quotes {
        calls: Cell::new(0),
    };
    let resolvers: [&dyn ExternalResolver; 1] = [&quotes];
    let chosen = vec!["finance.quote".to_owned()];
    let committed = modifiers::preview(&PreviewRequest {
        entry: &ticker,
        config: &config,
        modifiers: &chosen,
        mode: PreviewMode::Commit,
        resolvers: &resolvers,
        pinned: &[],
    });
    let output = PasteOutput::from_plan(&ticker, &config, committed);
    let record = output.record;
    assert_eq!(quotes.calls.get(), 1);
    assert_eq!(record.external_values.len(), 1, "the quote is pinned");
    assert_eq!(record.external_values[0].source, "Test Feed");

    let replay = |entry: &Entry| {
        modifiers::preview(&PreviewRequest {
            entry,
            config: &config,
            modifiers: &record.modifier_ids(),
            mode: PreviewMode::Commit,
            resolvers: &resolvers,
            pinned: &record.external_values,
        })
    };
    let replayed = replay(&ticker);
    assert_eq!(quotes.calls.get(), 1, "replay reuses the pinned value");
    assert_eq!(record.verify_replay(&replayed), Ok(()));

    let mut revised = ticker.clone();
    revised.replace_text("$MSFT today".into());
    let drift = record
        .verify_replay(&replay(&revised))
        .expect_err("revision changed");
    assert!(drift.contains(&"revision"));
    assert!(drift.contains(&"plan_token"));
}
