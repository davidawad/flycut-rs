//! Standalone schema-driven settings window. The daemon remains responsible for runtime events.

use eframe::egui;
use flycut_core::config::{Config, Kind, KEYS};
use flycut_ui::{tokens, Appearance, Theme};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    time::{Duration, Instant},
};

const ABOUT: &str = "Copyright (C) 2026 David Awad. Free and open source software under the GNU General Public License v3.0 or later.";

pub(crate) fn run() -> Result<(), Box<dyn std::error::Error>> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1080.0, 720.0])
            .with_min_inner_size([640.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "flycut-rs settings",
        options,
        Box::new(|_| Ok(Box::new(SettingsApp::load()))),
    )?;
    Ok(())
}

struct SettingsApp {
    raw: Value,
    defaults: Value,
    search: String,
    tab: usize,
    message: String,
    stats: Option<Value>,
    show_key_paths: bool,
    theme: Theme,
    last_theme_check: Instant,
}

impl SettingsApp {
    fn load() -> Self {
        let mut defaults = serde_json::to_value(Config::default()).unwrap_or_else(|_| json!({}));
        // Pack sections are generated from manifests; their defaults are not in `Config::default()`.
        defaults["packs"] = flycut_core::packs::defaults_value();
        let raw = std::fs::read(config_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_else(|| defaults.clone());
        let config = serde_json::from_value::<Config>(raw.clone()).unwrap_or_default();
        let theme = os_theme(&config);
        Self {
            raw,
            defaults,
            search: String::new(),
            tab: 0,
            message: String::new(),
            stats: None,
            show_key_paths: true,
            theme,
            last_theme_check: Instant::now(),
        }
    }

    fn set(&mut self, path: &str, value: Value) {
        let parts: Vec<_> = path.split('.').collect();
        let mut node = &mut self.raw;
        for part in &parts[..parts.len().saturating_sub(1)] {
            if !node.get(*part).is_some_and(Value::is_object) {
                node[*part] = json!({});
            }
            node = &mut node[*part];
        }
        if let Some(last) = parts.last() {
            node[*last] = value;
        }
    }

    fn save(&mut self) {
        match serde_json::from_value::<Config>(self.raw.clone()) {
            Ok(_) => {
                let path = config_path();
                let bytes = serde_json::to_vec_pretty(&self.raw).unwrap_or_default();
                let result = if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).and_then(|()| std::fs::write(path, bytes))
                } else {
                    std::fs::write(path, bytes)
                };
                match result {
                    Ok(()) => {
                        self.message =
                            "Settings saved. Restart the daemon to apply runtime changes.".into();
                    }
                    Err(error) => self.message = format!("Could not save settings: {error}"),
                }
            }
            Err(error) => self.message = format!("Invalid settings: {error}"),
        }
    }

    fn refresh_stats(&mut self) {
        self.stats = crate::send_request(&json!({"version":1,"method":"stats.get","params":{}}))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .map(|value| value["result"].clone());
        if self.stats.is_none() {
            self.message = "Stats unavailable: start the Flycut daemon first.".into();
        }
    }

    /// Configured value at `path`; a missing key means the default applies.
    fn current(&self, path: &str) -> Value {
        let configured = path.split('.').fold(&self.raw, |node, part| &node[part]);
        if configured.is_null() {
            path.split('.')
                .fold(&self.defaults, |node, part| &node[part])
                .clone()
        } else {
            configured.clone()
        }
    }

    fn draw_setting(&mut self, ui: &mut egui::Ui, path: &str, kind: Kind, doc: &str) {
        let current = self.current(path);
        let mut changed = None;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(path.rsplit('.').next().unwrap_or(path).replace('_', " "));
                ui.small(doc);
                if self.show_key_paths {
                    ui.monospace(path);
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if current
                    != path
                        .split('.')
                        .fold(&self.defaults, |node, part| &node[part])
                        .clone()
                    && ui.small_button("Reset").clicked()
                {
                    changed = Some(
                        path.split('.')
                            .fold(&self.defaults, |node, part| &node[part])
                            .clone(),
                    );
                }
                let mut value = current.clone();
                let response = match kind {
                    Kind::Bool => {
                        let mut v = value.as_bool().unwrap_or(false);
                        let r = ui.checkbox(&mut v, "");
                        value = json!(v);
                        r
                    }
                    Kind::Int { min, max } => {
                        let mut v = value.as_i64().unwrap_or(i64::try_from(min).unwrap_or(0));
                        let r = ui.add(egui::DragValue::new(&mut v).range(
                            i64::try_from(min).unwrap_or(0)
                                ..=i64::try_from(max).unwrap_or(i64::MAX),
                        ));
                        value = json!(v);
                        r
                    }
                    Kind::OptionalInteger => {
                        let mut v = value.as_i64().unwrap_or(0);
                        let r = ui.add(egui::DragValue::new(&mut v).range(0..=128));
                        value = json!(v);
                        r
                    }
                    Kind::Choice { variants } => {
                        let mut v = value.as_str().unwrap_or("").to_owned();
                        let r = egui::ComboBox::from_id_salt(path)
                            .selected_text(&v)
                            .show_ui(ui, |ui| {
                                for item in variants {
                                    ui.selectable_value(&mut v, (*item).to_owned(), *item);
                                }
                            })
                            .response;
                        value = json!(v);
                        r
                    }
                    Kind::Text | Kind::OptionalText => {
                        let mut v = value.as_str().unwrap_or("").to_owned();
                        let r = ui.text_edit_singleline(&mut v);
                        value = json!(v);
                        r
                    }
                    Kind::StringList => {
                        let mut v = value.as_array().map_or_else(String::new, |items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join("\n")
                        });
                        let r = ui.add(egui::TextEdit::multiline(&mut v).desired_rows(3));
                        value = json!(v
                            .lines()
                            .map(str::trim)
                            .filter(|line| !line.is_empty())
                            .collect::<Vec<_>>());
                        r
                    }
                    _ => ui.label(value.to_string()),
                };
                if response.changed() {
                    changed = Some(value);
                }
            });
        });
        ui.separator();
        if let Some(value) = changed {
            self.set(path, value);
        }
    }
}

