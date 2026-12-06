//! Tunable settings and their typed key inventory.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A typed configuration entry used to keep defaults and generated projections aligned.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Key {
    /// Dotted configuration path.
    pub path: &'static str,
    /// Value kind.
    pub kind: Kind,
    /// Human-readable purpose.
    pub doc: &'static str,
}

/// Configuration value kinds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// Boolean toggle.
    Bool,
    /// Bounded integer setting.
    Int {
        /// Inclusive minimum value.
        min: u64,
        /// Inclusive maximum value.
        max: u64,
    },
    /// Text setting.
    Text,
    /// String setting limited to a stable list of choices.
    Choice {
        /// Accepted string values.
        variants: &'static [&'static str],
    },
    /// Ordered array of structured values.
    List,
    /// Object of named structured values.
    Object,
    /// Array of strings.
    StringList,
    /// Integer without a configured bound.
    Integer,
    /// Optional text value, represented as a nullable string.
    OptionalText,
    /// Optional boolean value, represented as a nullable boolean.
    OptionalBool,
    /// Optional integer value, represented as a nullable integer.
    OptionalInteger,
}

/// All tunable configuration keys.
pub const KEYS: &[Key] = &[
    Key {
        path: "config_version",
        kind: Kind::Int { min: 1, max: CONFIG_VERSION as u64 },
        doc: "Configuration document version; older documents are migrated on load.",
    },
    Key {
        path: "linux.backend",
        kind: Kind::Text,
        doc: "Linux desktop backend: auto, wayland, gnome, or x11.",
    },
    Key {
        path: "linux.x11_watch_primary",
        kind: Kind::Bool,
        doc: "Capture X11 PRIMARY selection changes in addition to CLIPBOARD.",
    },
    Key { path: "api.http.enabled", kind: Kind::Bool, doc: "Enable the optional localhost HTTP and WebSocket API listener." },
    Key { path: "api.http.bind", kind: Kind::Text, doc: "HTTP API bind address; loopback addresses only are accepted." },
    Key { path: "api.http.port", kind: Kind::Int { min: 1, max: 65535 }, doc: "HTTP API listener port." },
    Key { path: "api.http.bearer_token_file", kind: Kind::Text, doc: "Optional bearer token file for HTTP API authentication." },
    Key { path: "api.http.cors", kind: Kind::Bool, doc: "Enable cross-origin HTTP API requests; disabled by default." },
    Key { path: "mcp.enabled", kind: Kind::Bool, doc: "Enable MCP server transports." },
    Key { path: "mcp.allow_write", kind: Kind::Bool, doc: "Allow MCP tools to mutate clipboard history or paste." },
    Key { path: "mcp.max_entries", kind: Kind::Int { min: 1, max: 500 }, doc: "Maximum entries returned by MCP history tools and resources." },
    Key { path: "mcp.redact_secrets", kind: Kind::Bool, doc: "Redact likely secrets from MCP responses." },
    Key {
        path: "hyprland.submap",
        kind: Kind::Text,
        doc: "Hyprland submap to use while the bezel is open; empty disables submap switching.",
    },
    Key {
        path: "history.remember_num",
        kind: Kind::Int { min: 1, max: 500 },
        doc: "Maximum clipboard entries retained.",
    },
    Key {
        path: "history.favorites_num",
        kind: Kind::Int { min: 1, max: 200 },
        doc: "Maximum favorite entries retained.",
    },
    Key {
        path: "history.remove_duplicates",
        kind: Kind::Bool,
        doc: "Remove a previous identical entry before recording it.",
    },
    Key {
        path: "history.paste_moves_to_top",
        kind: Kind::Bool,
        doc: "Move a pasted entry to the newest position.",
    },
    Key { path: "images.enabled", kind: Kind::Bool, doc: "Capture and display clipboard images." },
    Key { path: "images.max_bytes", kind: Kind::Int { min: 1, max: 104_857_600 }, doc: "Maximum encoded clipboard image size in bytes." },
    Key { path: "images.max_entries", kind: Kind::Int { min: 0, max: 500 }, doc: "Maximum image entries retained in history." },
    Key { path: "images.thumbnail_px", kind: Kind::Int { min: 16, max: 1024 }, doc: "Maximum thumbnail width or height in pixels." },
    Key { path: "images.preview_max_width", kind: Kind::Int { min: 1, max: 4096 }, doc: "Maximum rendered image preview width in logical pixels." },
    Key { path: "images.preview_max_height", kind: Kind::Int { min: 1, max: 4096 }, doc: "Maximum rendered image preview height in logical pixels." },
    Key { path: "images.preview_max_scale_percent", kind: Kind::Int { min: 1, max: 400 }, doc: "Maximum image preview scale as a percentage; 100 prevents upscaling." },
    Key { path: "images.mime_types", kind: Kind::Text, doc: "Comma-separated image MIME types accepted for capture." },
    Key { path: "plugins.pdf_unlock.enabled", kind: Kind::Bool, doc: "Remove PDF open passwords and owner permission restrictions before copy." },
    Key { path: "plugins.pdf_unlock.passwords", kind: Kind::StringList, doc: "Password candidates tried for encrypted PDFs, in order." },
    Key { path: "plugins.pdf_unlock.password_command", kind: Kind::StringList, doc: "Executable and arguments that print PDF password candidates, one per line." },
    Key { path: "plugins.strip_image_metadata.enabled", kind: Kind::Bool, doc: "Strip EXIF, GPS, and XMP metadata from copied images." },
    Key { path: "plugins.strip_image_metadata.kinds", kind: Kind::StringList, doc: "Clipboard kinds accepted by image metadata stripping." },
    Key { path: "plugins.image_convert.enabled", kind: Kind::Bool, doc: "Convert copied images to the configured format and maximum dimension." },
    Key { path: "plugins.image_convert.kinds", kind: Kind::StringList, doc: "Clipboard kinds accepted by image conversion." },
    Key { path: "plugins.image_convert.format", kind: Kind::Text, doc: "Output image format: png, jpeg, webp, bmp, or tiff." },
    Key { path: "plugins.image_convert.max_dimension", kind: Kind::Int { min: 0, max: 8192 }, doc: "Maximum image width or height; zero preserves the source dimensions." },
    Key { path: "plugins.color_convert.enabled", kind: Kind::Bool, doc: "Convert recognized color text and extract a palette from copied images." },
    Key { path: "plugins.color_convert.kinds", kind: Kind::StringList, doc: "Clipboard kinds accepted by color conversion." },
    Key { path: "plugins.color_convert.format", kind: Kind::Choice { variants: &["hex", "rgb", "hsl", "oklch", "palette"] }, doc: "Output color notation, or palette for image entries." },
    Key { path: "plugins.url_clean.enabled", kind: Kind::Bool, doc: "Remove common tracking parameters from copied URLs." },
    Key { path: "plugins.url_clean.kinds", kind: Kind::StringList, doc: "Clipboard kinds accepted by URL cleanup." },
    Key { path: "plugins.redact_secrets.enabled", kind: Kind::Bool, doc: "Redact recognized API keys and tokens from copied text." },
    Key { path: "plugins.redact_secrets.kinds", kind: Kind::StringList, doc: "Clipboard kinds accepted by secret redaction." },
    Key { path: "ui.style.preset", kind: Kind::Choice { variants: &["none", "compact", "comfortable", "flycut-classic", "omarchy"] }, doc: "Visual preset: none, compact, comfortable, flycut-classic, or omarchy." },
    Key { path: "ui.style.density", kind: Kind::Choice { variants: &["compact", "comfortable", "spacious"] }, doc: "Base spacing density for UI elements." },
    Key { path: "bezel.border_color", kind: Kind::Text, doc: "Bezel outline color, or theme to inherit." },
    Key { path: "bezel.styles.text.foreground", kind: Kind::OptionalText, doc: "Text-kind foreground override." },
    Key { path: "bezel.styles.text.background", kind: Kind::OptionalText, doc: "Text-kind background override." },
    Key { path: "bezel.styles.text.font_family", kind: Kind::OptionalText, doc: "Text-kind font family override." },
    Key { path: "bezel.styles.text.font_size", kind: Kind::OptionalInteger, doc: "Text-kind font size override in logical pixels." },
    Key { path: "bezel.styles.url.foreground", kind: Kind::OptionalText, doc: "URL-kind foreground override." },
    Key { path: "bezel.styles.url.background", kind: Kind::OptionalText, doc: "URL-kind background override." },
    Key { path: "bezel.styles.url.font_family", kind: Kind::OptionalText, doc: "URL-kind font family override." },
    Key { path: "bezel.styles.url.font_size", kind: Kind::OptionalInteger, doc: "URL-kind font size override in logical pixels." },
    Key { path: "bezel.styles.code.foreground", kind: Kind::OptionalText, doc: "Code-kind foreground override." },
    Key { path: "bezel.styles.code.background", kind: Kind::OptionalText, doc: "Code-kind background override." },
    Key { path: "bezel.styles.code.font_family", kind: Kind::OptionalText, doc: "Code-kind font family override." },
    Key { path: "bezel.styles.code.font_size", kind: Kind::OptionalInteger, doc: "Code-kind font size override in logical pixels." },
    Key { path: "bezel.styles.path.foreground", kind: Kind::OptionalText, doc: "Path-kind foreground override." },
    Key { path: "bezel.styles.path.background", kind: Kind::OptionalText, doc: "Path-kind background override." },
    Key { path: "bezel.styles.path.font_family", kind: Kind::OptionalText, doc: "Path-kind font family override." },
    Key { path: "bezel.styles.path.font_size", kind: Kind::OptionalInteger, doc: "Path-kind font size override in logical pixels." },
    Key { path: "bezel.styles.email.foreground", kind: Kind::OptionalText, doc: "Email-kind foreground override." },
    Key { path: "bezel.styles.email.background", kind: Kind::OptionalText, doc: "Email-kind background override." },
    Key { path: "bezel.styles.email.font_family", kind: Kind::OptionalText, doc: "Email-kind font family override." },
    Key { path: "bezel.styles.email.font_size", kind: Kind::OptionalInteger, doc: "Email-kind font size override in logical pixels." },
    Key { path: "bezel.styles.color.foreground", kind: Kind::OptionalText, doc: "Color-kind foreground override." },
    Key { path: "bezel.styles.color.background", kind: Kind::OptionalText, doc: "Color-kind background override." },
    Key { path: "bezel.styles.color.font_family", kind: Kind::OptionalText, doc: "Color-kind font family override." },
    Key { path: "bezel.styles.color.font_size", kind: Kind::OptionalInteger, doc: "Color-kind font size override in logical pixels." },
    Key { path: "bezel.styles.number.foreground", kind: Kind::OptionalText, doc: "Number-kind foreground override." },
    Key { path: "bezel.styles.number.background", kind: Kind::OptionalText, doc: "Number-kind background override." },
    Key { path: "bezel.styles.number.font_family", kind: Kind::OptionalText, doc: "Number-kind font family override." },
    Key { path: "bezel.styles.number.font_size", kind: Kind::OptionalInteger, doc: "Number-kind font size override in logical pixels." },
    Key { path: "bezel.styles.image.foreground", kind: Kind::OptionalText, doc: "Image-kind foreground override." },
    Key { path: "bezel.styles.image.background", kind: Kind::OptionalText, doc: "Image-kind background override." },
    Key { path: "bezel.styles.image.font_family", kind: Kind::OptionalText, doc: "Image-kind font family override." },
    Key { path: "bezel.styles.image.font_size", kind: Kind::OptionalInteger, doc: "Image-kind font size override in logical pixels." },
    Key { path: "bezel.styles.empty.foreground", kind: Kind::OptionalText, doc: "Empty-kind foreground override." },
    Key { path: "bezel.styles.empty.background", kind: Kind::OptionalText, doc: "Empty-kind background override." },
    Key { path: "bezel.styles.empty.font_family", kind: Kind::OptionalText, doc: "Empty-kind font family override." },
    Key { path: "bezel.styles.empty.font_size", kind: Kind::OptionalInteger, doc: "Empty-kind font size override in logical pixels." },
    Key { path: "bezel.border_opacity", kind: Kind::Int { min: 0, max: 100 }, doc: "Bezel outline opacity percentage." },
    Key { path: "bezel.background_opacity", kind: Kind::Int { min: 0, max: 100 }, doc: "Bezel background opacity percentage." },
    Key { path: "bezel.text_opacity", kind: Kind::Int { min: 0, max: 100 }, doc: "Bezel text and icon opacity percentage." },
    Key { path: "bezel.blur_hint", kind: Kind::Bool, doc: "Request compositor blur behind the bezel where supported." },
    Key { path: "shadow.enabled", kind: Kind::Bool, doc: "Draw a shadow under UI surfaces." },
    Key { path: "shadow.blur", kind: Kind::Int { min: 0, max: 128 }, doc: "Shadow blur radius in logical pixels." },
    Key { path: "shadow.offset_x", kind: Kind::Int { min: 0, max: 128 }, doc: "Shadow horizontal offset in logical pixels." },
    Key { path: "shadow.offset_y", kind: Kind::Int { min: 0, max: 128 }, doc: "Shadow vertical offset in logical pixels." },
    Key { path: "shadow.color", kind: Kind::Text, doc: "Shadow color, or theme to inherit." },
    Key { path: "shadow.opacity", kind: Kind::Int { min: 0, max: 100 }, doc: "Shadow opacity percentage." },
    Key { path: "colors.accent", kind: Kind::Text, doc: "Accent color override, or theme to inherit." },
    Key { path: "colors.muted", kind: Kind::Text, doc: "Muted text color override, or theme to inherit." },
    Key { path: "colors.surface", kind: Kind::Text, doc: "Surface color override, or theme to inherit." },
    Key { path: "colors.selection", kind: Kind::Text, doc: "Selection color override, or theme to inherit." },
    Key { path: "colors.keycap_bg", kind: Kind::Text, doc: "Keycap fill override, or theme to inherit." },
    Key { path: "colors.keycap_fg", kind: Kind::Text, doc: "Keycap text override, or theme to inherit." },
    Key { path: "colors.rail_active", kind: Kind::Text, doc: "Active rail tick color override, or theme to inherit." },
    Key { path: "colors.rail_inactive", kind: Kind::Text, doc: "Inactive rail tick color override, or theme to inherit." },
    Key { path: "fonts.chip.family", kind: Kind::Text, doc: "Chip font family, or theme to inherit." },
    Key { path: "fonts.chip.size", kind: Kind::Int { min: 0, max: 128 }, doc: "Chip font size in logical pixels; 0 follows the base element size." },
    Key { path: "fonts.chip.weight", kind: Kind::Text, doc: "Chip font weight." },
    Key { path: "fonts.body.family", kind: Kind::Text, doc: "Body font family, or theme to inherit." },
    Key { path: "fonts.body.size", kind: Kind::Int { min: 0, max: 128 }, doc: "Body font size in logical pixels; 0 follows the base element size." },
    Key { path: "fonts.body.weight", kind: Kind::Text, doc: "Body font weight." },
    Key { path: "fonts.meta.family", kind: Kind::Text, doc: "Meta font family, or theme to inherit." },
    Key { path: "fonts.meta.size", kind: Kind::Int { min: 0, max: 128 }, doc: "Meta font size in logical pixels; 0 follows the base element size." },
    Key { path: "fonts.meta.weight", kind: Kind::Text, doc: "Meta font weight." },
    Key { path: "fonts.counter.family", kind: Kind::Text, doc: "Counter font family, or theme to inherit." },
    Key { path: "fonts.counter.size", kind: Kind::Int { min: 0, max: 128 }, doc: "Counter font size in logical pixels; 0 follows the base element size." },
    Key { path: "fonts.counter.weight", kind: Kind::Text, doc: "Counter font weight." },
    Key { path: "fonts.hints.family", kind: Kind::Text, doc: "Hint font family, or theme to inherit." },
    Key { path: "fonts.hints.size", kind: Kind::Int { min: 0, max: 128 }, doc: "Hint font size in logical pixels; 0 follows the base element size." },
    Key { path: "fonts.hints.weight", kind: Kind::Text, doc: "Hint font weight." },
    Key { path: "fonts.keycaps.family", kind: Kind::Text, doc: "Keycap font family, or theme to inherit." },
    Key { path: "fonts.keycaps.size", kind: Kind::Int { min: 0, max: 128 }, doc: "Keycap font size in logical pixels; 0 follows the base element size." },
    Key { path: "fonts.keycaps.weight", kind: Kind::Text, doc: "Keycap font weight." },
    Key { path: "position.anchor", kind: Kind::Choice { variants: &["center", "top", "bottom", "cursor"] }, doc: "Surface anchor: center, top, bottom, or cursor." },
    Key { path: "position.x_offset", kind: Kind::Int { min: 0, max: 8192 }, doc: "Horizontal position offset in logical pixels." },
    Key { path: "position.y_offset", kind: Kind::Int { min: 0, max: 8192 }, doc: "Vertical position offset in logical pixels." },
    Key { path: "position.monitor", kind: Kind::Text, doc: "Target monitor: focused, primary, or a display name." },
    Key { path: "animation.fade_in_ms", kind: Kind::Int { min: 0, max: 5000 }, doc: "Fade in duration in milliseconds." },
    Key { path: "animation.fade_out_ms", kind: Kind::Int { min: 0, max: 5000 }, doc: "Fade out duration in milliseconds." },
    Key { path: "ui.keys.older", kind: Kind::Text, doc: "Bezel binding that selects an older entry." },
    Key { path: "ui.keys.newer", kind: Kind::Text, doc: "Bezel binding that selects a newer entry." },
    Key { path: "ui.keys.page_older", kind: Kind::Text, doc: "Bezel binding that jumps ten entries older." },
    Key { path: "ui.keys.page_newer", kind: Kind::Text, doc: "Bezel binding that jumps ten entries newer." },
    Key { path: "ui.keys.first", kind: Kind::Text, doc: "Bezel binding that selects the first entry." },
    Key { path: "ui.keys.last", kind: Kind::Text, doc: "Bezel binding that selects the last entry." },
    Key { path: "ui.keys.delete", kind: Kind::Text, doc: "Bezel binding that deletes the selected entry." },
    Key { path: "ui.keys.paste", kind: Kind::Text, doc: "Bezel binding that pastes the selected entry." },
    Key { path: "ui.keys.cancel", kind: Kind::Text, doc: "Bezel binding that cancels the selection." },
    Key { path: "ui.keys.favorite", kind: Kind::Text, doc: "Bezel binding that toggles favorite state." },
    Key { path: "ui.hints", kind: Kind::List, doc: "Ordered bezel footer hints, referencing key actions or literal keycaps." },
    Key { path: "ui.labels", kind: Kind::Object, doc: "User-facing text and format strings displayed in the bezel." },
    Key { path: "bezel.show_kind_chip", kind: Kind::Bool, doc: "Show the selected entry kind chip." },
    Key { path: "bezel.show_sticky_chip", kind: Kind::Bool, doc: "Show the sticky mode chip." },
    Key { path: "bezel.show_position", kind: Kind::Bool, doc: "Show the selected position in history." },
    Key { path: "bezel.stealth", kind: Kind::Bool, doc: "Browse and paste history without ever displaying the bezel." },
    Key { path: "bezel.elements.panel.visible", kind: Kind::OptionalBool, doc: "Show the panel surface." },
    Key { path: "bezel.elements.panel.background", kind: Kind::OptionalText, doc: "Panel background color." },
    Key { path: "bezel.elements.panel.opacity", kind: Kind::OptionalInteger, doc: "Panel background opacity percentage." },
    Key { path: "bezel.elements.panel.radius", kind: Kind::OptionalInteger, doc: "Panel corner radius in logical pixels." },
    Key { path: "bezel.elements.border.visible", kind: Kind::OptionalBool, doc: "Show the panel border." },
    Key { path: "bezel.elements.border.foreground", kind: Kind::OptionalText, doc: "Panel border color." },
    Key { path: "bezel.elements.border.opacity", kind: Kind::OptionalInteger, doc: "Panel border opacity percentage." },
    Key { path: "bezel.elements.border.size", kind: Kind::OptionalInteger, doc: "Panel border thickness in logical pixels." },
    Key { path: "bezel.elements.shadow.visible", kind: Kind::OptionalBool, doc: "Show the panel shadow." },
    Key { path: "bezel.elements.shadow.foreground", kind: Kind::OptionalText, doc: "Panel shadow color." },
    Key { path: "bezel.elements.shadow.opacity", kind: Kind::OptionalInteger, doc: "Panel shadow opacity percentage." },
    Key { path: "bezel.elements.header.visible", kind: Kind::OptionalBool, doc: "Show the header row." },
    Key { path: "bezel.elements.kind_chip.visible", kind: Kind::OptionalBool, doc: "Show the entry type chip." },
    Key { path: "bezel.elements.kind_chip.foreground", kind: Kind::OptionalText, doc: "Entry type chip text color." },
    Key { path: "bezel.elements.kind_chip.background", kind: Kind::OptionalText, doc: "Entry type chip background color." },
    Key { path: "bezel.elements.sticky_chip.visible", kind: Kind::OptionalBool, doc: "Show the sticky mode chip." },
    Key { path: "bezel.elements.position.visible", kind: Kind::OptionalBool, doc: "Show the selected position text." },
    Key { path: "bezel.elements.position.foreground", kind: Kind::OptionalText, doc: "Selected position text color." },
    Key { path: "bezel.elements.body.visible", kind: Kind::OptionalBool, doc: "Show the clipboard entry body." },
    Key { path: "bezel.elements.body.foreground", kind: Kind::OptionalText, doc: "Clipboard body text color." },
    Key { path: "bezel.elements.body.background", kind: Kind::OptionalText, doc: "Clipboard body background color." },
    Key { path: "bezel.elements.body.opacity", kind: Kind::OptionalInteger, doc: "Clipboard body opacity percentage." },
    Key { path: "bezel.elements.body.font_family", kind: Kind::OptionalText, doc: "Clipboard body font family." },
    Key { path: "bezel.elements.body.font_size", kind: Kind::OptionalInteger, doc: "Clipboard body font size in logical pixels." },
    Key { path: "bezel.elements.meta.visible", kind: Kind::OptionalBool, doc: "Show the metadata line." },
    Key { path: "bezel.elements.meta.foreground", kind: Kind::OptionalText, doc: "Metadata text color." },
    Key { path: "bezel.elements.rail.visible", kind: Kind::OptionalBool, doc: "Show the history rail." },
    Key { path: "bezel.elements.rail.foreground", kind: Kind::OptionalText, doc: "Inactive history rail color." },
    Key { path: "bezel.elements.rail.selected", kind: Kind::OptionalText, doc: "Selected history tick color." },
    Key { path: "bezel.elements.hints.visible", kind: Kind::OptionalBool, doc: "Show keyboard hints." },
    Key { path: "bezel.elements.hints.foreground", kind: Kind::OptionalText, doc: "Keyboard hint text color." },
    Key { path: "bezel.elements.keycaps.visible", kind: Kind::OptionalBool, doc: "Show hint keycaps." },
    Key { path: "bezel.elements.keycaps.foreground", kind: Kind::OptionalText, doc: "Hint keycap text color." },
    Key { path: "bezel.elements.keycaps.background", kind: Kind::OptionalText, doc: "Hint keycap fill color." },
    Key { path: "bezel.elements.image_frame.visible", kind: Kind::OptionalBool, doc: "Show the image preview frame." },
    Key { path: "bezel.elements.image_frame.foreground", kind: Kind::OptionalText, doc: "Image preview frame color." },
    Key { path: "tray.display_num", kind: Kind::Int { min: 1, max: 50 }, doc: "Number of history entries listed by the tray." },
    Key { path: "tray.display_len", kind: Kind::Int { min: 1, max: 500 }, doc: "Maximum characters shown in a tray row." },
    Key { path: "tray.icon", kind: Kind::Text, doc: "Tray icon choice or theme to inherit." },
    Key { path: "settings.background", kind: Kind::Text, doc: "Settings surface color, or theme to inherit." },
    Key { path: "settings.foreground", kind: Kind::Text, doc: "Settings text color, or theme to inherit." },
    Key { path: "settings.font_family", kind: Kind::Text, doc: "Settings font family, or theme to inherit." },
    Key { path: "settings.font_size", kind: Kind::Int { min: 6, max: 128 }, doc: "Settings font size in logical pixels." },
    Key { path: "settings.recommended_preset", kind: Kind::Text, doc: "Non-binding preset recommendation for settings; empty means none." },
    Key { path: "stats.enabled", kind: Kind::Bool, doc: "Collect local aggregate usage statistics; disabled by default." },
    Key { path: "stats.retention_days", kind: Kind::Int { min: 1, max: 3650 }, doc: "Number of days of aggregate usage statistics to retain." },
    Key { path: "hooks.rules", kind: Kind::List, doc: "Ordered hook rule list; executable hooks are disabled by default." },
    Key { path: "hooks.rules[].name", kind: Kind::Text, doc: "Hook rule label." },
    Key { path: "hooks.rules[].event", kind: Kind::Choice { variants: &["pre_copy", "post_copy", "pre_paste", "post_paste", "content_match"] }, doc: "Hook lifecycle event." },
    Key { path: "hooks.rules[].executable", kind: Kind::Text, doc: "Hook executable path or command name." },
    Key { path: "hooks.rules[].args", kind: Kind::StringList, doc: "Hook executable arguments." },
    Key { path: "hooks.rules[].enabled", kind: Kind::Bool, doc: "Allow this executable hook to run." },
    Key { path: "hooks.rules[].timeout_ms", kind: Kind::Int { min: 1, max: 600_000 }, doc: "Maximum hook process runtime in milliseconds." },
    Key { path: "hooks.rules[].failure_policy", kind: Kind::Choice { variants: &["fail_open", "fail_closed"] }, doc: "Behavior when a hook fails." },
    Key { path: "hooks.rules[].order", kind: Kind::Integer, doc: "Ordering among hook rules for an event." },
    Key { path: "hooks.rules[].regex", kind: Kind::OptionalText, doc: "Optional text regular expression." },
    Key { path: "hooks.rules[].mime", kind: Kind::OptionalText, doc: "Optional exact MIME filter." },
    Key { path: "hooks.rules[].min_length", kind: Kind::OptionalInteger, doc: "Optional minimum text length." },
    Key { path: "hooks.rules[].max_length", kind: Kind::OptionalInteger, doc: "Optional maximum text length." },
    Key { path: "hooks.rules[].source_app", kind: Kind::OptionalText, doc: "Optional source application substring." },
    Key { path: "hooks.rules[].window_class", kind: Kind::OptionalText, doc: "Optional source window class substring." },
    Key { path: "hooks.rules[].secret_hint", kind: Kind::OptionalBool, doc: "Optional secret hint filter." },
    Key { path: "providers.external", kind: Kind::List, doc: "Configured external metadata providers, disabled by default." },
    Key { path: "providers.external[].id", kind: Kind::Text, doc: "Stable identifier used in metadata claim provenance." },
    Key { path: "providers.external[].version", kind: Kind::Text, doc: "Provider version used to invalidate cached claims." },
    Key { path: "providers.external[].command", kind: Kind::Text, doc: "Executable path or command name, invoked without a shell." },
    Key { path: "providers.external[].args", kind: Kind::StringList, doc: "Arguments passed to the executable." },
    Key { path: "providers.external[].claim_keys", kind: Kind::StringList, doc: "Claim keys the provider may produce and receives in its request." },
    Key { path: "providers.external[].input_bytes", kind: Kind::Int { min: 1, max: 16_777_216 }, doc: "Maximum serialized provider input size in bytes." },
    Key { path: "providers.external[].output_bytes", kind: Kind::Int { min: 1, max: 16_777_216 }, doc: "Maximum serialized provider output size in bytes." },
    Key { path: "providers.external[].timeout_ms", kind: Kind::Int { min: 1, max: 600_000 }, doc: "Maximum provider runtime in milliseconds." },
    Key { path: "providers.external[].enabled", kind: Kind::Bool, doc: "Allow this external metadata provider to run." },
    Key { path: "modifiers.enabled", kind: Kind::Bool, doc: "Offer live paste modifiers while the bezel chord is held (platform input arrives per backend)." },
    Key { path: "modifiers.release_policy", kind: Kind::Choice { variants: &["paste", "cancel"] }, doc: "What releasing the activation chord does during a modifier session." },
    Key { path: "modifiers.slots", kind: Kind::List, doc: "Modifier slots, each toggled by one configured key while the chord is held." },
    Key { path: "modifiers.slots[].id", kind: Kind::Text, doc: "Stable slot identifier referenced by modifier items." },
    Key { path: "modifiers.slots[].key", kind: Kind::Text, doc: "Modifier key that toggles this slot: shift, ctrl, alt, super, or a left_/right_ variant." },
    Key { path: "modifiers.slots[].mode", kind: Kind::Choice { variants: &["exclusive", "multi"] }, doc: "Exclusive cycles one modifier at a time; multi toggles every available modifier together." },
    Key { path: "modifiers.slots[].selection_policy", kind: Kind::Choice { variants: &["reset", "carry"] }, doc: "Whether slot choices reset or carry over when the selected entry changes." },
    Key { path: "modifiers.slots[].allow_chord_modifier", kind: Kind::Bool, doc: "Allow a key that is part of the activation chord; it toggles on an in-session release/re-press edge." },
    Key { path: "modifiers.items", kind: Kind::List, doc: "Enabled modifiers and the slot each one occupies." },
    Key { path: "modifiers.items[].id", kind: Kind::Text, doc: "Registered modifier ID without the modifier. prefix, such as code.pretty." },
    Key { path: "modifiers.items[].enabled", kind: Kind::Bool, doc: "Offer this modifier." },
    Key { path: "modifiers.items[].slot", kind: Kind::Text, doc: "Slot ID that toggles this modifier." },
    Key { path: "modifiers.items[].when_kind", kind: Kind::StringList, doc: "Entry kinds the modifier applies to; empty uses the registered default." },
    Key { path: "modifiers.items[].when_subtype", kind: Kind::StringList, doc: "Resolved subtypes the modifier applies to; empty uses the registered default." },
    Key { path: "modifiers.items[].when_metadata", kind: Kind::StringList, doc: "Metadata predicates (claim key or claim key.field) that must hold; empty uses the registered default." },
    Key { path: "modifiers.items[].pipeline", kind: Kind::StringList, doc: "Ordered transform references; empty uses the registered default pipeline." },
    Key { path: "modifiers.items[].required", kind: Kind::Bool, doc: "Block paste when this modifier fails instead of keeping the unmodified preview." },
    Key { path: "transforms.enabled", kind: Kind::Bool, doc: "Enable clipboard transforms." },
    Key { path: "transforms.pipeline_on_copy", kind: Kind::Bool, doc: "Apply configured transform pipeline to captured entries." },
    Key { path: "transforms.pipeline_on_paste", kind: Kind::Bool, doc: "Apply configured transform pipeline before pasting entries." },
    Key { path: "transforms.copy_pipeline", kind: Kind::StringList, doc: "Ordered transform names applied on capture." },
    Key { path: "transforms.paste_pipeline", kind: Kind::StringList, doc: "Ordered transform names applied on paste." },
    Key { path: "transforms.bezel_key", kind: Kind::Text, doc: "Key that cycles clipboard transforms in the bezel." },
    Key { path: "transforms.custom", kind: Kind::List, doc: "Custom script transforms; executable scripts are disabled by default." },
    Key { path: "transforms.custom[].name", kind: Kind::Text, doc: "Custom transform label used in pipelines." },
    Key { path: "transforms.custom[].executable", kind: Kind::Text, doc: "Custom transform executable." },
    Key { path: "transforms.custom[].args", kind: Kind::StringList, doc: "Custom transform arguments." },
    Key { path: "transforms.custom[].enabled", kind: Kind::Bool, doc: "Allow this custom transform to execute." },
    Key { path: "transforms.custom[].timeout_ms", kind: Kind::Int { min: 1, max: 600_000 }, doc: "Maximum custom transform runtime." },
    Key { path: "transforms.custom[].regex", kind: Kind::OptionalText, doc: "Optional content regular expression filter." },
    Key { path: "transforms.custom[].source_app", kind: Kind::OptionalText, doc: "Optional source application substring filter." },
    Key { path: "transforms.custom[].window_class", kind: Kind::OptionalText, doc: "Optional target window class substring filter." },
    Key { path: "transforms.custom[].kinds", kind: Kind::StringList, doc: "Entry kinds accepted by this transform; empty matches all." },
    Key { path: "transforms.custom[].mime", kind: Kind::OptionalText, doc: "Optional MIME glob accepted by this transform." },
    Key { path: "transforms.custom[].failure_policy", kind: Kind::Choice { variants: &["fail_open", "fail_closed"] }, doc: "Behavior when the transform fails." },
    Key {
        path: "bezel.display_num",
        kind: Kind::Int { min: 1, max: 50 },
        doc: "Number of history entries listed by the tray.",
    },
    Key {
        path: "bezel.display_len",
        kind: Kind::Int { min: 1, max: 500 },
        doc: "Maximum characters shown in a bezel row.",
    },
    Key {
        path: "bezel.sticky",
        kind: Kind::Bool,
        doc: "Keep the bezel open until Return or Escape.",
    },
    Key {
        path: "bezel.wraparound",
        kind: Kind::Bool,
        doc: "Wrap cycling at the oldest and newest entries.",
    },
    Key {
        path: "bezel.opacity",
        kind: Kind::Int { min: 0, max: 100 },
        doc: "Bezel background opacity percentage.",
    },
    Key {
        path: "bezel.corner_radius",
        kind: Kind::Int { min: 0, max: 64 },
        doc: "Bezel corner radius in logical pixels.",
    },
    Key {
        path: "bezel.font_size",
        kind: Kind::Int { min: 8, max: 64 },
        doc: "Bezel font size in logical pixels.",
    },
    Key {
        path: "bezel.unheld",
        kind: Kind::Text,
        doc: "When the bezel opens with no modifier held: sticky (stay until Return, Escape or a click) or paste (paste at once).",
    },
    Key {
        path: "bezel.vertical_anchor",
        kind: Kind::Int { min: 0, max: 100 },
        doc: "Vertical centre of the bezel as a percentage of the output height.",
    },
    Key {
        path: "bezel.width_em",
        kind: Kind::Int { min: 20, max: 60 },
        doc: "Bezel width in multiples of the font size, capped at 90% of the output.",
    },
    Key {
        path: "bezel.body_lines",
        kind: Kind::Int { min: 1, max: 24 },
        doc: "Visual lines of the entry shown before truncation.",
    },
    Key {
        path: "bezel.body_chars",
        kind: Kind::Int { min: 50, max: 5_000 },
        doc: "Characters of the entry laid out before truncation.",
    },
    Key { path: "bezel.screen_inset", kind: Kind::Int { min: 0, max: 128 }, doc: "Minimum bezel inset from each output edge in logical pixels." },
    Key { path: "bezel.padding_x", kind: Kind::Int { min: 0, max: 128 }, doc: "Horizontal bezel content padding in logical pixels." },
    Key { path: "bezel.padding_y", kind: Kind::Int { min: 0, max: 128 }, doc: "Vertical bezel content padding in logical pixels." },
    Key { path: "bezel.section_gap", kind: Kind::Int { min: 0, max: 128 }, doc: "Gap between bezel content sections in logical pixels." },
    Key { path: "bezel.line_height_percent", kind: Kind::Int { min: 100, max: 250 }, doc: "Body line height as a percentage of the base font size." },
    Key { path: "bezel.min_width_px", kind: Kind::Int { min: 1, max: 4096 }, doc: "Minimum bezel width in logical pixels." },
    Key { path: "bezel.max_width_px", kind: Kind::Int { min: 1, max: 8192 }, doc: "Maximum bezel width in logical pixels." },
    Key { path: "bezel.rail_height", kind: Kind::Int { min: 1, max: 128 }, doc: "History rail band height in logical pixels." },
    Key { path: "bezel.rail_gap", kind: Kind::Int { min: 0, max: 64 }, doc: "Gap between history rail ticks in logical pixels." },
    Key { path: "bezel.rail_tick_width", kind: Kind::Int { min: 1, max: 64 }, doc: "Width of each history rail tick in logical pixels." },
    Key { path: "bezel.chip_padding", kind: Kind::Int { min: 0, max: 64 }, doc: "Horizontal padding inside type and sticky chips in logical pixels." },
    Key { path: "bezel.chip_radius", kind: Kind::Int { min: 0, max: 64 }, doc: "Corner radius of type and sticky chips in logical pixels." },
    Key { path: "bezel.keycap_padding", kind: Kind::Int { min: 0, max: 64 }, doc: "Horizontal padding inside hint keycaps in logical pixels." },
    Key { path: "bezel.keycap_radius", kind: Kind::Int { min: 0, max: 64 }, doc: "Corner radius of hint keycaps in logical pixels." },
    Key { path: "bezel.keycap_border_width", kind: Kind::Int { min: 0, max: 8 }, doc: "Hint keycap outline width in logical pixels." },
    Key {
        path: "bezel.border_width",
        kind: Kind::Int { min: 0, max: 4 },
        doc: "Bezel outline width in logical pixels.",
    },
    Key {
        path: "bezel.shadow",
        kind: Kind::Bool,
        doc: "Draw the layered shadow under the bezel.",
    },
    Key {
        path: "bezel.show_meta",
        kind: Kind::Bool,
        doc: "Show the size line under the entry.",
    },
    Key {
        path: "bezel.show_rail",
        kind: Kind::Bool,
        doc: "Show the history rail, one tick per entry.",
    },
    Key {
        path: "bezel.show_hints",
        kind: Kind::Bool,
        doc: "Show the key hint row.",
    },
    Key { path: "bezel.show_modifier_hint", kind: Kind::Bool, doc: "Show modifier availability and discovery hints in the bezel." },
    Key {
        path: "bezel.foreground",
        kind: Kind::Text,
        doc: "Optional foreground color override; empty follows the OS theme.",
    },
    Key {
        path: "bezel.background",
        kind: Kind::Text,
        doc: "Optional background color override; empty follows the OS theme.",
    },
    Key {
        path: "hotkey.linux",
        kind: Kind::Text,
        doc: "Linux global hotkey shown in the Hyprland snippet.",
    },
    Key {
        path: "hotkey.macos",
        kind: Kind::Text,
        doc: "macOS global hotkey.",
    },
    Key {
        path: "hotkey.windows",
        kind: Kind::Text,
        doc: "Windows global hotkey.",
    },
    Key {
        path: "paste.default_chord",
        kind: Kind::Text,
        doc: "Default paste chord for applications without an override.",
    },
    Key {
        path: "paste.super_v_classes",
        kind: Kind::Text,
        doc: "Window classes that use SUPER+V for paste.",
    },
    Key {
        path: "paste.terminal_classes",
        kind: Kind::Text,
        doc: "Window classes that use SHIFT+Insert for paste.",
    },
    Key {
        path: "paste.super_v_chord",
        kind: Kind::Text,
        doc: "Paste chord used by super_v_classes.",
    },
    Key {
        path: "paste.terminal_chord",
        kind: Kind::Text,
        doc: "Paste chord used by terminal_classes.",
    },
    Key {
        path: "paste.settle_delay_ms",
        kind: Kind::Int { min: 0, max: 2_000 },
        doc: "Delay after the bezel closes before synthesizing the paste chord.",
    },
    Key {
        path: "paste.terminal_tags",
        kind: Kind::Text,
        doc: "Hyprland window tags (Omarchy tags terminals 'terminal') that use terminal_chord.",
    },
    Key {
        path: "paste.set_primary",
        kind: Kind::Bool,
        doc: "Also set the primary selection before pasting, for apps whose Shift+Insert pastes PRIMARY.",
    },
    Key {
        path: "theme.font_ui",
        kind: Kind::Text,
        doc: "Interface font family; empty follows the OS (the terminal monospace font on Omarchy).",
    },
    Key {
        path: "theme.font_mono",
        kind: Kind::Text,
        doc: "Code font family; empty follows the OS monospace font.",
    },
    Key {
        path: "a11y.enforce_contrast",
        kind: Kind::Bool,
        doc: "Nudge theme colours and raise bezel opacity until text meets the contrast targets.",
    },
    Key {
        path: "a11y.min_contrast",
        kind: Kind::Int { min: 3, max: 21 },
        doc: "Primary text contrast target N:1 over the worst-case backdrop.",
    },
    Key {
        path: "log.level",
        kind: Kind::Text,
        doc: "Daemon log filter (error, warn, info, debug, trace or a tracing directive); RUST_LOG wins when set.",
    },
    Key {
        path: "performance.test_suite_mean_max_ms",
        kind: Kind::Int { min: 1, max: 600_000 },
        doc: "Maximum mean runtime of the warmed full test suite measured by Hyperfine.",
    },
    Key {
        path: "performance.hotkey_to_bezel_p95_ms",
        kind: Kind::Int { min: 1, max: 10_000 },
        doc: "P95 target from hotkey activation to the first visible bezel frame.",
    },
    Key {
        path: "performance.release_to_paste_p95_ms",
        kind: Kind::Int { min: 1, max: 10_000 },
        doc: "P95 target from hotkey release to the synthesized paste chord.",
    },
    Key { path: "bezel.styles.text.visible", kind: Kind::OptionalBool, doc: "Text kind visibility override." },
    Key { path: "bezel.styles.text.opacity", kind: Kind::OptionalInteger, doc: "Text kind opacity percentage override." },
    Key { path: "bezel.styles.text.font_weight", kind: Kind::OptionalText, doc: "Text kind font weight override." },
    Key { path: "bezel.styles.text.padding", kind: Kind::OptionalInteger, doc: "Text kind padding override in logical pixels." },
    Key { path: "bezel.styles.text.radius", kind: Kind::OptionalInteger, doc: "Text kind corner radius override in logical pixels." },
    Key { path: "bezel.styles.text.border", kind: Kind::OptionalInteger, doc: "Text kind border width override in logical pixels." },
    Key { path: "bezel.styles.url.visible", kind: Kind::OptionalBool, doc: "Url kind visibility override." },
    Key { path: "bezel.styles.url.opacity", kind: Kind::OptionalInteger, doc: "Url kind opacity percentage override." },
    Key { path: "bezel.styles.url.font_weight", kind: Kind::OptionalText, doc: "Url kind font weight override." },
    Key { path: "bezel.styles.url.padding", kind: Kind::OptionalInteger, doc: "Url kind padding override in logical pixels." },
    Key { path: "bezel.styles.url.radius", kind: Kind::OptionalInteger, doc: "Url kind corner radius override in logical pixels." },
    Key { path: "bezel.styles.url.border", kind: Kind::OptionalInteger, doc: "Url kind border width override in logical pixels." },
    Key { path: "bezel.styles.code.visible", kind: Kind::OptionalBool, doc: "Code kind visibility override." },
    Key { path: "bezel.styles.code.opacity", kind: Kind::OptionalInteger, doc: "Code kind opacity percentage override." },
    Key { path: "bezel.styles.code.font_weight", kind: Kind::OptionalText, doc: "Code kind font weight override." },
    Key { path: "bezel.styles.code.padding", kind: Kind::OptionalInteger, doc: "Code kind padding override in logical pixels." },
    Key { path: "bezel.styles.code.radius", kind: Kind::OptionalInteger, doc: "Code kind corner radius override in logical pixels." },
    Key { path: "bezel.styles.code.border", kind: Kind::OptionalInteger, doc: "Code kind border width override in logical pixels." },
    Key { path: "bezel.styles.path.visible", kind: Kind::OptionalBool, doc: "Path kind visibility override." },
    Key { path: "bezel.styles.path.opacity", kind: Kind::OptionalInteger, doc: "Path kind opacity percentage override." },
    Key { path: "bezel.styles.path.font_weight", kind: Kind::OptionalText, doc: "Path kind font weight override." },
    Key { path: "bezel.styles.path.padding", kind: Kind::OptionalInteger, doc: "Path kind padding override in logical pixels." },
    Key { path: "bezel.styles.path.radius", kind: Kind::OptionalInteger, doc: "Path kind corner radius override in logical pixels." },
    Key { path: "bezel.styles.path.border", kind: Kind::OptionalInteger, doc: "Path kind border width override in logical pixels." },
    Key { path: "bezel.styles.email.visible", kind: Kind::OptionalBool, doc: "Email kind visibility override." },
    Key { path: "bezel.styles.email.opacity", kind: Kind::OptionalInteger, doc: "Email kind opacity percentage override." },
    Key { path: "bezel.styles.email.font_weight", kind: Kind::OptionalText, doc: "Email kind font weight override." },
    Key { path: "bezel.styles.email.padding", kind: Kind::OptionalInteger, doc: "Email kind padding override in logical pixels." },
    Key { path: "bezel.styles.email.radius", kind: Kind::OptionalInteger, doc: "Email kind corner radius override in logical pixels." },
    Key { path: "bezel.styles.email.border", kind: Kind::OptionalInteger, doc: "Email kind border width override in logical pixels." },
    Key { path: "bezel.styles.color.visible", kind: Kind::OptionalBool, doc: "Color kind visibility override." },
    Key { path: "bezel.styles.color.opacity", kind: Kind::OptionalInteger, doc: "Color kind opacity percentage override." },
    Key { path: "bezel.styles.color.font_weight", kind: Kind::OptionalText, doc: "Color kind font weight override." },
    Key { path: "bezel.styles.color.padding", kind: Kind::OptionalInteger, doc: "Color kind padding override in logical pixels." },
    Key { path: "bezel.styles.color.radius", kind: Kind::OptionalInteger, doc: "Color kind corner radius override in logical pixels." },
    Key { path: "bezel.styles.color.border", kind: Kind::OptionalInteger, doc: "Color kind border width override in logical pixels." },
    Key { path: "bezel.styles.number.visible", kind: Kind::OptionalBool, doc: "Number kind visibility override." },
    Key { path: "bezel.styles.number.opacity", kind: Kind::OptionalInteger, doc: "Number kind opacity percentage override." },
    Key { path: "bezel.styles.number.font_weight", kind: Kind::OptionalText, doc: "Number kind font weight override." },
    Key { path: "bezel.styles.number.padding", kind: Kind::OptionalInteger, doc: "Number kind padding override in logical pixels." },
    Key { path: "bezel.styles.number.radius", kind: Kind::OptionalInteger, doc: "Number kind corner radius override in logical pixels." },
    Key { path: "bezel.styles.number.border", kind: Kind::OptionalInteger, doc: "Number kind border width override in logical pixels." },
    Key { path: "bezel.styles.image.visible", kind: Kind::OptionalBool, doc: "Image kind visibility override." },
    Key { path: "bezel.styles.image.opacity", kind: Kind::OptionalInteger, doc: "Image kind opacity percentage override." },
    Key { path: "bezel.styles.image.font_weight", kind: Kind::OptionalText, doc: "Image kind font weight override." },
    Key { path: "bezel.styles.image.padding", kind: Kind::OptionalInteger, doc: "Image kind padding override in logical pixels." },
    Key { path: "bezel.styles.image.radius", kind: Kind::OptionalInteger, doc: "Image kind corner radius override in logical pixels." },
    Key { path: "bezel.styles.image.border", kind: Kind::OptionalInteger, doc: "Image kind border width override in logical pixels." },
    Key { path: "bezel.styles.empty.visible", kind: Kind::OptionalBool, doc: "Empty kind visibility override." },
    Key { path: "bezel.styles.empty.opacity", kind: Kind::OptionalInteger, doc: "Empty kind opacity percentage override." },
    Key { path: "bezel.styles.empty.font_weight", kind: Kind::OptionalText, doc: "Empty kind font weight override." },
    Key { path: "bezel.styles.empty.padding", kind: Kind::OptionalInteger, doc: "Empty kind padding override in logical pixels." },
    Key { path: "bezel.styles.empty.radius", kind: Kind::OptionalInteger, doc: "Empty kind corner radius override in logical pixels." },
    Key { path: "bezel.styles.empty.border", kind: Kind::OptionalInteger, doc: "Empty kind border width override in logical pixels." },
    Key { path: "bezel.styles.whitespace.visible", kind: Kind::OptionalBool, doc: "Whitespace kind visibility override." },
    Key { path: "bezel.styles.whitespace.opacity", kind: Kind::OptionalInteger, doc: "Whitespace kind opacity percentage override." },
    Key { path: "bezel.styles.whitespace.font_weight", kind: Kind::OptionalText, doc: "Whitespace kind font weight override." },
    Key { path: "bezel.styles.whitespace.padding", kind: Kind::OptionalInteger, doc: "Whitespace kind padding override in logical pixels." },
    Key { path: "bezel.styles.whitespace.radius", kind: Kind::OptionalInteger, doc: "Whitespace kind corner radius override in logical pixels." },
    Key { path: "bezel.styles.whitespace.border", kind: Kind::OptionalInteger, doc: "Whitespace kind border width override in logical pixels." },
    Key { path: "bezel.elements.panel.foreground", kind: Kind::OptionalText, doc: "Panel foreground override." },
    Key { path: "bezel.elements.panel.font_family", kind: Kind::OptionalText, doc: "Panel font family override." },
    Key { path: "bezel.elements.panel.font_size", kind: Kind::OptionalInteger, doc: "Panel font size override." },
    Key { path: "bezel.elements.panel.font_weight", kind: Kind::OptionalText, doc: "Panel font weight override." },
    Key { path: "bezel.elements.panel.padding", kind: Kind::OptionalInteger, doc: "Panel padding override." },
    Key { path: "bezel.elements.panel.border", kind: Kind::OptionalInteger, doc: "Panel border override." },
    Key { path: "bezel.elements.border.background", kind: Kind::OptionalText, doc: "Border background override." },
    Key { path: "bezel.elements.border.font_family", kind: Kind::OptionalText, doc: "Border font family override." },
    Key { path: "bezel.elements.border.font_size", kind: Kind::OptionalInteger, doc: "Border font size override." },
    Key { path: "bezel.elements.border.font_weight", kind: Kind::OptionalText, doc: "Border font weight override." },
    Key { path: "bezel.elements.border.padding", kind: Kind::OptionalInteger, doc: "Border padding override." },
    Key { path: "bezel.elements.border.radius", kind: Kind::OptionalInteger, doc: "Border radius override." },
    Key { path: "bezel.elements.border.border", kind: Kind::OptionalInteger, doc: "Border border override." },
    Key { path: "bezel.elements.shadow.background", kind: Kind::OptionalText, doc: "Shadow background override." },
    Key { path: "bezel.elements.shadow.font_family", kind: Kind::OptionalText, doc: "Shadow font family override." },
    Key { path: "bezel.elements.shadow.font_size", kind: Kind::OptionalInteger, doc: "Shadow font size override." },
    Key { path: "bezel.elements.shadow.font_weight", kind: Kind::OptionalText, doc: "Shadow font weight override." },
    Key { path: "bezel.elements.shadow.padding", kind: Kind::OptionalInteger, doc: "Shadow padding override." },
    Key { path: "bezel.elements.shadow.radius", kind: Kind::OptionalInteger, doc: "Shadow radius override." },
    Key { path: "bezel.elements.shadow.border", kind: Kind::OptionalInteger, doc: "Shadow border override." },
    Key { path: "bezel.elements.header.foreground", kind: Kind::OptionalText, doc: "Header foreground override." },
    Key { path: "bezel.elements.header.background", kind: Kind::OptionalText, doc: "Header background override." },
    Key { path: "bezel.elements.header.opacity", kind: Kind::OptionalInteger, doc: "Header opacity override." },
    Key { path: "bezel.elements.header.font_family", kind: Kind::OptionalText, doc: "Header font family override." },
    Key { path: "bezel.elements.header.font_size", kind: Kind::OptionalInteger, doc: "Header font size override." },
    Key { path: "bezel.elements.header.font_weight", kind: Kind::OptionalText, doc: "Header font weight override." },
    Key { path: "bezel.elements.header.padding", kind: Kind::OptionalInteger, doc: "Header padding override." },
    Key { path: "bezel.elements.header.radius", kind: Kind::OptionalInteger, doc: "Header radius override." },
    Key { path: "bezel.elements.header.border", kind: Kind::OptionalInteger, doc: "Header border override." },
    Key { path: "bezel.elements.kind_chip.opacity", kind: Kind::OptionalInteger, doc: "Kind Chip opacity override." },
    Key { path: "bezel.elements.kind_chip.font_family", kind: Kind::OptionalText, doc: "Kind Chip font family override." },
    Key { path: "bezel.elements.kind_chip.font_size", kind: Kind::OptionalInteger, doc: "Kind Chip font size override." },
    Key { path: "bezel.elements.kind_chip.font_weight", kind: Kind::OptionalText, doc: "Kind Chip font weight override." },
    Key { path: "bezel.elements.kind_chip.padding", kind: Kind::OptionalInteger, doc: "Kind Chip padding override." },
    Key { path: "bezel.elements.kind_chip.radius", kind: Kind::OptionalInteger, doc: "Kind Chip radius override." },
    Key { path: "bezel.elements.kind_chip.border", kind: Kind::OptionalInteger, doc: "Kind Chip border override." },
    Key { path: "bezel.elements.sticky_chip.foreground", kind: Kind::OptionalText, doc: "Sticky Chip foreground override." },
    Key { path: "bezel.elements.sticky_chip.background", kind: Kind::OptionalText, doc: "Sticky Chip background override." },
    Key { path: "bezel.elements.sticky_chip.opacity", kind: Kind::OptionalInteger, doc: "Sticky Chip opacity override." },
    Key { path: "bezel.elements.sticky_chip.font_family", kind: Kind::OptionalText, doc: "Sticky Chip font family override." },
    Key { path: "bezel.elements.sticky_chip.font_size", kind: Kind::OptionalInteger, doc: "Sticky Chip font size override." },
    Key { path: "bezel.elements.sticky_chip.font_weight", kind: Kind::OptionalText, doc: "Sticky Chip font weight override." },
    Key { path: "bezel.elements.sticky_chip.padding", kind: Kind::OptionalInteger, doc: "Sticky Chip padding override." },
    Key { path: "bezel.elements.sticky_chip.radius", kind: Kind::OptionalInteger, doc: "Sticky Chip radius override." },
    Key { path: "bezel.elements.sticky_chip.border", kind: Kind::OptionalInteger, doc: "Sticky Chip border override." },
    Key { path: "bezel.elements.position.background", kind: Kind::OptionalText, doc: "Position background override." },
    Key { path: "bezel.elements.position.opacity", kind: Kind::OptionalInteger, doc: "Position opacity override." },
    Key { path: "bezel.elements.position.font_family", kind: Kind::OptionalText, doc: "Position font family override." },
    Key { path: "bezel.elements.position.font_size", kind: Kind::OptionalInteger, doc: "Position font size override." },
    Key { path: "bezel.elements.position.font_weight", kind: Kind::OptionalText, doc: "Position font weight override." },
    Key { path: "bezel.elements.position.padding", kind: Kind::OptionalInteger, doc: "Position padding override." },
    Key { path: "bezel.elements.position.radius", kind: Kind::OptionalInteger, doc: "Position radius override." },
    Key { path: "bezel.elements.position.border", kind: Kind::OptionalInteger, doc: "Position border override." },
    Key { path: "bezel.elements.body.font_weight", kind: Kind::OptionalText, doc: "Body font weight override." },
    Key { path: "bezel.elements.body.padding", kind: Kind::OptionalInteger, doc: "Body padding override." },
    Key { path: "bezel.elements.body.radius", kind: Kind::OptionalInteger, doc: "Body radius override." },
    Key { path: "bezel.elements.body.border", kind: Kind::OptionalInteger, doc: "Body border override." },
    Key { path: "bezel.elements.image_frame.background", kind: Kind::OptionalText, doc: "Image Frame background override." },
    Key { path: "bezel.elements.image_frame.opacity", kind: Kind::OptionalInteger, doc: "Image Frame opacity override." },
    Key { path: "bezel.elements.image_frame.font_family", kind: Kind::OptionalText, doc: "Image Frame font family override." },
    Key { path: "bezel.elements.image_frame.font_size", kind: Kind::OptionalInteger, doc: "Image Frame font size override." },
    Key { path: "bezel.elements.image_frame.font_weight", kind: Kind::OptionalText, doc: "Image Frame font weight override." },
    Key { path: "bezel.elements.image_frame.padding", kind: Kind::OptionalInteger, doc: "Image Frame padding override." },
    Key { path: "bezel.elements.image_frame.radius", kind: Kind::OptionalInteger, doc: "Image Frame radius override." },
    Key { path: "bezel.elements.image_frame.border", kind: Kind::OptionalInteger, doc: "Image Frame border override." },
    Key { path: "bezel.elements.meta.background", kind: Kind::OptionalText, doc: "Meta background override." },
    Key { path: "bezel.elements.meta.opacity", kind: Kind::OptionalInteger, doc: "Meta opacity override." },
    Key { path: "bezel.elements.meta.font_family", kind: Kind::OptionalText, doc: "Meta font family override." },
    Key { path: "bezel.elements.meta.font_size", kind: Kind::OptionalInteger, doc: "Meta font size override." },
    Key { path: "bezel.elements.meta.font_weight", kind: Kind::OptionalText, doc: "Meta font weight override." },
    Key { path: "bezel.elements.meta.padding", kind: Kind::OptionalInteger, doc: "Meta padding override." },
    Key { path: "bezel.elements.meta.radius", kind: Kind::OptionalInteger, doc: "Meta radius override." },
    Key { path: "bezel.elements.meta.border", kind: Kind::OptionalInteger, doc: "Meta border override." },
    Key { path: "bezel.elements.rail.background", kind: Kind::OptionalText, doc: "Rail background override." },
    Key { path: "bezel.elements.rail.opacity", kind: Kind::OptionalInteger, doc: "Rail opacity override." },
    Key { path: "bezel.elements.rail.font_family", kind: Kind::OptionalText, doc: "Rail font family override." },
    Key { path: "bezel.elements.rail.font_size", kind: Kind::OptionalInteger, doc: "Rail font size override." },
    Key { path: "bezel.elements.rail.font_weight", kind: Kind::OptionalText, doc: "Rail font weight override." },
    Key { path: "bezel.elements.rail.padding", kind: Kind::OptionalInteger, doc: "Rail padding override." },
    Key { path: "bezel.elements.rail.radius", kind: Kind::OptionalInteger, doc: "Rail radius override." },
    Key { path: "bezel.elements.rail.border", kind: Kind::OptionalInteger, doc: "Rail border override." },
    Key { path: "bezel.elements.hints.background", kind: Kind::OptionalText, doc: "Hints background override." },
    Key { path: "bezel.elements.hints.opacity", kind: Kind::OptionalInteger, doc: "Hints opacity override." },
    Key { path: "bezel.elements.hints.font_family", kind: Kind::OptionalText, doc: "Hints font family override." },
    Key { path: "bezel.elements.hints.font_size", kind: Kind::OptionalInteger, doc: "Hints font size override." },
    Key { path: "bezel.elements.hints.font_weight", kind: Kind::OptionalText, doc: "Hints font weight override." },
    Key { path: "bezel.elements.hints.padding", kind: Kind::OptionalInteger, doc: "Hints padding override." },
    Key { path: "bezel.elements.hints.radius", kind: Kind::OptionalInteger, doc: "Hints radius override." },
    Key { path: "bezel.elements.hints.border", kind: Kind::OptionalInteger, doc: "Hints border override." },
    Key { path: "bezel.elements.keycaps.opacity", kind: Kind::OptionalInteger, doc: "Keycaps opacity override." },
    Key { path: "bezel.elements.keycaps.font_family", kind: Kind::OptionalText, doc: "Keycaps font family override." },
    Key { path: "bezel.elements.keycaps.font_size", kind: Kind::OptionalInteger, doc: "Keycaps font size override." },
    Key { path: "bezel.elements.keycaps.font_weight", kind: Kind::OptionalText, doc: "Keycaps font weight override." },
    Key { path: "bezel.elements.keycaps.padding", kind: Kind::OptionalInteger, doc: "Keycaps padding override." },
    Key { path: "bezel.elements.keycaps.radius", kind: Kind::OptionalInteger, doc: "Keycaps radius override." },
    Key { path: "bezel.elements.keycaps.border", kind: Kind::OptionalInteger, doc: "Keycaps border override." },
];

