use flycut_core::bezel::Input;
use flycut_core::config::Config;
use flycut_windows::{
    accepts_clipboard_formats, input_for_key, input_for_key_with_bindings, modifiers_released,
    parse_hotkey, select_image_mime, HotkeyModifiers,
};

#[test]
fn clipboard_sensitive_formats_are_respected() {
    assert!(accepts_clipboard_formats(false, None));
    assert!(accepts_clipboard_formats(false, Some(true)));
    assert!(!accepts_clipboard_formats(true, Some(true)));
    assert!(!accepts_clipboard_formats(false, Some(false)));
    assert!(!accepts_clipboard_formats(true, Some(false)));
}

#[test]
fn image_offer_selects_png_then_cf_dib_and_honors_allowlist() {
    assert_eq!(
        select_image_mime(true, true, "image/png,image/bmp"),
        Some("image/png")
    );
    assert_eq!(
        select_image_mime(false, true, "image/bmp"),
        Some("image/bmp")
    );
    assert_eq!(select_image_mime(false, true, "image/png"), None);
}

#[test]
fn hotkey_parser_requires_one_supported_key_and_unique_modifiers() {
    assert_eq!(Config::default().hotkey.windows, "CTRL SHIFT V");
    let hotkey = parse_hotkey("CTRL SHIFT V").expect("default Windows hotkey parses");
    assert!(hotkey.modifiers.contains(HotkeyModifiers::CONTROL));
    assert!(hotkey.modifiers.contains(HotkeyModifiers::SHIFT));
    assert_eq!(hotkey.virtual_key, u32::from(b'V'));
    assert!(parse_hotkey("CTRL CTRL V").is_none());
    assert!(parse_hotkey("CTRL F1").is_none());
    assert!(parse_hotkey("CTRL V X").is_none());
}

#[test]
fn keyboard_policy_maps_navigation_and_modifier_release() {
    assert_eq!(input_for_key(0x4A, false), Some(Input::Older));
    assert_eq!(input_for_key(0x4B, true), Some(Input::Newer));
    assert_eq!(input_for_key(0x30, false), Some(Input::Number(10)));
    assert_eq!(input_for_key(0x35, false), Some(Input::Number(5)));
    assert_eq!(modifiers_released(0), Some(Input::ModifiersReleased));
    assert_eq!(modifiers_released(1), None);
}

#[test]
fn configured_keys_drive_windows_navigation() {
    let mut keys = Config::default().ui.keys;
    keys.older = "LEFT".into();
    keys.page_newer = "PAGEUP".into();
    assert_eq!(
        input_for_key_with_bindings(0x25, false, false, &keys),
        Some(Input::Older)
    );
    assert_eq!(
        input_for_key_with_bindings(0x21, false, false, &keys),
        Some(Input::PageNewer)
    );
}
