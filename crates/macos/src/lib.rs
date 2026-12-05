//! macOS frontend policies for Flycut.
//!
//! The macOS APIs are isolated behind the target cfg so the clipboard policy
//! and modifier-release behavior can be exercised on Linux without a display.
#![deny(missing_docs)]

#[cfg(target_os = "macos")]
mod native;

#[cfg(target_os = "macos")]
pub use native::{
    check_permissions, current_modifier_flags, frontmost_application_identifier,
    prepare_application, pump_events, quicklook_thumbnail, CarbonHotKey, EscapeMonitor, KeyMonitor,
    MacHotKey, MacPlatform, MacStatusItem, ModifierReleaseMonitor, PasteboardItem,
    PasteboardWatcher, Permissions, StatusMenuAction,
};

/// Pasteboard types that mark a clipboard item as temporary or sensitive.
pub const EXCLUDED_PASTEBOARD_TYPES: [&str; 2] = [
    "org.nspasteboard.ConcealedType",
    "org.nspasteboard.TransientType",
];

/// Whether a clipboard offer may be recorded in history.
///
/// Empty offers and offers carrying either special NSPasteboard marker are
/// ignored, even when they also contain plain text.
#[must_use]
pub fn should_capture_text(types: &[&str], text: Option<&str>) -> bool {
    text.is_some_and(|text| !text.is_empty())
        && !types
            .iter()
            .any(|kind| EXCLUDED_PASTEBOARD_TYPES.contains(kind))
}

/// Select a supported image representation from NSPasteboard types and an allowlist.
#[must_use]
pub fn select_image_pasteboard_type(
    types: &[&str],
    allowed: &str,
) -> Option<(&'static str, &'static str)> {
    [("public.png", "image/png"), ("public.tiff", "image/tiff")]
        .into_iter()
        .find(|(pasteboard_type, mime)| {
            types.contains(pasteboard_type)
                && allowed
                    .split(',')
                    .any(|value| value.trim().eq_ignore_ascii_case(mime))
        })
}

/// Select the Adobe PDF pasteboard representation when present.
#[must_use]
pub fn select_pdf_pasteboard_type(types: &[&str]) -> Option<(&'static str, &'static str)> {
    types
        .contains(&"com.adobe.pdf")
        .then_some(("com.adobe.pdf", "application/pdf"))
}

/// macOS modifier flag mask used to decide whether a held hotkey was released.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModifierMask(u64);

impl ModifierMask {
    /// Create a mask from the flags reported by a macOS `flagsChanged` event.
    #[must_use]
    pub const fn from_flags(flags: u64) -> Self {
        Self(flags)
    }

    /// Whether all configured hotkey modifiers are currently released.
    #[must_use]
    pub const fn all_released(self, required_modifiers: u64) -> bool {
        self.0 & required_modifiers == 0
    }
}

/// macOS event flag used for Command in `flagsChanged` events.
pub const COMMAND_MODIFIER: u64 = 1 << 20;
/// macOS event flag used for Shift in `flagsChanged` events.
pub const SHIFT_MODIFIER: u64 = 1 << 17;
/// macOS event flag used for Control in `flagsChanged` events.
pub const CONTROL_MODIFIER: u64 = 1 << 18;
/// macOS event flag used for Option in `flagsChanged` events.
pub const OPTION_MODIFIER: u64 = 1 << 19;

/// Carbon modifier bits (`cmdKey`, `shiftKey`, `optionKey`, `controlKey`)
/// paired with the `NSEvent` flags that report the same modifier.
const CARBON_TO_EVENT_MODIFIERS: [(u32, u64); 4] = [
    (1 << 8, COMMAND_MODIFIER),
    (1 << 9, SHIFT_MODIFIER),
    (1 << 11, OPTION_MODIFIER),
    (1 << 12, CONTROL_MODIFIER),
];

