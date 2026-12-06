//! Wayland frontend thread: layer-shell bezel, keyboard and pointer input, and paste.
//!
//! The daemon owns history and the core bezel state machine. This thread maps
//! the bezel when asked, turns `wl_keyboard` and `wl_pointer` events into core
//! [`Input`]s for the daemon, applies live theme updates, and performs the
//! paste sequence: unmap, set the clipboard (and primary) selection, wait the
//! settle delay, synthesize the chord.
//!
//! Modifier release only pastes after the bezel has seen a modifier held. If
//! the bezel gains focus with nothing held (`ctl show` from a launcher or a
//! terminal), it reports [`Input::Unheld`] and the core applies `bezel.unheld`.

use std::{fmt, fs::File, io::Read, os::fd::OwnedFd, thread, time::Duration};

use flycut_core::{bezel::Input, config::Config, history::Entry};
use flycut_ui::{
    tokens::{self, ResolvedTheme},
    Theme,
};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::wlr_layer::{LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{
        wl_keyboard::{self, KeyState, KeymapFormat, WlKeyboard},
        wl_output::{self, WlOutput},
        wl_pointer::{self, ButtonState, WlPointer},
        wl_seat::{self, WlSeat},
        wl_surface::WlSurface,
    },
    Connection, QueueHandle, WEnum,
};

use crate::{
    bezel::{BezelLayout, BezelRenderer, BezelView, LayerBezel},
    clipboard::ClipboardHandle,
    paste::{synthesize_after_unmap, WaylandKeyboard},
    wayland_loop::{self, Mailbox},
    KeyReport,
};

/// XKB modifier index of Shift; it is index 0 in every XKB keymap.
const SHIFT_MASK: u32 = 1;

/// A request from the daemon to the frontend thread.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    /// Map the bezel, or redraw it, showing entry `selected`.
    Show {
        /// Newest-first history snapshot.
        entries: Vec<Entry>,
        /// Zero-based selected entry.
        selected: usize,
        /// Sticky mode (accent border, Enter and Esc hints).
        sticky: bool,
    },
    /// Unmap the bezel without pasting.
    Hide,
    /// Unmap, put `text` on the clipboard, wait, then synthesize `chord`.
    Paste {
        /// Text to paste.
        text: String,
        /// Paste chord such as `CTRL V`.
        chord: String,
        /// Delay between unmapping and the chord so focus can return.
        settle_delay: Duration,
        /// Also set the primary selection (`paste.set_primary`).
        primary: bool,
    },
    /// Unmap and synthesize the paste chord after another adapter owns the clipboard.
    PasteChord {
        /// Paste chord such as `CTRL V`.
        chord: String,
        /// Delay between unmapping and the chord so focus can return.
        settle_delay: Duration,
    },
    /// Replace the bezel theme and redraw if visible.
    Theme(Theme),
}

/// Handle used by the daemon to drive the frontend thread.
pub type FrontendHandle = Mailbox<Command>;

/// Failure to start the frontend.
#[derive(Debug)]
pub struct FrontendError(String);

impl fmt::Display for FrontendError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for FrontendError {}

/// Translate an evdev key press into a bezel input.
///
/// Shift reverses direction unless the configured hotkey itself holds Shift,
/// in which case repeated taps of the hotkey's letter keep cycling older.
#[must_use]
pub fn input_for_press(key: u32, depressed: u32, hotkey_holds_shift: bool) -> Option<Input> {
    input_for_press_with_return_key(key, depressed, hotkey_holds_shift, 28)
}

/// Translate an evdev key press using the active keymap's Return keycode.
#[must_use]
pub fn input_for_press_with_return_key(
    key: u32,
    depressed: u32,
    hotkey_holds_shift: bool,
    return_key: u32,
) -> Option<Input> {
    input_for_press_with_bindings(
        key,
        depressed,
        hotkey_holds_shift,
        return_key,
        &flycut_core::config::KeysConfig::default(),
    )
}

