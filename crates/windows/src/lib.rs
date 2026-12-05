//! Windows clipboard and bezel integration.
//!
//! Policy helpers are available on every host so clipboard filtering and
//! hotkey parsing can be tested without a Windows desktop. Native entry points
//! are compiled only for Windows.
#![deny(missing_docs)]

use flycut_core::bezel::Input;

/// Windows clipboard format whose presence opts content out of monitoring.
pub const EXCLUDE_FROM_MONITORING: &str = "ExcludeClipboardContentFromMonitorProcessing";
/// Windows clipboard format that marks content as unavailable for history.
pub const INCLUDE_IN_HISTORY: &str = "CanIncludeInClipboardHistory";

/// Whether a clipboard update may be copied into Flycut history.
///
/// Both opt-out formats are honored. `CanIncludeInClipboardHistory` is
/// represented as a boolean value, where zero forbids capture.
#[must_use]
pub fn accepts_clipboard_formats(exclude_present: bool, can_include: Option<bool>) -> bool {
    !exclude_present && can_include != Some(false)
}

/// Select PNG or CF_DIB capture based on available formats and the configured allowlist.
#[must_use]
pub fn select_image_mime(
    png_available: bool,
    dib_available: bool,
    allowed: &str,
) -> Option<&'static str> {
    [(png_available, "image/png"), (dib_available, "image/bmp")]
        .into_iter()
        .find_map(|(available, mime)| {
            (available
                && allowed
                    .split(',')
                    .any(|value| value.trim().eq_ignore_ascii_case(mime)))
            .then_some(mime)
        })
}

/// Parse a global hotkey string into Windows modifier flags and a virtual key.
///
/// Supported modifiers are CTRL, ALT, SHIFT and WIN; the key is one ASCII
/// letter or digit. Unsupported forms return `None` instead of silently
/// registering a different shortcut.
#[must_use]
pub fn parse_hotkey(specification: &str) -> Option<Hotkey> {
    let mut modifiers = HotkeyModifiers::empty();
    let mut key = None;
    for token in specification.split_whitespace() {
        match token.to_ascii_uppercase().as_str() {
            "CTRL" | "CONTROL" if !modifiers.contains(HotkeyModifiers::CONTROL) => {
                modifiers.insert(HotkeyModifiers::CONTROL);
            }
            "ALT" if !modifiers.contains(HotkeyModifiers::ALT) => {
                modifiers.insert(HotkeyModifiers::ALT);
            }
            "SHIFT" if !modifiers.contains(HotkeyModifiers::SHIFT) => {
                modifiers.insert(HotkeyModifiers::SHIFT);
            }
            "WIN" if !modifiers.contains(HotkeyModifiers::WIN) => {
                modifiers.insert(HotkeyModifiers::WIN);
            }
            value if key.is_none() && value.len() == 1 => {
                let byte = value.as_bytes()[0];
                if byte.is_ascii_alphanumeric() {
                    key = Some(u32::from(byte));
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(Hotkey {
        modifiers,
        virtual_key: key?,
    })
}

/// Modifier flags used by `RegisterHotKey`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HotkeyModifiers(u8);

impl HotkeyModifiers {
    /// Control modifier.
    pub const CONTROL: Self = Self(1);
    /// Alt modifier.
    pub const ALT: Self = Self(2);
    /// Shift modifier.
    pub const SHIFT: Self = Self(4);
    /// Windows key modifier.
    pub const WIN: Self = Self(8);

    /// Empty modifier set.
    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Whether all flags in `other` are present.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Insert modifier flags.
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// Modifier flags as Win32 `MOD_*` bits.
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0 as u32
    }
}

/// Parsed global hotkey.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Hotkey {
    /// Modifier flags.
    pub modifiers: HotkeyModifiers,
    /// ASCII virtual-key code.
    pub virtual_key: u32,
}

/// Map keyboard state to navigation inputs while the bezel is active.
#[must_use]
pub const fn input_for_key(virtual_key: u32, shift: bool) -> Option<Input> {
    match (virtual_key, shift) {
        (0x4A, false) | (0x4B, false) => Some(Input::Older), // J / K cycle keys
        (0x4A, true) | (0x4B, true) => Some(Input::Newer),
        (0x24, _) => Some(Input::Home),
        (0x23, _) => Some(Input::End),
        (0x2E, _) => Some(Input::Delete),
        (0x1B, _) => Some(Input::Cancel),
        (0x0D, _) => Some(Input::Commit),
        (0x30..=0x39, false) => Some(Input::Number(if virtual_key == 0x30 {
            10
        } else {
            (virtual_key - 0x30) as usize
        })),
        _ => None,
    }
}

/// Translate a Windows virtual key through configured logical bindings.
#[must_use]
pub fn input_for_key_with_bindings(
    virtual_key: u32,
    shift: bool,
    hotkey_holds_shift: bool,
    bindings: &flycut_core::config::KeysConfig,
) -> Option<Input> {
    if (0x30..=0x39).contains(&virtual_key) {
        return (!shift || hotkey_holds_shift).then_some(Input::Number(if virtual_key == 0x30 {
            10
        } else {
            (virtual_key - 0x30) as usize
        }));
    }
    let logical = match virtual_key {
        0x41..=0x5a => char::from_u32(virtual_key)?.to_string(),
        0x25 => "LEFT".into(),
        0x26 => "UP".into(),
        0x27 => "RIGHT".into(),
        0x28 => "DOWN".into(),
        0x24 => "HOME".into(),
        0x23 => "END".into(),
        0x21 => "PAGEUP".into(),
        0x22 => "PAGEDOWN".into(),
        0x2e => "DELETE".into(),
        0x08 => "BACKSPACE".into(),
        0x1b => "ESCAPE".into(),
        0x0d => "ENTER".into(),
        _ => return None,
    };
    flycut_core::key_bindings::KeyBindings::new(bindings).input(&logical, shift, hotkey_holds_shift)
}

/// Convert a low-level keyboard hook's remaining modifier mask to release.
#[must_use]
pub const fn modifiers_released(depressed_modifiers: u32) -> Option<Input> {
    if depressed_modifiers == 0 {
        Some(Input::ModifiersReleased)
    } else {
        None
    }
}

#[cfg(windows)]
mod native;

#[cfg(windows)]
pub use native::{
    ClipboardListener, ClipboardPayload, KeyboardHook, RegisteredHotkey, WindowsPlatform,
    WindowsTray, WindowsTrayAction,
};