/// macOS virtual key codes (`kVK_*` in Carbon's `Events.h`) the bezel handles.
pub mod key_code {
    /// `kVK_ANSI_V`: cycles like the hotkey's letter.
    pub const V: u16 = 9;
    /// `kVK_Return`.
    pub const RETURN: u16 = 36;
    /// `kVK_ANSI_KeypadEnter`.
    pub const KEYPAD_ENTER: u16 = 76;
    /// `kVK_Delete`, the Backspace key labelled Delete on Mac keyboards.
    pub const DELETE: u16 = 51;
    /// `kVK_ForwardDelete`.
    pub const FORWARD_DELETE: u16 = 117;
    /// `kVK_Escape`.
    pub const ESCAPE: u16 = 53;
    /// `kVK_Home`.
    pub const HOME: u16 = 115;
    /// `kVK_End`.
    pub const END: u16 = 119;
    /// `kVK_DownArrow`.
    pub const DOWN: u16 = 125;
    /// `kVK_UpArrow`.
    pub const UP: u16 = 126;
    /// `kVK_ANSI_J`.
    pub const J: u16 = 38;
    /// `kVK_ANSI_K`.
    pub const K: u16 = 40;
    /// `kVK_PageUp`.
    pub const PAGEUP: u16 = 116;
    /// `kVK_PageDown`.
    pub const PAGEDOWN: u16 = 121;
    /// `kVK_LeftArrow`.
    pub const LEFT: u16 = 123;
    /// `kVK_RightArrow`.
    pub const RIGHT: u16 = 124;
    /// `kVK_Tab`.
    pub const TAB: u16 = 48;
    /// `kVK_Space`.
    pub const SPACE: u16 = 49;
    /// `kVK_ANSI_A` through `kVK_ANSI_Z`, in alphabet order.
    pub const LETTERS: [u16; 26] = [
        0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16,
        6,
    ];
    /// `kVK_ANSI_1` through `kVK_ANSI_9` then `kVK_ANSI_0`, in position order.
    pub const DIGITS: [u16; 10] = [18, 19, 20, 21, 23, 22, 26, 28, 25, 29];
}

/// Translate a bezel key press into a core input, mirroring the Linux bezel.
///
/// `flags` are the `NSEvent` modifier flags of the key-down event. V and Down
/// step older, Shift+V and Up step newer, Home and End jump, digits 1-9 and 0
/// select positions 1-10, Delete and Forward Delete remove the selection,
/// Return and keypad Enter paste, and Escape cancels. Shift reverses V unless
/// the hotkey itself holds Shift, in which case repeated V taps keep cycling
/// older.
#[must_use]
pub fn input_for_key_code(
    key_code: u16,
    flags: u64,
    hotkey_holds_shift: bool,
) -> Option<flycut_core::bezel::Input> {
    input_for_key_code_with_bindings(
        key_code,
        flags,
        hotkey_holds_shift,
        &flycut_core::config::KeysConfig::default(),
    )
}

/// Translate native macOS key codes using the configured logical key bindings.
#[must_use]
pub fn input_for_key_code_with_bindings(
    key_code: u16,
    flags: u64,
    hotkey_holds_shift: bool,
    bindings: &flycut_core::config::KeysConfig,
) -> Option<flycut_core::bezel::Input> {
    use flycut_core::bezel::Input;
    let shift = flags & SHIFT_MODIFIER != 0;
    if let Some(number) = key_code::DIGITS.iter().position(|&digit| digit == key_code) {
        return (!shift || hotkey_holds_shift).then_some(Input::Number(number + 1));
    }
    if let Some(letter) = key_code::LETTERS.iter().position(|&code| code == key_code) {
        let name = char::from(b'A' + u8::try_from(letter).unwrap_or(0)).to_string();
        return flycut_core::key_bindings::KeyBindings::new(bindings).input(
            &name,
            shift,
            hotkey_holds_shift,
        );
    }
    let logical = match key_code {
        key_code::DOWN => "DOWN",
        key_code::LEFT => "LEFT",
        key_code::RIGHT => "RIGHT",
        key_code::TAB => "TAB",
        key_code::SPACE => "SPACE",
        key_code::UP => "UP",
        key_code::HOME => "HOME",
        key_code::END => "END",
        key_code::PAGEUP => "PAGEUP",
        key_code::PAGEDOWN => "PAGEDOWN",
        key_code::DELETE | key_code::FORWARD_DELETE => "DELETE",
        key_code::ESCAPE => "ESCAPE",
        key_code::RETURN | key_code::KEYPAD_ENTER => "ENTER",
        _ => return None,
    };
    flycut_core::key_bindings::KeyBindings::new(bindings).input(logical, shift, hotkey_holds_shift)
}

/// A bezel key named on the command line (`flycut-rs ctl key <name>`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NamedKey {
    /// A key-down event as the bezel's key monitor would receive it.
    Press {
        /// macOS virtual key code.
        key_code: u16,
        /// `NSEvent` modifier flags.
        flags: u64,
    },
    /// Every hotkey modifier released, as the `flagsChanged` monitors report it.
    ModifiersReleased,
}

impl std::str::FromStr for NamedKey {
    type Err = String;

