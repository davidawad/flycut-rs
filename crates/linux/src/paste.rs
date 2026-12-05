//! Configured paste chord parsing and virtual-keyboard request sequencing.
//!
//! The keymap uploaded to `zwp_virtual_keyboard_v1` is generated from a small
//! embedded US key table, so no C keyboard library is linked. Key codes are
//! Linux `input-event-codes.h` constants, which are ABI-stable.

use std::{
    fmt,
    io::Write,
    sync::LazyLock,
    thread,
    time::{Duration, Instant},
};

use wayland_client::{
    globals::{registry_queue_init, GlobalListContents},
    protocol::{
        wl_keyboard::KeymapFormat,
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
    },
    Connection, Dispatch, EventQueue, QueueHandle,
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::{self, ZwpVirtualKeyboardManagerV1},
    zwp_virtual_keyboard_v1::{self, ZwpVirtualKeyboardV1},
};

/// XKB keycodes are evdev keycodes plus this offset.
const KEYCODE_OFFSET: u32 = 8;

/// One physical key of the embedded US keymap.
struct Key {
    /// XKB key name, as in xkeyboard-config's `evdev` keycodes.
    xkb_name: &'static str,
    /// Linux evdev keycode (`KEY_*` in `input-event-codes.h`).
    evdev: u32,
    /// Level 1 and optional level 2 keysym names.
    keysyms: &'static [&'static str],
    /// Upper-case chord names besides the XKB name.
    aliases: &'static [&'static str],
}

const fn key(
    xkb_name: &'static str,
    evdev: u32,
    keysyms: &'static [&'static str],
    aliases: &'static [&'static str],
) -> Key {
    Key {
        xkb_name,
        evdev,
        keysyms,
        aliases,
    }
}