/// Translate an evdev key press using configured logical key bindings.
#[must_use]
pub fn input_for_press_with_bindings(
    key: u32,
    depressed: u32,
    hotkey_holds_shift: bool,
    return_key: u32,
    bindings: &flycut_core::config::KeysConfig,
) -> Option<Input> {
    let shift = depressed & SHIFT_MASK != 0;
    if key == return_key {
        return flycut_core::key_bindings::KeyBindings::new(bindings).input(
            "ENTER",
            shift,
            hotkey_holds_shift,
        );
    }
    // `input_for_key` keeps its legacy Return mapping for callers without a
    // compositor keymap. Suppress that mapping when the active map moved it.
    if key == 28 {
        return None;
    }
    crate::input_for_key_with_bindings(key, shift, hotkey_holds_shift, bindings)
}

/// Tracks whether modifiers were held while the bezel had keyboard focus.
///
/// `wl_keyboard.enter` is always followed by a `modifiers` event carrying the
/// state at focus time; that first event decides held versus unheld.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ModifierTracker {
    awaiting_first: bool,
    held: bool,
}

impl ModifierTracker {
    /// Keyboard focus entered the bezel.
    pub fn enter(&mut self) {
        *self = Self {
            awaiting_first: true,
            held: false,
        };
    }

    /// A `wl_keyboard.modifiers` event with the depressed mask.
    ///
    /// Returns [`Input::Unheld`] when focus arrived with nothing held, and
    /// [`Input::ModifiersReleased`] when held modifiers are all released.
    pub fn modifiers(&mut self, depressed: u32) -> Option<Input> {
        if std::mem::take(&mut self.awaiting_first) && depressed == 0 {
            return Some(Input::Unheld);
        }
        if depressed != 0 {
            self.held = true;
            return None;
        }
        if std::mem::take(&mut self.held) {
            crate::modifiers_released(depressed)
        } else {
            None
        }
    }
}

/// Maps the ordered events from `wl_keyboard` into bezel inputs.
///
/// Keeping the active Return keycode and modifier tracking together matters
/// because virtual keyboards can replace the keymap immediately before they
/// send focus, modifiers, and key events.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeyboardInputMapper {
    return_key: u32,
    depressed: u32,
    modifiers: ModifierTracker,
}

impl Default for KeyboardInputMapper {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyboardInputMapper {
    /// Create a mapper using the standard Linux evdev Return code.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            return_key: 28,
            depressed: 0,
            modifiers: ModifierTracker {
                awaiting_first: false,
                held: false,
            },
        }
    }

    /// Install a compositor keymap. Invalid maps retain the standard mapping.
    pub fn keymap(&mut self, keymap: &str) {
        self.return_key = return_key_from_keymap(keymap).unwrap_or(28);
    }

    /// Record keyboard focus entering the bezel.
    pub fn enter(&mut self) {
        self.modifiers.enter();
    }

    /// Update the depressed modifiers and return any resulting bezel input.
    pub fn modifiers(&mut self, depressed: u32) -> Option<Input> {
        self.depressed = depressed;
        self.modifiers.modifiers(depressed)
    }

    /// Translate a key event. Releases do not produce bezel inputs.
    #[must_use]
    pub fn key(&self, key: u32, pressed: bool, hotkey_holds_shift: bool) -> Option<Input> {
        pressed.then(|| {
            input_for_press_with_return_key(
                key,
                self.depressed,
                hotkey_holds_shift,
                self.return_key,
            )
        })?
    }

    /// Translate a key event with configured bindings.
    #[must_use]
    pub fn key_with_bindings(
        &self,
        key: u32,
        pressed: bool,
        hotkey_holds_shift: bool,
        bindings: &flycut_core::config::KeysConfig,
    ) -> Option<Input> {
        pressed.then(|| {
            input_for_press_with_bindings(
                key,
                self.depressed,
                hotkey_holds_shift,
                self.return_key,
                bindings,
            )
        })?
    }
}

