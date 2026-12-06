//! X11 desktop frontend for Flycut's shared history and bezel state machine.

use std::{fmt, sync::mpsc, thread, time::Duration};

use flycut_core::{bezel::Input, config::Config, history::Entry};
use flycut_linux::{ActiveWindow, KeyReport};
use flycut_ui::{Platform, PlatformError, Theme};
use x11rb::{
    protocol::xproto::{AtomEnum, ConnectionExt},
    rust_connection::RustConnection,
};

mod session;

/// A request sent to the X11 frontend event thread.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    /// Map or update the bezel with the supplied history snapshot.
    Show {
        /// Newest-first history.
        entries: Vec<Entry>,
        /// Selected zero-based position.
        selected: usize,
        /// Whether the bezel remains open without a held shortcut.
        sticky: bool,
    },
    /// Hide the bezel without committing a selection.
    Hide,
    /// Replace the current theme and redraw an open bezel.
    Theme(Theme),
    /// Set the clipboard selection and synthesize the configured paste chord.
    Paste {
        /// Text to publish to CLIPBOARD.
        text: String,
        /// Chord such as `CTRL V` or `SHIFT INSERT`.
        chord: String,
        /// Delay after hiding the bezel before typing the chord.
        settle_delay: Duration,
        /// Also set PRIMARY for applications that paste from it.
        primary: bool,
    },
    /// Hide and synthesize the configured paste chord for an externally set clipboard.
    PasteChord {
        /// Chord such as `CTRL V` or `SHIFT INSERT`.
        chord: String,
        /// Delay after hiding the bezel before typing the chord.
        settle_delay: Duration,
    },
}

/// Handle used by the daemon to drive the X11 frontend.
#[derive(Clone, Debug)]
pub struct FrontendHandle {
    sender: mpsc::Sender<Command>,
}

/// X11 implementation of the shared UI platform contract.
#[derive(Clone, Debug)]
pub struct X11Platform {
    frontend: FrontendHandle,
    config: Config,
}

impl X11Platform {
    /// Connect to the active X server and start the X11 frontend.
    ///
    /// The callbacks are intentionally empty because this adapter is driven
    /// through [`Platform`]; the daemon uses [`spawn`] to receive input events.
    ///
    /// # Errors
    /// Returns an error when the X server or required extensions are unavailable.
    pub fn connect(config: &Config) -> Result<Self, FrontendError> {
        let frontend = spawn(config, || {}, |_| {}, |_| {})?;
        Ok(Self {
            frontend,
            config: config.clone(),
        })
    }
}

impl Platform for X11Platform {
    fn show_bezel(
        &mut self,
        entry: &Entry,
        position: usize,
        total: usize,
        theme: &Theme,
    ) -> Result<(), PlatformError> {
        self.frontend
            .send(Command::Theme(theme.clone()))
            .and_then(|()| {
                let count = total
                    .max(position.saturating_add(1))
                    .min(self.config.history.remember_num.max(1));
                let selected = position.min(count - 1);
                let placeholder = Entry {
                    id: Default::default(),
                    revision: 1,
                    metadata: Default::default(),
                    text: String::new(),
                    captured_at_ms: entry.captured_at_ms,
                    favorite: false,
                    image: entry.image.clone(),
                    file: None,
                    representations: Vec::new(),
                };
                let mut entries = vec![placeholder; count];
                entries[selected] = entry.clone();
                self.frontend.send(Command::Show {
                    entries,
                    selected,
                    sticky: self.config.bezel.sticky,
                })
            })
            .map_err(platform_error)
    }

    fn hide_bezel(&mut self) -> Result<(), PlatformError> {
        self.frontend.send(Command::Hide).map_err(platform_error)
    }

    fn paste(&mut self, text: &str, chord: &str) -> Result<(), PlatformError> {
        self.frontend
            .send(Command::Paste {
                text: text.to_owned(),
                chord: chord.to_owned(),
                settle_delay: Duration::from_millis(self.config.paste.settle_delay_ms),
                primary: self.config.paste.set_primary,
            })
            .map_err(platform_error)
    }
}

fn platform_error(error: FrontendError) -> PlatformError {
    PlatformError {
        message: error.to_string(),
    }
}

impl FrontendHandle {
    /// Send a command to the X11 frontend.
    pub fn send(&self, command: Command) -> Result<(), FrontendError> {
        self.sender
            .send(command)
            .map_err(|error| FrontendError(format!("X11 frontend stopped: {error}")))
    }
}

/// Failure to initialize or control the X11 frontend.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrontendError(String);

impl fmt::Display for FrontendError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for FrontendError {}