/// Configuration document version written by this build.
///
/// A document without `config_version` is version 1; see
/// [`crate::migrate::migrate_config`].
pub const CONFIG_VERSION: u32 = 2;

/// Version stamp of a configuration document; defaults to [`CONFIG_VERSION`].
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ConfigVersion(pub u32);

impl Default for ConfigVersion {
    fn default() -> Self {
        Self(CONFIG_VERSION)
    }
}

/// Application settings. Defaults are the Flycut preferences in the application.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Config {
    /// Configuration document version.
    pub config_version: ConfigVersion,
    /// Optional public API listener settings.
    pub api: ApiConfig,
    /// Model Context Protocol server settings.
    pub mcp: McpConfig,
    /// UI appearance and navigation settings.
    pub ui: UiConfig,
    /// Cross-element color overrides.
    pub colors: ColorsConfig,
    /// Per-element font overrides.
    pub fonts: FontsConfig,
    /// Window placement preferences.
    pub position: PositionConfig,
    /// Surface transition timings.
    pub animation: AnimationConfig,
    /// Shadow appearance shared by UI surfaces.
    pub shadow: ShadowConfig,
    /// Tray appearance and row limits.
    pub tray: TrayConfig,
    /// Settings window style tokens.
    pub settings: SettingsConfig,
    /// Local aggregate usage statistics.
    pub stats: StatsConfig,
    /// Linux desktop integration.
    pub linux: LinuxConfig,
    /// Hyprland compositor integration.
    pub hyprland: HyprlandConfig,
    /// History behavior.
    pub history: HistoryConfig,
    /// Image capture and preview settings.
    pub images: ImagesConfig,
    /// Bezel appearance and navigation.
    pub bezel: BezelConfig,
    /// Global shortcut text.
    pub hotkey: HotkeyConfig,
    /// Paste chord configuration.
    pub paste: PasteConfig,
    /// Theme overrides beyond the bezel colours.
    pub theme: ThemeConfig,
    /// Accessibility targets.
    pub a11y: A11yConfig,
    /// Daemon logging.
    pub log: LogConfig,
    /// Performance targets and the opt-in test-suite runtime gate.
    pub performance: PerformanceConfig,
    /// User configured clipboard hooks.
    pub hooks: HooksConfig,
    /// External metadata providers run after text capture.
    pub providers: ProvidersConfig,
    /// Built-in in-process clipboard plugins.
    pub plugins: PluginsConfig,
    /// Built-in and user-defined clipboard transforms.
    pub transforms: TransformsConfig,
    /// Live paste modifier slots and items.
    pub modifiers: ModifiersConfig,
    /// Declarative plugin packs keyed by pack ID (`engineering`, `law`, `finance`, `cleanup`).
    pub packs: BTreeMap<String, PackConfig>,
}