/// Whether a hotkey string such as `SUPER SHIFT V` includes Shift.
#[must_use]
pub fn hotkey_holds_shift(hotkey: &str) -> bool {
    hotkey
        .split(|character: char| character == '+' || character.is_whitespace())
        .any(|token| token.eq_ignore_ascii_case("shift"))
}

/// Start the frontend on its own Wayland connection.
///
/// `on_input` runs on the frontend thread for each key, modifier release,
/// unheld focus, or click while the bezel is mapped.
///
/// # Errors
/// Returns an error when the compositor lacks layer-shell, shm, or a seat.
pub fn spawn(
    config: &Config,
    clipboard: ClipboardHandle,
    on_input: impl FnMut(Input) + Send + 'static,
) -> Result<FrontendHandle, FrontendError> {
    spawn_with_keys(config, clipboard, on_input, |_| {})
}

/// Start the frontend and also forward raw [`KeyReport`]s while the bezel is
/// mapped, for live modifier tracking.
///
/// # Errors
/// Returns an error when the compositor lacks layer-shell, shm, or a seat.
pub fn spawn_with_keys(
    config: &Config,
    clipboard: ClipboardHandle,
    on_input: impl FnMut(Input) + Send + 'static,
    on_key: impl FnMut(KeyReport) + Send + 'static,
) -> Result<FrontendHandle, FrontendError> {
    let (mailbox, inbox) = wayland_loop::mailbox()
        .map_err(|error| FrontendError(format!("creating frontend mailbox: {error}")))?;
    let config = config.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    thread::Builder::new()
        .name("flycut-frontend".into())
        .spawn(move || {
            let (mut queue, mut frontend) =
                match Frontend::connect(&config, clipboard, Box::new(on_input), Box::new(on_key)) {
                    Ok(started) => {
                        let _ = ready_tx.send(Ok(()));
                        started
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
            let qh = queue.handle();
            loop {
                for command in inbox.drain() {
                    frontend.handle(command, &qh);
                }
                if let Err(error) = wayland_loop::wait(&mut queue, &mut frontend, &inbox) {
                    tracing::warn!(%error, "frontend connection closed");
                    return;
                }
            }
        })
        .map_err(|error| FrontendError(format!("starting frontend thread: {error}")))?;
    ready_rx
        .recv()
        .map_err(|_| FrontendError("frontend thread exited during startup".into()))??;
    Ok(mailbox)
}

struct View {
    entries: Vec<Entry>,
    selected: usize,
    sticky: bool,
    /// Body height ratchet within one show.
    min_body_lines: usize,
}

struct Frontend {
    connection: Connection,
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: Option<SlotPool>,
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,
    pointer_at: (f64, f64),
    keyboard_input: KeyboardInputMapper,
    bezel: Option<LayerBezel>,
    size: Option<(u32, u32)>,
    scale: u32,
    layout: Option<BezelLayout>,
    view: Option<View>,
    theme: ResolvedTheme,
    renderer: BezelRenderer,
    config: Config,
    hotkey_holds_shift: bool,
    clipboard: ClipboardHandle,
    on_input: Box<dyn FnMut(Input) + Send>,
    on_key: Box<dyn FnMut(KeyReport) + Send>,
}

impl Frontend {
    fn connect(
        config: &Config,
        clipboard: ClipboardHandle,
        on_input: Box<dyn FnMut(Input) + Send>,
        on_key: Box<dyn FnMut(KeyReport) + Send>,
    ) -> Result<(wayland_client::EventQueue<Self>, Self), FrontendError> {
        let connection = Connection::connect_to_env()
            .map_err(|error| FrontendError(format!("connecting to Wayland: {error}")))?;
        let (globals, mut queue) = registry_queue_init::<Self>(&connection)
            .map_err(|error| FrontendError(format!("reading Wayland globals: {error}")))?;
        let qh = queue.handle();
        let compositor = CompositorState::bind(&globals, &qh)
            .map_err(|error| FrontendError(format!("binding wl_compositor: {error}")))?;
        let layer_shell = LayerShell::bind(&globals, &qh)
            .map_err(|error| FrontendError(format!("binding layer shell: {error}")))?;
        let shm = Shm::bind(&globals, &qh)
            .map_err(|error| FrontendError(format!("binding wl_shm: {error}")))?;
        globals
            .bind::<WlSeat, _, _>(&qh, 1..=7, SeatData)
            .map_err(|error| FrontendError(format!("binding Wayland seat: {error}")))?;
        let mut frontend = Self {
            connection: connection.clone(),
            registry: RegistryState::new(&globals),
            outputs: OutputState::new(&globals, &qh),
            compositor,
            layer_shell,
            shm,
            pool: None,
            keyboard: None,
            pointer: None,
            pointer_at: (0.0, 0.0),
            keyboard_input: KeyboardInputMapper::new(),
            bezel: None,
            size: None,
            scale: 1,
            layout: None,
            view: None,
            theme: tokens::resolve(&Theme::default(), config),
            renderer: BezelRenderer::new(),
            hotkey_holds_shift: hotkey_holds_shift(&config.hotkey.linux),
            config: config.clone(),
            clipboard,
            on_input,
            on_key,
        };
        queue
            .roundtrip(&mut frontend)
            .map_err(|error| FrontendError(format!("initializing frontend: {error}")))?;
        Ok((queue, frontend))
    }

    fn handle(&mut self, command: Command, qh: &QueueHandle<Self>) {
        match command {
            Command::Show {
                entries,
                selected,
                sticky,
            } => {
                let min_body_lines = self.view.as_ref().map_or(0, |view| view.min_body_lines);
                self.view = Some(View {
                    entries,
                    selected,
                    sticky,
                    min_body_lines,
                });
                if self.bezel.is_none() {
                    self.size = None;
                    let output = self.focused_output();
                    self.bezel = Some(LayerBezel::new(
                        &self.compositor,
                        &self.layer_shell,
                        qh,
                        output.as_ref(),
                    ));
                } else {
                    self.present();
                }
            }
            Command::Hide => self.hide(),
            Command::Paste {
                text,
                chord,
                settle_delay,
                primary,
            } => {
                self.hide();
                let _ = self.connection.flush();
                if let Err(error) = self.clipboard.set_selections(text, primary) {
                    tracing::warn!(%error, "setting clipboard selection failed");
                    return;
                }
                if let Err(error) = paste_chord(&chord, settle_delay) {
                    tracing::warn!(%error, "synthesizing paste chord failed");
                }
            }
            Command::PasteChord {
                chord,
                settle_delay,
            } => {
                self.hide();
                let _ = self.connection.flush();
                if let Err(error) = paste_chord(&chord, settle_delay) {
                    tracing::warn!(%error, "synthesizing paste chord failed");
                }
            }
            Command::Theme(theme) => {
                self.theme = tokens::resolve(&theme, &self.config);
                tracing::info!(
                    source = theme.source,
                    appearance = ?self.theme.appearance,
                    bg = %self.theme.bg.hex(),
                    fg = %self.theme.fg.hex(),
                    accent = %self.theme.accent.hex(),
                    alpha = self.theme.alpha,
                    "bezel theme resolved"
                );
                self.present();
            }
        }
    }

    fn hide(&mut self) {
        self.bezel = None;
        self.size = None;
        self.view = None;
        self.layout = None;
    }

    /// The output to map on: Hyprland's focused monitor, else the compositor's choice.
    fn focused_output(&self) -> Option<WlOutput> {
        let name = crate::hyprland_focused_monitor().ok()?;
        self.outputs.outputs().find(|output| {
            self.outputs
                .info(output)
                .and_then(|info| info.name)
                .is_some_and(|candidate| candidate == name)
        })
    }

    fn present(&mut self) {
        let (Some(bezel), Some(size), Some(view)) = (&self.bezel, self.size, &mut self.view) else {
            return;
        };
        let scale = self.scale.max(1);
        let bytes =
            usize::try_from(u64::from(size.0 * scale) * u64::from(size.1 * scale) * 4).unwrap_or(0);
        if self.pool.is_none() {
            match SlotPool::new(bytes.max(4), &self.shm) {
                Ok(pool) => self.pool = Some(pool),
                Err(error) => {
                    tracing::warn!(%error, "creating bezel buffer pool failed");
                    return;
                }
            }
        }
        let Some(pool) = self.pool.as_mut() else {
            return;
        };
        let bezel_view = BezelView {
            entries: &view.entries,
            selected: view.selected,
            sticky: view.sticky,
            min_body_lines: view.min_body_lines,
            wraparound: self.config.bezel.wraparound,
        };
        match bezel.present(
            pool,
            &mut self.renderer,
            size,
            scale,
            &bezel_view,
            &self.theme,
            &self.config,
        ) {
            Ok(layout) => {
                view.min_body_lines = layout.body_lines;
                self.layout = Some(layout);
            }
            Err(error) => tracing::warn!(%error, "rendering bezel failed"),
        }
    }

    fn input(&mut self, input: Input) {
        if self.bezel.is_some() {
            (self.on_input)(input);
        }
    }

    fn key_report(&mut self, report: KeyReport) {
        if self.bezel.is_some() {
            (self.on_key)(report);
        }
    }

    /// A click on the panel pastes; a click beside it closes.
    fn click(&mut self) {
        let Some(layout) = self.layout else {
            return;
        };
        let (x, y) = self.pointer_at;
        self.input(if layout.contains(x, y) {
            Input::Commit
        } else {
            Input::Cancel
        });
    }
}

fn paste_chord(chord: &str, settle_delay: Duration) -> Result<(), Box<dyn std::error::Error>> {
    let mut keyboard = WaylandKeyboard::connect()?;
    synthesize_after_unmap(&mut keyboard, chord, settle_delay)
        .map_err(|error| format!("invalid paste chord {chord:?}: {error:?}"))?;
    Ok(())
}

/// Seat user data; requests a keyboard once the seat advertises one.
struct SeatData;

impl Dispatch2<WlSeat, Frontend> for SeatData {
    fn event(
        &self,
        state: &mut Frontend,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &Connection,
        qh: &QueueHandle<Frontend>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            if capabilities.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, KeyboardData));
            }
            if capabilities.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, PointerData));
            }
        }
    }
}

