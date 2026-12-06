use flycut_core::{
    bezel::{Bezel, Effect, Input, State},
    config::Config,
    history::Entry,
};
use flycut_linux::bezel::{
    handle_input, input_for_keysym, input_for_modifiers, panel_origin, panel_width, BezelRenderer,
    BezelView, RenderedBezel,
};
use flycut_ui::{
    tokens::{resolve, ResolvedTheme, Rgb},
    Appearance, Theme,
};

#[test]
fn keysyms_map_to_bezel_navigation_and_actions() {
    assert_eq!(input_for_keysym(0x76, false), Some(Input::Older));
    assert_eq!(input_for_keysym(0x56, true), Some(Input::Newer));
    assert_eq!(input_for_keysym(0xff54, false), Some(Input::Older));
    assert_eq!(input_for_keysym(0xff52, false), Some(Input::Newer));
    assert_eq!(input_for_keysym(0xff50, false), Some(Input::Home));
    assert_eq!(input_for_keysym(0xff57, false), Some(Input::End));
    assert_eq!(input_for_keysym(0xffff, false), Some(Input::Delete));
    assert_eq!(input_for_keysym(0xff1b, false), Some(Input::Cancel));
    assert_eq!(input_for_keysym(0xff0d, false), Some(Input::Commit));
    assert_eq!(
        input_for_keysym(u32::from(b'1'), false),
        Some(Input::Number(1))
    );
    assert_eq!(
        input_for_keysym(u32::from(b'0'), false),
        Some(Input::Number(10))
    );
    assert_eq!(input_for_keysym(u32::from(b'x'), false), None);
    assert_eq!(input_for_modifiers(0), Some(Input::ModifiersReleased));
    assert_eq!(input_for_modifiers(1), None);
}

#[test]
fn translated_input_returns_core_effect_to_the_caller() {
    let mut bezel = Bezel::new(false);
    assert_eq!(bezel.show(3, false), Effect::SelectionChanged(0));
    assert_eq!(
        handle_input(&mut bezel, input_for_keysym(0x76, false).unwrap(), 3),
        Effect::SelectionChanged(1)
    );
    assert_eq!(
        handle_input(&mut bezel, input_for_modifiers(0).unwrap(), 3),
        Effect::Paste(1)
    );
    assert_eq!(bezel.state(), State::Hidden);
}

#[test]
fn panel_is_30em_wide_centred_with_its_middle_at_the_vertical_anchor() {
    assert_eq!(panel_width(1920, 16, 30), 480);
    assert_eq!(panel_width(400, 16, 30), 360, "at most 90% of the output");
    assert_eq!(panel_origin((1920, 1080), (480, 270), 42), (720, 318));
    assert_eq!(panel_origin((1920, 1080), (480, 270), 0), (720, 0));
    assert_eq!(
        panel_origin((1920, 1080), (480, 270), 100),
        (720, 810),
        "kept on the output"
    );
}

fn entries(texts: &[&str]) -> Vec<Entry> {
    texts
        .iter()
        .map(|text| Entry {
            id: Default::default(),
            revision: 1,
            metadata: Default::default(),
            text: (*text).into(),
            captured_at_ms: 0,
            favorite: false,
            image: None,
            file: None,
            representations: Vec::new(),
        })
        .collect()
}

fn tokyo_night() -> Theme {
    Theme {
        appearance: Appearance::Dark,
        background: Some("#1a1b26".into()),
        foreground: Some("#a9b1d6".into()),
        accent: Some("#7aa2f7".into()),
        danger: Some("#f7768e".into()),
        mono_ui: true,
        source: "omarchy",
        ..Theme::default()
    }
}

fn no_shadow() -> Config {
    let mut config = Config::default();
    config.bezel.shadow = false;
    config
}

fn render(
    renderer: &mut BezelRenderer,
    list: &[Entry],
    selected: usize,
    sticky: bool,
    theme: &ResolvedTheme,
    config: &Config,
) -> RenderedBezel {
    renderer
        .render(
            (1280, 800),
            1,
            &BezelView {
                entries: list,
                selected,
                sticky,
                min_body_lines: 0,
                wraparound: false,
            },
            theme,
            config,
        )
        .expect("CPU rendering succeeds without a compositor")
}

/// Un-premultiplied RGB and alpha of a pixel.
fn pixel(rendered: &RenderedBezel, x: u32, y: u32) -> (Rgb, u8) {
    let pixel = rendered.pixmap.pixel(x, y).expect("pixel inside pixmap");
    let color = pixel.demultiply();
    (
        Rgb::new(color.red(), color.green(), color.blue()),
        color.alpha(),
    )
}

fn close(a: Rgb, b: Rgb) -> bool {
    a.red.abs_diff(b.red) <= 2 && a.green.abs_diff(b.green) <= 2 && a.blue.abs_diff(b.blue) <= 2
}