/// Enablement, member opt-outs, and settings for one declarative plugin pack.
///
/// The schema for this section is generated from the pack manifests in
/// [`crate::packs`]; unknown packs, members, and settings are rejected.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct PackConfig {
    /// Explicit enablement; `None` uses the manifest default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Member registry IDs individually turned off.
    pub disabled: Vec<String>,
    /// Pack settings declared by the manifest.
    pub settings: BTreeMap<String, serde_json::Value>,
}

/// Built-in clipboard plugin settings.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct PluginsConfig {
    /// PDF decryption plugin settings.
    pub pdf_unlock: PdfUnlockConfig,
    /// Strip image metadata settings.
    pub strip_image_metadata: KindPluginConfig,
    /// Image format and dimension conversion settings.
    pub image_convert: ImageConvertConfig,
    /// Color notation and palette settings.
    pub color_convert: ColorConvertConfig,
    /// Tracking parameter cleanup settings.
    pub url_clean: KindPluginConfig,
    /// Common secret redaction settings.
    pub redact_secrets: KindPluginConfig,
}

/// Enable switch and accepted clipboard kinds for a built-in plugin.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct KindPluginConfig {
    /// Whether this plugin runs during copy.
    pub enabled: bool,
    /// Entry kinds accepted by this plugin; an empty list accepts its native kinds.
    pub kinds: Vec<String>,
}

