use flycut_core::bezel::Input;
use flycut_macos::{
    modifier_release_input, parse_hotkey, select_image_pasteboard_type, select_pdf_pasteboard_type,
    should_capture_text, BgraImage, COMMAND_MODIFIER, SHIFT_MODIFIER,
};

#[test]
fn clipboard_capture_skips_concealed_and_transient_items() {
    assert!(!should_capture_text(
        &["public.utf8-plain-text", "org.nspasteboard.ConcealedType"],
        Some("password"),
    ));
    assert!(!should_capture_text(
        &["public.utf8-plain-text", "org.nspasteboard.TransientType"],
        Some("temporary"),
    ));
    assert!(should_capture_text(
        &["public.utf8-plain-text"],
        Some("ordinary text")
    ));
    assert!(!should_capture_text(&["public.utf8-plain-text"], Some("")));
    assert!(!should_capture_text(&["public.png"], None));
}

#[test]
fn image_offer_selects_allowed_png_then_tiff() {
    let types = ["public.tiff", "public.png"];
    assert_eq!(
        select_image_pasteboard_type(&types, "image/tiff,image/png"),
        Some(("public.png", "image/png"))
    );
    assert_eq!(
        select_image_pasteboard_type(&types, "image/tiff"),
        Some(("public.tiff", "image/tiff"))
    );
    assert_eq!(select_image_pasteboard_type(&types, "image/jpeg"), None);
}

#[test]
fn pdf_offer_selects_adobe_pdf_pasteboard_type() {
    assert_eq!(
        select_pdf_pasteboard_type(&["com.adobe.pdf"]),
        Some(("com.adobe.pdf", "application/pdf"))
    );
    assert_eq!(select_pdf_pasteboard_type(&["public.file-url"]), None);
}

#[test]
fn modifier_release_waits_until_all_required_modifiers_are_up() {
    let required = COMMAND_MODIFIER | SHIFT_MODIFIER;
    assert_eq!(modifier_release_input(required, required), None);
    assert_eq!(modifier_release_input(COMMAND_MODIFIER, required), None);
    assert_eq!(
        modifier_release_input(0, required),
        Some(Input::ModifiersReleased),
    );
}

#[test]
fn zero_modifier_hotkey_releases_immediately() {
    assert_eq!(modifier_release_input(0, 0), Some(Input::ModifiersReleased),);
}

#[test]
fn configured_hotkey_parses_to_carbon_key_and_modifier_codes() {
    let chord = parse_hotkey("CMD SHIFT V").expect("default hotkey should parse");
    assert_eq!(chord.key_code, 9);
    assert_eq!(chord.modifiers, (1 << 8) | (1 << 9));
    assert!(parse_hotkey("V").is_err());
    assert!(parse_hotkey("CMD V C").is_err());
}

#[test]
fn bezel_pixels_swizzle_premultiplied_rgba_to_bgra() {
    let rgba = [
        10, 20, 30, 255, // opaque pixel
        5, 6, 7, 128, // premultiplied half-alpha pixel
    ];
    let image = BgraImage::from_premultiplied_rgba(2, 1, &rgba).expect("2x1 RGBA is valid");

    assert_eq!(image.pixels(), [30, 20, 10, 255, 7, 6, 5, 128]);
    assert_eq!((image.width(), image.height()), (2, 1));
    assert_eq!(image.bytes_per_row(), 8, "rows are tightly packed");
    assert_eq!(image.bits_per_component(), 8);
    assert_eq!(image.bits_per_pixel(), 32);
    assert_eq!(
        image.pixels().len(),
        image.height() * image.bytes_per_row(),
        "CoreGraphics reads height * bytes_per_row bytes"
    );
}

#[test]
fn bezel_pixels_reject_sizes_coregraphics_would_overread() {
    assert_eq!(BgraImage::from_premultiplied_rgba(0, 1, &[]), None);
    assert_eq!(BgraImage::from_premultiplied_rgba(2, 2, &[0; 12]), None);
    assert_eq!(BgraImage::from_premultiplied_rgba(1, 1, &[0; 5]), None);
}

#[test]
fn bezel_keys_map_like_the_linux_bezel() {
    use flycut_macos::{input_for_key_code, key_code};
    let cases = [
        (key_code::V, 0, Some(Input::Older)),
        (key_code::V, SHIFT_MODIFIER, Some(Input::Newer)),
        (key_code::DOWN, 0, Some(Input::Older)),
        (key_code::UP, 0, Some(Input::Newer)),
        (key_code::HOME, 0, Some(Input::Home)),
        (key_code::END, 0, Some(Input::End)),
        (key_code::DELETE, 0, Some(Input::Delete)),
        (key_code::FORWARD_DELETE, 0, Some(Input::Delete)),
        (key_code::RETURN, 0, Some(Input::Commit)),
        (key_code::KEYPAD_ENTER, 0, Some(Input::Commit)),
        (key_code::ESCAPE, 0, Some(Input::Cancel)),
        (18, 0, Some(Input::Number(1))),
        (25, 0, Some(Input::Number(9))),
        (29, 0, Some(Input::Number(10))),
        (18, SHIFT_MODIFIER, None),
        // kVK_ANSI_A is not a bezel key.
        (0, 0, None),
    ];
    for (code, flags, want) in cases {
        assert_eq!(
            input_for_key_code(code, flags, false),
            want,
            "key code {code} with flags {flags:#x}"
        );
    }
}

