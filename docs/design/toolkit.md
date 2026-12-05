# Toolkit decision

DECIDED: keep the v0 UI contract toolkit-neutral and use a raw platform adapter boundary -- the scaffold had no GUI dependencies, and a platform-free core keeps history and bezel behavior testable without a compositor.

`flycut-ui` defines the view data, effective theme, and `Platform` operations. The core crate has no OS dependencies. A production Linux adapter should use `wayland-client`, ext-data-control for clipboard ownership/watch, and layer-shell with exclusive keyboard interactivity; it must synthesize paste through virtual-keyboard protocol and retain the prior focused surface. The default hotkey integration is a Hyprland bind that invokes the local control CLI. Other compositors can use the XDG GlobalShortcuts portal.

`flycut-windows` implements `Platform` with a topmost layered Win32 bezel and clipboard paste. Its clipboard listener filters Windows opt-out formats, and its hotkey and keyboard-hook types expose global activation and modifier-release events. It reads `AppsUseLightTheme` and the Windows accent when drawing each bezel. The Wayland compositor adapter, tray renderer, and macOS adapter remain unimplemented; the daemon does not yet wire platform events into the shared core state machine, so the checkout is not a complete clipboard replacement.

The macOS adapter lives in `crates/macos`: it watches `NSPasteboard.changeCount`, ignores the concealed and transient type markers, registers configured chords with Carbon, watches `flagsChanged` for modifier release, and pastes through CoreGraphics Cmd+V events. Its bezel is a non-activating `NSPanel` containing an appearance-based `NSVisualEffectView`. Native APIs are cfg-gated so clipboard filtering and modifier policies remain testable on Linux. A macOS run is still needed to verify AppKit rendering, event permissions, and focus preservation.

`flycut-x11` implements the same frontend boundary with XFixes selection notifications and ownership, XGrabKey activation, an override-redirect bezel window, XGrabKeyboard while visible, and XTest paste synthesis. It reuses `flycut-linux`'s CPU bezel renderer and theme resolver. With a compositing manager it selects a depth-32 ARGB visual; without one it composites onto the resolved theme background. `linux.x11_watch_primary` optionally adds PRIMARY changes to clipboard history.

The platform-free core and `flycut-ui` contract remain independent of the Wayland, X11, Windows, and macOS platform implementations.

Theme data is represented as light/dark appearance, accent, and optional explicit colors. Omarchy integration should resolve `~/.config/omarchy/current/theme`, read theme color files and watch the symlink for replacement. Other desktop environments should use portal color-scheme/accent settings; macOS should use effective appearance and accent color; Windows should use system accent and dark-mode settings. Empty config overrides mean the adapter follows those OS values.
