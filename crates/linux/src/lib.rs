//! Linux platform policy and compositor integration helpers.
//!
//! The compositor-facing event loop is intentionally kept behind this crate's
//! boundary so that protocol events can be translated into the shared core
//! state machine without copying its selection rules.
#![deny(missing_docs)]

pub mod clipboard;
pub mod paste;
pub mod preview;

use std::path::{Path, PathBuf};

use flycut_core::{bezel::Input, config::PasteConfig};
use flycut_ui::{Appearance, Theme};

pub mod backend;
pub mod bezel;
pub mod frontend;
pub mod theme_watch;
pub mod tray;
pub mod wayland_loop;

/// A raw keyboard report forwarded to live modifier tracking while the bezel
/// is mapped. Codes are evdev codes; masks use the core XKB modifier bits.
/// [`flycut_core::input::DepressedKeys`] interprets them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyReport {
    /// The bezel gained keyboard focus with these keys down.
    Enter {
        /// Evdev codes held at focus time.
        keys: Vec<u32>,
    },
    /// A key press or release.
    Key {
        /// Evdev code.
        code: u32,
        /// Pressed or released.
        pressed: bool,
        /// Native event time in milliseconds (wraps).
        time: u32,
    },
    /// Depressed modifier mask (`wl_keyboard.modifiers`, X11 event state).
    Modifiers {
        /// Depressed modifiers.
        depressed: u32,
    },
    /// Key transitions are no longer visible (focus left, grab failed).
    Lost {
        /// Why.
        reason: &'static str,
    },
}

/// Preferred clipboard protocol order for wlroots compositors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClipboardProtocol {
    /// KDE's newer ext-data-control protocol.
    ExtDataControl,
    /// The widely deployed wlroots protocol.
    ZwlrDataControl,
}

/// Choose the best advertised data-control manager.
#[must_use]
pub const fn clipboard_protocol(
    ext_available: bool,
    zwlr_available: bool,
) -> Option<ClipboardProtocol> {
    if ext_available {
        Some(ClipboardProtocol::ExtDataControl)
    } else if zwlr_available {
        Some(ClipboardProtocol::ZwlrDataControl)
    } else {
        None
    }
}

/// Whether an offered MIME type is textual and safe to add to history.
#[must_use]
pub fn accepts_clipboard_offer(mime_types: &[String], kde_password_hint: Option<&str>) -> bool {
    clipboard::accepts_text_offer(mime_types, kde_password_hint)
}

/// Translate Wayland keyboard events into the shared bezel inputs.
///
/// `key` is an evdev keycode as delivered by `wl_keyboard`; `shift` reflects
/// the current xkb modifier state. Modifier release is handled separately by
/// `modifiers_released` after checking the depressed mask.
#[must_use]
pub const fn input_for_key(key: u32, shift: bool) -> Option<Input> {
    match (key, shift) {
        (47, false) | (108, false) => Some(Input::Older),
        (47, true) | (103, _) => Some(Input::Newer),
        (102, _) => Some(Input::Home),
        (107, _) => Some(Input::End),
        (111, _) => Some(Input::Delete),
        (1, _) => Some(Input::Cancel),
        (28, _) => Some(Input::Commit),
        (2..=11, false) => Some(Input::Number(if key == 11 {
            10
        } else {
            (key - 1) as usize
        })),
        _ => None,
    }
}

/// Translate an evdev key through configured logical bindings.
#[must_use]
pub fn input_for_key_with_bindings(
    key: u32,
    shift: bool,
    hotkey_holds_shift: bool,
    bindings: &flycut_core::config::KeysConfig,
) -> Option<Input> {
    if (2..=11).contains(&key) {
        return (!shift || hotkey_holds_shift).then_some(Input::Number(if key == 11 {
            10
        } else {
            (key - 1) as usize
        }));
    }
    let logical = match key {
        47 => "V",
        36 => "J",
        37 => "K",
        103 => "UP",
        108 => "DOWN",
        105 => "LEFT",
        106 => "RIGHT",
        102 => "HOME",
        107 => "END",
        111 => "DELETE",
        14 => "BACKSPACE",
        1 => "ESCAPE",
        28 => "ENTER",
        104 => "PAGEUP",
        109 => "PAGEDOWN",
        _ => return None,
    };
    flycut_core::key_bindings::KeyBindings::new(bindings).input(logical, shift, hotkey_holds_shift)
}