impl FrontendError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Start an X11 frontend and report bezel inputs and new clipboard text.
///
/// The returned handle owns only the command channel; X11 resources stay on
/// the frontend thread. Clipboard content is never logged.
///
/// # Errors
/// Returns an error when the X server lacks XFixes/XTest or startup fails.
pub fn spawn(
    config: &Config,
    on_activate: impl FnMut() + Send + 'static,
    on_input: impl FnMut(Input) + Send + 'static,
    on_clipboard: impl FnMut(String) + Send + 'static,
) -> Result<FrontendHandle, FrontendError> {
    spawn_with_keys(config, on_activate, on_input, on_clipboard, |_| {})
}

/// Start the X11 frontend and also forward raw [`KeyReport`]s (evdev codes)
/// from the bezel's keyboard grab, for live modifier tracking.
///
/// # Errors
/// Returns an error when the X server or required extensions are unavailable.
pub fn spawn_with_keys(
    config: &Config,
    on_activate: impl FnMut() + Send + 'static,
    on_input: impl FnMut(Input) + Send + 'static,
    on_clipboard: impl FnMut(String) + Send + 'static,
    on_key: impl FnMut(KeyReport) + Send + 'static,
) -> Result<FrontendHandle, FrontendError> {
    let (sender, receiver) = mpsc::channel();
    let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
    let config = config.clone();
    thread::Builder::new()
        .name("flycut-x11".into())
        .spawn(move || {
            let mut session = match session::Session::connect(
                config,
                receiver,
                Box::new(on_activate),
                Box::new(on_input),
                Box::new(on_clipboard),
                Box::new(on_key),
            ) {
                Ok(session) => {
                    let _ = ready_sender.send(Ok(()));
                    session
                }
                Err(error) => {
                    let _ = ready_sender.send(Err(error));
                    return;
                }
            };
            session.run();
        })
        .map_err(|error| FrontendError(format!("starting X11 frontend: {error}")))?;
    ready_receiver
        .recv()
        .map_err(|_| FrontendError("X11 frontend exited during startup".into()))??;
    Ok(FrontendHandle { sender })
}

/// Translate X11 keysym navigation and modifier state into shared bezel inputs.
#[must_use]
pub fn input_for_keysym(keysym: u32, shift: bool) -> Option<Input> {
    flycut_linux::bezel::input_for_keysym(keysym, shift)
}

/// Read the focused X11 client's `WM_CLASS` for per-application paste chords.
#[must_use]
pub fn active_window() -> ActiveWindow {
    let Ok((connection, _)) = RustConnection::connect(None) else {
        return ActiveWindow::default();
    };
    let Ok(cookie) = connection.get_input_focus() else {
        return ActiveWindow::default();
    };
    let Ok(focus) = cookie.reply() else {
        return ActiveWindow::default();
    };
    let Ok(cookie) = connection.intern_atom(false, b"WM_CLASS") else {
        return ActiveWindow::default();
    };
    let Ok(atom) = cookie.reply() else {
        return ActiveWindow::default();
    };
    let Ok(cookie) =
        connection.get_property(false, focus.focus, atom.atom, AtomEnum::STRING, 0, 256)
    else {
        return ActiveWindow::default();
    };
    let Ok(property) = cookie.reply() else {
        return ActiveWindow::default();
    };
    let mut parts = property.value.split(|byte| *byte == 0);
    let instance = parts.next().unwrap_or_default();
    let class = parts
        .next()
        .filter(|value| !value.is_empty())
        .unwrap_or(instance);
    ActiveWindow {
        class: String::from_utf8_lossy(class).into_owned(),
        tags: Vec::new(),
    }
}

/// Return a modifier release only after a modifier was observed held.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ModifierTracker {
    was_held: bool,
}

impl ModifierTracker {
    /// Observe the current X modifier state and report the transition to zero.
    pub fn update(&mut self, state: u16) -> Option<Input> {
        if state != 0 {
            self.was_held = true;
            return None;
        }
        if std::mem::take(&mut self.was_held) {
            Some(Input::ModifiersReleased)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_translate_to_core_navigation_actions() {
        assert_eq!(input_for_keysym(u32::from(b'v'), false), Some(Input::Older));
        assert_eq!(input_for_keysym(u32::from(b'v'), true), Some(Input::Newer));
        assert_eq!(input_for_keysym(0xff1b, false), Some(Input::Cancel));
        assert_eq!(input_for_keysym(0xff0d, false), Some(Input::Commit));
        assert_eq!(
            input_for_keysym(u32::from(b'4'), false),
            Some(Input::Number(4))
        );
    }

    #[test]
    fn modifier_release_is_only_reported_after_a_held_state() {
        let mut tracker = ModifierTracker::default();
        assert_eq!(tracker.update(0), None);
        assert_eq!(tracker.update(1), None);
        assert_eq!(tracker.update(0), Some(Input::ModifiersReleased));
        assert_eq!(tracker.update(0), None);
    }
}
