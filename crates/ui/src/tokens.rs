//! Resolved theme tokens from docs/design/visual.md ("Tokens").
//!
//! [`resolve`] turns OS theme inputs plus configuration into the colour set
//! every renderer reads. Accessibility enforcement runs last: colours are
//! nudged toward `ink` in 2% steps, and the panel opacity is raised in 5%
//! steps, until text meets its contrast target over both worst-case
//! backdrops (the translucent panel composited over black and over white).

use std::sync::LazyLock;

use flycut_core::config::{Config, ElementStyleConfig, KindStyleConfig};

use crate::{Appearance, Theme};

/// Built-in fallback palettes, shipped as data rather than code constants.
const FALLBACK_PALETTES: &str = include_str!("../data/fallback-palettes.toml");

const BLACK: Rgb = Rgb::new(0, 0, 0);
const WHITE: Rgb = Rgb::new(255, 255, 255);

/// An opaque sRGB colour.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rgb {
    /// Red channel.
    pub red: u8,
    /// Green channel.
    pub green: u8,
    /// Blue channel.
    pub blue: u8,
}

impl Rgb {
    /// Build a colour from channels.
    #[must_use]
    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }

    /// Parse `#rrggbb`, `#rgb`, `0xrrggbb`, `rrggbb`, or `#rrggbbaa` (alpha dropped).
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().trim_matches(|c| c == '"' || c == '\'');
        let digits = text
            .strip_prefix('#')
            .or_else(|| text.strip_prefix("0x"))
            .or_else(|| text.strip_prefix("0X"))
            .unwrap_or(text);
        if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let channel = |range: std::ops::Range<usize>| u8::from_str_radix(&digits[range], 16).ok();
        match digits.len() {
            3 => {
                let expand = |index: usize| channel(index..index + 1).map(|value| value * 17);
                Some(Self::new(expand(0)?, expand(1)?, expand(2)?))
            }
            6 | 8 => Some(Self::new(channel(0..2)?, channel(2..4)?, channel(4..6)?)),
            _ => None,
        }
    }

    /// Lower-case `#rrggbb`.
    #[must_use]
    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.red, self.green, self.blue)
    }

    /// Per-channel sRGB interpolation from `self` (t = 0) to `other` (t = 1).
    #[must_use]
    pub fn mix(self, other: Self, t: f64) -> Self {
        let lerp = |a: u8, b: u8| {
            let value = f64::from(a) * (1.0 - t) + f64::from(b) * t;
            // Rounded and clamped to 0..=255 first, so the cast cannot truncate.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let byte = value.round().clamp(0.0, 255.0) as u8;
            byte
        };
        Self::new(
            lerp(self.red, other.red),
            lerp(self.green, other.green),
            lerp(self.blue, other.blue),
        )
    }

    /// WCAG relative luminance.
    #[must_use]
    pub fn luminance(self) -> f64 {
        let linear = |channel: u8| {
            let value = f64::from(channel) / 255.0;
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.red) + 0.7152 * linear(self.green) + 0.0722 * linear(self.blue)
    }

    /// WCAG contrast ratio between two colours.
    #[must_use]
    pub fn contrast(self, other: Self) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

/// The four input colours a theme source provides.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Palette {
    /// Surface.
    pub bg: Rgb,
    /// Primary text.
    pub fg: Rgb,
    /// Selection, focus, rail.
    pub accent: Rgb,
    /// Errors.
    pub danger: Rgb,
}

static PALETTES: LazyLock<(Option<Palette>, Option<Palette>)> = LazyLock::new(|| {
    (
        parse_palette(FALLBACK_PALETTES, "light"),
        parse_palette(FALLBACK_PALETTES, "dark"),
    )
});

/// Parse one `[section]` of the fallback palette file.
#[must_use]
pub fn parse_palette(data: &str, section: &str) -> Option<Palette> {
    let mut current = "";
    let (mut bg, mut fg, mut accent, mut danger) = (None, None, None, None);
    for line in data.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            current = name.trim();
            continue;
        }
        if current != section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = Rgb::parse(value);
        match key.trim() {
            "bg" => bg = value,
            "fg" => fg = value,
            "accent" => accent = value,
            "danger" => danger = value,
            _ => {}
        }
    }
    Some(Palette {
        bg: bg?,
        fg: fg?,
        accent: accent?,
        danger: danger?,
    })
}

