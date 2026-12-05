use flycut_core::config::Config;
use flycut_ui::{
    tokens::{
        fallback_palette, parse_palette, resolve, resolve_element, resolve_kind,
        worst_case_contrast, FontFamily, Rgb,
    },
    Appearance, Theme,
};

fn omarchy(bg: &str, fg: &str, accent: &str, danger: &str) -> Theme {
    Theme {
        appearance: Appearance::Dark,
        background: Some(bg.into()),
        foreground: Some(fg.into()),
        accent: Some(accent.into()),
        danger: Some(danger.into()),
        mono_ui: true,
        source: "omarchy",
        ..Theme::default()
    }
}

fn with_opacity(opacity: u8) -> Config {
    let mut config = Config::default();
    config.bezel.opacity = opacity;
    config
}

#[test]
fn colours_parse_in_every_theme_file_spelling() {
    let expected = Some(Rgb::new(0x1a, 0x1b, 0x26));
    assert_eq!(Rgb::parse("#1a1b26"), expected);
    assert_eq!(Rgb::parse("0x1a1b26"), expected);
    assert_eq!(Rgb::parse("1A1B26"), expected);
    assert_eq!(Rgb::parse("'#1a1b26ff'"), expected);
    assert_eq!(Rgb::parse("#fff"), Some(Rgb::new(255, 255, 255)));
    assert_eq!(Rgb::parse("blue"), None);
    assert_eq!(Rgb::parse("#12345"), None);
}

#[test]
fn tokyo_night_at_90_matches_the_design_table() {
    let theme = omarchy("#1a1b26", "#a9b1d6", "#7aa2f7", "#f7768e");
    let resolved = resolve(&theme, &with_opacity(90));
    assert_eq!(resolved.bg.hex(), "#1a1b26", "theme background is used");
    assert_eq!(resolved.fg.hex(), "#bac1de", "fg nudged to 7:1");
    assert_eq!(resolved.alpha, 90);
    assert!(!resolved.opacity_raised);
    let ratio = worst_case_contrast(resolved.fg, &resolved);
    assert!((ratio - 7.12).abs() < 0.01, "fg contrast {ratio}");
    assert!(worst_case_contrast(resolved.fg_muted, &resolved) >= 4.5);
    assert!(worst_case_contrast(resolved.fg_faint, &resolved) >= 3.0);
    assert!(worst_case_contrast(resolved.accent, &resolved) >= 3.0);
    assert!(worst_case_contrast(resolved.danger, &resolved) >= 4.5);
    assert_eq!(
        resolved.font_ui,
        FontFamily::Monospace,
        "Omarchy UI font is mono"
    );
}

#[test]
fn low_opacity_is_raised_until_text_is_readable() {
    let theme = omarchy("#1a1b26", "#a9b1d6", "#7aa2f7", "#f7768e");
    let resolved = resolve(&theme, &with_opacity(60));
    assert!(resolved.opacity_raised);
    assert_eq!(resolved.alpha, 75, "design table: raised to 75");
    assert_eq!(resolved.fg.hex(), "#f6f7fb");
    assert!(worst_case_contrast(resolved.fg, &resolved) >= 7.0);

    let latte = Theme {
        appearance: Appearance::Light,
        ..omarchy("#eff1f5", "#4c4f69", "#1e66f5", "#d20f39")
    };
    let resolved = resolve(&latte, &with_opacity(60));
    assert_eq!(resolved.alpha, 65);
    assert_eq!(resolved.fg.hex(), "#0e0e13");
}

#[test]
fn enforcement_can_be_turned_off() {
    let theme = omarchy("#1a1b26", "#a9b1d6", "#7aa2f7", "#f7768e");
    let mut config = with_opacity(60);
    config.a11y.enforce_contrast = false;
    let resolved = resolve(&theme, &config);
    assert_eq!(resolved.alpha, 60);
    assert_eq!(resolved.fg.hex(), "#a9b1d6");
}

#[test]
fn config_overrides_win_and_missing_inputs_use_the_shipped_palette() {
    let mut config = Config::default();
    config.bezel.background = "#000000".into();
    config.theme.font_ui = "Inter".into();
    let theme = Theme {
        appearance: Appearance::Light,
        ..Theme::default()
    };
    let resolved = resolve(&theme, &config);
    assert_eq!(resolved.bg.hex(), "#000000");
    assert_eq!(resolved.appearance, Appearance::Dark);
    assert_eq!(resolved.font_ui, FontFamily::Named("Inter".into()));

    let light = fallback_palette(Appearance::Light);
    let resolved = resolve(&theme, &Config::default());
    assert_eq!(resolved.bg, light.bg);
    assert_eq!(resolved.font_ui, FontFamily::SansSerif);
}

