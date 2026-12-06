//! X11 event loop and selection frontend.

use std::{fmt, sync::mpsc, thread, time::Duration};

use flycut_core::{bezel::Input, config::Config, history::Entry};
use flycut_linux::{
    bezel::{BezelRenderer, BezelView},
    KeyReport,
};
use flycut_ui::{tokens, Theme};
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::{
        xfixes::{self, ConnectionExt as XFixesConnectionExt, SelectionEventMask},
        xproto::{
            self, AtomEnum, ConnectionExt as XprotoConnectionExt, CreateWindowAux, EventMask,
            GrabMode, ImageFormat, ModMask, WindowClass,
        },
        xtest::ConnectionExt as XTestConnectionExt,
        Event,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as WrapperConnectionExt,
};

use crate::{Command, FrontendError};

const MAX_IMAGE_CHUNK: usize = 200_000;
pub(super) struct Session {
    connection: RustConnection,
    window: u32,
    root: u32,
    width: u32,
    height: u32,
    depth: u8,
    argb_visual: bool,
    little_endian_image: bool,
    gc: u32,
    commands: mpsc::Receiver<Command>,
    config: Config,
    on_activate: Box<dyn FnMut() + Send>,
    on_input: Box<dyn FnMut(Input) + Send>,
    on_clipboard: Box<dyn FnMut(String) + Send>,
    on_key: Box<dyn FnMut(KeyReport) + Send>,
    entries: Vec<Entry>,
    selected: usize,
    sticky: bool,
    theme: Theme,
    renderer: BezelRenderer,
    visible: bool,
    keyboard_grabbed: bool,
    modifiers_held: bool,
    hotkey_keycode: u8,
    hotkey_modifiers: u16,
    hotkey_holds_shift: bool,
    last_seen_clipboard: Option<String>,
    owned_clipboard: Option<String>,
    owned_primary: Option<String>,
    atoms: Atoms,
}

#[derive(Clone, Copy)]
struct Atoms {
    clipboard: u32,
    primary: u32,
    utf8_string: u32,
    targets: u32,
    atom: u32,
    property: u32,
}

