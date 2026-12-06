use flycut_core::{
    config::{Config, ElementStyleConfig, KindStyleConfig},
    history::{ClaimProvider, ClaimStatus, Entry, ImageEntry, MetadataClaim},
};
use flycut_render::{
    compose_thumbnail_grid, render_entry, BezelRenderer, BezelView, EntryRender, Pixmap,
};
use flycut_ui::{tokens::resolve, Appearance, Theme};

fn theme_snapshot(
    appearance: Appearance,
    background: &str,
    foreground: &str,
    accent: &str,
) -> Theme {
    Theme {
        appearance,
        background: Some(background.to_owned()),
        foreground: Some(foreground.to_owned()),
        accent: Some(accent.to_owned()),
        source: "snapshot",
        ..Theme::default()
    }
}

#[test]
fn configured_bezel_labels_change_rendered_output() {
    let theme = theme_snapshot(Appearance::Dark, "#202020", "#f5f5f5", "#80cbc4");
    let entries = [Entry {
        id: Default::default(),
        revision: 1,
        metadata: Default::default(),
        text: "config-driven labels".into(),
        captured_at_ms: 0,
        favorite: false,
        image: None,
        file: None,
        representations: Vec::new(),
    }];
    let mut config = Config::default();
    let resolved = resolve(&theme, &config);
    let view = BezelView {
        entries: &entries,
        selected: 0,
        sticky: false,
        min_body_lines: 0,
        wraparound: false,
    };
    let mut renderer = BezelRenderer::new_embedded();
    let default = renderer
        .render((800, 600), 1, &view, &resolved, &config)
        .expect("default bezel renders");
    config.ui.labels.position = "entry {n}/{total}".into();
    config.ui.labels.kind.text = "plain words".into();
    config.bezel.show_position = true;
    let resolved = resolve(&theme, &config);
    let configured = renderer
        .render((800, 600), 1, &view, &resolved, &config)
        .expect("configured bezel renders");
    assert_ne!(
        default.pixmap.data(),
        configured.pixmap.data(),
        "configured labels affect rendered pixels"
    );
}

#[test]
fn bezel_metadata_row_shows_resolved_subtype() {
    let theme = theme_snapshot(Appearance::Dark, "#202020", "#f5f5f5", "#80cbc4");
    let entry = Entry {
        id: Default::default(),
        revision: 1,
        metadata: Default::default(),
        text: "fn main() {}".into(),
        captured_at_ms: 0,
        favorite: false,
        image: None,
        file: None,
        representations: Vec::new(),
    };
    let mut classified = entry.clone();
    classified
        .add_claim(MetadataClaim {
            key: "content.code".into(),
            value: serde_json::json!({"language":"rust"}),
            confidence: Some(0.93),
            provider: ClaimProvider {
                id: "builtin.classifier".into(),
                version: "1".into(),
            },
            observed_at_ms: 1,
            status: ClaimStatus::Current,
        })
        .unwrap();
    let config = Config::default();
    let resolved = resolve(&theme, &config);
    let mut renderer = BezelRenderer::new_embedded();
    let render = |renderer: &mut BezelRenderer, entries: &[Entry]| {
        let view = BezelView {
            entries,
            selected: 0,
            sticky: false,
            min_body_lines: 0,
            wraparound: false,
        };
        renderer
            .render((800, 600), 1, &view, &resolved, &config)
            .expect("bezel renders")
    };
    let plain = render(&mut renderer, &[entry]);
    let typed = render(&mut renderer, &[classified]);
    assert_ne!(plain.pixmap.data(), typed.pixmap.data());
}