/// Convert the compositor's modifier state to the core release event.
#[must_use]
pub const fn modifiers_released(depressed: u32) -> Option<Input> {
    if depressed == 0 {
        Some(Input::ModifiersReleased)
    } else {
        None
    }
}

/// The focused Hyprland window as far as paste chord selection cares.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ActiveWindow {
    /// Window class, such as `Alacritty` or `org.wezfurlong.wezterm`.
    pub class: String,
    /// Hyprland window tags; dynamic tags carry a trailing `*`.
    pub tags: Vec<String>,
}

impl ActiveWindow {
    /// Parse the JSON reply of Hyprland's `j/activewindow` request.
    #[must_use]
    pub fn from_hyprland_json(value: &serde_json::Value) -> Self {
        Self {
            class: value
                .get("class")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            tags: value
                .get("tags")
                .and_then(serde_json::Value::as_array)
                .map(|tags| {
                    tags.iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

/// Select a paste chord for the focused window, using the desktop environment's configured paste rules:
/// `super_v_classes` (wezterm, frankenterm, emacs, neomacs) use SUPER+V, windows
/// tagged with one of `terminal_tags` (or matching `terminal_classes`) use
/// SHIFT+Insert, and everything else uses `default_chord` (CTRL+V).
///
/// Class matching is a case-insensitive substring match; tags match exactly,
/// ignoring the `*` Hyprland appends to dynamic tags.
#[must_use]
pub fn paste_chord<'a>(window: &ActiveWindow, config: &'a PasteConfig) -> &'a str {
    let class = window.class.to_lowercase();
    if matches_class_list(&class, &config.super_v_classes) {
        &config.super_v_chord
    } else if has_tag(&window.tags, &config.terminal_tags)
        || matches_class_list(&class, &config.terminal_classes)
    {
        &config.terminal_chord
    } else {
        &config.default_chord
    }
}

fn matches_class_list(class: &str, candidates: &str) -> bool {
    !class.is_empty() && list(candidates).any(|candidate| class.contains(&candidate.to_lowercase()))
}

fn has_tag(tags: &[String], wanted: &str) -> bool {
    tags.iter().any(|tag| {
        let tag = tag.trim().trim_end_matches('*');
        list(wanted).any(|candidate| tag.eq_ignore_ascii_case(candidate))
    })
}

fn list(csv: &str) -> impl Iterator<Item = &str> {
    csv.split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
}

fn hyprland_request(
    request: &[u8],
) -> Result<serde_json::Value, Box<dyn std::error::Error + Send + Sync>> {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .ok_or("XDG_RUNTIME_DIR is not set")?;
    let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")?;
    let socket = runtime.join("hypr").join(signature).join(".socket.sock");
    let mut stream = UnixStream::connect(socket)?;
    stream.write_all(request)?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    Ok(serde_json::from_str(&response)?)
}

/// Read the focused Hyprland window through the compositor IPC socket.
///
/// # Errors
/// Returns an error outside Hyprland or when the IPC reply is not JSON.
pub fn hyprland_active_window() -> Result<ActiveWindow, Box<dyn std::error::Error + Send + Sync>> {
    hyprland_request(b"j/activewindow").map(|value| ActiveWindow::from_hyprland_json(&value))
}

/// Name of the focused monitor from a Hyprland `j/monitors` reply.
#[must_use]
pub fn focused_monitor_name(monitors: &serde_json::Value) -> Option<String> {
    monitors
        .as_array()?
        .iter()
        .find(|monitor| monitor.get("focused").and_then(serde_json::Value::as_bool) == Some(true))?
        .get("name")?
        .as_str()
        .map(str::to_owned)
}

/// Read the focused Hyprland monitor's connector name, such as `eDP-1`.
///
/// # Errors
/// Returns an error outside Hyprland or when no monitor is focused.
pub fn hyprland_focused_monitor() -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    focused_monitor_name(&hyprland_request(b"j/monitors")?)
        .ok_or_else(|| "no focused monitor".into())
}

/// Find the current Omarchy theme directory.
///
/// Current Omarchy keeps the applied theme as a directory under
/// `$XDG_STATE_HOME/omarchy/current/theme` (default `~/.local/state`) and bumps
/// `theme.generation` beside it on every switch. Older releases used the
/// `~/.config/omarchy/current/theme` symlink, which is still honoured.
#[must_use]
pub fn omarchy_theme_dir(home: &Path) -> PathBuf {
    let state_home = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/state"));
    omarchy_theme_dir_in(home, &state_home)
}

/// [`omarchy_theme_dir`] with an explicit state directory, for tests.
#[must_use]
pub fn omarchy_theme_dir_in(home: &Path, state_home: &Path) -> PathBuf {
    let state = state_home.join("omarchy/current/theme");
    if state.is_dir() {
        state
    } else {
        home.join(".config/omarchy/current/theme")
    }
}

/// Load an effective theme from an Omarchy theme directory.
///
/// `colors.toml` is preferred. When absent, Alacritty TOML or Walker CSS is
/// used. Explicit Flycut overrides take precedence over discovered colors.
/// Inputs follow docs/design/visual.md: `accent` falls back to `color4` and
/// then `selection_background`; `danger` is `color1`. Colours may be written
/// `#rrggbb`, `0xrrggbb` or `rrggbb` and are normalized to `#rrggbb`.
pub fn load_omarchy_theme(
    theme_dir: &Path,
    foreground_override: &str,
    background_override: &str,
) -> Theme {
    let colors = read_toml(&theme_dir.join("colors.toml"));
    let alacritty = if colors.is_none() {
        read_toml(&theme_dir.join("alacritty.toml"))
    } else {
        None
    };
    let walker = if colors.is_none() && alacritty.is_none() {
        std::fs::read_to_string(theme_dir.join("walker.css")).ok()
    } else {
        None
    };
    let from_colors = |keys: &[&str]| {
        colors
            .as_ref()
            .and_then(|value| keys.iter().find_map(|key| color_at(value, &[key])))
    };
    let from_alacritty = |paths: &[&[&str]]| {
        alacritty
            .as_ref()
            .and_then(|value| paths.iter().find_map(|path| color_at(value, path)))
    };
    let from_walker = |property: &str| walker.as_deref().and_then(|css| css_color(css, property));

    let foreground = nonempty(foreground_override)
        .and_then(normalize_color)
        .or_else(|| from_colors(&["foreground", "fg"]))
        .or_else(|| from_alacritty(&[&["colors", "primary", "foreground"]]))
        .or_else(|| from_walker("foreground"))
        .or_else(|| from_walker("color"));
    let background = nonempty(background_override)
        .and_then(normalize_color)
        .or_else(|| from_colors(&["background", "bg"]))
        .or_else(|| from_alacritty(&[&["colors", "primary", "background"]]))
        .or_else(|| from_walker("background"));
    let accent = from_colors(&["accent", "color4", "selection_background"])
        .or_else(|| {
            from_alacritty(&[
                &["colors", "normal", "blue"],
                &["colors", "selection", "background"],
            ])
        })
        .or_else(|| from_walker("accent"));
    let danger = from_colors(&["color1"])
        .or_else(|| from_alacritty(&[&["colors", "normal", "red"]]))
        .or_else(|| from_walker("danger"));
    let mut palette = std::collections::BTreeMap::new();
    if let Some(value) = colors.as_ref() {
        flatten_theme_colors(value, "", &mut palette);
    }
    for (token, keys) in [
        ("foreground", &["foreground", "fg"][..]),
        ("background", &["background", "bg"][..]),
        ("accent", &["accent", "color4", "selection_background"][..]),
        ("selection", &["selection", "selection_background"][..]),
        ("muted", &["muted", "color8"][..]),
        ("red", &["red", "color1"][..]),
        (
            "lighter_background",
            &["lighter_background", "background2", "color0"][..],
        ),
    ] {
        if let Some(color) = from_colors(keys) {
            palette.insert(token.to_owned(), color);
        }
    }
    for (token, value) in [
        ("foreground", foreground.as_ref()),
        ("background", background.as_ref()),
        ("accent", accent.as_ref()),
        ("red", danger.as_ref()),
    ] {
        if let Some(value) = value {
            palette
                .entry(token.to_owned())
                .or_insert_with(|| value.clone());
        }
    }
    let appearance = background.as_deref().map_or(Appearance::Dark, |color| {
        if is_light(color) {
            Appearance::Light
        } else {
            Appearance::Dark
        }
    });
    Theme {
        appearance,
        accent,
        foreground,
        background,
        danger,
        colors: palette,
        mono_ui: true,
        source: "omarchy",
        ..Theme::default()
    }
}

fn flatten_theme_colors(
    value: &toml::Value,
    parent: &str,
    output: &mut std::collections::BTreeMap<String, String>,
) {
    let Some(table) = value.as_table() else {
        return;
    };
    for (key, value) in table {
        let key = key.to_ascii_lowercase();
        let path = if parent.is_empty() {
            key.clone()
        } else {
            format!("{parent}_{key}")
        };
        if let Some(color) = value.as_str().and_then(normalize_color) {
            output.insert(key.clone(), color.clone());
            output.insert(path, color);
        } else {
            flatten_theme_colors(value, &path, output);
        }
    }
}

/// The fontconfig family that `pattern` (such as `monospace`) resolves to.
#[must_use]
pub fn fontconfig_family(pattern: &str) -> Option<String> {
    let output = std::process::Command::new("fc-match")
        .args(["-f", "%{family[0]}", pattern])
        .output()
        .ok()?;
    let family = String::from_utf8(output.stdout).ok()?;
    let family = family.trim();
    (output.status.success() && !family.is_empty()).then(|| family.to_owned())
}

fn read_toml(path: &Path) -> Option<toml::Value> {
    let contents = std::fs::read_to_string(path).ok()?;
    match toml::from_str::<toml::Value>(&contents) {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "theme file is not valid TOML");
            None
        }
    }
}