/// Pointer user data; clicks close or commit a mapped bezel.
struct PointerData;

impl Dispatch2<WlPointer, Frontend> for PointerData {
    fn event(
        &self,
        state: &mut Frontend,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &Connection,
        _: &QueueHandle<Frontend>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            }
            | wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => state.pointer_at = (surface_x, surface_y),
            wl_pointer::Event::Button {
                state: WEnum::Value(ButtonState::Pressed),
                ..
            } => state.click(),
            _ => {}
        }
    }
}

/// Keyboard user data; evdev codes are translated without an XKB library.
struct KeyboardData;

impl Dispatch2<WlKeyboard, Frontend> for KeyboardData {
    fn event(
        &self,
        state: &mut Frontend,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &Connection,
        _: &QueueHandle<Frontend>,
    ) {
        match event {
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(key_state),
                time,
                ..
            } => {
                // Seat v10 compositor-side repeats are not edges.
                let pressed = match key_state {
                    KeyState::Pressed => true,
                    KeyState::Released => false,
                    _ => return,
                };
                state.key_report(KeyReport::Key {
                    code: key,
                    pressed,
                    time,
                });
                if !pressed {
                    return;
                }
                if let Some(input) = state.keyboard_input.key_with_bindings(
                    key,
                    true,
                    state.hotkey_holds_shift,
                    &state.config.ui.keys,
                ) {
                    state.input(input);
                }
            }
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(KeymapFormat::XkbV1),
                fd,
                size,
            } => {
                if let Some(keymap) = read_keymap(fd, size) {
                    state.keyboard_input.keymap(&keymap);
                }
            }
            wl_keyboard::Event::Keymap { fd, .. } => drop(fd),
            wl_keyboard::Event::Enter { keys, .. } => {
                state.keyboard_input.enter();
                state.key_report(KeyReport::Enter {
                    keys: enter_keys(&keys),
                });
            }
            wl_keyboard::Event::Leave { .. } => state.key_report(KeyReport::Lost {
                reason: "keyboard focus left the bezel",
            }),
            wl_keyboard::Event::Modifiers { mods_depressed, .. } => {
                state.key_report(KeyReport::Modifiers {
                    depressed: mods_depressed,
                });
                if let Some(input) = state.keyboard_input.modifiers(mods_depressed) {
                    state.input(input);
                }
            }
            _ => {}
        }
    }
}