#[test]
fn modifier_hints_show_discovery_and_ephemeral_active_state() {
    let theme = theme_snapshot(Appearance::Dark, "#202020", "#f5f5f5", "#80cbc4");
    let entry = Entry {
        id: Default::default(),
        revision: 1,
        metadata: Default::default(),
        text: "a plain clip".into(),
        captured_at_ms: 0,
        favorite: false,
        image: None,
        file: None,
        representations: Vec::new(),
    };
    let mut config = Config::default();
    let resolved = resolve(&theme, &config);
    let view = BezelView {
        entries: std::slice::from_ref(&entry),
        selected: 0,
        sticky: false,
        min_body_lines: 0,
        wraparound: false,
    };
    let mut renderer = BezelRenderer::new_embedded();
    let discovery = renderer
        .render((800, 600), 1, &view, &resolved, &config)
        .expect("discovery hint renders");
    config.bezel.show_modifier_hint = false;
    let hidden = renderer
        .render((800, 600), 1, &view, &resolved, &config)
        .expect("hidden hint renders");
    assert!(discovery.pixmap.data() != hidden.pixmap.data());

    config.bezel.show_modifier_hint = true;
    config.modifiers.enabled = true;
    let inactive = renderer
        .render((800, 600), 1, &view, &resolved, &config)
        .expect("inactive state renders");
    let mut active_entry = entry.clone();
    active_entry
        .metadata
        .active_modifiers
        .push("code.pretty".into());
    assert!(serde_json::to_value(&active_entry.metadata)
        .expect("metadata serializes")
        .get("active_modifiers")
        .is_none());
    let active_view = BezelView {
        entries: std::slice::from_ref(&active_entry),
        ..view
    };
    let active = renderer
        .render((800, 600), 1, &active_view, &resolved, &config)
        .expect("active state renders");
    assert!(inactive.pixmap.data() != active.pixmap.data());
}

#[test]
fn element_and_per_kind_styles_change_rendered_output() {
    let theme = theme_snapshot(Appearance::Dark, "#202020", "#f5f5f5", "#80cbc4");
    let entries = [Entry {
        id: Default::default(),
        revision: 1,
        metadata: Default::default(),
        text: "styled code body".into(),
        captured_at_ms: 0,
        favorite: false,
        image: None,
        file: None,
        representations: Vec::new(),
    }];
    let mut config = Config::default();
    let view = BezelView {
        entries: &entries,
        selected: 0,
        sticky: false,
        min_body_lines: 0,
        wraparound: false,
    };
    let mut renderer = BezelRenderer::new_embedded();
    let base_theme = resolve(&theme, &config);
    let base = renderer
        .render((800, 600), 1, &view, &base_theme, &config)
        .expect("base bezel renders");

    config.bezel.elements.insert(
        "panel".into(),
        ElementStyleConfig {
            background: Some("#101820".into()),
            radius: Some(2),
            ..Default::default()
        },
    );
    config.bezel.styles.insert(
        "text".into(),
        KindStyleConfig {
            foreground: Some("#ff8800".into()),
            font_size: Some(21),
            ..Default::default()
        },
    );
    let styled_theme = resolve(&theme, &config);
    let styled = renderer
        .render((800, 600), 1, &view, &styled_theme, &config)
        .expect("styled bezel renders");
    assert_ne!(base.pixmap.data(), styled.pixmap.data());
}