/// The shipped fallback palette for an appearance.
///
/// # Panics
/// Never at runtime: the shipped data file is checked by the test suite.
#[must_use]
pub fn fallback_palette(appearance: Appearance) -> Palette {
    let (light, dark) = *PALETTES;
    let chosen = match appearance {
        Appearance::Light => light.or(dark),
        Appearance::Dark => dark.or(light),
    };
    // A malformed data file degrades to a neutral grey pair rather than panicking.
    chosen.unwrap_or(Palette {
        bg: BLACK.mix(WHITE, 0.14),
        fg: BLACK.mix(WHITE, 0.92),
        accent: BLACK.mix(WHITE, 0.7),
        danger: BLACK.mix(WHITE, 0.8),
    })
}

/// A font choice for a role.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FontFamily {
    /// A named family from the OS or configuration.
    Named(String),
    /// The system monospace family.
    Monospace,
    /// The system sans-serif family.
    SansSerif,
}

/// Every token a bezel renderer reads; nothing else carries colour or font.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedTheme {
    /// Effective appearance (from the resolved background).
    pub appearance: Appearance,
    /// Panel surface.
    pub bg: Rgb,
    /// Primary text after enforcement.
    pub fg: Rgb,
    /// Secondary text.
    pub fg_muted: Rgb,
    /// Tertiary marks: rail ticks, whitespace glyphs.
    pub fg_faint: Rgb,
    /// Chips, code inset, keycaps.
    pub surface: Rgb,
    /// Outline and walls.
    pub border: Rgb,
    /// Selected tick, sticky border.
    pub accent: Rgb,
    /// Text on accent fills.
    pub on_accent: Rgb,
    /// Errors.
    pub danger: Rgb,
    /// Shadow layers.
    pub shadow: Rgb,
    /// Keycap fill.
    pub keycap_bg: Rgb,
    /// Keycap label.
    pub keycap_fg: Rgb,
    /// Inactive history rail tick.
    pub rail_inactive: Rgb,
    /// Border opacity percentage.
    pub border_alpha: u8,
    /// Text opacity percentage.
    pub text_alpha: u8,
    /// Panel opacity in percent after enforcement.
    pub alpha: u8,
    /// Whether enforcement raised `alpha` above `bezel.opacity`.
    pub opacity_raised: bool,
    /// Interface font.
    pub font_ui: FontFamily,
    /// Code font.
    pub font_mono: FontFamily,
    /// Chip font.
    pub font_chip: FontFamily,
    /// Entry body font.
    pub font_body: FontFamily,
    /// Metadata font.
    pub font_meta: FontFamily,
    /// Position counter font.
    pub font_counter: FontFamily,
    /// Action hint font.
    pub font_hints: FontFamily,
    /// Hint keycap font.
    pub font_keycaps: FontFamily,
}

/// Resolved overrides applied to the selected entry's body and code inset.
#[derive(Clone, Debug, PartialEq)]
pub struct KindStyle {
    /// Optional body foreground.
    pub foreground: Option<Rgb>,
    /// Optional code inset background.
    pub background: Option<Rgb>,
    /// Optional body font family.
    pub font_family: Option<FontFamily>,
    /// Optional body font size in logical pixels.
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

/// A parsed element style ready for a renderer to apply.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElementStyle {
    /// Visibility override.
    pub visible: Option<bool>,
    /// Foreground color.
    pub foreground: Option<Rgb>,
    /// Background color.
    pub background: Option<Rgb>,
    /// Opacity percentage.
    pub opacity: Option<u8>,
    /// Font family.
    pub font_family: Option<FontFamily>,
    /// Font size in logical pixels.
    pub font_size: Option<u8>,
    /// Font weight.
    pub font_weight: Option<String>,
    /// Padding in logical pixels.
    pub padding: Option<u8>,
    /// Corner radius in logical pixels.
    pub radius: Option<u8>,
    /// Border width in logical pixels.
    pub border: Option<u8>,
}

/// Resolve one configured element name, preserving absent values as inherit markers.
#[must_use]
pub fn resolve_element(config: &Config, element: &str) -> ElementStyle {
    config
        .bezel
        .elements
        .get(element)
        .map(parse_element_style)
        .unwrap_or_default()
}

fn parse_element_style(style: &ElementStyleConfig) -> ElementStyle {
    ElementStyle {
        visible: style.visible,
        foreground: style.foreground.as_deref().and_then(Rgb::parse),
        background: style.background.as_deref().and_then(Rgb::parse),
        opacity: style.opacity,
        font_family: style.font_family.as_deref().and_then(parse_font_family),
        font_size: style.font_size.filter(|size| *size > 0),
        font_weight: style.font_weight.clone(),
        padding: style.padding,
        radius: style.radius,
        border: style.border,
    }
}

