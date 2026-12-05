use flycut_core::bezel::{Bezel, Effect, Input};
use flycut_linux::frontend::{
    hotkey_holds_shift, input_for_press, input_for_press_with_return_key, return_key_from_keymap,
    KeyboardInputMapper, ModifierTracker,
};

const KEY_V: u32 = 47;
const KEY_ESC: u32 = 1;
const KEY_ENTER: u32 = 28;
const SHIFT: u32 = 1;
const SUPER: u32 = 1 << 6;

#[test]
fn hotkey_shift_detection_accepts_spaces_and_plus() {
    assert!(hotkey_holds_shift("SUPER SHIFT V"));
    assert!(hotkey_holds_shift("super+shift+v"));
    assert!(!hotkey_holds_shift("SUPER V"));
    assert!(!hotkey_holds_shift("CTRL ALT V"));
}

#[test]
fn v_taps_cycle_older_while_hotkey_shift_is_held() {
    assert_eq!(
        input_for_press(KEY_V, SUPER | SHIFT, true),
        Some(Input::Older)
    );
    assert_eq!(input_for_press(KEY_V, SUPER, true), Some(Input::Older));
}

#[test]
fn shift_reverses_direction_when_hotkey_has_no_shift() {
    assert_eq!(input_for_press(KEY_V, SUPER, false), Some(Input::Older));
    assert_eq!(
        input_for_press(KEY_V, SUPER | SHIFT, false),
        Some(Input::Newer)
    );
}

#[test]
fn escape_cancels_and_return_commits() {
    assert_eq!(input_for_press(KEY_ESC, SUPER, true), Some(Input::Cancel));
    assert_eq!(input_for_press(KEY_ENTER, 0, true), Some(Input::Commit));
}

#[test]
fn keymap_swap_moves_the_return_commit_key() {
    let keymap = r#"
xkb_keycodes "test" {
    minimum = 8;
    maximum = 255;
    <RTRN> = 52;
};
xkb_symbols "test" {
    key <RTRN> { [ Return ] };
};
"#;
    let return_key = return_key_from_keymap(keymap).expect("Return in keymap");
    assert_eq!(return_key, 44, "XKB codes are evdev codes plus 8");
    assert_eq!(
        input_for_press_with_return_key(return_key, 0, true, return_key),
        Some(Input::Commit)
    );
    assert_eq!(
        input_for_press_with_return_key(KEY_ENTER, 0, true, return_key),
        None,
        "the old Return code must stop committing after a keymap swap"
    );
}

#[test]
fn virtual_keyboard_keymap_focus_zero_modifiers_and_return_paste() {
    let keymap = r#"
xkb_keycodes "virtual" {
    minimum = 8;
    maximum = 255;
    <RTRN> = 52;
};
xkb_symbols "virtual" {
    key <RTRN> { [ Return ] };
};
"#;
    let mut keyboard = KeyboardInputMapper::new();
    let mut bezel = Bezel::new(false);
    assert_eq!(bezel.show(1, false), Effect::SelectionChanged(0));

    // wtype's virtual keyboard installs its keymap, enters, reports its
    // initial unmodified state, then sends a Return press/release pair.
    keyboard.keymap(keymap);
    keyboard.enter();
    if let Some(input) = keyboard.modifiers(0) {
        assert_eq!(input, Input::Unheld);
        assert_eq!(bezel.input(input, 1), Effect::SelectionChanged(0));
    }
    let return_key = return_key_from_keymap(keymap).expect("keymap Return key");
    let input = keyboard
        .key(return_key, true, true)
        .expect("Return press maps to an input");
    assert_eq!(input, Input::Commit);
    assert_eq!(bezel.input(input, 1), Effect::Paste(0));
    assert_eq!(keyboard.key(return_key, false, true), None);
}

#[test]
fn focus_with_modifiers_held_pastes_on_release() {
    let mut tracker = ModifierTracker::default();
    tracker.enter();
    assert_eq!(tracker.modifiers(SUPER | SHIFT), None);
    assert_eq!(tracker.modifiers(SUPER), None);
    assert_eq!(tracker.modifiers(0), Some(Input::ModifiersReleased));
    assert_eq!(tracker.modifiers(0), None, "release reports once");
}

#[test]
fn focus_without_modifiers_reports_unheld_instead_of_pasting() {
    let mut tracker = ModifierTracker::default();
    tracker.enter();
    assert_eq!(tracker.modifiers(0), Some(Input::Unheld));
    assert_eq!(tracker.modifiers(0), None, "no paste for later zero masks");
    // Pressing and releasing a modifier in a sticky bezel is a plain release.
    assert_eq!(tracker.modifiers(SHIFT), None);
    assert_eq!(tracker.modifiers(0), Some(Input::ModifiersReleased));
}

#[test]
fn modifier_release_without_focus_is_ignored() {
    let mut tracker = ModifierTracker::default();
    assert_eq!(tracker.modifiers(0), None);
}
