use flycut_core::config::{
    expand_omarchy_preset, expand_omarchy_preset_with_opacity, should_suggest_omarchy,
    update_preset_recommendation, Config,
};

#[test]
fn omarchy_preset_expands_defaults_and_preserves_explicit_values() {
    let mut raw = serde_json::json!({
        "ui": {"style": {"preset": "omarchy"}},
        "bezel": {"corner_radius": 7, "border_color": "red"},
        "fonts": {"body": {"family": "My Font"}}
    });
    expand_omarchy_preset(&mut raw, Some(4), Some(3), Some("Terminal Font"));
    let config: Config = serde_json::from_value(raw).unwrap();
    assert_eq!(config.bezel.corner_radius, 7);
    assert_eq!(config.bezel.border_color, "red");
    assert_eq!(config.bezel.chip_radius, 4);
    assert_eq!(config.bezel.keycap_radius, 4);
    assert_eq!(config.bezel.border_width, 3);
    assert!(!config.bezel.shadow);
    assert!(!config.shadow.enabled);
    assert_eq!(config.bezel.background_opacity, 100);
    assert_eq!(config.fonts.body.family, "My Font");
    assert_eq!(config.fonts.meta.family, "Terminal Font");
}

#[test]
fn omarchy_active_opacity_seeds_panel_opacity_without_replacing_explicit_values() {
    let mut raw = serde_json::json!({"ui": {"style": {"preset": "omarchy"}}});
    expand_omarchy_preset_with_opacity(&mut raw, None, None, None, Some(0.82));
    let config: Config = serde_json::from_value(raw).expect("preset values deserialize");
    assert_eq!(config.bezel.opacity, 82);
    assert_eq!(config.bezel.background_opacity, 82);

    let mut explicit = serde_json::json!({
        "ui": {"style": {"preset": "omarchy"}},
        "bezel": {"opacity": 55, "background_opacity": 61}
    });
    expand_omarchy_preset_with_opacity(&mut explicit, None, None, None, Some(0.9));
    let config: Config = serde_json::from_value(explicit).expect("explicit values deserialize");
    assert_eq!(config.bezel.opacity, 55);
    assert_eq!(config.bezel.background_opacity, 61);
}

#[test]
fn omarchy_suggestion_is_non_applying_and_only_for_existing_theme() {
    assert!(should_suggest_omarchy("none", true));
    assert!(!should_suggest_omarchy("omarchy", true));
    assert!(!should_suggest_omarchy("none", false));
    let mut config = Config::default();
    update_preset_recommendation(&mut config, true);
    assert_eq!(config.settings.recommended_preset, "omarchy");
    config.ui.style.preset = "omarchy".into();
    update_preset_recommendation(&mut config, true);
    assert!(config.settings.recommended_preset.is_empty());
}