/// Every key a chord can name, plus the modifier keys.
#[rustfmt::skip]
const KEYS: &[Key] = &[
    key("ESC", 1, &["Escape"], &["ESCAPE"]),
    key("AE01", 2, &["1", "exclam"], &["1"]),
    key("AE02", 3, &["2", "at"], &["2"]),
    key("AE03", 4, &["3", "numbersign"], &["3"]),
    key("AE04", 5, &["4", "dollar"], &["4"]),
    key("AE05", 6, &["5", "percent"], &["5"]),
    key("AE06", 7, &["6", "asciicircum"], &["6"]),
    key("AE07", 8, &["7", "ampersand"], &["7"]),
    key("AE08", 9, &["8", "asterisk"], &["8"]),
    key("AE09", 10, &["9", "parenleft"], &["9"]),
    key("AE10", 11, &["0", "parenright"], &["0"]),
    key("AE11", 12, &["minus", "underscore"], &["MINUS", "-"]),
    key("AE12", 13, &["equal", "plus"], &["EQUAL", "="]),
    key("BKSP", 14, &["BackSpace"], &["BACKSPACE"]),
    key("TAB", 15, &["Tab"], &[]),
    key("AD01", 16, &["q", "Q"], &["Q"]),
    key("AD02", 17, &["w", "W"], &["W"]),
    key("AD03", 18, &["e", "E"], &["E"]),
    key("AD04", 19, &["r", "R"], &["R"]),
    key("AD05", 20, &["t", "T"], &["T"]),
    key("AD06", 21, &["y", "Y"], &["Y"]),
    key("AD07", 22, &["u", "U"], &["U"]),
    key("AD08", 23, &["i", "I"], &["I"]),
    key("AD09", 24, &["o", "O"], &["O"]),
    key("AD10", 25, &["p", "P"], &["P"]),
    key("AD11", 26, &["bracketleft", "braceleft"], &["BRACKETLEFT", "["]),
    key("AD12", 27, &["bracketright", "braceright"], &["BRACKETRIGHT", "]"]),
    key("RTRN", 28, &["Return"], &["RETURN", "ENTER"]),
    key("LCTL", 29, &["Control_L"], &[]),
    key("AC01", 30, &["a", "A"], &["A"]),
    key("AC02", 31, &["s", "S"], &["S"]),
    key("AC03", 32, &["d", "D"], &["D"]),
    key("AC04", 33, &["f", "F"], &["F"]),
    key("AC05", 34, &["g", "G"], &["G"]),
    key("AC06", 35, &["h", "H"], &["H"]),
    key("AC07", 36, &["j", "J"], &["J"]),
    key("AC08", 37, &["k", "K"], &["K"]),
    key("AC09", 38, &["l", "L"], &["L"]),
    key("AC10", 39, &["semicolon", "colon"], &["SEMICOLON", ";"]),
    key("AC11", 40, &["apostrophe", "quotedbl"], &["APOSTROPHE", "'"]),
    key("TLDE", 41, &["grave", "asciitilde"], &["GRAVE", "`"]),
    key("LFSH", 42, &["Shift_L"], &[]),
    key("BKSL", 43, &["backslash", "bar"], &["BACKSLASH", "\\"]),
    key("AB01", 44, &["z", "Z"], &["Z"]),
    key("AB02", 45, &["x", "X"], &["X"]),
    key("AB03", 46, &["c", "C"], &["C"]),
    key("AB04", 47, &["v", "V"], &["V"]),
    key("AB05", 48, &["b", "B"], &["B"]),
    key("AB06", 49, &["n", "N"], &["N"]),
    key("AB07", 50, &["m", "M"], &["M"]),
    key("AB08", 51, &["comma", "less"], &["COMMA", ","]),
    key("AB09", 52, &["period", "greater"], &["PERIOD", "DOT", "."]),
    key("AB10", 53, &["slash", "question"], &["SLASH", "/"]),
    key("RTSH", 54, &["Shift_R"], &[]),
    key("LALT", 56, &["Alt_L"], &[]),
    key("SPCE", 57, &["space"], &["SPACE"]),
    key("CAPS", 58, &["Caps_Lock"], &["CAPSLOCK"]),
    key("FK01", 59, &["F1"], &["F1"]),
    key("FK02", 60, &["F2"], &["F2"]),
    key("FK03", 61, &["F3"], &["F3"]),
    key("FK04", 62, &["F4"], &["F4"]),
    key("FK05", 63, &["F5"], &["F5"]),
    key("FK06", 64, &["F6"], &["F6"]),
    key("FK07", 65, &["F7"], &["F7"]),
    key("FK08", 66, &["F8"], &["F8"]),
    key("FK09", 67, &["F9"], &["F9"]),
    key("FK10", 68, &["F10"], &["F10"]),
    key("FK11", 87, &["F11"], &["F11"]),
    key("FK12", 88, &["F12"], &["F12"]),
    key("RCTL", 97, &["Control_R"], &[]),
    key("RALT", 100, &["Alt_R"], &[]),
    key("HOME", 102, &["Home"], &[]),
    key("UP", 103, &["Up"], &[]),
    key("PGUP", 104, &["Prior"], &["PAGEUP", "PRIOR"]),
    key("LEFT", 105, &["Left"], &[]),
    key("RGHT", 106, &["Right"], &["RIGHT"]),
    key("END", 107, &["End"], &[]),
    key("DOWN", 108, &["Down"], &[]),
    key("PGDN", 109, &["Next"], &["PAGEDOWN", "NEXT"]),
    key("INS", 110, &["Insert"], &["INSERT"]),
    key("DELE", 111, &["Delete"], &["DELETE", "DEL"]),
    key("LWIN", 125, &["Super_L"], &[]),
    key("RWIN", 126, &["Super_R"], &[]),
];

/// Modifier-map lines binding the modifier keys to real XKB modifiers.
const MODIFIER_MAP: &str = "        modifier_map Shift { <LFSH>, <RTSH> };
        modifier_map Lock { <CAPS> };
        modifier_map Control { <LCTL>, <RCTL> };
        modifier_map Mod1 { <LALT>, <RALT> };
        modifier_map Mod4 { <LWIN>, <RWIN> };
";

const TYPES_AND_COMPAT: &str = r#"    xkb_types "flycut" {
        type "ONE_LEVEL" {
            modifiers = none;
            level_name[Level1] = "Any";
        };
        type "TWO_LEVEL" {
            modifiers = Shift;
            map[Shift] = Level2;
            level_name[Level1] = "Base";
            level_name[Level2] = "Shift";
        };
        type "ALPHABETIC" {
            modifiers = Shift + Lock;
            map[Shift] = Level2;
            map[Lock] = Level2;
            level_name[Level1] = "Base";
            level_name[Level2] = "Caps";
        };
    };
    xkb_compatibility "flycut" {
        interpret Caps_Lock {
            action = LockMods(modifiers = Lock);
        };
        interpret Any + AnyOf(all) {
            action = SetMods(modifiers = modMapMods, clearLocks);
        };
    };
"#;