impl Session {
    pub(super) fn connect(
        config: Config,
        commands: mpsc::Receiver<Command>,
        on_activate: Box<dyn FnMut() + Send>,
        on_input: Box<dyn FnMut(Input) + Send>,
        on_clipboard: Box<dyn FnMut(String) + Send>,
        on_key: Box<dyn FnMut(KeyReport) + Send>,
    ) -> Result<Self, FrontendError> {
        let (connection, screen_num) = RustConnection::connect(None)
            .map_err(|error| error_text("connecting to X11", error))?;
        let extension = connection
            .extension_information(xfixes::X11_EXTENSION_NAME)
            .map_err(|error| error_text("querying XFixes", error))?;
        if extension.is_none() {
            return Err(FrontendError::new("XFixes extension is unavailable"));
        }
        let extension = connection
            .extension_information("XTEST")
            .map_err(|error| error_text("querying XTest", error))?;
        if extension.is_none() {
            return Err(FrontendError::new("XTest extension is unavailable"));
        }
        connection
            .xfixes_query_version(5, 0)
            .map_err(|error| error_text("querying XFixes version", error))?
            .reply()
            .map_err(|error| error_text("reading XFixes version", error))?;
        let screen = connection
            .setup()
            .roots
            .get(screen_num)
            .ok_or_else(|| FrontendError::new("X11 screen is unavailable"))?;
        let little_endian_image =
            connection.setup().image_byte_order == xproto::ImageOrder::LSB_FIRST;
        let root = screen.root;
        let width = u32::from(screen.width_in_pixels);
        let height = u32::from(screen.height_in_pixels);
        let compositor_atom = connection
            .intern_atom(false, format!("_NET_WM_CM_S{screen_num}").as_bytes())
            .map_err(|error| error_text("interning compositor selection", error))?
            .reply()
            .map_err(|error| error_text("reading compositor selection atom", error))?
            .atom;
        let compositor = connection
            .get_selection_owner(compositor_atom)
            .map_err(|error| error_text("querying X11 compositor", error))?
            .reply()
            .map_err(|error| error_text("reading X11 compositor", error))?
            .owner
            != 0;
        let argb = compositor.then(|| {
            screen
                .allowed_depths
                .iter()
                .find(|depth| depth.depth == 32)
                .and_then(|depth| {
                    depth.visuals.iter().find(|visual| {
                        visual.red_mask == 0x00ff_0000
                            && visual.green_mask == 0x0000_ff00
                            && visual.blue_mask == 0x0000_00ff
                    })
                })
        });
        let argb_visual = argb.flatten().is_some();
        let depth = if argb_visual { 32 } else { screen.root_depth };
        let visual = argb
            .flatten()
            .map_or(screen.root_visual, |visual| visual.visual_id);
        let colormap = if argb_visual {
            let colormap = connection
                .generate_id()
                .map_err(|error| error_text("allocating ARGB colormap", error))?;
            connection
                .create_colormap(xproto::ColormapAlloc::NONE, colormap, root, visual)
                .map_err(|error| error_text("creating ARGB colormap", error))?;
            Some(colormap)
        } else {
            None
        };
        let window = connection
            .generate_id()
            .map_err(|error| error_text("allocating X11 window", error))?;
        let gc = connection
            .generate_id()
            .map_err(|error| error_text("allocating X11 graphics context", error))?;
        let atom = |name: &[u8]| -> Result<u32, FrontendError> {
            connection
                .intern_atom(false, name)
                .map_err(|error| error_text("interning X11 atom", error))?
                .reply()
                .map(|reply| reply.atom)
                .map_err(|error| error_text("reading X11 atom", error))
        };
        let atoms = Atoms {
            clipboard: atom(b"CLIPBOARD")?,
            primary: u32::from(AtomEnum::PRIMARY),
            utf8_string: atom(b"UTF8_STRING")?,
            targets: atom(b"TARGETS")?,
            atom: u32::from(AtomEnum::ATOM),
            property: atom(b"FLYCUT_SELECTION")?,
        };
        let mut aux = CreateWindowAux::new().override_redirect(1).event_mask(
            EventMask::KEY_PRESS
                | EventMask::KEY_RELEASE
                | EventMask::PROPERTY_CHANGE
                | EventMask::STRUCTURE_NOTIFY,
        );
        if let Some(colormap) = colormap {
            aux = aux.colormap(colormap);
        }
        connection
            .create_window(
                depth,
                window,
                root,
                0,
                0,
                screen.width_in_pixels,
                screen.height_in_pixels,
                0,
                WindowClass::INPUT_OUTPUT,
                visual,
                &aux,
            )
            .map_err(|error| error_text("creating override-redirect bezel", error))?;
        connection
            .create_gc(gc, window, &xproto::CreateGCAux::new())
            .map_err(|error| error_text("creating bezel graphics context", error))?;
        connection
            .xfixes_select_selection_input(
                window,
                atoms.clipboard,
                SelectionEventMask::SET_SELECTION_OWNER
                    | SelectionEventMask::SELECTION_WINDOW_DESTROY
                    | SelectionEventMask::SELECTION_CLIENT_CLOSE,
            )
            .map_err(|error| error_text("watching CLIPBOARD selection", error))?;
        if config.linux.x11_watch_primary {
            connection
                .xfixes_select_selection_input(
                    window,
                    atoms.primary,
                    SelectionEventMask::SET_SELECTION_OWNER
                        | SelectionEventMask::SELECTION_WINDOW_DESTROY
                        | SelectionEventMask::SELECTION_CLIENT_CLOSE,
                )
                .map_err(|error| error_text("watching PRIMARY selection", error))?;
        }
        let keycode = keycode_for_hotkey(&connection, &config.hotkey.linux)?;
        let hotkey_modifiers = hotkey_modifiers(&config.hotkey.linux)?;
        for extra in [
            0,
            u16::from(ModMask::LOCK),
            u16::from(ModMask::M2),
            u16::from(ModMask::LOCK | ModMask::M2),
        ] {
            connection
                .grab_key(
                    false,
                    root,
                    ModMask::from(hotkey_modifiers | extra),
                    keycode,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )
                .map_err(|error| error_text("grabbing global X11 shortcut", error))?;
        }
        connection
            .flush()
            .map_err(|error| error_text("flushing X11 startup", error))?;

        Ok(Self {
            connection,
            window,
            root,
            width,
            height,
            depth,
            argb_visual,
            little_endian_image,
            gc,
            commands,
            hotkey_holds_shift: config
                .hotkey
                .linux
                .split(|character: char| character == '+' || character.is_whitespace())
                .any(|token| token.eq_ignore_ascii_case("shift")),
            hotkey_keycode: keycode,
            hotkey_modifiers,
            config,
            on_activate,
            on_input,
            on_clipboard,
            on_key,
            entries: Vec::new(),
            selected: 0,
            sticky: false,
            theme: Theme::default(),
            renderer: BezelRenderer::new(),
            visible: false,
            keyboard_grabbed: false,
            modifiers_held: false,
            last_seen_clipboard: None,
            owned_clipboard: None,
            owned_primary: None,
            atoms,
        })
    }