#[test]
fn configured_color_names_resolve_from_the_active_theme_palette() {
    let mut theme = omarchy("#1a1b26", "#c0caf5", "#7aa2f7", "#f7768e");
    theme.colors.insert("muted".into(), "#565f89".into());
    theme
        .colors
        .insert("lighter_background".into(), "#292e42".into());
    let mut config = Config::default();
    config.colors.muted = "muted".into();
    config.bezel.border_color = "lighter_background".into();

    let resolved = resolve(&theme, &config);
    assert_eq!(resolved.fg_muted.hex(), "#565f89");
    assert_eq!(resolved.border.hex(), "#292e42");
}

#[test]
fn element_and_kind_styles_resolve_typed_overrides() {
    let mut config = Config::default();
    config.bezel.elements.insert(
        "body".into(),
        flycut_core::config::ElementStyleConfig {
            visible: Some(false),
            foreground: Some("#123456".into()),
            font_family: Some("monospace".into()),
            font_size: Some(19),
            opacity: Some(72),
            ..Default::default()
        },
    );
    config.bezel.styles.insert(
        "code".into(),
        flycut_core::config::KindStyleConfig {
            visible: Some(true),
            background: Some("#abcdef".into()),
            radius: Some(6),
            ..Default::default()
        },
    );

    let body = resolve_element(&config, "body");
    assert_eq!(body.visible, Some(false));
    assert_eq!(body.foreground.map(Rgb::hex).as_deref(), Some("#123456"));
    assert_eq!(body.font_family, Some(FontFamily::Monospace));
    assert_eq!(body.font_size, Some(19));
    assert_eq!(body.opacity, Some(72));

    let code = resolve_kind(&config, "code");
    assert_eq!(code.visible, Some(true));
    assert_eq!(code.background.map(Rgb::hex).as_deref(), Some("#abcdef"));
    assert_eq!(code.radius, Some(6));
}

#[test]
fn visual_tokens_resolve_theme_inheritance_and_explicit_element_overrides() {
    let theme = Theme {
        appearance: Appearance::Dark,
        background: Some("#202020".into()),
        foreground: Some("#f5f5f5".into()),
        accent: Some("#80cbc4".into()),
        ..Theme::default()
    };
    let mut config = Config::default();
    config.bezel.background_opacity = 76;
    config.bezel.text_opacity = 80;
    config.bezel.border_opacity = 64;
    config.a11y.enforce_contrast = false;
    config.colors.accent = "#d3869b".into();
    config.colors.keycap_bg = "#3c3836".into();
    config.fonts.body.family = "Inter".into();

    let resolved = resolve(&theme, &config);

    assert_eq!(resolved.alpha, 76);
    assert_eq!(resolved.text_alpha, 80);
    assert_eq!(resolved.border_alpha, 64);
    assert_eq!(
        resolved.accent,
        Rgb::parse("#d3869b").expect("valid configured accent")
    );
    assert_eq!(
        resolved.keycap_bg,
        Rgb::parse("#3c3836").expect("valid keycap fill")
    );
    assert_eq!(resolved.font_body, FontFamily::Named("Inter".into()));
}

#[test]
fn per_kind_styles_resolve_aliases_and_ignore_invalid_values() {
    let mut config = Config::default();
    config.bezel.styles.insert(
        "url".into(),
        flycut_core::config::KindStyleConfig {
            foreground: Some("#ff8800".into()),
            background: Some("#101010".into()),
            font_family: Some("monospace".into()),
            font_size: Some(19),
            ..Default::default()
        },
    );

    let style = resolve_kind(&config, "link");
    assert_eq!(style.foreground.map(Rgb::hex).as_deref(), Some("#ff8800"));
    assert_eq!(style.background.map(Rgb::hex).as_deref(), Some("#101010"));
    assert_eq!(style.font_family, Some(FontFamily::Monospace));
    assert_eq!(style.font_size, Some(19));

    config
        .bezel
        .styles
        .get_mut("url")
        .expect("style exists")
        .foreground = Some("not-a-color".into());
    assert_eq!(resolve_kind(&config, "url").foreground, None);
}

#[test]
fn shipped_palette_file_defines_both_appearances() {
    let data = include_str!("../data/fallback-palettes.toml");
    let light = parse_palette(data, "light").expect("light palette");
    let dark = parse_palette(data, "dark").expect("dark palette");
    assert_eq!(light.bg.hex(), "#f6f5f4");
    assert_eq!(dark.accent.hex(), "#78aeed");
    assert_eq!(fallback_palette(Appearance::Dark), dark);
    assert!(parse_palette("[light]\nbg = \"#ffffff\"\n", "light").is_none());
}