/// XKB text-v1 keymap generated once from [`KEYS`].
static KEYMAP: LazyLock<String> = LazyLock::new(|| {
    let keycodes: String = KEYS
        .iter()
        .map(|key| {
            format!(
                "        <{}> = {};\n",
                key.xkb_name,
                key.evdev + KEYCODE_OFFSET
            )
        })
        .collect();
    let symbols: String = KEYS
        .iter()
        .map(|key| {
            format!(
                "        key <{}> {{ [ {} ] }};\n",
                key.xkb_name,
                key.keysyms.join(", ")
            )
        })
        .collect();
    format!(
        "xkb_keymap {{\n    xkb_keycodes \"flycut\" {{\n        minimum = 8;\n        maximum = 255;\n{keycodes}    }};\n{TYPES_AND_COMPAT}    xkb_symbols \"flycut\" {{\n        name[Group1] = \"English (US)\";\n{symbols}{MODIFIER_MAP}    }};\n}};\n"
    )
});

/// A parsed chord with Linux evdev keycodes and Wayland modifier bits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Chord {
    /// XKB modifier mask: Shift=0, Lock=1, Control=2, Mod1=3, Mod4=6.
    pub modifiers: u32,
    /// Linux evdev keycode of the non-modifier key.
    pub keycode: u32,
}

/// Failure to parse a configured chord.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChordError {
    /// The chord has no key or more than one non-modifier key.
    InvalidShape,
    /// A token is not a supported modifier or XKB key name.
    UnknownToken,
    /// The chord repeats a modifier.
    DuplicateModifier,
}

/// Operations required from a `zwp_virtual_keyboard_v1` adapter.
///
/// Implementations map these calls directly to `keymap`, `modifiers`, and
/// `key` requests on the virtual keyboard proxy.
pub trait VirtualKeyboardSink {
    /// Upload an XKB text-v1 keymap before key events are sent.
    fn keymap(&mut self, keymap: &str);
    /// Set depressed modifiers; latch, lock, and group are always zero here.
    fn modifiers(&mut self, depressed: u32);
    /// Send an evdev key event, with state `1` for press and `0` for release.
    fn key(&mut self, keycode: u32, state: u32);
}

/// Parse modifier names and one key name into an evdev chord, returning the
/// XKB keymap text the chord's keycode refers to.
///
/// Key names are case-insensitive and may be an XKB key name (`AB04`, `INS`,
/// optionally written `<AB04>`) or an alias such as `V`, `INSERT`, `ENTER`,
/// `F5` or `PAGEUP`. Modifier aliases include `CTRL`/`CONTROL`, `ALT`/`META1`,
/// and `SUPER`/`META`/`LOGO`/`META4`.
pub fn parse_chord(chord: &str) -> Result<(Chord, &'static str), ChordError> {
    let mut modifiers = 0;
    let mut keycode = None;

    for token in chord.split(|character: char| character == '+' || character.is_whitespace()) {
        if token.is_empty() {
            continue;
        }
        if let Some(bit) = modifier_bit(token) {
            let mask = 1 << bit;
            if modifiers & mask != 0 {
                return Err(ChordError::DuplicateModifier);
            }
            modifiers |= mask;
            continue;
        }
        if keycode.is_some() {
            return Err(ChordError::InvalidShape);
        }
        keycode = Some(evdev_keycode(token).ok_or(ChordError::UnknownToken)?);
    }

    let keycode = keycode.ok_or(ChordError::InvalidShape)?;
    Ok((Chord { modifiers, keycode }, KEYMAP.as_str()))
}

/// Wait for focus to return after bezel dismissal, then emit the paste chord.
pub fn synthesize_after_unmap(
    sink: &mut impl VirtualKeyboardSink,
    chord: &str,
    settle_delay: Duration,
) -> Result<(), ChordError> {
    let (chord, keymap) = parse_chord(chord)?;
    thread::sleep(settle_delay);
    sink.keymap(keymap);
    sink.modifiers(chord.modifiers);
    sink.key(chord.keycode, 1);
    sink.key(chord.keycode, 0);
    sink.modifiers(0);
    Ok(())
}

/// Failure while creating or driving a Wayland virtual keyboard.
#[derive(Debug)]
pub struct VirtualKeyboardError(String);

impl fmt::Display for VirtualKeyboardError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for VirtualKeyboardError {}