    pub(super) fn run(&mut self) {
        loop {
            while let Ok(command) = self.commands.try_recv() {
                self.handle_command(command);
            }
            while let Ok(Some(event)) = self.connection.poll_for_event() {
                self.handle_event(event);
            }
            if self.connection.flush().is_err() {
                return;
            }
            thread::sleep(Duration::from_millis(8));
        }
    }

    fn handle_command(&mut self, command: Command) {
        match command {
            Command::Show {
                entries,
                selected,
                sticky,
            } => {
                self.entries = entries;
                self.selected = selected;
                self.sticky = sticky;
                self.visible = true;
                self.map_and_grab();
                self.present();
            }
            Command::Hide => self.hide(),
            Command::Theme(theme) => {
                self.theme = theme;
                self.present();
            }
            Command::Paste {
                text,
                chord,
                settle_delay,
                primary,
            } => {
                self.hide();
                self.own_selection(self.atoms.clipboard, text.clone());
                if primary {
                    self.own_selection(self.atoms.primary, text);
                }
                thread::sleep(settle_delay);
                let _ = self.synthesize_chord(&chord);
            }
            Command::PasteChord {
                chord,
                settle_delay,
            } => {
                self.hide();
                thread::sleep(settle_delay);
                let _ = self.synthesize_chord(&chord);
            }
        }
    }

    fn handle_event(&mut self, event: Event) {
        match event {
            Event::KeyPress(event) if event.child == self.root || event.event == self.root => {
                if event.detail == self.hotkey_keycode
                    && (u16::from(event.state) & !0x12) == self.hotkey_modifiers
                {
                    self.modifiers_held |= u16::from(event.state) != 0;
                    if self.visible {
                        (self.on_input)(Input::Older);
                    } else {
                        (self.on_activate)();
                    }
                }
            }
            Event::KeyPress(event) if event.event == self.window && self.visible => {
                self.key_report(event.detail, true, u16::from(event.state), event.time);
                if u16::from(event.state) != 0 {
                    self.modifiers_held = true;
                }
                let shift = event.state.contains(xproto::KeyButMask::SHIFT);
                if let Some(keysym) = self.keysym(event.detail, shift) {
                    if let Some(input) = flycut_linux::bezel::input_for_keysym_with_bindings(
                        keysym,
                        shift,
                        self.hotkey_holds_shift,
                        &self.config.ui.keys,
                    ) {
                        (self.on_input)(input);
                    }
                }
            }
            Event::KeyRelease(event) if event.event == self.window && self.visible => {
                self.key_report(event.detail, false, u16::from(event.state), event.time);
                let state = self
                    .connection
                    .query_pointer(self.root)
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                    .map_or(u16::from(event.state), |reply| u16::from(reply.mask));
                if (state & 0x00ff) == 0 && std::mem::take(&mut self.modifiers_held) {
                    (self.on_input)(Input::ModifiersReleased);
                }
            }
            Event::SelectionRequest(request) => self.respond_to_selection(request),
            Event::SelectionNotify(notify)
                if notify.requestor == self.window && notify.property == self.atoms.property =>
            {
                self.read_external_selection(notify.target);
            }
            Event::XfixesSelectionNotify(notify)
                if notify.owner != self.window
                    && (notify.selection == self.atoms.clipboard
                        || self.config.linux.x11_watch_primary
                            && notify.selection == self.atoms.primary) =>
            {
                self.request_external_selection(notify.selection);
            }
            _ => {}
        }
    }