fn parse_font_family(name: &str) -> Option<FontFamily> {
    let name = nonempty(name)?;
    Some(if name.eq_ignore_ascii_case("monospace") {
        FontFamily::Monospace
    } else if name.eq_ignore_ascii_case("sans-serif") {
        FontFamily::SansSerif
    } else {
        FontFamily::Named(name.to_owned())
    })
}

/// Resolve appearance overrides for a classified content kind.
#[must_use]
pub fn resolve_kind(config: &Config, kind: &str) -> KindStyle {
    let style: Option<&KindStyleConfig> = config.bezel.styles.get(kind).or_else(|| {
        let alias = match kind {
            "link" => "url",
            "whitespace" => "text",
            other => other,
        };
        config.bezel.styles.get(alias)
    });
    let Some(style) = style else {
        return KindStyle {
            foreground: None,
            background: None,
            font_family: None,
            font_size: None,
            visible: None,
            opacity: None,
            font_weight: None,
            padding: None,
            radius: None,
            border: None,
        };
    };
    KindStyle {
        foreground: style.foreground.as_deref().and_then(Rgb::parse),
        background: style.background.as_deref().and_then(Rgb::parse),
        font_family: style.font_family.as_deref().and_then(nonempty).map(|name| {
            if name.eq_ignore_ascii_case("monospace") {
                FontFamily::Monospace
            } else if name.eq_ignore_ascii_case("sans-serif") {
                FontFamily::SansSerif
            } else {
                FontFamily::Named(name.to_owned())
            }
        }),
        font_size: style.font_size.filter(|size| *size > 0),
        visible: style.visible,
        opacity: style.opacity,
        font_weight: style.font_weight.clone(),
        padding: style.padding,
        radius: style.radius,
        border: style.border,
    }
}

impl ResolvedTheme {
    /// Panel alpha as a 0.0..=1.0 fraction.
    #[must_use]
    pub fn alpha_fraction(&self) -> f32 {
        f32::from(self.alpha) / 100.0
    }
}

/// The panel at `alpha` percent composited over black and over white.
fn backdrops(bg: Rgb, alpha: u8) -> [Rgb; 2] {
    let t = f64::from(alpha) / 100.0;
    [BLACK.mix(bg, t), WHITE.mix(bg, t)]
}

/// The lowest contrast of `color` over every backdrop.
#[must_use]
fn min_contrast(color: Rgb, backdrops: &[Rgb; 2]) -> f64 {
    backdrops
        .iter()
        .map(|backdrop| color.contrast(*backdrop))
        .fold(f64::INFINITY, f64::min)
}

/// Mix `color` toward `ink` in 2% steps until it meets `target` on both backdrops.
fn ensure(color: Rgb, backdrops: &[Rgb; 2], target: f64, ink: Rgb) -> Rgb {
    let mut t = 0.0_f64;
    let mut out = color;
    while min_contrast(out, backdrops) < target && t < 1.0 {
        t = (t + 0.02).min(1.0);
        out = color.mix(ink, t);
    }
    out
}

fn nonempty(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn configured<'a>(value: &'a str, theme: &'a Theme) -> Option<&'a str> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("theme") {
        None
    } else {
        theme
            .colors
            .get(&value.to_ascii_lowercase())
            .map(String::as_str)
            .or(Some(value))
    }
}

fn font(config: &str, os: Option<&str>, fallback: FontFamily) -> FontFamily {
    nonempty(config)
        .or(os.and_then(nonempty))
        .map_or(fallback, |name| FontFamily::Named(name.to_owned()))
}

fn role_font(config: &str, fallback: &FontFamily) -> FontFamily {
    if config.trim().is_empty() || config.trim() == "theme" {
        fallback.clone()
    } else {
        FontFamily::Named(config.trim().to_owned())
    }
}

