use flycut_core::{
    bezel::{Bezel, Effect, Input},
    config::PasteConfig,
};
use flycut_linux::{
    accepts_clipboard_offer, clipboard_protocol, focused_monitor_name, input_for_key,
    input_for_key_with_bindings, load_omarchy_theme, modifiers_released, normalize_color,
    paste_chord, ActiveWindow, ClipboardProtocol,
};
use flycut_ui::Appearance;

#[test]
fn protocol_offer_policy_prefers_ext_and_rejects_secret_or_binary_offers() {
    assert_eq!(
        clipboard_protocol(true, true),
        Some(ClipboardProtocol::ExtDataControl)
    );
    assert_eq!(
        clipboard_protocol(false, true),
        Some(ClipboardProtocol::ZwlrDataControl)
    );
    assert!(accepts_clipboard_offer(
        &["text/plain;charset=utf-8".into()],
        None
    ));
    assert!(!accepts_clipboard_offer(
        &["text/plain".into()],
        Some("secret")
    ));
    assert!(!accepts_clipboard_offer(&["image/png".into()], None));
}

#[test]
fn protocol_keys_map_to_core_inputs_and_modifier_release() {
    assert_eq!(input_for_key(47, false), Some(Input::Older));
    assert_eq!(input_for_key(47, true), Some(Input::Newer));
    assert_eq!(input_for_key(2, false), Some(Input::Number(1)));
    assert_eq!(input_for_key(11, false), Some(Input::Number(10)));
    assert_eq!(modifiers_released(0), Some(Input::ModifiersReleased));
    assert_eq!(modifiers_released(1), None);

    let mut bezel = Bezel::new(false);
    assert_eq!(bezel.show(3, false), Effect::SelectionChanged(0));
    let older = input_for_key(47, false).expect("V maps to older");
    assert_eq!(bezel.input(older, 3), Effect::SelectionChanged(1));
    let release = modifiers_released(0).expect("zero depressed modifiers releases");
    assert_eq!(bezel.input(release, 3), Effect::Paste(1));
}

#[test]
fn class_chords_and_fixture_theme_overrides_are_deterministic() {
    let config = PasteConfig::default();
    assert_eq!(paste_chord(&window("org.wezterm", &[]), &config), "SUPER V");
    assert_eq!(
        paste_chord(&window("Alacritty", &[]), &config),
        "CTRL SHIFT V"
    );
    assert_eq!(paste_chord(&window("Firefox", &[]), &config), "CTRL V");

    let root = std::env::temp_dir().join(format!("flycut-theme-{}", std::process::id()));
    let theme_dir = root.join("theme");
    std::fs::create_dir_all(&theme_dir).expect("create fixture theme dir");
    std::fs::write(
        theme_dir.join("colors.toml"),
        "foreground = '#eeeeee'\nbackground = '#101010'\naccent = '#ff00aa'\nmuted = '#888888'\nred = '#ff0000'\nlighter_background = '#202020'\n",
    )
    .expect("write theme fixture");
    let theme = load_omarchy_theme(&theme_dir, "#ffffff", "");
    assert_eq!(theme.foreground.as_deref(), Some("#ffffff"));
    assert_eq!(theme.background.as_deref(), Some("#101010"));
    assert_eq!(theme.accent.as_deref(), Some("#ff00aa"));
    assert_eq!(
        theme.colors.get("muted").map(String::as_str),
        Some("#888888")
    );
    assert_eq!(theme.colors.get("red").map(String::as_str), Some("#ff0000"));
    assert_eq!(
        theme.colors.get("lighter_background").map(String::as_str),
        Some("#202020")
    );
    assert_eq!(theme.appearance, Appearance::Dark);
    std::fs::remove_dir_all(root).expect("remove fixture directory");
}

fn window(class: &str, tags: &[&str]) -> ActiveWindow {
    ActiveWindow {
        class: class.into(),
        tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
    }
}

#[test]
fn chords_match_the_configured_defaults() {
    let config = PasteConfig::default();
    for class in ["org.wezfurlong.wezterm", "frankenterm", "Emacs", "neomacs"] {
        assert_eq!(
            paste_chord(&window(class, &[]), &config),
            "SUPER V",
            "{class}"
        );
    }
    // Omarchy tags terminals `terminal`; Hyprland marks dynamic tags with `*`.
    assert_eq!(
        paste_chord(&window("com.mitchellh.ghostty", &["terminal*"]), &config),
        "CTRL SHIFT V"
    );
    assert_eq!(
        paste_chord(&window("some-new-terminal", &["terminal"]), &config),
        "CTRL SHIFT V"
    );
    // A super_v class takes precedence over the terminal tag.
    assert_eq!(
        paste_chord(&window("org.wezfurlong.wezterm", &["terminal*"]), &config),
        "SUPER V"
    );
    assert_eq!(
        paste_chord(&window("chromium", &["browser"]), &config),
        "CTRL V"
    );
    assert_eq!(paste_chord(&ActiveWindow::default(), &config), "CTRL V");

    let reply = serde_json::json!({"class": "Alacritty", "tags": ["terminal*"], "title": "x"});
    assert_eq!(
        ActiveWindow::from_hyprland_json(&reply),
        window("Alacritty", &["terminal*"])
    );
}