    /// Forward a grabbed key transition. X11 event state is the modifier
    /// state before the event, so it is reported first.
    fn key_report(&mut self, keycode: u8, pressed: bool, state: u16, time: u32) {
        (self.on_key)(KeyReport::Modifiers {
            depressed: u32::from(state),
        });
        (self.on_key)(KeyReport::Key {
            code: flycut_core::input::x11_to_evdev(u32::from(keycode)),
            pressed,
            time,
        });
    }

    fn map_and_grab(&mut self) {
        if self.connection.map_window(self.window).is_err() {
            return;
        }
        if !self.keyboard_grabbed {
            self.keyboard_grabbed = self
                .connection
                .grab_keyboard(
                    false,
                    self.window,
                    u32::from(xproto::Time::CURRENT_TIME),
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )
                .is_ok_and(|cookie| {
                    cookie
                        .reply()
                        .is_ok_and(|reply| reply.status == xproto::GrabStatus::SUCCESS)
                });
            if self.keyboard_grabbed {
                let keys = self
                    .connection
                    .query_keymap()
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                    .map(|reply| flycut_core::input::x11_keymap_keys(&reply.keys))
                    .unwrap_or_default();
                (self.on_key)(KeyReport::Enter { keys });
            } else {
                (self.on_key)(KeyReport::Lost {
                    reason: "the X11 keyboard grab failed",
                });
            }
        }
    }

    fn hide(&mut self) {
        self.visible = false;
        self.modifiers_held = false;
        if self
            .connection
            .ungrab_keyboard(u32::from(xproto::Time::CURRENT_TIME))
            .is_ok()
        {
            self.keyboard_grabbed = false;
        }
        let _ = self.connection.unmap_window(self.window);
    }

    fn present(&mut self) {
        if !self.visible || self.depth != 24 && self.depth != 32 {
            return;
        }
        let selected = self.selected.min(self.entries.len().saturating_sub(1));
        let view = BezelView {
            entries: &self.entries,
            selected,
            sticky: self.sticky,
            min_body_lines: 0,
            wraparound: self.config.bezel.wraparound,
        };
        let resolved = tokens::resolve(&self.theme, &self.config);
        let rendered =
            match self
                .renderer
                .render((self.width, self.height), 1, &view, &resolved, &self.config)
            {
                Ok(rendered) => rendered,
                Err(error) => {
                    tracing::warn!(%error, "rendering X11 bezel failed");
                    return;
                }
            };
        let pixels = rendered.pixmap.data();
        let bytes_per_pixel = usize::from(self.depth).div_ceil(8);
        if bytes_per_pixel != 4 {
            return;
        }
        let row_bytes = self.width as usize * bytes_per_pixel;
        let rows_per_request = (MAX_IMAGE_CHUNK / row_bytes.max(1)).max(1);
        let mut y = 0usize;
        while y < self.height as usize {
            let rows = rows_per_request.min(self.height as usize - y);
            let start = y * row_bytes;
            let end = (y + rows) * row_bytes;
            let mut image = Vec::with_capacity(end - start);
            for &[red, green, blue, alpha] in pixels[start..end].as_chunks::<4>().0 {
                if self.argb_visual {
                    if self.little_endian_image {
                        image.extend_from_slice(&[blue, green, red, alpha]);
                    } else {
                        image.extend_from_slice(&[alpha, red, green, blue]);
                    }
                } else {
                    let alpha = u16::from(alpha);
                    let composite = |channel: u8, backdrop: u8| {
                        let result = u16::from(channel) + u16::from(backdrop) * (255 - alpha) / 255;
                        u8::try_from(result.min(255)).unwrap_or(255)
                    };
                    let (red, green, blue) = (
                        composite(red, resolved.bg.red),
                        composite(green, resolved.bg.green),
                        composite(blue, resolved.bg.blue),
                    );
                    if self.little_endian_image {
                        image.extend_from_slice(&[blue, green, red, 0]);
                    } else {
                        image.extend_from_slice(&[0, red, green, blue]);
                    }
                }
            }
            let _ = self.connection.put_image(
                ImageFormat::Z_PIXMAP,
                self.window,
                self.gc,
                self.width as u16,
                rows as u16,
                0,
                y as i16,
                0,
                self.depth,
                &image,
            );
            y += rows;
        }
    }