/// Image conversion plugin settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ImageConvertConfig {
    /// Whether image conversion runs during copy.
    pub enabled: bool,
    /// Entry kinds accepted by this plugin.
    pub kinds: Vec<String>,
    /// Output image format.
    pub format: String,
    /// Maximum width or height; zero leaves dimensions unchanged.
    pub max_dimension: u32,
}

impl Default for ImageConvertConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            kinds: vec!["image".into()],
            format: "png".into(),
            max_dimension: 0,
        }
    }
}

/// Color conversion plugin settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ColorConvertConfig {
    /// Whether color conversion runs during copy.
    pub enabled: bool,
    /// Entry kinds accepted by this plugin.
    pub kinds: Vec<String>,
    /// Text color notation or image palette output.
    pub format: String,
}

impl Default for ColorConvertConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            kinds: vec!["text".into(), "image".into()],
            format: "hex".into(),
        }
    }
}

/// Settings for removing encryption from copied PDF files.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct PdfUnlockConfig {
    /// Whether PDF decryption runs during the pre-copy hook.
    pub enabled: bool,
    /// Password candidates tried for user-password protected PDFs.
    pub passwords: Vec<String>,
    /// Executable and arguments that print additional candidate passwords, one per line.
    pub password_command: Vec<String>,
}