/// A `zwp_virtual_keyboard_v1` on its own Wayland connection.
///
/// Every request is flushed immediately, so callers can interleave sleeps and
/// requests without dispatching. Key timestamps are milliseconds since creation.
pub struct WaylandKeyboard {
    connection: Connection,
    queue: EventQueue<KeyboardState>,
    keyboard: ZwpVirtualKeyboardV1,
    started: Instant,
}

impl fmt::Debug for WaylandKeyboard {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WaylandKeyboard")
            .finish_non_exhaustive()
    }
}

impl WaylandKeyboard {
    /// Connect to `WAYLAND_DISPLAY` and create a virtual keyboard on the first seat.
    ///
    /// # Errors
    /// Returns an error when the compositor has no seat or virtual-keyboard manager.
    pub fn connect() -> Result<Self, VirtualKeyboardError> {
        let connection = Connection::connect_to_env()
            .map_err(|error| VirtualKeyboardError(format!("connecting to Wayland: {error}")))?;
        let (globals, mut queue) = registry_queue_init::<KeyboardState>(&connection)
            .map_err(|error| VirtualKeyboardError(format!("reading Wayland globals: {error}")))?;
        let qh = queue.handle();
        let seat = globals
            .bind::<WlSeat, _, _>(&qh, 1..=1, ())
            .map_err(|error| VirtualKeyboardError(format!("binding Wayland seat: {error}")))?;
        let manager = globals
            .bind::<ZwpVirtualKeyboardManagerV1, _, _>(&qh, 1..=1, ())
            .map_err(|error| {
                VirtualKeyboardError(format!("binding virtual keyboard manager: {error}"))
            })?;
        let keyboard = manager.create_virtual_keyboard(&seat, &qh, ());
        queue
            .roundtrip(&mut KeyboardState)
            .map_err(|error| VirtualKeyboardError(format!("creating virtual keyboard: {error}")))?;
        Ok(Self {
            connection,
            queue,
            keyboard,
            started: Instant::now(),
        })
    }

    /// Upload an XKB keymap, returning an error instead of ignoring failures.
    ///
    /// # Errors
    /// Returns an error when the keymap file cannot be created or sent.
    pub fn try_keymap(&mut self, keymap: &str) -> Result<(), VirtualKeyboardError> {
        let fd = rustix::fs::memfd_create("flycut-keymap", rustix::fs::MemfdFlags::CLOEXEC)
            .map_err(|error| VirtualKeyboardError(format!("creating keymap file: {error}")))?;
        let mut file = std::fs::File::from(fd);
        file.write_all(keymap.as_bytes())
            .and_then(|()| file.write_all(&[0]))
            .map_err(|error| VirtualKeyboardError(format!("writing keymap: {error}")))?;
        let size = u32::try_from(keymap.len() + 1)
            .map_err(|_| VirtualKeyboardError("keymap is too large".into()))?;
        self.keyboard.keymap(
            KeymapFormat::XkbV1.into(),
            std::os::fd::AsFd::as_fd(&file),
            size,
        );
        // Hyprland applies a new virtual-keyboard keymap (and re-sends it to the
        // focused client) asynchronously; keys sent in the same burst are dropped.
        // A roundtrip makes the compositor finish with the keymap first.
        self.sync()
    }

    /// Flush and wait until the compositor has processed every request so far.
    fn sync(&mut self) -> Result<(), VirtualKeyboardError> {
        self.flush()?;
        self.queue
            .roundtrip(&mut KeyboardState)
            .map(|_| ())
            .map_err(|error| VirtualKeyboardError(format!("syncing virtual keyboard: {error}")))
    }

    fn flush(&self) -> Result<(), VirtualKeyboardError> {
        self.connection
            .flush()
            .map_err(|error| VirtualKeyboardError(format!("sending key events: {error}")))
    }

    fn timestamp(&self) -> u32 {
        u32::try_from(self.started.elapsed().as_millis() & u128::from(u32::MAX)).unwrap_or(0)
    }
}

impl VirtualKeyboardSink for WaylandKeyboard {
    fn keymap(&mut self, keymap: &str) {
        if let Err(error) = self.try_keymap(keymap) {
            tracing::warn!(%error, "virtual keyboard keymap failed");
        }
    }

    fn modifiers(&mut self, depressed: u32) {
        self.keyboard.modifiers(depressed, 0, 0, 0);
        if let Err(error) = self.sync() {
            tracing::warn!(%error, "virtual keyboard modifiers failed");
        }
    }

