//! Presentation boundary shared by native and Wayland window adapters.
#![deny(missing_docs)]

use flycut_core::history::Entry;
use std::collections::BTreeMap;

pub mod content;
pub mod tokens;

/// OS appearance information consumed by bezel and tray renderers.
///
/// These are the design's input tokens as a theme source reports them;
/// [`tokens::resolve`] derives everything a renderer draws with.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Theme {
    /// Effective light or dark appearance.
    pub appearance: Appearance,
    /// Accent color as an RGB hex string.
    pub accent: Option<String>,
    /// Foreground color override, otherwise derived from appearance.
    pub foreground: Option<String>,
    /// Background color override, otherwise derived from appearance.
    pub background: Option<String>,
    /// Error colour (Omarchy `color1`).
    pub danger: Option<String>,
    /// Named palette entries exposed by the active theme, such as `red` or `lighter_background`.
    pub colors: BTreeMap<String, String>,
    /// Interface font family reported by the OS.
    pub font_ui: Option<String>,
    /// Monospace font family reported by the OS.
    pub font_mono: Option<String>,
    /// The desktop's interface font is its monospace font (Omarchy).
    pub mono_ui: bool,
    /// Where the inputs came from, for logs: `omarchy`, `portal`, `fallback`.
    pub source: &'static str,
}

/// Effective OS appearance.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Appearance {
    /// Light appearance.
    Light,
    /// Dark appearance.
    #[default]
    Dark,
}

/// Platform interface for showing the bezel and performing paste operations.
///
/// Implementations must preserve the previously focused application and must avoid
/// logging clipboard content.
pub trait Platform {
    /// Show a centered bezel containing the selected entry.
    fn show_bezel(
        &mut self,
        entry: &Entry,
        position: usize,
        total: usize,
        theme: &Theme,
    ) -> Result<(), PlatformError>;
    /// Hide the bezel.
    fn hide_bezel(&mut self) -> Result<(), PlatformError>;
    /// Put text on the native clipboard and synthesize the configured paste chord.
    fn paste(&mut self, text: &str, chord: &str) -> Result<(), PlatformError>;
}

/// Platform operation failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlatformError {
    /// Explanation without clipboard content.
    pub message: String,
}

impl std::fmt::Display for PlatformError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for PlatformError {}