/// Resolve tokens: `bezel.*` overrides, then the OS theme, then the fallback
/// palette; derived tokens next; accessibility enforcement last.
#[must_use]
pub fn resolve(theme: &Theme, config: &Config) -> ResolvedTheme {
    let fallback = fallback_palette(theme.appearance);
    let pick = |overridden: Option<&str>, os: Option<&str>, default: Rgb| {
        overridden
            .and_then(Rgb::parse)
            .or_else(|| os.and_then(Rgb::parse))
            .unwrap_or(default)
    };
    let bg = pick(
        configured(&config.bezel.background, theme),
        theme.background.as_deref(),
        fallback.bg,
    );
    let fg0 = pick(
        configured(&config.bezel.foreground, theme),
        theme.foreground.as_deref(),
        fallback.fg,
    );
    let accent0 = pick(
        configured(&config.colors.accent, theme)
            .or_else(|| configured(&config.colors.rail_active, theme))
            .or_else(|| configured(&config.colors.selection, theme)),
        theme.accent.as_deref(),
        fallback.accent,
    );
    let danger0 = pick(None, theme.danger.as_deref(), fallback.danger);

    let dark = bg.luminance() < 0.4;
    let ink = if dark { WHITE } else { BLACK };
    let enforce = config.a11y.enforce_contrast;
    let target = f64::from(config.a11y.min_contrast.clamp(3, 21));
    let requested_alpha = if config.bezel.background_opacity == 100 {
        config.bezel.opacity
    } else {
        config.bezel.background_opacity
    };
    let mut alpha = requested_alpha.min(100);
    let mut fg = fg0;
    let mut raised = false;
    if enforce {
        loop {
            fg = ensure(fg0, &backdrops(bg, alpha), target, ink);
            if min_contrast(fg, &backdrops(bg, alpha)) >= target || alpha >= 100 {
                break;
            }
            alpha = (alpha + 5).min(100);
            raised = true;
        }
    }
    let panel = backdrops(bg, alpha);
    let enforce_to = |color: Rgb, contrast: f64| {
        if enforce {
            ensure(color, &panel, contrast, ink)
        } else {
            color
        }
    };
    let accent = enforce_to(accent0, 3.0);
    let on_accent = {
        let pick = if bg.contrast(accent) >= fg.contrast(accent) {
            bg
        } else {
            fg
        };
        if pick.contrast(accent) >= 4.5 {
            pick
        } else if BLACK.contrast(accent) > WHITE.contrast(accent) {
            BLACK
        } else {
            WHITE
        }
    };
    let font_ui = font(
        &config.theme.font_ui,
        theme.font_ui.as_deref(),
        if theme.mono_ui {
            FontFamily::Monospace
        } else {
            FontFamily::SansSerif
        },
    );
    let font_mono = font(
        &config.theme.font_mono,
        theme.font_mono.as_deref(),
        FontFamily::Monospace,
    );
    ResolvedTheme {
        appearance: if dark {
            Appearance::Dark
        } else {
            Appearance::Light
        },
        bg,
        fg: bg.mix(fg, f64::from(config.bezel.text_opacity.min(100)) / 100.0),
        fg_muted: bg.mix(
            pick(
                configured(&config.colors.muted, theme),
                None,
                enforce_to(bg.mix(fg, 0.68), 4.5),
            ),
            f64::from(config.bezel.text_opacity.min(100)) / 100.0,
        ),
        fg_faint: enforce_to(bg.mix(fg, 0.45), 3.0),
        surface: pick(
            configured(&config.colors.surface, theme),
            None,
            bg.mix(fg, 0.06),
        ),
        border: pick(
            configured(&config.bezel.border_color, theme),
            None,
            bg.mix(fg, 0.28),
        ),
        accent,
        on_accent,
        danger: enforce_to(danger0, 4.5),
        shadow: pick(
            configured(&config.shadow.color, theme),
            None,
            bg.mix(BLACK, 0.92),
        ),
        keycap_bg: pick(
            configured(&config.colors.keycap_bg, theme),
            None,
            bg.mix(fg, 0.06),
        ),
        keycap_fg: pick(configured(&config.colors.keycap_fg, theme), None, fg),
        rail_inactive: pick(
            configured(&config.colors.rail_inactive, theme),
            None,
            fg.mix(bg, 0.55),
        ),
        border_alpha: config.bezel.border_opacity.min(100),
        text_alpha: config.bezel.text_opacity.min(100),
        alpha,
        opacity_raised: raised,
        font_chip: role_font(&config.fonts.chip.family, &font_ui),
        font_body: role_font(&config.fonts.body.family, &font_ui),
        font_meta: role_font(&config.fonts.meta.family, &font_ui),
        font_counter: role_font(&config.fonts.counter.family, &font_ui),
        font_hints: role_font(&config.fonts.hints.family, &font_ui),
        font_keycaps: role_font(&config.fonts.keycaps.family, &font_ui),
        font_ui,
        font_mono,
    }
}

/// Lowest contrast of `color` on the resolved panel over black and white backdrops.
#[must_use]
pub fn worst_case_contrast(color: Rgb, resolved: &ResolvedTheme) -> f64 {
    min_contrast(color, &backdrops(resolved.bg, resolved.alpha))
}