impl eframe::App for SettingsApp {
    #[expect(
        clippy::too_many_lines,
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "one immediate-mode pass per tab; chart coordinates are small counts"
    )]
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let config = serde_json::from_value::<Config>(self.raw.clone()).unwrap_or_default();
        if self.last_theme_check.elapsed() >= Duration::from_secs(1) {
            self.theme = os_theme(&config);
            self.last_theme_check = Instant::now();
        }
        let resolved = tokens::resolve(&self.theme, &config);
        let mut visuals = if resolved.appearance == Appearance::Dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        visuals.panel_fill = rgb(resolved.bg);
        visuals.window_fill = rgb(resolved.bg);
        visuals.override_text_color = Some(rgb(resolved.fg));
        visuals.selection.bg_fill = rgb(resolved.accent);
        visuals.selection.stroke.color = rgb(resolved.accent);
        if let Some(color) = flycut_ui::tokens::Rgb::parse(&config.settings.background) {
            visuals.panel_fill = rgb(color);
            visuals.window_fill = rgb(color);
        }
        if let Some(color) = flycut_ui::tokens::Rgb::parse(&config.settings.foreground) {
            visuals.override_text_color = Some(rgb(color));
        }
        ctx.set_visuals(visuals);
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("flycut-rs settings");
                ui.separator();
                if ui.selectable_label(self.tab == 0, "Settings").clicked() {
                    self.tab = 0;
                }
                if ui.selectable_label(self.tab == 1, "Statistics").clicked() {
                    self.tab = 1;
                    self.refresh_stats();
                }
                if ui.selectable_label(self.tab == 2, "About").clicked() {
                    self.tab = 2;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.tab == 0 && ui.button("Save settings").clicked() {
                        self.save();
                    }
                });
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            0 => {
                ui.horizontal(|ui| { ui.label("Search"); ui.text_edit_singleline(&mut self.search); ui.checkbox(&mut self.show_key_paths, "Show config keys"); });
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    // The document version is managed by migration, not edited.
                    let sections: BTreeSet<_> = KEYS.iter().filter(|key| key.path != "config_version").filter_map(|key| key.path.split('.').next()).collect();
                    for section in sections {
                        ui.collapsing(section, |ui| {
                            for key in KEYS.iter().filter(|key| key.path.split('.').next() == Some(section) && !key.path.contains("[]")) {
                                if self.search.is_empty() || format!("{} {}", key.path, key.doc).to_lowercase().contains(&self.search.to_lowercase()) {
                                    self.draw_setting(ui, key.path, key.kind, key.doc);
                                }
                            }
                        });
                    }
                    for section in flycut_core::packs::settings_sections() {
                        ui.collapsing(&section.title, |ui| {
                            ui.small(&section.summary);
                            for field in &section.fields {
                                if self.search.is_empty() || format!("{} {}", field.path, field.doc).to_lowercase().contains(&self.search.to_lowercase()) {
                                    self.draw_setting(ui, &field.path, field.kind, &field.doc);
                                }
                            }
                        });
                    }
                });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Live bezel preview");
                    let fill = ui.visuals().widgets.noninteractive.bg_fill;
                    egui::Frame::new().fill(fill).stroke(ui.visuals().widgets.noninteractive.bg_stroke).corner_radius(10).inner_margin(16).show(ui, |ui| {
                        ui.label("TEXT  •  1 of 8"); ui.heading("A sample clipboard entry"); ui.small("Preview follows the selected appearance theme.");
                    });
                });
            }
            1 => {
                ui.heading("Usage statistics");
                ui.label("Stored locally as aggregate counters. Clipboard contents are never stored in statistics.");
                ui.horizontal(|ui| {
                    if ui.button("Refresh").clicked() { self.refresh_stats(); }
                    if ui.button("Export JSON").clicked() {
                        if let Some(stats) = &self.stats { let path = data_dir().join("stats-export.json"); let _ = std::fs::create_dir_all(data_dir()); let _ = std::fs::write(&path, serde_json::to_vec_pretty(stats).unwrap_or_default()); self.message = format!("Exported to {}", path.display()); }
                    }
                    if ui.button("Reset statistics").clicked() {
                        let result = crate::send_request(&json!({"version":1,"method":"stats.reset","params":{}}));
                        self.message = if result.is_ok() { "Statistics reset.".into() } else { "Could not reach daemon.".into() };
                        self.refresh_stats();
                    }
                });
                if let Some(stats) = &self.stats {
                    egui::Grid::new("stat_grid").num_columns(2).show(ui, |ui| {
                        for label in ["copies", "pastes", "text", "images", "history_size", "average_bezel_depth", "hotkey", "sticky", "tray", "transforms", "hooks"] { ui.label(label); ui.label(stats[label].to_string()); ui.end_row(); }
                    });
                    ui.heading("Daily activity");
                    let daily = stats["days"].as_array().cloned().unwrap_or_default();
                    let counts: Vec<f32> = daily.iter().map(|day| day["counts"]["pastes"].as_f64().unwrap_or(0.0) as f32).collect();
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 72.0), egui::Sense::hover());
                    let maximum = counts.iter().copied().fold(1.0_f32, f32::max);
                    let points: Vec<_> = counts.iter().enumerate().map(|(index, count)| {
                        let x = if counts.len() <= 1 { rect.center().x } else { rect.left() + rect.width() * index as f32 / (counts.len() - 1) as f32 };
                        egui::pos2(x, rect.bottom() - (count / maximum) * rect.height())
                    }).collect();
                    for pair in points.windows(2) { ui.painter().line_segment([pair[0], pair[1]], egui::Stroke::new(2.0_f32, ui.visuals().selection.bg_fill)); }
                    ui.small(format!("{} retained days · {} pastes this week", daily.len(), stats["week"]["pastes"]));
                    ui.heading("Top source applications"); ui.label(stats["top_sources"].to_string());
                    ui.heading("Top paste targets"); ui.label(stats["top_targets"].to_string());
                    ui.heading("Most re-pasted hashes"); ui.label(stats["most_re_pasted"].to_string());
                }
            }
            _ => { ui.heading("About flycut-rs"); ui.label(ABOUT); ui.hyperlink_to("GNU General Public License v3.0 or later", "https://www.gnu.org/licenses/gpl-3.0.html"); }
        });
        egui::TopBottomPanel::bottom("message").show(ctx, |ui| {
            ui.label(&self.message);
        });
    }
}