/// Evdev codes from a `wl_keyboard.enter` keys array (native-endian `u32`s).
#[must_use]
pub fn enter_keys(keys: &[u8]) -> Vec<u32> {
    keys.as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| u32::from_ne_bytes(*bytes))
        .collect()
}

/// Read the evdev code assigned to XKB's Return key from a compositor keymap.
///
/// Wayland key events carry evdev codes, but that code can change when a
/// virtual keyboard installs a new keymap. The keymap fd is always consumed
/// here, including when its format or contents are unsupported.
fn read_keymap(fd: OwnedFd, size: u32) -> Option<String> {
    let mut text = String::new();
    File::from(fd)
        .take(u64::from(size))
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// Find the evdev keycode for the XKB key whose symbol is Return.
/// Find the evdev keycode assigned to Return in an XKB text-v1 keymap.
#[must_use]
pub fn return_key_from_keymap(keymap: &str) -> Option<u32> {
    let keycodes = keymap_section(keymap, "xkb_keycodes")?;
    let symbols = keymap_section(keymap, "xkb_symbols")?;
    let mut return_name = None;
    let mut lines = symbols.lines();
    while let Some(line) = lines.next() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("key <") else {
            continue;
        };
        let Some((name, body)) = rest.split_once('>') else {
            continue;
        };
        let mut declaration = body.to_owned();
        while !declaration.contains("};") {
            declaration.push_str(lines.next()?);
        }
        if declaration
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| word == "Return")
        {
            return_name = Some(name.to_owned());
            break;
        }
    }
    let name = return_name?;
    for line in keycodes.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix(&format!("<{name}>")) else {
            continue;
        };
        let Some((_, value)) = rest.split_once('=') else {
            continue;
        };
        let code = value.trim().trim_end_matches(';').parse::<u32>().ok()?;
        return code.checked_sub(8);
    }
    None
}

fn keymap_section<'a>(keymap: &'a str, section: &str) -> Option<&'a str> {
    let start = keymap.find(section)?;
    let contents = &keymap[start..];
    let open = contents.find('{')?;
    let mut depth = 0usize;
    for (offset, byte) in contents.as_bytes()[open..].iter().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&contents[open + 1..open + offset]);
                }
            }
            _ => {}
        }
    }
    None
}

impl CompositorHandler for Frontend {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        new_factor: i32,
    ) {
        let scale = u32::try_from(new_factor).unwrap_or(1).clamp(1, 4);
        if scale != self.scale {
            self.scale = scale;
            self.pool = None;
            self.present();
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: u32) {}

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
}

impl OutputHandler for Frontend {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
}

impl LayerShellHandler for Frontend {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.hide();
        (self.on_input)(Input::Cancel);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let (width, height) = configure.new_size;
        self.size = Some((width.max(1), height.max(1)));
        self.present();
    }
}

impl ShmHandler for Frontend {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Frontend {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_registry!(Frontend);
smithay_client_toolkit::delegate_dispatch2!(Frontend);