#[test]
fn renders_one_entry_centred_with_theme_colours_and_resolved_opacity() {
    let config = no_shadow();
    let theme = resolve(&tokyo_night(), &config);
    let mut renderer = BezelRenderer::new();
    let one = render(
        &mut renderer,
        &entries(&["only entry"]),
        0,
        false,
        &theme,
        &config,
    );
    let many_texts: Vec<String> = (0..40).map(|i| format!("entry {i}")).collect();
    let many_refs: Vec<&str> = many_texts.iter().map(String::as_str).collect();
    let many = render(
        &mut renderer,
        &entries(&many_refs),
        3,
        false,
        &theme,
        &config,
    );

    let layout = one.layout;
    assert_eq!(layout.panel_width, 480);
    assert_eq!(layout.panel_x, (1280 - 480) / 2, "horizontally centred");
    let centre = layout.panel_y + layout.panel_height / 2;
    assert!(
        centre.abs_diff(800 * 42 / 100) <= 1,
        "vertical centre at 42%"
    );
    assert_eq!(
        many.layout.panel_height, layout.panel_height,
        "a longer history does not grow the bezel: it shows one entry, not a list"
    );
    assert_eq!(layout.body_lines, 3, "three-line minimum body");

    // Padding inside the panel shows the theme background at the resolved alpha.
    let (rgb, alpha) = pixel(&one, layout.panel_x + 4, centre);
    assert!(
        close(rgb, Rgb::new(0x1a, 0x1b, 0x26)),
        "panel is the theme bg, got {rgb:?}"
    );
    assert_eq!(alpha, 255, "default bezel.opacity 100 → opaque panel");
    // Outside the panel the surface is transparent.
    assert_eq!(pixel(&one, 2, 2).1, 0);

    // The selected rail tick, and nothing above the rail band, uses the accent.
    let accent = theme.accent;
    let mut accent_rows = Vec::new();
    for y in layout.panel_y..layout.panel_y + layout.panel_height {
        for x in layout.panel_x..layout.panel_x + layout.panel_width {
            let (rgb, alpha) = pixel(&many, x, y);
            if alpha == 255 && rgb == accent {
                accent_rows.push(y);
            }
        }
    }
    assert!(
        !accent_rows.is_empty(),
        "selected rail tick drawn in the accent"
    );
    let body_bottom = layout.panel_y + layout.panel_height / 2;
    assert!(
        accent_rows.iter().all(|y| *y > body_bottom),
        "accent appears only on the rail, not as a row highlight"
    );
}

#[test]
fn sticky_bezel_has_an_accent_border_and_other_themes_change_every_colour() {
    let config = no_shadow();
    let theme = resolve(&tokyo_night(), &config);
    let mut renderer = BezelRenderer::new();
    let sticky = render(
        &mut renderer,
        &entries(&["a", "b"]),
        0,
        true,
        &theme,
        &config,
    );
    let layout = sticky.layout;
    let edge = pixel(
        &sticky,
        layout.panel_x,
        layout.panel_y + layout.panel_height / 2,
    );
    assert!(
        close(edge.0, theme.accent),
        "sticky border is the accent, got {edge:?}"
    );

    let latte = Theme {
        appearance: Appearance::Light,
        background: Some("#eff1f5".into()),
        foreground: Some("#4c4f69".into()),
        accent: Some("#1e66f5".into()),
        ..Theme::default()
    };
    let light = resolve(&latte, &config);
    let rendered = render(&mut renderer, &entries(&["a"]), 0, false, &light, &config);
    let layout = rendered.layout;
    let (rgb, _) = pixel(
        &rendered,
        layout.panel_x + 4,
        layout.panel_y + layout.panel_height / 2,
    );
    assert!(
        close(rgb, Rgb::new(0xef, 0xf1, 0xf5)),
        "latte background, got {rgb:?}"
    );
    let edge = pixel(
        &rendered,
        layout.panel_x,
        layout.panel_y + layout.panel_height / 2,
    );
    assert!(
        close(edge.0, light.border),
        "held bezel border is the derived border token"
    );
}

#[test]
fn renders_at_the_output_scale_and_handles_every_entry_type() {
    let config = Config::default();
    let theme = resolve(&tokyo_night(), &config);
    let mut renderer = BezelRenderer::new();
    let long = "word ".repeat(400);
    let code = "fn main() {\n    let x = 1;\n    x\n}";
    let list = entries(&["", " \t\n", "https://example.com/path", code, &long]);
    for selected in 0..list.len() {
        let rendered = renderer
            .render(
                (1280, 800),
                2,
                &BezelView {
                    entries: &list,
                    selected,
                    sticky: false,
                    min_body_lines: 5,
                    wraparound: true,
                },
                &theme,
                &config,
            )
            .expect("render");
        assert_eq!(
            (rendered.pixmap.width(), rendered.pixmap.height()),
            (2560, 1600)
        );
        assert_eq!(rendered.layout.scale, 2);
        assert!(rendered.layout.body_lines >= 5, "body height ratchet holds");
        assert!(
            rendered.layout.body_lines <= 6,
            "capped at bezel.body_lines"
        );
    }
}
