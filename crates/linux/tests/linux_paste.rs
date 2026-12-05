//! Paste chord resolution against the embedded keymap.

use flycut_core::config::{HotkeyConfig, PasteConfig};
use flycut_linux::paste::{parse_chord, ChordError};

/// Every chord the default configuration names on Linux.
fn default_chords() -> Vec<String> {
    let paste = PasteConfig::default();
    vec![
        paste.default_chord,
        paste.super_v_chord,
        paste.terminal_chord,
        HotkeyConfig::default().linux,
    ]
}

#[test]
fn every_default_chord_resolves_in_the_embedded_keymap() {
    for chord in default_chords() {
        let (parsed, keymap) = parse_chord(&chord)
            .unwrap_or_else(|error| panic!("default chord {chord:?} must resolve: {error:?}"));
        let xkb_code = format!(" = {};", parsed.keycode + 8);
        assert!(
            keymap.contains(&xkb_code),
            "keymap must define keycode {} for {chord:?}",
            parsed.keycode + 8
        );
    }
}

#[test]
fn default_chords_map_to_input_event_codes() {
    let resolved: Vec<_> = default_chords()
        .iter()
        .map(|chord| parse_chord(chord).expect("default chord resolves").0)
        .map(|chord| (chord.modifiers, chord.keycode))
        .collect();
    // KEY_V = 47; Shift = bit 0, Control = bit 2, Mod4 = bit 6.
    assert_eq!(
        resolved,
        vec![
            (1 << 2, 47),
            (1 << 6, 47),
            (1 | (1 << 2), 47),
            ((1 << 6) | 1, 47)
        ],
        "default chords must resolve to their evdev codes"
    );
}

#[test]
fn key_names_accept_aliases_xkb_names_and_case() {
    let cases = [
        ("ctrl+v", 47),
        ("CTRL <AB04>", 47),
        ("SHIFT ins", 110),
        ("ALT F4", 62),
        ("SUPER RETURN", 28),
        ("CTRL PAGEDOWN", 109),
        ("CTRL DELETE", 111),
        ("CTRL 0", 11),
        ("CTRL SPACE", 57),
        ("CTRL F12", 88),
    ];
    for (chord, keycode) in cases {
        let (parsed, _) = parse_chord(chord).expect("chord resolves");
        assert_eq!(parsed.keycode, keycode, "{chord:?} keycode");
    }
    assert_eq!(parse_chord("CTRL F13"), Err(ChordError::UnknownToken));
}

#[test]
fn keymap_binds_every_modifier_a_chord_can_set() {
    let (_, keymap) = parse_chord("CTRL V").expect("chord resolves");
    for line in [
        "modifier_map Shift",
        "modifier_map Control",
        "modifier_map Mod1",
        "modifier_map Mod4",
    ] {
        assert!(keymap.contains(line), "keymap must contain {line:?}");
    }
}