fn config_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map_or_else(std::env::temp_dir, PathBuf::from)
            .join("Library/Application Support/flycut-rs/config.json")
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA")
            .map_or_else(std::env::temp_dir, PathBuf::from)
            .join("flycut-rs/config.json")
    }
    #[cfg(target_os = "linux")]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
            .unwrap_or_else(std::env::temp_dir)
            .join("flycut-rs/config.json")
    }
}

fn data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map_or_else(std::env::temp_dir, PathBuf::from)
            .join("Library/Application Support/flycut-rs")
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .map_or_else(std::env::temp_dir, PathBuf::from)
            .join("flycut-rs")
    }
    #[cfg(target_os = "linux")]
    {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
            .unwrap_or_else(std::env::temp_dir)
            .join("flycut-rs")
    }
}

fn rgb(color: flycut_ui::tokens::Rgb) -> egui::Color32 {
    egui::Color32::from_rgb(color.red, color.green, color.blue)
}

fn os_theme(config: &Config) -> Theme {
    #[cfg(target_os = "linux")]
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        let theme_dir = flycut_linux::omarchy_theme_dir(&home);
        if theme_dir.is_dir() {
            return flycut_linux::load_omarchy_theme(
                &theme_dir,
                &config.bezel.foreground,
                &config.bezel.background,
            );
        }
    }
    let _ = config;
    Theme::default()
}
