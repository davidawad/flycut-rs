//! Live Linux theme updates from Omarchy or the XDG appearance portal.

use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Duration,
};

use flycut_core::config::BezelConfig;
use flycut_ui::{Appearance, Theme};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::OwnedValue,
};

const PORTAL_DESTINATION: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_INTERFACE: &str = "org.freedesktop.portal.Settings";
const APPEARANCE_NAMESPACE: &str = "org.freedesktop.appearance";

/// A stream of effective themes. The first available theme is sent immediately.
pub type ThemeUpdates = Receiver<Theme>;

/// Start following the Omarchy theme symlink, falling back to the appearance portal.
///
/// The returned receiver yields a theme when a watched theme file, the Omarchy symlink,
/// or a portal appearance setting changes. Empty override values follow the OS theme.
pub fn watch(home: impl AsRef<Path>, overrides: &BezelConfig) -> notify::Result<ThemeUpdates> {
    let home = home.as_ref().to_owned();
    let overrides = overrides.clone();
    let (updates_tx, updates_rx) = mpsc::channel();
    let (events_tx, events_rx) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |event| {
        let _ = events_tx.send(event);
    })?;

    refresh_watches(&mut watcher, &home);
    let portal_tx = updates_tx.clone();
    let portal_home = home.clone();
    let portal_overrides = overrides.clone();
    thread::spawn(move || portal_updates(portal_home, portal_overrides, portal_tx));

    thread::spawn(move || {
        let mut last_theme = None;
        let mut had_omarchy = omarchy_theme(&home, &overrides).is_some();
        loop {
            match events_rx.recv_timeout(Duration::from_millis(300)) {
                Ok(Ok(_)) | Err(mpsc::RecvTimeoutError::Timeout) => {
                    refresh_watches(&mut watcher, &home);
                    if let Some(theme) = omarchy_theme(&home, &overrides) {
                        had_omarchy = true;
                        send_if_changed(&updates_tx, &mut last_theme, theme);
                    } else if had_omarchy {
                        had_omarchy = false;
                        if let Some(theme) = read_portal_theme_once(&overrides) {
                            send_if_changed(&updates_tx, &mut last_theme, theme);
                        }
                    }
                }
                Ok(Err(_)) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    Ok(updates_rx)
}

/// OS font families, resolved once per watcher: fontconfig is not re-queried on every poll.
static FONTS: std::sync::LazyLock<(Option<String>, Option<String>)> =
    std::sync::LazyLock::new(|| {
        (
            super::fontconfig_family("sans-serif"),
            super::fontconfig_family("monospace"),
        )
    });

fn omarchy_theme(home: &Path, overrides: &BezelConfig) -> Option<Theme> {
    let theme_dir = super::omarchy_theme_dir(home);
    theme_dir.is_dir().then(|| {
        let theme =
            super::load_omarchy_theme(&theme_dir, &overrides.foreground, &overrides.background);
        // Omarchy's whole desktop is the terminal monospace font.
        Theme {
            font_ui: FONTS.1.clone(),
            font_mono: FONTS.1.clone(),
            ..theme
        }
    })
}

fn refresh_watches(watcher: &mut RecommendedWatcher, home: &Path) {
    let current = super::omarchy_theme_dir(home);
    let link_parent = current.parent();
    let watch_root = link_parent
        .and_then(Path::parent)
        .filter(|path| path.is_dir());

    if let Some(path) = watch_root {
        let _ = watcher.watch(path, RecursiveMode::NonRecursive);
    }
    if let Some(path) = link_parent.filter(|path| path.is_dir()) {
        let _ = watcher.watch(path, RecursiveMode::NonRecursive);
    }
    if let Ok(target) = std::fs::canonicalize(&current) {
        if target.is_dir() {
            let _ = watcher.watch(&target, RecursiveMode::NonRecursive);
        }
    }
}

fn portal_updates(home: PathBuf, overrides: BezelConfig, updates: Sender<Theme>) {
    let Ok(connection) = Connection::session() else {
        return;
    };
    let Ok(proxy) = Proxy::new(
        &connection,
        PORTAL_DESTINATION,
        PORTAL_PATH,
        PORTAL_INTERFACE,
    ) else {
        return;
    };
    let Ok(mut signals) = proxy.receive_signal("SettingChanged") else {
        return;
    };

    if omarchy_theme(&home, &overrides).is_none() {
        if let Some(theme) = read_portal_theme(&proxy, &overrides) {
            let _ = updates.send(theme);
        }
    }

    for signal in &mut signals {
        let Ok((namespace, key, _value)) =
            signal.body().deserialize::<(String, String, OwnedValue)>()
        else {
            continue;
        };
        if namespace != APPEARANCE_NAMESPACE
            || !matches!(key.as_str(), "color-scheme" | "accent-color")
            || omarchy_theme(&home, &overrides).is_some()
        {
            continue;
        }
        if let Some(theme) = read_portal_theme(&proxy, &overrides) {
            let _ = updates.send(theme);
        }
    }
}

fn read_portal_theme_once(overrides: &BezelConfig) -> Option<Theme> {
    let connection = Connection::session().ok()?;
    let proxy = Proxy::new(
        &connection,
        PORTAL_DESTINATION,
        PORTAL_PATH,
        PORTAL_INTERFACE,
    )
    .ok()?;
    read_portal_theme(&proxy, overrides)
}

fn read_portal_theme(proxy: &Proxy<'_>, overrides: &BezelConfig) -> Option<Theme> {
    let scheme = proxy
        .call::<_, _, u32>("Read", &(APPEARANCE_NAMESPACE, "color-scheme"))
        .ok();
    let accent = proxy
        .call::<_, _, (f64, f64, f64)>("Read", &(APPEARANCE_NAMESPACE, "accent-color"))
        .ok()
        .and_then(rgb_hex);
    let background = nonempty(&overrides.background).map(str::to_owned);
    let foreground = nonempty(&overrides.foreground).map(str::to_owned);
    let appearance = background.as_deref().map_or_else(
        || match scheme.unwrap_or_default() {
            2 => Appearance::Light,
            _ => Appearance::Dark,
        },
        |color| {
            if is_light(color) {
                Appearance::Light
            } else {
                Appearance::Dark
            }
        },
    );
    Some(Theme {
        appearance,
        accent,
        foreground,
        background,
        font_ui: FONTS.0.clone(),
        font_mono: FONTS.1.clone(),
        source: "portal",
        ..Theme::default()
    })
}

fn rgb_hex((red, green, blue): (f64, f64, f64)) -> Option<String> {
    let channels = [red, green, blue];
    if channels
        .iter()
        .any(|channel| !channel.is_finite() || !(0.0..=1.0).contains(channel))
    {
        return None;
    }
    Some(format!(
        "#{:02x}{:02x}{:02x}",
        (red * 255.0).round() as u8,
        (green * 255.0).round() as u8,
        (blue * 255.0).round() as u8,
    ))
}

fn send_if_changed(updates: &Sender<Theme>, last_theme: &mut Option<Theme>, theme: Theme) {
    if last_theme.as_ref() != Some(&theme) && updates.send(theme.clone()).is_ok() {
        *last_theme = Some(theme);
    }
}

fn nonempty(value: &str) -> Option<&str> {
    (!value.trim().is_empty()).then_some(value)
}

fn is_light(color: &str) -> bool {
    let digits = color.trim_start_matches('#');
    if digits.len() != 6 {
        return false;
    }
    let Ok(red) = u8::from_str_radix(&digits[0..2], 16) else {
        return false;
    };
    let Ok(green) = u8::from_str_radix(&digits[2..4], 16) else {
        return false;
    };
    let Ok(blue) = u8::from_str_radix(&digits[4..6], 16) else {
        return false;
    };
    u32::from(red) * 299 + u32::from(green) * 587 + u32::from(blue) * 114 > 128_000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_accent_conversion_rejects_out_of_range_values() {
        assert_eq!(rgb_hex((1.0, 0.0, 0.5)).as_deref(), Some("#ff0080"));
        assert_eq!(rgb_hex((1.1, 0.0, 0.5)), None);
        assert_eq!(rgb_hex((f64::NAN, 0.0, 0.5)), None);
    }

    #[test]
    fn symlink_replacement_emits_fixture_theme_and_applies_overrides() {
        use std::{os::unix::fs::symlink, time::Instant};

        let root = std::env::temp_dir().join(format!("flycut-theme-watch-{}", std::process::id()));
        let omarchy = root.join(".config/omarchy");
        let current = omarchy.join("current");
        let first = root.join("themes/first/theme");
        let second = root.join("themes/second/theme");
        std::fs::create_dir_all(&omarchy).expect("create Omarchy fixture dir");
        std::fs::create_dir_all(&first).expect("first fixture theme dir");
        std::fs::create_dir_all(&second).expect("second fixture theme dir");
        std::fs::write(
            first.join("colors.toml"),
            "background = '#101010'\naccent = '#ff0000'\n",
        )
        .expect("first fixture colors");
        std::fs::write(
            second.join("colors.toml"),
            "background = '#eeeeee'\naccent = '#00ff00'\n",
        )
        .expect("second fixture colors");
        symlink(first.parent().expect("first theme parent"), &current).expect("initial symlink");

        let overrides = BezelConfig {
            foreground: "#ffffff".into(),
            ..BezelConfig::default()
        };
        let updates = watch(&root, &overrides).expect("start filesystem watcher");
        let initial = updates
            .recv_timeout(Duration::from_secs(2))
            .expect("initial theme");
        assert_eq!(initial.accent.as_deref(), Some("#ff0000"));
        assert_eq!(initial.foreground.as_deref(), Some("#ffffff"));

        let replacement = omarchy.join("replacement");
        symlink(second.parent().expect("second theme parent"), &replacement)
            .expect("replacement link");
        std::fs::rename(&replacement, &current).expect("atomically replace theme symlink");

        let deadline = Instant::now() + Duration::from_secs(3);
        let updated = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "theme symlink update was not observed"
            );
            let theme = updates.recv_timeout(remaining).expect("theme update");
            if theme.accent.as_deref() == Some("#00ff00") {
                break theme;
            }
        };
        assert_eq!(updated.appearance, Appearance::Light);
        assert_eq!(updated.foreground.as_deref(), Some("#ffffff"));
        std::fs::remove_dir_all(root).expect("remove fixture directory");
    }
}