    fn keysym(&self, keycode: u8, shift: bool) -> Option<u32> {
        let reply = self
            .connection
            .get_keyboard_mapping(keycode, 1)
            .ok()?
            .reply()
            .ok()?;
        let index = usize::from(u8::from(shift));
        reply
            .keysyms
            .get(index)
            .copied()
            .or_else(|| reply.keysyms.first().copied())
    }

    fn own_selection(&mut self, selection: u32, text: String) {
        if selection == self.atoms.clipboard {
            self.owned_clipboard = Some(text);
        } else if selection == self.atoms.primary {
            self.owned_primary = Some(text);
        }
        let _ = self.connection.set_selection_owner(
            self.window,
            selection,
            u32::from(xproto::Time::CURRENT_TIME),
        );
    }

    fn request_external_selection(&self, selection: u32) {
        let _ = self.connection.convert_selection(
            self.window,
            selection,
            self.atoms.utf8_string,
            self.atoms.property,
            u32::from(xproto::Time::CURRENT_TIME),
        );
    }

    fn read_external_selection(&mut self, target: u32) {
        let Ok(cookie) = self.connection.get_property(
            true,
            self.window,
            self.atoms.property,
            target,
            0,
            u32::MAX,
        ) else {
            return;
        };
        if let Ok(reply) = cookie.reply() {
            if let Ok(text) = String::from_utf8(reply.value) {
                if !text.is_empty() && self.last_seen_clipboard.as_deref() != Some(&text) {
                    self.last_seen_clipboard = Some(text.clone());
                    (self.on_clipboard)(text);
                }
            }
        }
    }

    fn respond_to_selection(&self, request: xproto::SelectionRequestEvent) {
        let property = if request.property == 0 {
            request.target
        } else {
            request.property
        };
        let text = if request.selection == self.atoms.clipboard {
            self.owned_clipboard.as_ref()
        } else if request.selection == self.atoms.primary {
            self.owned_primary.as_ref()
        } else {
            None
        };
        let Some(text) = text else {
            self.send_selection_notify(&request, 0);
            return;
        };
        if request.target == self.atoms.targets {
            let targets = [
                self.atoms.targets,
                self.atoms.utf8_string,
                u32::from(AtomEnum::STRING),
            ];
            let _ = self.connection.change_property32(
                xproto::PropMode::REPLACE,
                request.requestor,
                property,
                self.atoms.atom,
                &targets,
            );
            self.send_selection_notify(&request, property);
        } else if request.target == self.atoms.utf8_string
            || request.target == u32::from(AtomEnum::STRING)
        {
            let _ = self.connection.change_property8(
                xproto::PropMode::REPLACE,
                request.requestor,
                property,
                request.target,
                text.as_bytes(),
            );
            self.send_selection_notify(&request, property);
        } else {
            self.send_selection_notify(&request, 0);
        }
    }

    fn send_selection_notify(&self, request: &xproto::SelectionRequestEvent, property: u32) {
        let event = xproto::SelectionNotifyEvent {
            response_type: xproto::SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property,
        };
        let _ = self
            .connection
            .send_event(false, request.requestor, EventMask::NO_EVENT, event);
    }