/// Clipboard transform settings. Pipelines are ordered by name and empty by default.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct TransformsConfig {
    /// Master transform switch.
    pub enabled: bool,
    /// Transform copied text automatically.
    pub pipeline_on_copy: bool,
    /// Transform selected text automatically before paste.
    pub pipeline_on_paste: bool,
    /// Ordered names applied on capture.
    pub copy_pipeline: Vec<String>,
    /// Ordered names applied before paste.
    pub paste_pipeline: Vec<String>,
    /// Bezel key name reserved for transform selection.
    pub bezel_key: String,
    /// Custom JSON stdin/stdout transforms.
    pub custom: Vec<CustomTransform>,
}

/// Live paste modifier settings. Configured options are present, but disabled by default.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ModifiersConfig {
    /// Offer live modifiers while the bezel chord is held.
    pub enabled: bool,
    /// What releasing the activation chord does.
    pub release_policy: ReleasePolicy,
    /// Toggle slots and their keys.
    pub slots: Vec<ModifierSlotConfig>,
    /// Enabled modifiers and their slots.
    pub items: Vec<ModifierItemConfig>,
}

impl Default for ModifiersConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            release_policy: ReleasePolicy::Paste,
            slots: vec![ModifierSlotConfig {
                id: "format".into(),
                key: "shift".into(),
                allow_chord_modifier: true,
                ..ModifierSlotConfig::default()
            }],
            items: ["code.pretty", "url.complete_scheme"]
                .into_iter()
                .map(|id| ModifierItemConfig {
                    id: id.into(),
                    slot: "format".into(),
                    ..ModifierItemConfig::default()
                })
                .collect(),
        }
    }
}