#[test]
fn shared_renderer_snapshots_an_image_entry_preview() {
    let mut thumbnail = Pixmap::new(96, 48).expect("thumbnail allocation");
    thumbnail.fill(tiny_skia::Color::from_rgba8(32, 112, 184, 255));
    let image = ImageEntry {
        hash: "fixture".into(),
        mime: "image/png".into(),
        width: 1920,
        height: 960,
        size_bytes: 122_880,
        thumbnail_png: thumbnail.encode_png().expect("thumbnail PNG"),
    };
    let entries = [Entry {
        id: Default::default(),
        revision: 1,
        metadata: Default::default(),
        text: String::new(),
        captured_at_ms: 0,
        favorite: false,
        image: Some(image),
        file: None,
        representations: Vec::new(),
    }];
    let config = Config::default();
    let resolved = resolve(
        &theme_snapshot(Appearance::Dark, "#202020", "#f5f5f5", "#80cbc4"),
        &config,
    );
    let mut renderer = BezelRenderer::new();
    let rendered = renderer
        .render(
            (800, 600),
            1,
            &BezelView {
                entries: &entries,
                selected: 0,
                sticky: false,
                min_body_lines: 0,
                wraparound: false,
            },
            &resolved,
            &config,
        )
        .expect("image bezel renders");
    let png = rendered.pixmap.encode_png().expect("snapshot PNG encodes");
    // Native adapters (macOS, Windows) render only the selected entry; it must keep the image.
    let single = render_entry(
        &mut renderer,
        &EntryRender {
            output: (800, 600),
            scale: 1,
            entry: &entries[0],
            position: 0,
            total: 1,
            theme: &resolved,
            config: &config,
        },
    )
    .expect("single-entry image bezel renders");
    let full = renderer
        .render(
            (800, 600),
            1,
            &BezelView {
                entries: &entries,
                selected: 0,
                sticky: false,
                min_body_lines: 0,
                wraparound: config.bezel.wraparound,
            },
            &resolved,
            &config,
        )
        .expect("full image bezel renders");
    assert_eq!(
        single.pixmap.data(),
        full.pixmap.data(),
        "render_entry must carry the image preview"
    );
    insta::assert_binary_snapshot!("image-entry.png", png);
}

#[test]
fn file_copy_thumbnail_grid_includes_multiple_previews() {
    let mut blue = Pixmap::new(32, 24).expect("first preview allocation");
    blue.fill(tiny_skia::Color::from_rgba8(32, 112, 184, 255));
    let mut orange = Pixmap::new(24, 32).expect("second preview allocation");
    orange.fill(tiny_skia::Color::from_rgba8(220, 112, 24, 255));
    let grid = compose_thumbnail_grid(&[
        blue.encode_png().expect("first preview encodes"),
        orange.encode_png().expect("second preview encodes"),
    ])
    .expect("multiple file previews compose");
    let grid = Pixmap::decode_png(&grid).expect("grid decodes as PNG");
    assert_eq!((grid.width(), grid.height()), (248, 248));
    assert!(grid.pixel(30, 30).is_some_and(|pixel| pixel.alpha() > 0));
    assert!(grid.pixel(150, 30).is_some_and(|pixel| pixel.alpha() > 0));
    assert_ne!(grid.pixel(30, 30), grid.pixel(150, 30));
}

#[test]
fn shared_renderer_matches_the_supported_theme_snapshots() {
    let themes = [
        (
            "tokyo-night",
            theme_snapshot(Appearance::Dark, "#1a1b26", "#a9b1d6", "#7aa2f7"),
        ),
        (
            "gruvbox",
            theme_snapshot(Appearance::Dark, "#282828", "#ebdbb2", "#fabd2f"),
        ),
        (
            "catppuccin-latte",
            theme_snapshot(Appearance::Light, "#eff1f5", "#4c4f69", "#8839ef"),
        ),
        (
            "light",
            theme_snapshot(Appearance::Light, "#f4f4f4", "#202020", "#1769aa"),
        ),
        (
            "dark",
            theme_snapshot(Appearance::Dark, "#202020", "#f5f5f5", "#80cbc4"),
        ),
    ];
    let entries = [Entry {
        id: Default::default(),
        revision: 1,
        metadata: Default::default(),
        text: "https://example.com/a/shared-renderer-preview\nA themed clipboard entry".to_owned(),
        captured_at_ms: 0,
        favorite: false,
        image: None,
        file: None,
        representations: Vec::new(),
    }];
    let mut config = Config::default();
    config.bezel.shadow = false;
    for (name, theme) in themes {
        let resolved = resolve(&theme, &config);
        let mut renderer = BezelRenderer::new_embedded();
        let rendered = renderer
            .render(
                (800, 600),
                1,
                &BezelView {
                    entries: &entries,
                    selected: 0,
                    sticky: true,
                    min_body_lines: 0,
                    wraparound: false,
                },
                &resolved,
                &config,
            )
            .expect("snapshot bezel renders");
        let png = rendered.pixmap.encode_png().expect("snapshot PNG encodes");
        let snapshot_name = format!("{name}.png");
        insta::assert_binary_snapshot!(snapshot_name.as_str(), png);
    }
}