    /// Parse names such as `v`, `shift+v`, `down`, `up`, `home`, `end`, `1`,
    /// `0`, `delete`, `return`, `escape` and `release`, case-insensitively.
    fn from_str(name: &str) -> Result<Self, Self::Err> {
        let lower = name.trim().to_ascii_lowercase();
        let (flags, key) = match lower.strip_prefix("shift+") {
            Some(key) => (SHIFT_MODIFIER, key),
            None => (0, lower.as_str()),
        };
        let key_code = match key {
            "release" if flags == 0 => return Ok(Self::ModifiersReleased),
            "down" => key_code::DOWN,
            "up" => key_code::UP,
            "left" => key_code::LEFT,
            "right" => key_code::RIGHT,
            "tab" => key_code::TAB,
            "space" => key_code::SPACE,
            letter if letter.len() == 1 && letter.as_bytes()[0].is_ascii_lowercase() => {
                key_code::LETTERS[usize::from(letter.as_bytes()[0] - b'a')]
            }
            "home" => key_code::HOME,
            "end" => key_code::END,
            "delete" | "backspace" => key_code::DELETE,
            "forward-delete" => key_code::FORWARD_DELETE,
            "return" => key_code::RETURN,
            "enter" => key_code::KEYPAD_ENTER,
            "escape" | "esc" => key_code::ESCAPE,
            digit => {
                let position = match digit.parse::<usize>() {
                    Ok(0) => 10,
                    Ok(position @ 1..=9) => position,
                    _ => return Err(format!("unknown key name {name:?}")),
                };
                key_code::DIGITS[position - 1]
            }
        };
        Ok(Self::Press { key_code, flags })
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn status_menu_labels(
    entries: &[flycut_core::history::Entry],
    display_num: usize,
    display_len: usize,
) -> Vec<String> {
    entries
        .iter()
        .take(display_num)
        .map(|entry| {
            let image_label = entry.image.as_ref().map(|image| {
                let format = image
                    .mime
                    .split(';')
                    .next()
                    .unwrap_or(&image.mime)
                    .strip_prefix("image/")
                    .unwrap_or(&image.mime)
                    .to_ascii_uppercase();
                format!("Image · {}×{} · {format}", image.width, image.height)
            });
            let label = image_label.as_deref().unwrap_or(&entry.text);
            let mut chars = label.chars();
            let prefix = chars.by_ref().take(display_len).collect::<String>();
            if chars.next().is_some() {
                format!("{prefix}…")
            } else {
                prefix
            }
        })
        .collect()
}

/// A parsed macOS global hotkey chord, using Carbon virtual key and modifier codes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HotKeyChord {
    /// Carbon virtual key code.
    pub key_code: u32,
    /// Carbon modifier mask.
    pub modifiers: u32,
}

impl HotKeyChord {
    /// `NSEvent` modifier flags that report this chord's modifiers held.
    #[must_use]
    pub fn event_modifier_flags(self) -> u64 {
        CARBON_TO_EVENT_MODIFIERS
            .iter()
            .filter(|(carbon, _)| self.modifiers & carbon != 0)
            .fold(0, |flags, (_, event)| flags | event)
    }

    /// Whether the chord holds Shift, so Shift must not reverse bezel cycling.
    #[must_use]
    pub const fn holds_shift(self) -> bool {
        self.modifiers & (1 << 9) != 0
    }
}

/// Parse a configured chord such as `CMD SHIFT V`.
pub fn parse_hotkey(value: &str) -> Result<HotKeyChord, &'static str> {
    let mut modifiers = 0;
    let mut key_code = None;
    for token in value.split_ascii_whitespace() {
        match token.to_ascii_uppercase().as_str() {
            "CMD" | "COMMAND" | "SUPER" => modifiers |= 1 << 8,
            "SHIFT" => modifiers |= 1 << 9,
            "ALT" | "OPTION" => modifiers |= 1 << 11,
            "CTRL" | "CONTROL" => modifiers |= 1 << 12,
            key if key_code.is_none() => key_code = carbon_key_code(key),
            _ => return Err("hotkey contains more than one key"),
        }
        if key_code.is_none()
            && !matches!(
                token.to_ascii_uppercase().as_str(),
                "CMD" | "COMMAND" | "SUPER" | "SHIFT" | "ALT" | "OPTION" | "CTRL" | "CONTROL"
            )
        {
            return Err("hotkey contains an unsupported key");
        }
    }
    let Some(key_code) = key_code else {
        return Err("hotkey must include a key");
    };
    if modifiers == 0 {
        return Err("hotkey must include at least one modifier");
    }
    Ok(HotKeyChord {
        key_code,
        modifiers,
    })
}