/// Outcome of releasing the activation chord during a modifier session.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReleasePolicy {
    /// Commit the current preview through the normal paste path.
    #[default]
    Paste,
    /// Close the bezel without pasting.
    Cancel,
}

/// How a slot key chooses among the modifiers available in that slot.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SlotMode {
    /// Each toggle advances to the next available modifier, then back to none.
    #[default]
    Exclusive,
    /// Each toggle switches every available modifier on or off together.
    Multi,
}

/// What happens to slot choices when the selected entry changes.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SelectionPolicy {
    /// Clear the slot.
    #[default]
    Reset,
    /// Keep choices that remain available for the new entry.
    Carry,
}

/// One modifier slot.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ModifierSlotConfig {
    /// Stable slot identifier.
    pub id: String,
    /// Modifier key that toggles the slot.
    pub key: String,
    /// Exclusive or multi-select toggling.
    pub mode: SlotMode,
    /// Reset or carry choices across selection changes.
    pub selection_policy: SelectionPolicy,
    /// Allow a key that is also part of the activation chord.
    pub allow_chord_modifier: bool,
}

/// One configured modifier.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ModifierItemConfig {
    /// Registered modifier ID without the `modifier.` prefix.
    pub id: String,
    /// Offer this modifier.
    pub enabled: bool,
    /// Slot that toggles it.
    pub slot: String,
    /// Entry kinds; empty uses the registered default.
    pub when_kind: Vec<String>,
    /// Resolved subtypes; empty uses the registered default.
    pub when_subtype: Vec<String>,
    /// Metadata predicates; empty uses the registered default.
    pub when_metadata: Vec<String>,
    /// Transform references; empty uses the registered default.
    pub pipeline: Vec<String>,
    /// Block paste when the modifier fails.
    pub required: bool,
}

impl Default for ModifierItemConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            enabled: true,
            slot: String::new(),
            when_kind: Vec::new(),
            when_subtype: Vec::new(),
            when_metadata: Vec::new(),
            pipeline: Vec::new(),
            required: false,
        }
    }
}

/// An opt-in executable transform using a JSON stdin/stdout protocol.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct CustomTransform {
    /// Pipeline name and bezel label.
    pub name: String,
    /// Executable path or command name.
    pub executable: String,
    /// Arguments passed without shell expansion.
    pub args: Vec<String>,
    /// Whether this executable may run.
    pub enabled: bool,
    /// Runtime limit in milliseconds.
    pub timeout_ms: u64,
    /// Optional text regex filter.
    pub regex: Option<String>,
    /// Optional source application filter.
    pub source_app: Option<String>,
    /// Optional target window class filter.
    pub window_class: Option<String>,
    /// Entry kinds accepted by this step; empty accepts every kind.
    pub kinds: Vec<String>,
    /// Optional MIME glob accepted by this step.
    pub mime: Option<String>,
    /// Behavior when the executable fails: `fail_open` or `fail_closed`.
    pub failure_policy: String,
}

impl Default for CustomTransform {
    fn default() -> Self {
        Self {
            name: String::new(),
            executable: String::new(),
            args: Vec::new(),
            enabled: false,
            timeout_ms: 5_000,
            regex: None,
            source_app: None,
            window_class: None,
            failure_policy: "fail_open".into(),
            kinds: Vec::new(),
            mime: None,
        }
    }
}

/// Expand Omarchy preset defaults into a raw JSON configuration while preserving explicit keys.
/// Compositor values, when available, replace the preset's default rounding and border width.
pub fn expand_omarchy_preset(
    raw: &mut serde_json::Value,
    rounding: Option<u64>,
    border_size: Option<u64>,
    terminal_font: Option<&str>,
) {
    expand_omarchy_preset_with_opacity(raw, rounding, border_size, terminal_font, None);
}

/// Expand Omarchy defaults, including the compositor's active opacity when available.
pub fn expand_omarchy_preset_with_opacity(
    raw: &mut serde_json::Value,
    rounding: Option<u64>,
    border_size: Option<u64>,
    terminal_font: Option<&str>,
    active_opacity: Option<f64>,
) {
    if raw
        .pointer("/ui/style/preset")
        .and_then(serde_json::Value::as_str)
        != Some("omarchy")
    {
        return;
    }
    let defaults = [
        (
            "/bezel/corner_radius",
            serde_json::json!(rounding.unwrap_or(0).min(64)),
        ),
        (
            "/bezel/chip_radius",
            serde_json::json!(rounding.unwrap_or(0).min(64)),
        ),
        (
            "/bezel/keycap_radius",
            serde_json::json!(rounding.unwrap_or(0).min(64)),
        ),
        (
            "/bezel/border_width",
            serde_json::json!(border_size.unwrap_or(2).min(4)),
        ),
        ("/bezel/border_color", serde_json::json!("accent")),
        ("/bezel/shadow", serde_json::json!(false)),
        ("/shadow/enabled", serde_json::json!(false)),
        (
            "/bezel/opacity",
            serde_json::json!(opacity_percent(active_opacity)),
        ),
        (
            "/bezel/background_opacity",
            serde_json::json!(opacity_percent(active_opacity)),
        ),
        ("/bezel/text_opacity", serde_json::json!(100)),
    ];
    for (path, value) in defaults {
        if raw.pointer(path).is_none() {
            if let Some((parent, key)) = path.rsplit_once('/') {
                let mut node = &mut *raw;
                for segment in parent.trim_start_matches('/').split('/') {
                    if !node.get(segment).is_some_and(serde_json::Value::is_object) {
                        node[segment] = serde_json::json!({});
                    }
                    node = &mut node[segment];
                }
                node[key] = value;
            }
        }
    }
    if let Some(font) = terminal_font {
        for role in ["body", "chip", "counter", "hints", "keycaps", "meta"] {
            let path = format!("/fonts/{role}/family");
            if raw.pointer(&path).is_none() {
                let mut node = &mut *raw;
                for segment in ["fonts", role] {
                    if !node.get(segment).is_some_and(serde_json::Value::is_object) {
                        node[segment] = serde_json::json!({});
                    }
                    node = &mut node[segment];
                }
                node["family"] = serde_json::json!(font);
            }
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "finite opacity is clamped to 0..=1 before conversion to a percentage"
)]
fn opacity_percent(active_opacity: Option<f64>) -> u8 {
    active_opacity
        .filter(|value| value.is_finite())
        .map_or(100, |value| (value.clamp(0.0, 1.0) * 100.0).round() as u8)
}

/// Whether settings should offer the Omarchy preset without applying it.
#[must_use]
pub fn should_suggest_omarchy(preset: &str, omarchy_theme_exists: bool) -> bool {
    preset == "none" && omarchy_theme_exists
}

/// Store the non-binding Omarchy recommendation exposed to settings consumers.
pub fn update_preset_recommendation(config: &mut Config, omarchy_theme_exists: bool) {
    config.settings.recommended_preset =
        if should_suggest_omarchy(&config.ui.style.preset, omarchy_theme_exists) {
            "omarchy".into()
        } else {
            String::new()
        };
}

/// Hook rule collection.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct HooksConfig {
    /// Rules evaluated in ascending `order` for each matching event.
    pub rules: Vec<HookRule>,
}

/// Configured external metadata providers.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ProvidersConfig {
    /// External commands that can add metadata claims to captured entries.
    pub external: Vec<ExternalProviderConfig>,
}

/// One external metadata command and its resource limits.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ExternalProviderConfig {
    /// Stable provider identifier.
    pub id: String,
    /// Provider version used to invalidate cached results.
    pub version: String,
    /// Executable path or command name, invoked without a shell.
    pub command: String,
    /// Arguments passed to the executable.
    pub args: Vec<String>,
    /// Claim keys the command may produce and receives in its request.
    pub claim_keys: Vec<String>,
    /// Maximum serialized input bytes.
    pub input_bytes: usize,
    /// Maximum serialized output bytes.
    pub output_bytes: usize,
    /// Maximum command runtime in milliseconds.
    pub timeout_ms: u64,
    /// Whether this provider may execute after capture.
    pub enabled: bool,
}

impl Default for ExternalProviderConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            version: "1".into(),
            command: String::new(),
            args: Vec::new(),
            claim_keys: Vec::new(),
            input_bytes: 262_144,
            output_bytes: 65_536,
            timeout_ms: 250,
            enabled: false,
        }
    }
}