#[test]
fn shared_renderer_snapshots_a_heavily_configured_bezel() {
    let entries = [Entry {
        id: Default::default(),
        revision: 1,
        metadata: Default::default(),
        text: "A deliberately styled entry\nwith a second line".to_owned(),
        captured_at_ms: 0,
        favorite: false,
        image: None,
        file: None,
        representations: Vec::new(),
    }];
    let mut config = Config::default();
    config.ui.style.preset = "compact".into();
    config.ui.style.density = "compact".into();
    config.bezel.font_size = 20;
    config.bezel.background_opacity = 82;
    config.bezel.text_opacity = 92;
    config.bezel.border_width = 4;
    config.bezel.border_color = "#d3869b".into();
    config.bezel.border_opacity = 78;
    config.bezel.corner_radius = 24;
    config.bezel.padding_x = 24;
    config.bezel.padding_y = 18;
    config.bezel.shadow = true;
    config.colors.accent = "#83a598".into();
    config.colors.surface = "#3c3836".into();
    config.colors.keycap_bg = "#504945".into();
    config.colors.keycap_fg = "#fbf1c7".into();
    config.fonts.body.family = "Inter".into();
    config.fonts.body.size = 20;
    config.fonts.body.weight = "semibold".into();
    config.position.anchor = "top".into();
    config.position.y_offset = 28;
    config.animation.fade_in_ms = 250;
    config.shadow.opacity = 55;
    let theme = theme_snapshot(Appearance::Dark, "#282828", "#ebdbb2", "#fabd2f");
    let resolved = resolve(&theme, &config);
    let mut renderer = BezelRenderer::new_embedded();
    let rendered = renderer
        .render(
            (800, 600),
            1,
            &BezelView {
                entries: &entries,
                selected: 0,
                sticky: true,
                min_body_lines: 0,
                wraparound: false,
            },
            &resolved,
            &config,
        )
        .expect("non-default bezel renders");
    insta::assert_binary_snapshot!(
        "non-default-config.png",
        rendered.pixmap.encode_png().expect("snapshot PNG encodes")
    );
}

#[test]
fn shared_renderer_snapshots_non_default_geometry_config() {
    let theme = theme_snapshot(Appearance::Dark, "#1a1b26", "#a9b1d6", "#7aa2f7");
    let entries = [Entry {
        id: Default::default(),
        revision: 1,
        metadata: Default::default(),
        text: "A non-default configurable bezel geometry".to_owned(),
        captured_at_ms: 0,
        favorite: false,
        image: None,
        file: None,
        representations: Vec::new(),
    }];
    let mut config = Config::default();
    config.bezel.padding_x = 24;
    config.bezel.padding_y = 18;
    config.bezel.section_gap = 12;
    config.bezel.min_width_px = 400;
    config.bezel.max_width_px = 460;
    config.bezel.rail_height = 28;
    config.bezel.rail_gap = 5;
    config.bezel.rail_tick_width = 4;
    config.bezel.chip_padding = 12;
    config.bezel.chip_radius = 14;
    config.bezel.keycap_padding = 10;
    config.bezel.keycap_radius = 6;
    config.bezel.keycap_border_width = 2;
    let resolved = resolve(&theme, &config);
    let mut renderer = BezelRenderer::new_embedded();
    let rendered = renderer
        .render(
            (800, 600),
            1,
            &BezelView {
                entries: &entries,
                selected: 0,
                sticky: true,
                min_body_lines: 0,
                wraparound: false,
            },
            &resolved,
            &config,
        )
        .expect("non-default bezel renders");
    let png = rendered.pixmap.encode_png().expect("snapshot PNG encodes");
    insta::assert_binary_snapshot!("non-default-geometry.png", png);
}
