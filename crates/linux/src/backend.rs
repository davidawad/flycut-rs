//! Linux desktop backend selection and clipboard reads.

use std::{process::Command, str::FromStr};

/// Available Linux session integrations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    /// Wayland compositors with layer-shell support.
    Wayland,
    /// GNOME's desktop session.
    Gnome,
    /// X11 sessions.
    X11,
}

/// Invalid explicit backend override.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BackendError;

impl std::fmt::Display for BackendError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("backend must be auto, wayland, gnome, or x11")
    }
}

impl std::error::Error for BackendError {}

impl FromStr for Backend {
    type Err = BackendError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "wayland" => Ok(Self::Wayland),
            "gnome" => Ok(Self::Gnome),
            "x11" => Ok(Self::X11),
            _ => Err(BackendError),
        }
    }
}

/// Resolve an explicit config override or infer the active desktop from session variables.
pub fn select(
    configured: &str,
    wayland_display: Option<&str>,
    display: Option<&str>,
    desktop: Option<&str>,
) -> Result<Backend, BackendError> {
    if !configured.eq_ignore_ascii_case("auto") {
        return configured.parse();
    }
    if wayland_display.is_some_and(|value| !value.is_empty()) {
        if desktop.is_some_and(|value| value.to_ascii_lowercase().contains("gnome")) {
            return Ok(Backend::Gnome);
        }
        return Ok(Backend::Wayland);
    }
    if display.is_some_and(|value| !value.is_empty()) {
        return Ok(Backend::X11);
    }
    Err(BackendError)
}

/// Detect the backend from the process environment and `linux.backend` config value.
pub fn detect(configured: &str) -> Result<Backend, BackendError> {
    select(
        configured,
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
        std::env::var("DISPLAY").ok().as_deref(),
        std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref(),
    )
}

/// Read the current plain-text clipboard using the session's standard utility.
///
/// The returned text is never logged. `wl-paste` is used for both Wayland and
/// GNOME Wayland sessions; X11 uses `xclip`.
pub fn read_clipboard(backend: Backend) -> std::io::Result<String> {
    let output = match backend {
        Backend::Wayland | Backend::Gnome => Command::new("wl-paste")
            .args(["--no-newline", "--type", "text"])
            .output()?,
        Backend::X11 => Command::new("xclip")
            .args(["-selection", "clipboard", "-o"])
            .output()?,
    };
    if !output.status.success() {
        return Ok(String::new());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_prefers_gnome_then_wayland_then_x11() {
        assert_eq!(
            select("auto", Some("wayland-1"), None, Some("GNOME")),
            Ok(Backend::Gnome)
        );
        assert_eq!(
            select("auto", Some("wayland-1"), Some(":0"), Some("Hyprland")),
            Ok(Backend::Wayland)
        );
        assert_eq!(select("auto", None, Some(":0"), None), Ok(Backend::X11));
        assert_eq!(select("auto", None, None, None), Err(BackendError));
    }

    #[test]
    fn explicit_override_wins_and_unknown_values_fail() {
        assert_eq!(
            select("x11", Some("wayland-1"), None, Some("GNOME")),
            Ok(Backend::X11)
        );
        assert_eq!(
            select("unknown", Some("wayland-1"), None, None),
            Err(BackendError)
        );
    }
}
