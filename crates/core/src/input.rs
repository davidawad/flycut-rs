//! Platform input adapter policy.
//!
//! Native glue hands raw reports to these adapters: macOS `flagsChanged`
//! modifier flags, Wayland `wl_keyboard` evdev codes, or X11 keycodes. The
//! adapters decide what each report means and emit normalized
//! [`KeyEvent`]s for a [`crate::modifiers::ModifierSession`]. Keeping the
//! policy here lets every platform's edge tracking, missed and reordered event
//! handling, and conflict detection be tested on any host. See
//! `docs/design/modifiers.md`.

use crate::api::FieldError;
use crate::config::Config;
use crate::modifiers::{Binding, Key, KeyEvent, ModKey, PhysicalKey, Side};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Field code: the desktop or compositor reserves a slot key.
pub const RESERVED_KEY: &str = "reserved_key";

/// Why an adapter dropped or adjusted a native report.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterNote {
    /// The report repeats the state already seen (no edge).
    Duplicate,
    /// The report is older than one already applied for the same key (reordered delivery).
    Stale,
    /// A press for a key already down: auto-repeat or a missed release. No toggle is guessed.
    Repeat,
    /// A release for a key the adapter never saw go down (missed press).
    MissedPress,
    /// A modifier snapshot showed a key up that the adapter still had down; a release was emitted.
    MissedRelease,
    /// A modifier snapshot showed a key down whose press was not observed; it is tracked without a toggle.
    UnobservedPress,
    /// The native code is not a key the session uses.
    Unmapped,
}

/// Normalized events produced from one native report, with notes for anything dropped or repaired.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Adapted {
    /// Events to feed to the session, in order.
    pub events: Vec<KeyEvent>,
    /// Notes describing dropped or synthesized transitions.
    pub notes: Vec<AdapterNote>,
}

impl Adapted {
    fn note(note: AdapterNote) -> Self {
        Self {
            events: Vec::new(),
            notes: vec![note],
        }
    }
}

/// Monotonic sequence shared by an adapter's events.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Sequence(u64);