    fn synthesize_chord(&self, chord: &str) -> Result<(), FrontendError> {
        let mut keys = Vec::new();
        for token in chord.split(|character: char| character == '+' || character.is_whitespace()) {
            if token.is_empty() {
                continue;
            }
            let keysym = match token.to_ascii_uppercase().as_str() {
                "CTRL" | "CONTROL" => 0xffe3,
                "SHIFT" => 0xffe1,
                "ALT" => 0xffe9,
                "SUPER" | "META" | "CMD" => 0xffeb,
                "INSERT" => 0xff63,
                "V" => 0x56,
                _ => return Err(FrontendError::new("unsupported X11 paste chord token")),
            };
            keys.push(keycode_for_keysym(&self.connection, keysym)?);
        }
        for key in &keys {
            self.connection
                .xtest_fake_input(xproto::KEY_PRESS_EVENT, *key, 0, self.root, 0, 0, 0)
                .map_err(|error| error_text("pressing X11 paste chord", error))?;
        }
        for key in keys.iter().rev() {
            self.connection
                .xtest_fake_input(xproto::KEY_RELEASE_EVENT, *key, 0, self.root, 0, 0, 0)
                .map_err(|error| error_text("releasing X11 paste chord", error))?;
        }
        self.connection
            .flush()
            .map_err(|error| error_text("flushing X11 paste chord", error))
    }
}

fn keycode_for_hotkey(connection: &RustConnection, hotkey: &str) -> Result<u8, FrontendError> {
    let key = hotkey
        .split(|character: char| character == '+' || character.is_whitespace())
        .rfind(|token| !token.is_empty())
        .ok_or_else(|| FrontendError::new("Linux hotkey is empty"))?;
    let keysym = match key.to_ascii_uppercase().as_str() {
        "V" => 0x56,
        "A" => 0x41,
        "B" => 0x42,
        "C" => 0x43,
        "D" => 0x44,
        "E" => 0x45,
        "F" => 0x46,
        "G" => 0x47,
        "H" => 0x48,
        "I" => 0x49,
        "J" => 0x4a,
        "K" => 0x4b,
        "L" => 0x4c,
        "M" => 0x4d,
        "N" => 0x4e,
        "O" => 0x4f,
        "P" => 0x50,
        "Q" => 0x51,
        "R" => 0x52,
        "S" => 0x53,
        "T" => 0x54,
        "U" => 0x55,
        "W" => 0x57,
        "X" => 0x58,
        "Y" => 0x59,
        "Z" => 0x5a,
        value if value.len() == 1 => u32::from(value.as_bytes()[0]),
        _ => return Err(FrontendError::new("unsupported X11 hotkey key")),
    };
    keycode_for_keysym(connection, keysym)
}

fn hotkey_modifiers(hotkey: &str) -> Result<u16, FrontendError> {
    let tokens: Vec<&str> = hotkey
        .split(|character: char| character == '+' || character.is_whitespace())
        .filter(|token| !token.is_empty())
        .collect();
    let mut modifiers = 0u16;
    for token in tokens.iter().take(tokens.len().saturating_sub(1)) {
        let mask = match token.to_ascii_lowercase().as_str() {
            "super" | "meta" | "cmd" => u16::from(ModMask::M4),
            "shift" => u16::from(ModMask::SHIFT),
            "ctrl" | "control" => u16::from(ModMask::CONTROL),
            "alt" => u16::from(ModMask::M1),
            _ => return Err(FrontendError::new("unsupported X11 hotkey modifier")),
        };
        modifiers |= mask;
    }
    if modifiers == 0 {
        return Err(FrontendError::new("X11 hotkey must include a modifier"));
    }
    Ok(modifiers)
}

fn keycode_for_keysym(connection: &RustConnection, keysym: u32) -> Result<u8, FrontendError> {
    let setup = connection.setup();
    let count = setup
        .max_keycode
        .saturating_sub(setup.min_keycode)
        .saturating_add(1);
    let reply = connection
        .get_keyboard_mapping(setup.min_keycode, count)
        .map_err(|error| error_text("reading X11 keyboard map", error))?
        .reply()
        .map_err(|error| error_text("reading X11 keyboard map", error))?;
    let width = usize::from(reply.keysyms_per_keycode);
    reply
        .keysyms
        .chunks(width)
        .position(|symbols| symbols.contains(&keysym))
        .and_then(|index| u8::try_from(index).ok())
        .and_then(|offset| setup.min_keycode.checked_add(offset))
        .ok_or_else(|| FrontendError::new("configured X11 key has no keycode"))
}

fn error_text(context: &str, error: impl fmt::Display) -> FrontendError {
    FrontendError::new(format!("{context}: {error}"))
}