fn carbon_key_code(key: &str) -> Option<u32> {
    Some(match key.to_ascii_uppercase().as_str() {
        "A" => 0,
        "S" => 1,
        "D" => 2,
        "F" => 3,
        "H" => 4,
        "G" => 5,
        "Z" => 6,
        "X" => 7,
        "C" => 8,
        "V" => 9,
        "B" => 11,
        "Q" => 12,
        "W" => 13,
        "E" => 14,
        "R" => 15,
        "Y" => 16,
        "T" => 17,
        "O" => 31,
        "U" => 32,
        "I" => 34,
        "P" => 35,
        "L" => 37,
        "J" => 38,
        "K" => 40,
        "N" => 45,
        "M" => 46,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "6" => 22,
        "5" => 23,
        "=" => 24,
        "9" => 25,
        "7" => 26,
        "-" => 27,
        "8" => 28,
        "0" => 29,
        "RETURN" | "ENTER" => 36,
        "TAB" => 48,
        "SPACE" => 49,
        "BACKSPACE" | "DELETE" => 51,
        "ESC" | "ESCAPE" => 53,
        "F1" => 122,
        "F2" => 120,
        "F3" => 99,
        "F4" => 118,
        "F5" => 96,
        "F6" => 97,
        "F7" => 98,
        "F8" => 100,
        "F9" => 101,
        "F10" => 109,
        "F11" => 103,
        "F12" => 111,
        _ => return None,
    })
}

/// Translate `flagsChanged` state to the core's modifier-release event.
#[must_use]
pub const fn modifier_release_input(
    flags: u64,
    required_modifiers: u64,
) -> Option<flycut_core::bezel::Input> {
    if ModifierMask::from_flags(flags).all_released(required_modifiers) {
        Some(flycut_core::bezel::Input::ModifiersReleased)
    } else {
        None
    }
}

/// Bytes per pixel in a 32-bit CoreGraphics bitmap.
const BYTES_PER_PIXEL: usize = 4;

/// Premultiplied BGRA pixels laid out for a 32-bit little-endian CoreGraphics image.
///
/// This is CoreGraphics' native layout (`kCGImageAlphaPremultipliedFirst |
/// kCGBitmapByteOrder32Little`), so the window server composites it without
/// converting. Rows are tightly packed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BgraImage {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl BgraImage {
    /// Swizzle the shared renderer's premultiplied RGBA pixels into BGRA.
    ///
    /// Returns `None` for an empty image or when `rgba` is not exactly
    /// `width * height * 4` bytes, since CoreGraphics would read past the buffer.
    #[must_use]
    pub fn from_premultiplied_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Self> {
        let width = usize::try_from(width).ok()?;
        let height = usize::try_from(height).ok()?;
        let expected = width.checked_mul(height)?.checked_mul(BYTES_PER_PIXEL)?;
        if expected == 0 || rgba.len() != expected {
            return None;
        }
        let (pixels, _) = rgba.as_chunks::<BYTES_PER_PIXEL>();
        let pixels = pixels
            .iter()
            .flat_map(|&[red, green, blue, alpha]| [blue, green, red, alpha])
            .collect();
        Some(Self {
            width,
            height,
            pixels,
        })
    }

    /// Width in pixels.
    #[must_use]
    pub const fn width(&self) -> usize {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub const fn height(&self) -> usize {
        self.height
    }

    /// Row stride in bytes (`width * 4`; rows carry no padding).
    #[must_use]
    pub const fn bytes_per_row(&self) -> usize {
        self.width * BYTES_PER_PIXEL
    }

    /// Bits per colour component.
    #[must_use]
    pub const fn bits_per_component(&self) -> usize {
        8
    }

    /// Bits per pixel.
    #[must_use]
    pub const fn bits_per_pixel(&self) -> usize {
        BYTES_PER_PIXEL * 8
    }

    /// Premultiplied BGRA bytes, `height` rows of `bytes_per_row` each.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_menu_limits_entries_and_truncates_by_characters() {
        let mut history = flycut_core::history::History::new();
        history.capture("older".to_owned(), 1, 10, false);
        history.capture("newest🙂 text".to_owned(), 2, 10, false);

        assert_eq!(
            status_menu_labels(history.entries(), 1, 7),
            ["newest🙂…"],
            "menu labels should honor the entry count and Unicode character limit"
        );
        assert_eq!(
            status_menu_labels(history.entries(), 5, 40),
            ["newest🙂 text", "older"],
            "short entries should remain unchanged"
        );
    }

    #[test]
    fn image_history_entries_have_visible_status_menu_labels() {
        let mut history = flycut_core::history::History::new();
        history.capture_image(
            flycut_core::history::ImageEntry {
                hash: "image-hash".into(),
                mime: "image/png".into(),
                width: 640,
                height: 480,
                size_bytes: 12,
                thumbnail_png: Vec::new(),
            },
            1,
            10,
            10,
            true,
        );

        assert_eq!(
            status_menu_labels(history.entries(), 10, 40),
            ["Image · 640×480 · PNG"],
            "image entries must remain identifiable in macOS history"
        );
    }
}