impl Sequence {
    const fn next(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

// --- macOS ---------------------------------------------------------------

/// macOS `NSEvent` modifier flag bits, including the device-dependent
/// left/right bits from `IOLLEvent.h` that `flagsChanged` events carry.
pub mod mac {
    /// Device-independent Shift (`NSEventModifierFlagShift`).
    pub const SHIFT: u64 = 1 << 17;
    /// Device-independent Control.
    pub const CONTROL: u64 = 1 << 18;
    /// Device-independent Option.
    pub const OPTION: u64 = 1 << 19;
    /// Device-independent Command.
    pub const COMMAND: u64 = 1 << 20;
    /// `NX_DEVICELCTLKEYMASK`.
    pub const LEFT_CONTROL: u64 = 0x0000_0001;
    /// `NX_DEVICELSHIFTKEYMASK`.
    pub const LEFT_SHIFT: u64 = 0x0000_0002;
    /// `NX_DEVICERSHIFTKEYMASK`.
    pub const RIGHT_SHIFT: u64 = 0x0000_0004;
    /// `NX_DEVICELCMDKEYMASK`.
    pub const LEFT_COMMAND: u64 = 0x0000_0008;
    /// `NX_DEVICERCMDKEYMASK`.
    pub const RIGHT_COMMAND: u64 = 0x0000_0010;
    /// `NX_DEVICELALTKEYMASK`.
    pub const LEFT_OPTION: u64 = 0x0000_0020;
    /// `NX_DEVICERALTKEYMASK`.
    pub const RIGHT_OPTION: u64 = 0x0000_0040;
    /// `NX_DEVICERCTLKEYMASK`.
    pub const RIGHT_CONTROL: u64 = 0x0000_2000;
    /// `kVK_Escape`.
    pub const ESCAPE_KEY_CODE: u16 = 53;
}

const MAC_KEYS: [(ModKey, u64, u64, u64); 4] = [
    (ModKey::Shift, mac::SHIFT, mac::LEFT_SHIFT, mac::RIGHT_SHIFT),
    (
        ModKey::Ctrl,
        mac::CONTROL,
        mac::LEFT_CONTROL,
        mac::RIGHT_CONTROL,
    ),
    (
        ModKey::Alt,
        mac::OPTION,
        mac::LEFT_OPTION,
        mac::RIGHT_OPTION,
    ),
    (
        ModKey::Super,
        mac::COMMAND,
        mac::LEFT_COMMAND,
        mac::RIGHT_COMMAND,
    ),
];

/// Physical modifiers held according to macOS modifier flags.
///
/// The device-independent bit is authoritative: side bits without it (seen
/// from some synthetic events) do not count as held, and an independent bit
/// without side bits is reported with [`Side::Unknown`]. Caps Lock, Fn, and
/// other flags are ignored.
#[must_use]
pub fn mac_held_keys(flags: u64) -> Vec<PhysicalKey> {
    let mut held = Vec::new();
    for (key, independent, left, right) in MAC_KEYS {
        if flags & independent == 0 {
            continue;
        }
        let before = held.len();
        if flags & left != 0 {
            held.push(PhysicalKey {
                key,
                side: Side::Left,
            });
        }
        if flags & right != 0 {
            held.push(PhysicalKey {
                key,
                side: Side::Right,
            });
        }
        if held.len() == before {
            held.push(PhysicalKey::any(key));
        }
    }
    held
}

/// Turns macOS `flagsChanged` reports into [`KeyEvent::FlagsChanged`] edges.
///
/// Each report carries the full modifier state, so a missed report heals on
/// the next one; the session diffs held sets to find the release and press
/// edges. A report identical to the last one is a duplicate, and a report
/// timestamped before the last applied one arrived out of order and is dropped.
#[derive(Clone, Debug)]
pub struct MacFlagsAdapter {
    seq: Sequence,
    held: Vec<PhysicalKey>,
    last_ms: Option<u64>,
}

impl MacFlagsAdapter {
    /// Start from the modifier flags current when the session began.
    #[must_use]
    pub fn new(initial_flags: u64) -> Self {
        Self {
            seq: Sequence::default(),
            held: mac_held_keys(initial_flags),
            last_ms: None,
        }
    }

    /// Modifiers held at session start, for [`crate::modifiers::ModifierSession::start`].
    #[must_use]
    pub fn held(&self) -> &[PhysicalKey] {
        &self.held
    }

    /// A `flagsChanged` event with raw `NSEvent` flags and its timestamp in milliseconds.
    pub fn flags_changed(&mut self, flags: u64, timestamp_ms: u64) -> Adapted {
        if self.last_ms.is_some_and(|last| timestamp_ms < last) {
            return Adapted::note(AdapterNote::Stale);
        }
        let held = mac_held_keys(flags);
        if held == self.held {
            return Adapted::note(AdapterNote::Duplicate);
        }
        self.last_ms = Some(timestamp_ms);
        self.held.clone_from(&held);
        Adapted {
            events: vec![KeyEvent::FlagsChanged {
                seq: self.seq.next(),
                held,
            }],
            notes: Vec::new(),
        }
    }

    /// A key-down event; Escape cancels and other keys belong to bezel navigation.
    pub fn key_down(&mut self, key_code: u16, timestamp_ms: u64) -> Adapted {
        if self.last_ms.is_some_and(|last| timestamp_ms < last) {
            return Adapted::note(AdapterNote::Stale);
        }
        self.last_ms = Some(timestamp_ms);
        let key = if key_code == mac::ESCAPE_KEY_CODE {
            Key::Escape
        } else {
            Key::Other(format!("mac:{key_code}"))
        };
        Adapted {
            events: vec![KeyEvent::Pressed {
                seq: self.seq.next(),
                key,
            }],
            notes: Vec::new(),
        }
    }
}

// --- Wayland and X11 ------------------------------------------------------

/// Linux evdev key codes the adapters understand (`linux/input-event-codes.h`).
pub mod evdev {
    /// `KEY_ESC`.
    pub const ESC: u32 = 1;
    /// `KEY_LEFTCTRL`.
    pub const LEFT_CTRL: u32 = 29;
    /// `KEY_LEFTSHIFT`.
    pub const LEFT_SHIFT: u32 = 42;
    /// `KEY_RIGHTSHIFT`.
    pub const RIGHT_SHIFT: u32 = 54;
    /// `KEY_LEFTALT`.
    pub const LEFT_ALT: u32 = 56;
    /// `KEY_RIGHTCTRL`.
    pub const RIGHT_CTRL: u32 = 97;
    /// `KEY_RIGHTALT`.
    pub const RIGHT_ALT: u32 = 100;
    /// `KEY_LEFTMETA`.
    pub const LEFT_META: u32 = 125;
    /// `KEY_RIGHTMETA`.
    pub const RIGHT_META: u32 = 126;
    /// X11 keycodes on evdev-based servers are the evdev code plus this offset.
    pub const X11_OFFSET: u32 = 8;
}

/// Core modifier mask bits shared by XKB on Wayland (`mods_depressed`) and X11 event state.
pub mod mask {
    /// Shift.
    pub const SHIFT: u32 = 1 << 0;
    /// Control.
    pub const CONTROL: u32 = 1 << 2;
    /// Mod1 (Alt).
    pub const MOD1: u32 = 1 << 3;
    /// Mod4 (Super).
    pub const MOD4: u32 = 1 << 6;
}

/// Normalized key for an evdev code.
#[must_use]
pub fn evdev_key(code: u32) -> Key {
    let modifier = |key, side| Key::Modifier(PhysicalKey { key, side });
    match code {
        evdev::ESC => Key::Escape,
        evdev::LEFT_SHIFT => modifier(ModKey::Shift, Side::Left),
        evdev::RIGHT_SHIFT => modifier(ModKey::Shift, Side::Right),
        evdev::LEFT_CTRL => modifier(ModKey::Ctrl, Side::Left),
        evdev::RIGHT_CTRL => modifier(ModKey::Ctrl, Side::Right),
        evdev::LEFT_ALT => modifier(ModKey::Alt, Side::Left),
        evdev::RIGHT_ALT => modifier(ModKey::Alt, Side::Right),
        evdev::LEFT_META => modifier(ModKey::Super, Side::Left),
        evdev::RIGHT_META => modifier(ModKey::Super, Side::Right),
        other => Key::Other(format!("evdev:{other}")),
    }
}

/// Evdev code for an X11 keycode on an evdev-based server.
#[must_use]
pub const fn x11_to_evdev(keycode: u32) -> u32 {
    keycode.saturating_sub(evdev::X11_OFFSET)
}

/// Evdev codes held in an X11 `QueryKeymap` bitmap (bit `n` is keycode `n`).
#[must_use]
pub fn x11_keymap_keys(keymap: &[u8]) -> Vec<u32> {
    let mut keys = Vec::new();
    for (byte_index, byte) in (0u32..).zip(keymap) {
        for bit in 0..8 {
            let keycode = byte_index * 8 + bit;
            if byte & (1 << bit) != 0 && keycode >= evdev::X11_OFFSET {
                keys.push(x11_to_evdev(keycode));
            }
        }
    }
    keys
}

/// Logical modifiers present in a Wayland `mods_depressed` or X11 state mask.
#[must_use]
pub fn mask_modifiers(mask: u32) -> Vec<ModKey> {
    [
        (mask::SHIFT, ModKey::Shift),
        (mask::CONTROL, ModKey::Ctrl),
        (mask::MOD1, ModKey::Alt),
        (mask::MOD4, ModKey::Super),
    ]
    .into_iter()
    .filter(|(bit, _)| mask & bit != 0)
    .map(|(_, key)| key)
    .collect()
}

/// Whether wrapping millisecond time `time` is before `last`.
const fn before(time: u32, last: u32) -> bool {
    // Wayland and X11 timestamps wrap at 2^32 ms; compare by signed distance.
    time.wrapping_sub(last) > u32::MAX / 2
}

/// Depressed-key tracking for Wayland and X11 key press/release pairs.
///
/// Codes are evdev codes; X11 glue converts with [`x11_to_evdev`]. The adapter
/// keeps the set of keys down for the session and the last applied time per
/// key. A press for a key already down is dropped (auto-repeat or a missed
/// release); a report older than the last one applied to the same key is
/// stale. A modifier snapshot (`wl_keyboard.modifiers`, X11 event state) can
/// only confirm releases: it never synthesizes a press, so a missed press
/// never toggles a slot.
#[derive(Clone, Debug, Default)]
pub struct DepressedKeys {
    seq: Sequence,
    down: BTreeSet<u32>,
    last_ms: BTreeMap<u32, u32>,
}

impl DepressedKeys {
    /// Start with the keys reported down when the bezel gained focus
    /// (`wl_keyboard.enter` keys, X11 `QueryKeymap`).
    #[must_use]
    pub fn new(initial: &[u32]) -> Self {
        Self {
            seq: Sequence::default(),
            down: initial.iter().copied().collect(),
            last_ms: BTreeMap::new(),
        }
    }

    /// Modifiers down, for [`crate::modifiers::ModifierSession::start`].
    #[must_use]
    pub fn held(&self) -> Vec<PhysicalKey> {
        self.down
            .iter()
            .filter_map(|code| match evdev_key(*code) {
                Key::Modifier(key) => Some(key),
                Key::Escape | Key::Other(_) => None,
            })
            .collect()
    }

    /// A key press or release with its native time in milliseconds.
    pub fn key(&mut self, code: u32, pressed: bool, time_ms: u32) -> Adapted {
        if self
            .last_ms
            .get(&code)
            .is_some_and(|last| before(time_ms, *last))
        {
            return Adapted::note(AdapterNote::Stale);
        }
        let key = evdev_key(code);
        let mut notes = Vec::new();
        if pressed {
            if !self.down.insert(code) {
                return Adapted::note(AdapterNote::Repeat);
            }
        } else if !self.down.remove(&code) {
            // Forward anyway: the session decides whether the key was held
            // (chord keys are assumed held at session start).
            notes.push(AdapterNote::MissedPress);
        }
        self.last_ms.insert(code, time_ms);
        if matches!(key, Key::Other(_)) {
            notes.push(AdapterNote::Unmapped);
        }
        let seq = self.seq.next();
        let event = if pressed {
            KeyEvent::Pressed { seq, key }
        } else {
            KeyEvent::Released { seq, key }
        };
        Adapted {
            events: vec![event],
            notes,
        }
    }

    /// A modifier snapshot (`mods_depressed` or X11 state mask).
    ///
    /// Tracked modifier keys whose logical modifier is absent are released (a
    /// missed release). A logical modifier present with no tracked key is
    /// noted but not pressed: a snapshot is not an edge.
    pub fn modifiers(&mut self, depressed_mask: u32) -> Adapted {
        let present = mask_modifiers(depressed_mask);
        let mut adapted = Adapted::default();
        let gone: Vec<(u32, PhysicalKey)> = self
            .down
            .iter()
            .filter_map(|code| match evdev_key(*code) {
                Key::Modifier(key) if !present.contains(&key.key) => Some((*code, key)),
                _ => None,
            })
            .collect();
        for (code, key) in gone {
            self.down.remove(&code);
            adapted.notes.push(AdapterNote::MissedRelease);
            adapted.events.push(KeyEvent::Released {
                seq: self.seq.next(),
                key: Key::Modifier(key),
            });
        }
        let tracked: Vec<ModKey> = self.held().iter().map(|key| key.key).collect();
        if present.iter().any(|key| !tracked.contains(key)) {
            adapted.notes.push(AdapterNote::UnobservedPress);
        }
        adapted
    }
}

// --- Conflicts ---------------------------------------------------------------

/// A modifier key the desktop or compositor claims while the bezel is active.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReservedKey {
    /// Reserved key.
    pub binding: Binding,
    /// Who reserves it, for the diagnostic (for example `hyprland bind`).
    pub owner: String,
}

/// Slot bindings that a reserved key would also trigger.
///
/// A slot whose key the compositor reserves cannot be observed reliably, so
/// config validation reports it and live modifiers are unavailable for that
/// slot on the backend.
#[must_use]
pub fn reserved_conflicts(
    config: &Config,
    reserved: &[ReservedKey],
    distinguishes_sides: bool,
) -> Vec<FieldError> {
    let mut errors = Vec::new();
    for (index, slot) in config.modifiers.slots.iter().enumerate() {
        let Some(binding) = Binding::parse(&slot.key) else {
            continue;
        };
        for reserved in reserved {
            let same_key = binding.key == reserved.binding.key;
            let sides_overlap = match (binding.side, reserved.binding.side) {
                (Some(a), Some(b)) => a == b || !distinguishes_sides,
                _ => true,
            };
            if same_key && sides_overlap {
                errors.push(FieldError {
                    path: format!("modifiers.slots[{index}].key"),
                    code: RESERVED_KEY.to_owned(),
                    message: format!(
                        "`{}` on slot `{}` is reserved by {} on this backend; bind the slot to another modifier",
                        binding.name(),
                        slot.id,
                        reserved.owner
                    ),
                });
            }
        }
    }
    errors
}