fn nonempty(value: &str) -> Option<&str> {
    (!value.trim().is_empty()).then_some(value)
}

/// Normalize `#rgb`, `#rrggbb`, `0xrrggbb`, `rrggbb` or `#rrggbbaa` to `#rrggbb`.
#[must_use]
pub fn normalize_color(value: &str) -> Option<String> {
    flycut_ui::tokens::Rgb::parse(value).map(flycut_ui::tokens::Rgb::hex)
}

fn color_at(value: &toml::Value, path: &[&str]) -> Option<String> {
    let mut node = value;
    for key in path {
        node = node
            .as_table()?
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))?
            .1;
    }
    node.as_str().and_then(normalize_color)
}

/// Find `property: #hex;` or GTK's `@define-color property #hex;` in CSS.
fn css_color(css: &str, property: &str) -> Option<String> {
    css.lines().find_map(|line| {
        if let Some(definition) = line.trim().strip_prefix("@define-color") {
            let mut parts = definition.split_whitespace();
            let name = parts.next()?;
            let value = parts.next()?.trim_end_matches(';');
            return name
                .eq_ignore_ascii_case(property)
                .then(|| normalize_color(value))
                .flatten();
        }
        let (key, value) = line.split_once(':')?;
        if key
            .trim()
            .trim_start_matches('-')
            .eq_ignore_ascii_case(property)
        {
            let value = value.trim().trim_end_matches(';').trim();
            value
                .starts_with('#')
                .then(|| normalize_color(value))
                .flatten()
        } else {
            None
        }
    })
}

fn is_light(color: &str) -> bool {
    flycut_ui::tokens::Rgb::parse(color).is_some_and(|rgb| {
        u32::from(rgb.red) * 299 + u32::from(rgb.green) * 587 + u32::from(rgb.blue) * 114 > 128_000
    })
}