#[test]
fn bezel_keys_ignore_held_modifiers_except_shift() {
    use flycut_macos::{input_for_key_code, key_code, CONTROL_MODIFIER, OPTION_MODIFIER};
    let chord = CONTROL_MODIFIER | OPTION_MODIFIER | COMMAND_MODIFIER;
    assert_eq!(
        input_for_key_code(key_code::V, chord, false),
        Some(Input::Older),
        "V with the hotkey's modifiers still held keeps cycling older"
    );
    assert_eq!(
        input_for_key_code(key_code::RETURN, chord, false),
        Some(Input::Commit),
        "Return pastes while the hotkey's modifiers are held"
    );
}

#[test]
fn shift_in_the_hotkey_does_not_reverse_cycling() {
    use flycut_macos::{input_for_key_code, key_code};
    assert_eq!(
        input_for_key_code(key_code::V, COMMAND_MODIFIER | SHIFT_MODIFIER, true),
        Some(Input::Older),
        "CMD SHIFT V hotkey: V taps with Shift held cycle older"
    );
    assert_eq!(
        input_for_key_code(19, SHIFT_MODIFIER, true),
        Some(Input::Number(2)),
        "digits select while a Shift hotkey is held"
    );
}

#[test]
fn named_keys_drive_the_same_mapping() {
    use flycut_macos::{input_for_key_code, NamedKey};
    let cases = [
        ("v", Input::Older),
        ("SHIFT+V", Input::Newer),
        ("down", Input::Older),
        ("up", Input::Newer),
        ("home", Input::Home),
        ("end", Input::End),
        ("3", Input::Number(3)),
        ("0", Input::Number(10)),
        ("delete", Input::Delete),
        ("backspace", Input::Delete),
        ("forward-delete", Input::Delete),
        ("return", Input::Commit),
        ("enter", Input::Commit),
        ("escape", Input::Cancel),
        ("esc", Input::Cancel),
    ];
    for (name, want) in cases {
        let Ok(NamedKey::Press { key_code, flags }) = name.parse::<NamedKey>() else {
            panic!("{name:?} should name a key press");
        };
        assert_eq!(
            input_for_key_code(key_code, flags, false),
            Some(want),
            "ctl key {name}"
        );
    }
    assert_eq!(
        "release".parse::<NamedKey>(),
        Ok(NamedKey::ModifiersReleased),
        "release names the modifier release"
    );
    for name in ["", "f13", "shift+release", "11"] {
        assert!(name.parse::<NamedKey>().is_err(), "{name:?} is not a key");
    }
}

#[test]
fn hotkey_chord_reports_event_modifier_flags() {
    use flycut_macos::{CONTROL_MODIFIER, OPTION_MODIFIER};
    let chord = parse_hotkey("CTRL OPTION CMD V").expect("valid chord");
    assert_eq!(
        chord.event_modifier_flags(),
        CONTROL_MODIFIER | OPTION_MODIFIER | COMMAND_MODIFIER,
        "Carbon modifiers map to NSEvent flags"
    );
    assert!(!chord.holds_shift(), "CTRL OPTION CMD V holds no Shift");
    let shifted = parse_hotkey("CMD SHIFT V").expect("valid chord");
    assert_eq!(
        shifted.event_modifier_flags(),
        COMMAND_MODIFIER | SHIFT_MODIFIER,
        "CMD SHIFT V flags"
    );
    assert!(shifted.holds_shift(), "CMD SHIFT V holds Shift");
}

#[test]
fn default_bindings_cover_flycut_arrows_and_vim_keys() {
    use flycut_macos::{input_for_key_code_with_bindings, key_code};
    let keys = flycut_core::config::KeysConfig::default();
    let held = COMMAND_MODIFIER | SHIFT_MODIFIER;
    for (code, expected) in [
        (key_code::RIGHT, Input::Older),
        (key_code::DOWN, Input::Older),
        (key_code::LEFT, Input::Newer),
        (key_code::UP, Input::Newer),
        (key_code::LETTERS[9], Input::Older),
        (key_code::LETTERS[10], Input::Newer),
    ] {
        assert_eq!(
            input_for_key_code_with_bindings(code, held, true, &keys),
            Some(expected),
            "key code {code}"
        );
    }
}