#[test]
fn focused_monitor_comes_from_hyprland_monitors_reply() {
    let reply = serde_json::json!([
        {"name": "eDP-1", "focused": false},
        {"name": "DP-2", "focused": true}
    ]);
    assert_eq!(focused_monitor_name(&reply).as_deref(), Some("DP-2"));
    assert_eq!(focused_monitor_name(&serde_json::json!([])), None);
}

#[test]
fn omarchy_theme_reads_accent_chain_danger_and_alacritty_primary() {
    let root = std::env::temp_dir().join(format!("flycut-theme-chain-{}", std::process::id()));
    let colors_dir = root.join("colors");
    std::fs::create_dir_all(&colors_dir).expect("fixture dir");
    // Omarchy tokyo-night colors.toml without an accent key.
    std::fs::write(
        colors_dir.join("colors.toml"),
        "foreground = \"#a9b1d6\"\nbackground = \"#1a1b26\"\ncolor1 = \"#f7768e\"\ncolor4 = \"#7aa2f7\"\nselection_background = \"#33467c\"\n",
    )
    .expect("colors.toml");
    let theme = load_omarchy_theme(&colors_dir, "", "");
    assert_eq!(theme.background.as_deref(), Some("#1a1b26"));
    assert_eq!(theme.foreground.as_deref(), Some("#a9b1d6"));
    assert_eq!(
        theme.accent.as_deref(),
        Some("#7aa2f7"),
        "accent falls back to color4"
    );
    assert_eq!(theme.danger.as_deref(), Some("#f7768e"));
    assert!(theme.mono_ui);
    assert_eq!(theme.source, "omarchy");

    // alacritty.toml: hints tables sort before primary but must not win; 0x colours parse.
    let alacritty_dir = root.join("alacritty");
    std::fs::create_dir_all(&alacritty_dir).expect("fixture dir");
    std::fs::write(
        alacritty_dir.join("alacritty.toml"),
        "[colors.hints.start]\nforeground = '#000000'\nbackground = '#e0af68'\n\n[colors.primary]\nbackground = '0x282828'\nforeground = '0xd4be98'\n\n[colors.normal]\nred = '#ea6962'\nblue = '#7daea3'\n",
    )
    .expect("alacritty.toml");
    let theme = load_omarchy_theme(&alacritty_dir, "", "");
    assert_eq!(theme.background.as_deref(), Some("#282828"));
    assert_eq!(theme.foreground.as_deref(), Some("#d4be98"));
    assert_eq!(theme.accent.as_deref(), Some("#7daea3"));
    assert_eq!(theme.danger.as_deref(), Some("#ea6962"));

    // walker.css with GTK @define-color.
    let walker_dir = root.join("walker");
    std::fs::create_dir_all(&walker_dir).expect("fixture dir");
    std::fs::write(
        walker_dir.join("walker.css"),
        "@define-color foreground #cdd6f4;\n@define-color background #1e1e2e;\n@define-color accent #89b4fa;\n",
    )
    .expect("walker.css");
    let theme = load_omarchy_theme(&walker_dir, "", "");
    assert_eq!(theme.background.as_deref(), Some("#1e1e2e"));
    assert_eq!(theme.foreground.as_deref(), Some("#cdd6f4"));
    assert_eq!(theme.accent.as_deref(), Some("#89b4fa"));
    assert_eq!(normalize_color("0xABCDEF").as_deref(), Some("#abcdef"));
    std::fs::remove_dir_all(root).expect("remove fixtures");
}

#[test]
fn omarchy_theme_dir_prefers_state_dir_and_falls_back_to_config_symlink() {
    let root = std::env::temp_dir().join(format!("flycut-theme-dir-{}", std::process::id()));
    let home = root.join("home");
    let state = root.join("state");
    let legacy = home.join(".config/omarchy/current/theme");
    assert_eq!(
        flycut_linux::omarchy_theme_dir_in(&home, &state),
        legacy,
        "without a state theme dir the legacy config path is used"
    );
    let current = state.join("omarchy/current/theme");
    std::fs::create_dir_all(&current).expect("create state theme dir");
    assert_eq!(
        flycut_linux::omarchy_theme_dir_in(&home, &state),
        current,
        "current Omarchy keeps the applied theme under the state dir"
    );
    std::fs::remove_dir_all(&root).expect("clean temp dir");
}

#[test]
fn configured_logical_keys_drive_evdev_navigation() {
    let keys = flycut_core::config::KeysConfig {
        older: "LEFT".into(),
        page_newer: "PAGEUP".into(),
        ..flycut_core::config::KeysConfig::default()
    };
    assert_eq!(
        input_for_key_with_bindings(105, false, false, &keys),
        Some(Input::Older)
    );
    assert_eq!(
        input_for_key_with_bindings(104, false, false, &keys),
        Some(Input::PageNewer)
    );
}