/// A configured hook and its optional content filters.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct HookRule {
    /// Stable human-readable rule name.
    pub name: String,
    /// Hook event to receive: pre_copy, post_copy, pre_paste, post_paste, or content_match.
    pub event: String,
    /// Executable path or command name.
    pub executable: String,
    /// Arguments passed without shell expansion.
    pub args: Vec<String>,
    /// Whether this rule may execute.
    pub enabled: bool,
    /// Maximum runtime in milliseconds.
    pub timeout_ms: u64,
    /// Behavior when execution, timeout, or JSON parsing fails.
    pub failure_policy: String,
    /// Ordering among rules for the same event.
    pub order: i32,
    /// Optional regular expression matched against text.
    pub regex: Option<String>,
    /// Optional MIME type exact match.
    pub mime: Option<String>,
    /// Optional minimum and maximum text length.
    pub min_length: Option<usize>,
    /// Optional maximum text length.
    pub max_length: Option<usize>,
    /// Optional source application or window class substring.
    pub source_app: Option<String>,
    /// Optional source window class substring.
    pub window_class: Option<String>,
    /// Match entries carrying a secret hint.
    pub secret_hint: Option<bool>,
}

impl Default for HookRule {
    fn default() -> Self {
        Self {
            name: String::new(),
            event: "pre_copy".into(),
            executable: String::new(),
            args: Vec::new(),
            enabled: false,
            timeout_ms: 1000,
            failure_policy: "fail_open".into(),
            order: 0,
            regex: None,
            mime: None,
            min_length: None,
            max_length: None,
            source_app: None,
            window_class: None,
            secret_hint: None,
        }
    }
}

/// Named style preset and density choices.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct StyleConfig {
    /// Preset name: `none`, `compact`, `comfortable`, or `flycut-classic`.
    pub preset: String,
    /// Default spacing density.
    pub density: String,
}

impl Default for StyleConfig {
    fn default() -> Self {
        Self {
            preset: "none".into(),
            density: "comfortable".into(),
        }
    }
}

/// Shared UI appearance and bezel navigation settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct UiConfig {
    /// Named style preset and density choices.
    pub style: StyleConfig,
    /// Bezel navigation bindings.
    pub keys: KeysConfig,
    /// Ordered bezel footer hints.
    pub hints: Vec<HintConfig>,
    /// User-facing bezel labels and format strings.
    pub labels: LabelsConfig,
}

/// A footer hint whose keys name actions or literal keycaps.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct HintConfig {
    /// Comma-separated action names or literal keycap text.
    pub keys: String,
    /// Footer label.
    pub label: String,
}

/// Text rendered in the bezel for kinds, metadata, hints, and position.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct LabelsConfig {
    /// Entry kind labels.
    pub kind: KindLabelsConfig,
    /// Sticky mode chip text.
    pub sticky: String,
    /// Position format with `{n}` and `{total}` placeholders.
    pub position: String,
    /// Body text for an empty entry.
    pub empty_entry: String,
    /// Image metadata format with `{width}`, `{height}`, `{format}`, and `{size_kb}` placeholders.
    pub image_meta: String,
    /// Character count format with `{n}` and `{unit}` placeholders.
    pub chars_meta: String,
    /// Line count format with `{n}` and `{unit}` placeholders.
    pub lines_meta: String,
    /// Space count format with `{n}` and `{unit}` placeholders.
    pub spaces_meta: String,
    /// Tab count format with `{n}` and `{unit}` placeholders.
    pub tabs_meta: String,
    /// Newline count format with `{n}` and `{unit}` placeholders.
    pub newlines_meta: String,
    /// Older navigation hint label.
    pub older: String,
    /// Newer navigation hint label.
    pub newer: String,
    /// Paste hint label.
    pub paste: String,
    /// Cancel hint label.
    pub cancel: String,
    /// Close hint label.
    pub close: String,
    /// Modifier release hint label.
    pub release_to_paste: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
/// Configurable labels for clipboard entry kinds.
pub struct KindLabelsConfig {
    /// Plain text kind label.
    pub text: String,
    /// URL kind label.
    pub url: String,
    /// Code kind label.
    pub code: String,
    /// Image kind label.
    pub image: String,
    /// Empty kind label.
    pub empty: String,
    /// Whitespace-only kind label.
    pub whitespace: String,
    /// Filesystem path kind label.
    pub path: String,
    /// Email address kind label.
    pub email: String,
    /// Color value kind label.
    pub color: String,
    /// Numeric value kind label.
    pub number: String,
}

impl Default for KindLabelsConfig {
    fn default() -> Self {
        Self {
            text: "text".into(),
            url: "link".into(),
            code: "code".into(),
            image: "image".into(),
            empty: "empty".into(),
            whitespace: "whitespace".into(),
            path: "path".into(),
            email: "email".into(),
            color: "color".into(),
            number: "number".into(),
        }
    }
}

impl Default for LabelsConfig {
    fn default() -> Self {
        Self {
            kind: KindLabelsConfig::default(),
            sticky: "sticky".into(),
            position: "{n} of {total}".into(),
            empty_entry: "Empty entry".into(),
            image_meta: "{width}×{height} {format}, {size_kb} KB".into(),
            chars_meta: "{n} {unit}".into(),
            lines_meta: "{n} {unit}".into(),
            spaces_meta: "{n} {unit}".into(),
            tabs_meta: "{n} {unit}".into(),
            newlines_meta: "{n} {unit}".into(),
            older: "older".into(),
            newer: "newer".into(),
            paste: "paste".into(),
            cancel: "cancel".into(),
            close: "close".into(),
            release_to_paste: "release to paste".into(),
        }
    }
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            style: StyleConfig::default(),
            keys: KeysConfig::default(),
            hints: vec![
                HintConfig {
                    keys: "older".into(),
                    label: "older".into(),
                },
                HintConfig {
                    keys: "newer".into(),
                    label: "newer".into(),
                },
                HintConfig {
                    keys: "paste".into(),
                    label: "paste".into(),
                },
                HintConfig {
                    keys: "cancel".into(),
                    label: "cancel".into(),
                },
            ],
            labels: LabelsConfig::default(),
        }
    }
}

/// Shared palette overrides; `theme` means inherit the current OS theme.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ColorsConfig {
    /// Accent color.
    pub accent: String,
    /// Muted text color.
    pub muted: String,
    /// Raised surface color.
    pub surface: String,
    /// Selection color.
    pub selection: String,
    /// Keycap fill color.
    pub keycap_bg: String,
    /// Keycap text color.
    pub keycap_fg: String,
    /// Active history rail color.
    pub rail_active: String,
    /// Inactive history rail color.
    pub rail_inactive: String,
}

impl Default for ColorsConfig {
    fn default() -> Self {
        Self {
            accent: "theme".into(),
            muted: "theme".into(),
            surface: "theme".into(),
            selection: "theme".into(),
            keycap_bg: "theme".into(),
            keycap_fg: "theme".into(),
            rail_active: "theme".into(),
            rail_inactive: "theme".into(),
        }
    }
}

/// Font family, size, and weight overrides for visual roles.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct FontRoleConfig {
    /// Family name, or `theme` to inherit.
    pub family: String,
    /// Size in logical pixels; zero follows the base element size.
    pub size: u8,
    /// Named weight such as `normal`, `medium`, `semibold`, or `bold`.
    pub weight: String,
}

impl Default for FontRoleConfig {
    fn default() -> Self {
        Self {
            family: "theme".into(),
            size: 0,
            weight: "normal".into(),
        }
    }
}

/// Fonts for individual bezel elements.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct FontsConfig {
    /// Type and sticky chips.
    pub chip: FontRoleConfig,
    /// Entry body text.
    pub body: FontRoleConfig,
    /// Metadata line.
    pub meta: FontRoleConfig,
    /// Entry counter.
    pub counter: FontRoleConfig,
    /// Action hints.
    pub hints: FontRoleConfig,
    /// Hint keycaps.
    pub keycaps: FontRoleConfig,
}

/// Shared window placement preferences.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct PositionConfig {
    /// Anchor: `center`, `top`, `bottom`, or `cursor`.
    pub anchor: String,
    /// Horizontal offset in logical pixels.
    pub x_offset: u16,
    /// Vertical offset in logical pixels.
    pub y_offset: u16,
    /// Monitor selector: `focused`, `primary`, or a display name.
    pub monitor: String,
}

impl Default for PositionConfig {
    fn default() -> Self {
        Self {
            anchor: "center".into(),
            x_offset: 0,
            y_offset: 0,
            monitor: "focused".into(),
        }
    }
}

/// Bezel transition timings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct AnimationConfig {
    /// Fade in duration in milliseconds.
    pub fade_in_ms: u16,
    /// Fade out duration in milliseconds.
    pub fade_out_ms: u16,
}

impl Default for AnimationConfig {
    fn default() -> Self {
        Self {
            fade_in_ms: 90,
            fade_out_ms: 90,
        }
    }
}

/// Shared shadow appearance.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ShadowConfig {
    /// Draw shadows.
    pub enabled: bool,
    /// Blur radius in logical pixels.
    pub blur: u8,
    /// Horizontal offset in logical pixels.
    pub offset_x: i8,
    /// Vertical offset in logical pixels.
    pub offset_y: i8,
    /// Color override, or `theme` to inherit.
    pub color: String,
    /// Opacity percentage.
    pub opacity: u8,
}

impl Default for ShadowConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            blur: 12,
            offset_x: 0,
            offset_y: 4,
            color: "theme".into(),
            opacity: 35,
        }
    }
}

/// Bezel keyboard bindings, shared across platform adapters.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct KeysConfig {
    /// Select an older entry.
    pub older: String,
    /// Select a newer entry.
    pub newer: String,
    /// Jump ten entries older.
    pub page_older: String,
    /// Jump ten entries newer.
    pub page_newer: String,
    /// Select the first entry.
    pub first: String,
    /// Select the last entry.
    pub last: String,
    /// Delete selected entry.
    pub delete: String,
    /// Paste selected entry.
    pub paste: String,
    /// Cancel selection.
    pub cancel: String,
    /// Toggle favorite state.
    pub favorite: String,
}

impl Default for KeysConfig {
    fn default() -> Self {
        Self {
            older: "V,DOWN,RIGHT,J".into(),
            newer: "SHIFT+V,UP,LEFT,K".into(),
            page_older: "PAGEDOWN".into(),
            page_newer: "PAGEUP".into(),
            first: "HOME".into(),
            last: "END".into(),
            delete: "DELETE".into(),
            paste: "ENTER".into(),
            cancel: "ESCAPE".into(),
            favorite: "F".into(),
        }
    }
}

/// Tray display preferences.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct TrayConfig {
    /// Number of history rows.
    pub display_num: usize,
    /// Maximum characters per row.
    pub display_len: usize,
    /// Icon name or `theme` to inherit.
    pub icon: String,
}

impl Default for TrayConfig {
    fn default() -> Self {
        Self {
            display_num: 10,
            display_len: 40,
            icon: "theme".into(),
        }
    }
}

/// Settings window style tokens.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct SettingsConfig {
    /// Surface color or `theme` to inherit.
    pub background: String,
    /// Text color or `theme` to inherit.
    pub foreground: String,
    /// Font family or `theme` to inherit.
    pub font_family: String,
    /// Font size in logical pixels.
    pub font_size: u8,
    /// Non-binding preset recommendation for a settings surface; empty means none.
    pub recommended_preset: String,
}

impl Default for SettingsConfig {
    fn default() -> Self {
        Self {
            background: "theme".into(),
            foreground: "theme".into(),
            font_family: "theme".into(),
            font_size: 14,
            recommended_preset: String::new(),
        }
    }
}

/// Local usage statistics policy.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct StatsConfig {
    /// Whether aggregate statistics are recorded.
    pub enabled: bool,
    /// Days to retain daily aggregates.
    pub retention_days: u16,
}

impl Default for StatsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            retention_days: 90,
        }
    }
}

/// Optional local HTTP API listener settings.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ApiConfig {
    /// HTTP and WebSocket listener settings.
    pub http: HttpApiConfig,
}

/// HTTP and WebSocket API listener settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct HttpApiConfig {
    /// Whether to start the listener.
    pub enabled: bool,
    /// Loopback address to bind.
    pub bind: String,
    /// TCP port to bind.
    pub port: u16,
    /// Optional bearer token file.
    pub bearer_token_file: String,
    /// Whether to emit permissive CORS headers.
    pub cors: bool,
}

impl Default for HttpApiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: "127.0.0.1".into(),
            port: 8765,
            bearer_token_file: String::new(),
            cors: false,
        }
    }
}

/// Model Context Protocol server settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct McpConfig {
    /// Whether MCP transports are available.
    pub enabled: bool,
    /// Whether MCP tools may modify clipboard state.
    pub allow_write: bool,
    /// Maximum history entries returned to MCP clients.
    pub max_entries: usize,
    /// Whether likely secrets are redacted from MCP output.
    pub redact_secrets: bool,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            allow_write: false,
            max_entries: 100,
            redact_secrets: true,
        }
    }
}