    fn key(&mut self, keycode: u32, state: u32) {
        self.keyboard.key(self.timestamp(), keycode, state);
        // One roundtrip per key event, as wtype does: the client sees the press
        // and the release in separate dispatches.
        if let Err(error) = self.sync() {
            tracing::warn!(%error, "virtual keyboard key failed");
        }
    }
}

impl Drop for WaylandKeyboard {
    /// Destroy the keyboard and wait for the compositor to process every request.
    ///
    /// A compositor that sees the socket hang up before it has read pending
    /// requests drops them (libwayland handles hangup first), so closing right
    /// after the chord would lose the paste. The roundtrip proves delivery.
    fn drop(&mut self) {
        self.keyboard.destroy();
        if let Err(error) = self.queue.roundtrip(&mut KeyboardState) {
            tracing::warn!(%error, "virtual keyboard did not drain before closing");
        }
    }
}

/// Dispatch state for [`WaylandKeyboard`]; none of its objects emit events it needs.
#[derive(Debug)]
pub struct KeyboardState;

impl Dispatch<WlRegistry, GlobalListContents> for KeyboardState {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for KeyboardState {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpVirtualKeyboardManagerV1, ()> for KeyboardState {
    fn event(
        _: &mut Self,
        _: &ZwpVirtualKeyboardManagerV1,
        _: zwp_virtual_keyboard_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpVirtualKeyboardV1, ()> for KeyboardState {
    fn event(
        _: &mut Self,
        _: &ZwpVirtualKeyboardV1,
        _: zwp_virtual_keyboard_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

fn modifier_bit(token: &str) -> Option<u32> {
    match token.to_ascii_uppercase().as_str() {
        "SHIFT" => Some(0),
        "CTRL" | "CONTROL" => Some(2),
        "ALT" | "META1" => Some(3),
        "SUPER" | "META" | "LOGO" | "META4" => Some(6),
        _ => None,
    }
}

fn evdev_keycode(token: &str) -> Option<u32> {
    let normalized = token.to_ascii_uppercase();
    let name = normalized
        .strip_prefix('<')
        .and_then(|inner| inner.strip_suffix('>'))
        .unwrap_or(&normalized);
    KEYS.iter()
        .find(|key| key.xkb_name == name || key.aliases.contains(&name))
        .map(|key| key.evdev)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Eq, PartialEq)]
    enum Request {
        Keymap(String),
        Modifiers(u32),
        Key(u32, u32),
    }

    #[derive(Default)]
    struct FakeSink(Vec<Request>);

    impl VirtualKeyboardSink for FakeSink {
        fn keymap(&mut self, keymap: &str) {
            self.0.push(Request::Keymap(keymap.to_owned()));
        }

        fn modifiers(&mut self, depressed: u32) {
            self.0.push(Request::Modifiers(depressed));
        }

        fn key(&mut self, keycode: u32, state: u32) {
            self.0.push(Request::Key(keycode, state));
        }
    }

    #[test]
    fn parses_ctrl_v_and_shift_insert() {
        let (ctrl_v, _) = parse_chord("CTRL+V").expect("valid Ctrl+V chord");
        assert_eq!(
            ctrl_v,
            Chord {
                modifiers: 1 << 2,
                keycode: 47
            }
        );
        let (shift_insert, _) = parse_chord("SHIFT Insert").expect("valid Shift+Insert chord");
        assert_eq!(
            shift_insert,
            Chord {
                modifiers: 1,
                keycode: 110
            }
        );
    }

    #[test]
    fn rejects_invalid_chords() {
        assert_eq!(parse_chord("CTRL"), Err(ChordError::InvalidShape));
        assert_eq!(
            parse_chord("CTRL CTRL V"),
            Err(ChordError::DuplicateModifier)
        );
        assert_eq!(parse_chord("CTRL V X"), Err(ChordError::InvalidShape));
        assert_eq!(
            parse_chord("CTRL NO_SUCH_KEY"),
            Err(ChordError::UnknownToken)
        );
    }

    #[test]
    fn emits_keymap_press_release_and_modifier_reset_in_protocol_order() {
        let mut sink = FakeSink::default();
        synthesize_after_unmap(&mut sink, "CTRL+V", Duration::ZERO)
            .expect("synthesize a valid chord");
        assert!(matches!(sink.0.first(), Some(Request::Keymap(map)) if map.contains("xkb_keymap")));
        assert_eq!(
            &sink.0[1..],
            &[
                Request::Modifiers(1 << 2),
                Request::Key(47, 1),
                Request::Key(47, 0),
                Request::Modifiers(0),
            ]
        );
    }
}