/// Hyprland keybinding integration.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct HyprlandConfig {
    /// Submap name switched to while the bezel is open; empty disables switching.
    pub submap: String,
}

impl Default for HyprlandConfig {
    fn default() -> Self {
        Self {
            submap: "flycut".into(),
        }
    }
}

/// Image capture limits and accepted clipboard MIME types.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ImagesConfig {
    /// Enable image capture and bezel previews.
    pub enabled: bool,
    /// Maximum encoded image payload size.
    pub max_bytes: usize,
    /// Maximum image items retained, bounded by `history.remember_num` too.
    pub max_entries: usize,
    /// Maximum thumbnail dimension.
    pub thumbnail_px: u32,
    /// Maximum rendered image preview width in logical pixels.
    pub preview_max_width: u32,
    /// Maximum rendered image preview height in logical pixels.
    pub preview_max_height: u32,
    /// Maximum image preview scale as a percentage.
    pub preview_max_scale_percent: u16,
    /// Comma-separated accepted MIME types.
    pub mime_types: String,
}

impl ImagesConfig {
    /// Whether a MIME type is enabled for capture.
    #[must_use]
    pub fn accepts_mime(&self, mime: &str) -> bool {
        self.mime_types.split(',').any(|allowed| {
            allowed
                .trim()
                .eq_ignore_ascii_case(mime.split(';').next().unwrap_or(mime).trim())
        })
    }
}

impl Default for ImagesConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_bytes: 10 * 1024 * 1024,
            max_entries: 100,
            thumbnail_px: 256,
            preview_max_width: 512,
            preview_max_height: 320,
            preview_max_scale_percent: 100,
            mime_types: "image/png,image/jpeg,image/tiff,image/bmp,image/gif,image/webp,image/heic,image/heif,image/avif,image/jxl,image/x-icon,image/vnd.microsoft.icon,image/svg+xml".into(),
        }
    }
}

/// Runtime latency targets and test-suite performance budget.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct PerformanceConfig {
    /// Maximum mean duration of a warmed workspace test-suite run, in milliseconds.
    pub test_suite_mean_max_ms: u64,
    /// P95 latency target from global hotkey activation to the first visible bezel frame.
    pub hotkey_to_bezel_p95_ms: u64,
    /// P95 latency target from modifier release to the synthesized paste chord.
    pub release_to_paste_p95_ms: u64,
}

impl Default for PerformanceConfig {
    fn default() -> Self {
        Self {
            test_suite_mean_max_ms: 120_000,
            hotkey_to_bezel_p95_ms: 100,
            release_to_paste_p95_ms: 150,
        }
    }
}

/// What a bezel opened with no modifier held does.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Unheld {
    /// Stay open until Return, Escape, or a click.
    #[default]
    Sticky,
    /// Paste the newest entry at once.
    Paste,
}

/// Font overrides; colours are overridden through `bezel.foreground` and `bezel.background`.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ThemeConfig {
    /// Interface font family, empty to follow the OS.
    pub font_ui: String,
    /// Code font family, empty to follow the OS.
    pub font_mono: String,
}

/// Contrast enforcement for translucent surfaces.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct A11yConfig {
    /// Nudge colours and raise opacity to meet the targets.
    pub enforce_contrast: bool,
    /// Primary text contrast target, N:1.
    pub min_contrast: u8,
}

impl Default for A11yConfig {
    fn default() -> Self {
        Self {
            enforce_contrast: true,
            min_contrast: 7,
        }
    }
}

/// Daemon logging settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct LogConfig {
    /// `tracing` filter used when `RUST_LOG` is unset.
    pub level: String,
}

impl LogConfig {
    /// The filter directive to use: a non-empty `RUST_LOG` wins, then `level`, then `info`.
    #[must_use]
    pub fn directive<'a>(&'a self, rust_log: Option<&'a str>) -> &'a str {
        rust_log
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or_else(|| Some(self.level.trim()).filter(|value| !value.is_empty()))
            .unwrap_or("info")
    }
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            level: "info".into(),
        }
    }
}

/// Linux backend selection. `auto` detects the current desktop session.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct LinuxConfig {
    /// Backend override: auto, wayland, gnome, or x11.
    pub backend: String,
    /// Also watch X11 PRIMARY selection changes.
    pub x11_watch_primary: bool,
}

impl Default for LinuxConfig {
    fn default() -> Self {
        Self {
            backend: "auto".into(),
            x11_watch_primary: false,
        }
    }
}

/// Clipboard retention settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct HistoryConfig {
    /// Maximum number of entries.
    pub remember_num: usize,
    /// Maximum favorites to retain.
    pub favorites_num: usize,
    /// Remove duplicate entries.
    pub remove_duplicates: bool,
    /// Promote pasted entries.
    pub paste_moves_to_top: bool,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            remember_num: 50,
            favorites_num: 40,
            remove_duplicates: true,
            paste_moves_to_top: true,
        }
    }
}

/// Bezel display and theme overrides.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct BezelConfig {
    /// Tray list length.
    pub display_num: usize,
    /// Preview character limit.
    pub display_len: usize,
    /// Sticky selection mode.
    pub sticky: bool,
    /// Browse and paste without ever displaying the bezel.
    pub stealth: bool,
    /// Optional per-element appearance overrides keyed by bezel part name.
    pub elements: BTreeMap<String, ElementStyleConfig>,
    /// Optional per-entry-kind appearance overrides, keyed by content kind.
    pub styles: BTreeMap<String, KindStyleConfig>,
    /// Whether cycling wraps.
    pub wraparound: bool,
    /// Behavior when shown with no modifier held.
    pub unheld: Unheld,
    /// Vertical centre as a percentage of the output height.
    pub vertical_anchor: u8,
    /// Width in multiples of the font size.
    pub width_em: u8,
    /// Visual body lines before truncation.
    pub body_lines: u8,
    /// Characters laid out before truncation.
    pub body_chars: u16,
    /// Minimum distance from each output edge in logical pixels.
    pub screen_inset: u8,
    /// Horizontal content padding in logical pixels.
    pub padding_x: u8,
    /// Vertical content padding in logical pixels.
    pub padding_y: u8,
    /// Gap between content sections in logical pixels.
    pub section_gap: u8,
    /// Body line height as a percentage of the base font size.
    pub line_height_percent: u16,
    /// Minimum panel width in logical pixels.
    pub min_width_px: u16,
    /// Maximum panel width in logical pixels.
    pub max_width_px: u16,
    /// Rail band height in logical pixels.
    pub rail_height: u8,
    /// Gap between rail ticks in logical pixels.
    pub rail_gap: u8,
    /// Rail tick width in logical pixels.
    pub rail_tick_width: u8,
    /// Horizontal chip padding in logical pixels.
    pub chip_padding: u8,
    /// Chip corner radius in logical pixels.
    pub chip_radius: u8,
    /// Horizontal keycap padding in logical pixels.
    pub keycap_padding: u8,
    /// Keycap corner radius in logical pixels.
    pub keycap_radius: u8,
    /// Keycap outline width in logical pixels.
    pub keycap_border_width: u8,
    /// Outline width in logical pixels.
    pub border_width: u8,
    /// Outline color override, or `theme` to inherit.
    pub border_color: String,
    /// Outline opacity percentage.
    pub border_opacity: u8,
    /// Background opacity percentage.
    pub background_opacity: u8,
    /// Text and icon opacity percentage.
    pub text_opacity: u8,
    /// Request compositor blur where supported.
    pub blur_hint: bool,
    /// Layered shadow.
    pub shadow: bool,
    /// Size line.
    pub show_meta: bool,
    /// History rail.
    pub show_rail: bool,
    /// Key hint row.
    pub show_hints: bool,
    /// Modifier availability and discovery hint.
    pub show_modifier_hint: bool,
    /// Show the selected entry kind chip.
    pub show_kind_chip: bool,
    /// Show the sticky mode chip.
    pub show_sticky_chip: bool,
    /// Show selected position in history.
    pub show_position: bool,
    /// Background opacity percentage.
    pub opacity: u8,
    /// Corner radius in logical pixels.
    pub corner_radius: u8,
    /// Font size in logical pixels.
    pub font_size: u8,
    /// Foreground override or empty for OS theme.
    pub foreground: String,
    /// Background override or empty for OS theme.
    pub background: String,
}

/// Optional appearance overrides for one classified clipboard entry kind.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct KindStyleConfig {
    /// Foreground color override.
    pub foreground: Option<String>,
    /// Background color override.
    pub background: Option<String>,
    /// Font family override.
    pub font_family: Option<String>,
    /// Font size override in logical pixels.
    pub font_size: Option<u8>,
    /// Optional visibility override.
    pub visible: Option<bool>,
    /// Optional opacity percentage.
    pub opacity: Option<u8>,
    /// Optional font weight name.
    pub font_weight: Option<String>,
    /// Optional padding in logical pixels.
    pub padding: Option<u8>,
    /// Optional corner radius in logical pixels.
    pub radius: Option<u8>,
    /// Optional border width in logical pixels.
    pub border: Option<u8>,
}

/// Optional appearance overrides for one bezel element.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ElementStyleConfig {
    /// Whether this element is shown.
    pub visible: Option<bool>,
    /// Foreground or stroke color.
    pub foreground: Option<String>,
    /// Background color.
    pub background: Option<String>,
    /// Opacity percentage.
    pub opacity: Option<u8>,
    /// Font family.
    pub font_family: Option<String>,
    /// Font size in logical pixels.
    pub font_size: Option<u8>,
    /// Font weight name.
    pub font_weight: Option<String>,
    /// Padding in logical pixels.
    pub padding: Option<u8>,
    /// Corner radius in logical pixels.
    pub radius: Option<u8>,
    /// Border width in logical pixels.
    pub border: Option<u8>,
}

impl Default for BezelConfig {
    fn default() -> Self {
        Self {
            display_num: 10,
            display_len: 40,
            sticky: false,
            stealth: false,
            elements: BTreeMap::new(),
            styles: BTreeMap::new(),
            wraparound: false,
            unheld: Unheld::Sticky,
            vertical_anchor: 42,
            width_em: 30,
            body_lines: 6,
            body_chars: 800,
            screen_inset: 24,
            padding_x: 16,
            padding_y: 12,
            section_gap: 8,
            line_height_percent: 138,
            min_width_px: 320,
            max_width_px: 8192,
            rail_height: 20,
            rail_gap: 3,
            rail_tick_width: 3,
            chip_padding: 8,
            chip_radius: 10,
            keycap_padding: 4,
            keycap_radius: 4,
            keycap_border_width: 1,
            border_width: 1,
            border_color: "theme".into(),
            border_opacity: 100,
            background_opacity: 100,
            text_opacity: 100,
            blur_hint: false,
            shadow: true,
            show_meta: true,
            show_rail: true,
            show_hints: true,
            show_modifier_hint: true,
            show_kind_chip: true,
            show_sticky_chip: true,
            show_position: true,
            opacity: 100,
            corner_radius: 12,
            font_size: 16,
            foreground: String::new(),
            background: String::new(),
        }
    }
}

/// Platform hotkeys.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct HotkeyConfig {
    /// Linux hotkey.
    pub linux: String,
    /// macOS hotkey.
    pub macos: String,
    /// Windows hotkey.
    pub windows: String,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            linux: "SUPER SHIFT V".into(),
            macos: "CMD SHIFT V".into(),
            windows: "CTRL SHIFT V".into(),
        }
    }
}

/// Paste chord settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct PasteConfig {
    /// Default application paste chord.
    pub default_chord: String,
    /// Application classes that use `super_v_chord`.
    pub super_v_classes: String,
    /// Terminal classes that use `terminal_chord`.
    pub terminal_classes: String,
    /// Paste chord for `super_v_classes`.
    pub super_v_chord: String,
    /// Paste chord for `terminal_classes`.
    pub terminal_chord: String,
    /// Delay after the bezel closes before synthesizing the paste chord.
    pub settle_delay_ms: u64,
    /// Hyprland window tags that use `terminal_chord`.
    pub terminal_tags: String,
    /// Also set the primary selection before pasting.
    pub set_primary: bool,
}

impl Default for PasteConfig {
    fn default() -> Self {
        Self {
            default_chord: "CTRL V".into(),
            super_v_classes: "wezterm,frankenterm,emacs,neomacs".into(),
            terminal_classes: "alacritty,ghostty,kitty,foot".into(),
            super_v_chord: "SUPER V".into(),
            terminal_chord: "CTRL SHIFT V".into(),
            settle_delay_ms: 50,
            terminal_tags: "terminal".into(),
            set_primary: true,
        }
    }
}
