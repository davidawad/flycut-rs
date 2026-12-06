//! Platform-independent CPU renderer for Flycut's bezel.

use std::error::Error;

use cosmic_text::{
    Attrs, Buffer, Color as TextColor, Ellipsize, EllipsizeHeightLimit, Family, FontSystem,
    Metrics, Shaping, SwashCache, Weight, Wrap,
};
use flycut_core::{config::Config, history::Entry};
use flycut_ui::{
    content::{self, EntryKind},
    tokens::{self, FontFamily, ResolvedTheme, Rgb},
};
/// Premultiplied RGBA pixmap returned by the shared renderer.
pub use tiny_skia::Pixmap;

use tiny_skia::{
    Color, FillRule, Paint, Path, PathBuilder, PremultipliedColorU8, Rect, Stroke, Transform,
};

type RenderResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

/// Tab expansion inside the bezel body.
const TAB_WIDTH: usize = 4;

/// What the bezel shows: the history snapshot and the selected entry.
#[derive(Clone, Copy, Debug)]
pub struct BezelView<'a> {
    /// Newest-first history.
    pub entries: &'a [Entry],
    /// Zero-based selected entry.
    pub selected: usize,
    /// Sticky mode: accent border, Enter/Esc hints.
    pub sticky: bool,
    /// Body height ratchet: never fewer lines than this within one show.
    pub min_body_lines: usize,
    /// Whether cycling wraps (rail chevrons instead of walls, hints never dim).
    pub wraparound: bool,
}

/// Computed panel geometry in logical pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BezelLayout {
    /// Configured output width.
    pub output_width: u32,
    /// Configured output height.
    pub output_height: u32,
    /// Buffer scale used for the pixmap.
    pub scale: u32,
    /// Panel left edge.
    pub panel_x: u32,
    /// Panel top edge.
    pub panel_y: u32,
    /// Panel width.
    pub panel_width: u32,
    /// Panel height.
    pub panel_height: u32,
    /// Body lines reserved; feed back as [`BezelView::min_body_lines`].
    pub body_lines: usize,
}

impl BezelLayout {
    /// Whether a surface-local logical point lies on the panel.
    #[must_use]
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= f64::from(self.panel_x)
            && y >= f64::from(self.panel_y)
            && x < f64::from(self.panel_x + self.panel_width)
            && y < f64::from(self.panel_y + self.panel_height)
    }
}

/// Panel width: `width_em` font sizes, at most 90% of the output.
#[must_use]
pub fn panel_width(output_width: u32, font_size: u8, width_em: u8) -> u32 {
    let wanted = u32::from(font_size.max(8)) * u32::from(width_em.max(1));
    wanted.min(output_width.saturating_mul(9) / 10).max(1)
}

/// Panel origin: horizontally centred, vertical centre at `vertical_anchor`
/// percent of the output height, kept on the output.
#[must_use]
pub fn panel_origin(output: (u32, u32), panel: (u32, u32), vertical_anchor: u8) -> (u32, u32) {
    let x = output.0.saturating_sub(panel.0) / 2;
    let centre = u64::from(output.1) * u64::from(vertical_anchor.min(100)) / 100;
    let top = centre.saturating_sub(u64::from(panel.1) / 2);
    let max_top = u64::from(output.1.saturating_sub(panel.1));
    let y = u32::try_from(top.min(max_top)).unwrap_or(0);
    (x, y)
}

/// CPU-rendered image and its computed panel layout.
#[derive(Debug)]
pub struct RenderedBezel {
    /// Full-output rendered pixels at `layout.scale`.
    pub pixmap: Pixmap,
    /// Geometry used for drawing.
    pub layout: BezelLayout,
}

/// Owns the font database and glyph cache so they load once, not per frame.
pub struct BezelRenderer {
    fonts: FontSystem,
    cache: SwashCache,
}

impl std::fmt::Debug for BezelRenderer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BezelRenderer")
            .finish_non_exhaustive()
    }
}

impl Default for BezelRenderer {
    fn default() -> Self {
        Self::new()
    }
}

fn image_meta(image: &flycut_core::history::ImageEntry, template: &str) -> String {
    let format = match image.mime.split(';').next().unwrap_or(&image.mime).trim() {
        "image/jpeg" | "image/jpg" => "JPEG",
        "image/tiff" => "TIFF",
        _ => "PNG",
    };
    let kib = image.size_bytes.saturating_add(1023) / 1024;
    template
        .replace("{width}", &image.width.to_string())
        .replace("{height}", &image.height.to_string())
        .replace("{format}", format)
        .replace("{size_kb}", &kib.to_string())
}

fn file_meta(file: &flycut_core::history::FileEntry) -> String {
    let size_kb = file.size_bytes.saturating_add(1023) / 1024;
    let count = file.paths.len();
    let suffix = if count > 1 {
        format!(" (+{} files)", count - 1)
    } else {
        String::new()
    };
    let path = file.paths.first().map_or("", String::as_str);
    format!(
        "{} · {} · {} KB · {}{}",
        file.name, file.kind, size_kb, path, suffix
    )
}

/// Combine up to four OS thumbnails into a square file-copy preview.
///
/// Invalid or empty thumbnails are skipped. A single valid preview is returned unchanged.
#[must_use]
pub fn compose_thumbnail_grid(previews: &[Vec<u8>]) -> Option<Vec<u8>> {
    let decoded: Vec<image::RgbaImage> = previews
        .iter()
        .take(4)
        .filter_map(|bytes| {
            image::load_from_memory(bytes)
                .ok()
                .map(|value| value.to_rgba8())
        })
        .collect();
    if decoded.is_empty() {
        return None;
    }
    if decoded.len() == 1 {
        let mut output = std::io::Cursor::new(Vec::new());
        decoded
            .first()?
            .write_to(&mut output, image::ImageFormat::Png)
            .ok()?;
        return Some(output.into_inner());
    }

    const GRID_SIZE: u32 = 248;
    const CELL_SIZE: u32 = 120;
    const CELL_ORIGIN: [u32; 2] = [2, 126];
    let mut grid = image::RgbaImage::new(GRID_SIZE, GRID_SIZE);
    for (index, preview) in decoded.iter().enumerate() {
        let row = index / 2;
        let column = index % 2;
        let scaled = image::imageops::thumbnail(preview, CELL_SIZE, CELL_SIZE);
        let x = CELL_ORIGIN[column] + CELL_SIZE.saturating_sub(scaled.width()) / 2;
        let y = CELL_ORIGIN[row] + CELL_SIZE.saturating_sub(scaled.height()) / 2;
        image::imageops::overlay(&mut grid, &scaled, i64::from(x), i64::from(y));
    }
    let mut output = std::io::Cursor::new(Vec::new());
    grid.write_to(&mut output, image::ImageFormat::Png).ok()?;
    Some(output.into_inner())
}

/// One run of styled text.
#[derive(Clone, Copy)]
struct Span<'a> {
    text: &'a str,
    color: Rgb,
    opacity: f32,
    strong: bool,
}

impl<'a> Span<'a> {
    const fn new(text: &'a str, color: Rgb) -> Self {
        Self {
            text,
            color,
            opacity: 1.0,
            strong: false,
        }
    }

    const fn strong(mut self) -> Self {
        self.strong = true;
        self
    }

    const fn faded(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
        self
    }
}

/// How a text block is laid out.
#[derive(Clone, Copy)]
struct TextStyle<'a> {
    family: &'a FontFamily,
    size: f32,
    line_height: f32,
    width: Option<f32>,
    wrap: Wrap,
    max_lines: Option<usize>,
}

/// Device-pixel metrics derived from `bezel.font_size` and the scale.
#[derive(Clone, Copy)]
struct Metricsf {
    f: f32,
    u: f32,
    line: f32,
    small: f32,
    header: f32,
    code: f32,
}

/// Inputs for rendering one selected history entry in a native desktop adapter.
#[derive(Clone, Copy, Debug)]
pub struct EntryRender<'a> {
    /// Output dimensions in logical pixels.
    pub output: (u32, u32),
    /// Device scale applied to the output dimensions.
    pub scale: u32,
    /// Selected history entry.
    pub entry: &'a Entry,
    /// Zero-based selection position.
    pub position: usize,
    /// Total history entries.
    pub total: usize,
    /// Resolved OS and accessibility theme tokens.
    pub theme: &'a ResolvedTheme,
    /// Renderer settings.
    pub config: &'a Config,
}

/// Render one selected entry using a history-sized navigation rail.
///
/// Native adapters that receive only the selected entry use this helper to keep
/// panel geometry, typography, tokens, contrast, and pixels identical to Linux.
///
/// # Errors
/// Returns an error when the renderer cannot allocate the frame.
pub fn render_entry(
    renderer: &mut BezelRenderer,
    request: &EntryRender<'_>,
) -> RenderResult<RenderedBezel> {
    let total = request.total.max(request.position.saturating_add(1));
    let selected = request.position.min(total.saturating_sub(1));
    let mut entries = vec![
        Entry {
            id: Default::default(),
            revision: 1,
            metadata: Default::default(),
            text: String::new(),
            captured_at_ms: 0,
            favorite: false,
            image: None,
            file: None,
            representations: Vec::new(),
        };
        total
    ];
    if let Some(selected_entry) = entries.get_mut(selected) {
        selected_entry.text.clone_from(&request.entry.text);
        selected_entry.captured_at_ms = request.entry.captured_at_ms;
        selected_entry.favorite = request.entry.favorite;
        selected_entry.image.clone_from(&request.entry.image);
        selected_entry.file.clone_from(&request.entry.file);
    }
    renderer.render(
        request.output,
        request.scale,
        &BezelView {
            entries: &entries,
            selected,
            sticky: false,
            min_body_lines: 0,
            wraparound: request.config.bezel.wraparound,
        },
        request.theme,
        request.config,
    )
}

impl BezelRenderer {
    /// Load system fonts.
    #[must_use]
    pub fn new() -> Self {
        Self {
            fonts: FontSystem::new(),
            cache: SwashCache::new(),
        }
    }

    /// Create a renderer with only the bundled font, without querying system fonts.
    ///
    /// This is useful for deterministic rendering such as snapshot tests.
    #[must_use]
    pub fn new_embedded() -> Self {
        let mut database = fontdb::Database::new();
        database.load_font_data(include_bytes!("../assets/NotoSans-Regular.ttf").to_vec());
        database.set_sans_serif_family("Noto Sans");
        database.set_serif_family("Noto Sans");
        database.set_monospace_family("Noto Sans");
        Self {
            // `new_with_fonts` still loads system fonts when cosmic-text's `std`
            // feature is enabled. Build the database directly so snapshots use
            // only the bundled font and a stable locale.
            fonts: FontSystem::new_with_locale_and_db("en-US".into(), database),
            cache: SwashCache::new(),
        }
    }

    /// Render one entry, centred on a full-output transparent pixmap.
    ///
    /// # Errors
    /// Returns an error when the pixmap cannot be allocated.
    pub fn render(
        &mut self,
        output: (u32, u32),
        scale: u32,
        view: &BezelView<'_>,
        theme: &ResolvedTheme,
        config: &Config,
    ) -> RenderResult<RenderedBezel> {
        let scale = scale.clamp(1, 4);
        let k = scale as f32;
        let bezel = &config.bezel;
        let preset_density = match config.ui.style.preset.as_str() {
            "compact" => 0.85,
            "comfortable" => 1.0,
            "flycut-classic" | "none" => 1.0,
            _ => 1.0,
        };
        let density = match config.ui.style.density.as_str() {
            "compact" => 0.85,
            "comfortable" => 1.0,
            "spacious" => 1.2,
            _ => preset_density,
        };
        let output = (output.0.max(1), output.1.max(1));
        let min_width = u32::from(bezel.min_width_px.max(1));
        let max_width = u32::from(bezel.max_width_px.max(1)).max(min_width);
        let width_logical = panel_width(output.0, bezel.font_size, bezel.width_em)
            .clamp(min_width, max_width)
            .min(
                output
                    .0
                    .saturating_sub(u32::from(bezel.screen_inset).saturating_mul(2))
                    .max(1),
            );
        let width = width_logical as f32 * k;
        let pad_x = f32::from(bezel.padding_x) * k;
        let pad_y = f32::from(bezel.padding_y) * k;
        let gap = f32::from(bezel.section_gap) * k;
        let inner = width - 2.0 * pad_x;
        let total = view.entries.len();
        let selected = view.selected.min(total.saturating_sub(1));
        let entry_text = view
            .entries
            .get(selected)
            .map_or("", |entry| entry.text.as_str());
        let selected_entry = view.entries.get(selected);
        let detected = selected_entry.and_then(flycut_core::providers::resolve_classification);
        let kind = if selected_entry
            .is_some_and(|entry| entry.image.is_some() || entry.file.is_some())
        {
            EntryKind::Image
        } else {
            detected.as_ref().map_or_else(
                || content::classify(entry_text, true),
                |classification| match classification.subtype.split('/').next().unwrap_or_default()
                {
                    "url" => EntryKind::Link,
                    "code" | "json" | "csv" => EntryKind::Code,
                    "path" => EntryKind::Path,
                    "email" => EntryKind::Email,
                    "color" => EntryKind::Color,
                    "number" | "ticker" => EntryKind::Number,
                    _ => EntryKind::Text,
                },
            )
        };
        let base_kind_label = match kind {
            EntryKind::Text => &config.ui.labels.kind.text,
            EntryKind::Link => &config.ui.labels.kind.url,
            EntryKind::Code => &config.ui.labels.kind.code,
            EntryKind::Image => &config.ui.labels.kind.image,
            EntryKind::Empty => &config.ui.labels.kind.empty,
            EntryKind::Whitespace => &config.ui.labels.kind.whitespace,
            EntryKind::Path => &config.ui.labels.kind.path,
            EntryKind::Email => &config.ui.labels.kind.email,
            EntryKind::Color => &config.ui.labels.kind.color,
            EntryKind::Number => &config.ui.labels.kind.number,
        };
        let kind_label = detected.as_ref().map_or_else(
            || base_kind_label.clone(),
            |classification| match classification.subtype.as_str() {
                "url" => config.ui.labels.kind.url.clone(),
                subtype if subtype.starts_with("code/") => format!(
                    "{}/{}",
                    config.ui.labels.kind.code,
                    subtype.trim_start_matches("code/")
                ),
                subtype => format!("{} · {}", config.ui.labels.kind.text, subtype),
            },
        );
        let kind_style = tokens::resolve_kind(config, kind.label());
        let panel_style = tokens::resolve_element(config, "panel");
        let border_style = tokens::resolve_element(config, "border");
        let shadow_style = tokens::resolve_element(config, "shadow");
        let body_element = tokens::resolve_element(config, "body");
        let meta_element = tokens::resolve_element(config, "meta");
        let rail_element = tokens::resolve_element(config, "rail");
        let hints_element = tokens::resolve_element(config, "hints");
        let position_element = tokens::resolve_element(config, "position");
        let image_frame_element = tokens::resolve_element(config, "image_frame");
        let mut entry_theme = theme.clone();
        if let Some(foreground) = kind_style.foreground.or(body_element.foreground) {
            entry_theme.fg = foreground;
            entry_theme.fg_muted = foreground;
            entry_theme.fg_faint = foreground;
        }
        if let Some(background) = kind_style.background.or(body_element.background) {
            entry_theme.surface = background;
        }
        if let Some(font_family) = kind_style.font_family {
            entry_theme.font_body = font_family;
        }
        let theme = &entry_theme;
        let base_font_size = f32::from(bezel.font_size.max(8));
        let font_size = kind_style.font_size.map_or_else(
            || {
                if config.fonts.body.size == 0 {
                    base_font_size
                } else {
                    f32::from(config.fonts.body.size.max(8))
                }
            },
            |size| f32::from(size.max(8)),
        ) * density;
        let m = Metricsf {
            f: font_size * k,
            u: font_size * k / 4.0,
            line: (font_size * f32::from(bezel.line_height_percent) / 100.0).round() * k,
            small: font_size * 0.75 * k,
            header: font_size * 0.875 * k,
            code: font_size * 0.9375 * k,
        };
        let image_preview = selected_entry
            .and_then(|entry| entry.image.as_ref())
            .and_then(|image| Pixmap::decode_png(&image.thumbnail_png).ok());
        let image_preview = image_preview.or_else(|| {
            selected_entry
                .and_then(|entry| entry.file.as_ref())
                .and_then(|file| Pixmap::decode_png(&file.preview_png).ok())
        });

        // Body: shape once unbounded to count lines, then with the line cap.
        let cap = usize::from(bezel.body_lines.max(1));
        let body = content::body_text_with_label(
            entry_text,
            kind,
            usize::from(bezel.body_chars),
            TAB_WIDTH,
            true,
            &config.ui.labels.empty_entry,
        );
        let code = kind == EntryKind::Code;
        let inset = if code { 2.0 * m.u } else { 0.0 };
        let body_family = if code {
            &theme.font_mono
        } else {
            &theme.font_body
        };
        let body_style = TextStyle {
            family: body_family,
            size: if code { m.code } else { m.f },
            line_height: m.line,
            width: Some(inner - 2.0 * inset),
            wrap: if code { Wrap::None } else { Wrap::WordOrGlyph },
            max_lines: None,
        };
        let body_spans = body_spans(&body, kind, theme);
        let unbounded = self.buffer(&body_spans, body_style);
        let runs: Vec<(usize, usize)> = unbounded
            .layout_runs()
            .map(|run| (run.line_i, run.glyphs.last().map_or(0, |glyph| glyph.end)))
            .collect();
        let truncated = runs.len() > cap || body.chars().count() < entry_text.chars().count();
        let shown_chars =
            runs.get(cap.min(runs.len()).saturating_sub(1))
                .map_or(0, |&(line_i, end)| {
                    body.split('\n')
                        .take(line_i)
                        .map(|line| line.chars().count() + 1)
                        .sum::<usize>()
                        + body
                            .split('\n')
                            .nth(line_i)
                            .map_or(0, |line| line.get(..end).map_or(0, |s| s.chars().count()))
                });
        let body_lines = runs
            .len()
            .min(cap)
            .max(3.min(cap))
            .max(view.min_body_lines.min(cap));

        let header_h = 6.0 * m.u;
        let meta_h = 4.5 * m.u;
        let band_h = f32::from(bezel.rail_height) * k;
        let text_body_height = body_lines as f32 * m.line + 2.0 * inset;
        let mut chrome_height = 2.0 * pad_y + header_h + gap + 2.0 * m.u;
        if bezel.show_meta {
            chrome_height += gap + meta_h;
        }
        if bezel.show_rail {
            chrome_height += gap + band_h;
        }
        if bezel.show_hints {
            chrome_height += gap + band_h;
        }
        let available_preview_height = (output.1 as f32 * k - chrome_height).max(1.0);
        let preview_size = image_preview.as_ref().map(|preview| {
            fit_preview_size(
                preview.width(),
                preview.height(),
                inner.min(config.images.preview_max_width as f32 * k),
                available_preview_height.min(config.images.preview_max_height as f32 * k),
                f32::from(config.images.preview_max_scale_percent) / 100.0,
            )
        });
        let body_render_height = preview_size.map_or(text_body_height, |(_, h)| h + 2.0 * m.u);
        let mut height = pad_y + header_h + gap + body_render_height;
        if bezel.show_meta {
            height += gap + meta_h;
        }
        if bezel.show_rail {
            height += gap + band_h;
        }
        if bezel.show_hints {
            height += gap + band_h;
        }
        height += pad_y;
        let height_logical = (height / k).ceil() as u32;
        let height_logical = height_logical.min(output.1);
        let anchor = match config.position.anchor.as_str() {
            "top" => 0,
            "bottom" => 100,
            _ => bezel.vertical_anchor,
        };
        let (x_logical, y_logical) = panel_origin(output, (width_logical, height_logical), anchor);
        let x_logical = x_logical.saturating_add(u32::from(config.position.x_offset));
        let y_logical = y_logical.saturating_add(u32::from(config.position.y_offset));
        let screen_inset =
            u32::from(bezel.screen_inset).min(output.0.saturating_sub(width_logical) / 2);
        let x_logical = x_logical.max(screen_inset).min(
            output
                .0
                .saturating_sub(width_logical)
                .saturating_sub(screen_inset),
        );
        let layout = BezelLayout {
            output_width: output.0,
            output_height: output.1,
            scale,
            panel_x: x_logical,
            panel_y: y_logical,
            panel_width: width_logical,
            panel_height: height_logical,
            body_lines,
        };

        let mut pixmap =
            Pixmap::new(output.0 * scale, output.1 * scale).ok_or("could not allocate bezel")?;
        let panel = Rect::from_xywh(
            x_logical as f32 * k,
            y_logical as f32 * k,
            width,
            height_logical as f32 * k,
        )
        .ok_or("invalid bezel bounds")?;
        let radius = (f32::from(panel_style.radius.unwrap_or(bezel.corner_radius)) * k)
            .min(panel.width() / 2.0)
            .min(panel.height() / 2.0);

        // Shadow layers, panel fill, outline.
        if bezel.shadow
            && config.shadow.enabled
            && theme.alpha > 0
            && shadow_style.visible.unwrap_or(true)
        {
            let blur_scale = f32::from(config.shadow.blur) / 12.0;
            let offset_x = f32::from(config.shadow.offset_x) * k;
            let offset_y = f32::from(config.shadow.offset_y) * k;
            let shadow_opacity = f32::from(config.shadow.opacity.min(100)) / 100.0;
            for (offset, growth, alpha) in [(0.5, 0.5, 0.08), (1.0, 1.5, 0.05), (2.0, 3.0, 0.03)] {
                let (dy, grow) = (offset * m.u + offset_y, growth * m.u * blur_scale);
                if let Some(rect) = Rect::from_xywh(
                    panel.x() - grow + offset_x,
                    panel.y() - grow + dy,
                    panel.width() + 2.0 * grow,
                    panel.height() + 2.0 * grow,
                ) {
                    fill_rounded(
                        &mut pixmap,
                        rect,
                        radius + grow,
                        theme.shadow,
                        alpha * shadow_opacity,
                    );
                }
            }
        }
        fill_rounded(
            &mut pixmap,
            panel,
            radius,
            panel_style.background.unwrap_or(theme.bg),
            theme.alpha_fraction() * f32::from(panel_style.opacity.unwrap_or(100).min(100)) / 100.0,
        );
        let border_width = f32::from(border_style.border.unwrap_or(bezel.border_width)) * k;
        if border_width > 0.0 && border_style.visible.unwrap_or(true) {
            let color = if view.sticky {
                theme.accent
            } else {
                theme.border
            };
            stroke_rounded(
                &mut pixmap,
                panel,
                radius,
                border_width,
                border_style.foreground.unwrap_or(color).mix(
                    theme.bg,
                    1.0 - f64::from(border_style.opacity.unwrap_or(theme.border_alpha).min(100))
                        / 100.0,
                ),
            );
        }

        let left = panel.x() + pad_x;
        let right = panel.right() - pad_x;
        let mut y = panel.y() + pad_y;

        // Header: configured type chip, sticky chip, and position.
        let chip_h = 5.0 * m.u;
        let chip_y = y + (header_h - chip_h) / 2.0;
        let mut chip_x = left;
        let kind_chip_style = tokens::resolve_element(config, "kind_chip");
        if bezel.show_kind_chip && kind_chip_style.visible.unwrap_or(true) {
            chip_x += self.chip(
                &mut pixmap,
                (chip_x, chip_y, chip_h),
                &kind_label,
                theme,
                m,
                ChipStyle {
                    dot: false,
                    padding: bezel.chip_padding,
                    radius: bezel.chip_radius,
                },
            );
        }
        let sticky_chip_style = tokens::resolve_element(config, "sticky_chip");
        if view.sticky && bezel.show_sticky_chip && sticky_chip_style.visible.unwrap_or(true) {
            self.chip(
                &mut pixmap,
                (chip_x + gap, chip_y, chip_h),
                &config.ui.labels.sticky,
                theme,
                m,
                ChipStyle {
                    dot: true,
                    padding: bezel.chip_padding,
                    radius: bezel.chip_radius,
                },
            );
        }
        let position = config
            .ui
            .labels
            .position
            .replace("{n}", &((selected + 1).min(total)).to_string())
            .replace("{total}", &total.to_string());
        let header_spans = [Span::new(
            if bezel.show_position && position_element.visible.unwrap_or(true) {
                &position
            } else {
                ""
            },
            position_element.foreground.unwrap_or(theme.fg),
        )
        .strong()];
        let header_style = TextStyle {
            family: &theme.font_counter,
            size: m.header,
            line_height: header_h,
            width: None,
            wrap: Wrap::None,
            max_lines: Some(1),
        };
        let mut header = self.buffer(&header_spans, header_style);
        let header_w = text_width(&header);
        self.blit(&mut pixmap, &mut header, (right - header_w, y), None);
        y += header_h + gap;

        // Body: one entry, ellipsized after `cap` lines; code on a surface inset.
        let body_height = body_render_height;
        if let (Some(preview), Some((preview_width, preview_height))) =
            (image_preview.as_ref(), preview_size)
        {
            let x = left + (inner - preview_width) / 2.0;
            let y_image = y + (body_height - preview_height) / 2.0;
            if let Some(frame) = Rect::from_xywh(
                x - m.u,
                y_image - m.u,
                preview_width + 2.0 * m.u,
                preview_height + 2.0 * m.u,
            ) {
                if image_frame_element.visible.unwrap_or(true) {
                    stroke_rounded(
                        &mut pixmap,
                        frame,
                        f32::from(
                            image_frame_element
                                .radius
                                .unwrap_or(bezel.corner_radius / 2),
                        ) * k,
                        f32::from(image_frame_element.border.unwrap_or(1)) * k,
                        image_frame_element.foreground.unwrap_or(theme.border),
                    );
                }
            }
            let factor_x = preview_width / preview.width() as f32;
            let factor_y = preview_height / preview.height() as f32;
            pixmap.draw_pixmap(
                x.round() as i32,
                y_image.round() as i32,
                preview.as_ref(),
                &tiny_skia::PixmapPaint::default(),
                Transform::from_scale(factor_x, factor_y),
                None,
            );
        }
        if code {
            if let Some(rect) = Rect::from_xywh(left, y, inner, body_height) {
                fill_rounded(
                    &mut pixmap,
                    rect,
                    radius / 2.0,
                    kind_style
                        .background
                        .or(body_element.background)
                        .unwrap_or(theme.surface),
                    f32::from(
                        kind_style
                            .opacity
                            .or(body_element.opacity)
                            .unwrap_or(100)
                            .min(100),
                    ) / 100.0,
                );
            }
        }
        let mut body_buffer = if truncated && !code {
            self.buffer(
                &body_spans,
                TextStyle {
                    max_lines: Some(cap),
                    ..body_style
                },
            )
        } else {
            unbounded
        };
        let clip = (
            left + inset,
            y + inset,
            inner - 2.0 * inset,
            body_lines as f32 * m.line,
        );
        if image_preview.is_none() && kind_style.visible.or(body_element.visible).unwrap_or(true) {
            self.blit(
                &mut pixmap,
                &mut body_buffer,
                (left + inset, y + inset),
                Some(clip),
            );
        }
        y += body_height;

        if bezel.show_meta && meta_element.visible.unwrap_or(true) {
            y += gap;
            let meta_style = TextStyle {
                family: &theme.font_meta,
                size: m.small,
                line_height: meta_h,
                width: None,
                wrap: Wrap::None,
                max_lines: Some(1),
            };
            let meta_left = selected_entry
                .and_then(|entry| entry.file.as_ref())
                .map(file_meta)
                .or_else(|| {
                    selected_entry
                        .and_then(|entry| entry.image.as_ref())
                        .map(|image| image_meta(image, &config.ui.labels.image_meta))
                })
                .unwrap_or_else(|| {
                    let base = content::meta_left_configured(entry_text, kind, &config.ui.labels);
                    selected_entry
                        .and_then(flycut_core::providers::resolve_classification)
                        .map_or(base.clone(), |classification| {
                            if base.is_empty() {
                                classification.summary
                            } else {
                                format!("{} · {}", base, classification.summary)
                            }
                        })
                });
            let mut buffer = self.buffer(
                &[Span::new(
                    &meta_left,
                    meta_element.foreground.unwrap_or(theme.fg_muted),
                )],
                meta_style,
            );
            self.blit(&mut pixmap, &mut buffer, (left, y), None);
            let hidden = if truncated {
                content::meta_hidden_configured(entry_text, shown_chars, &config.ui.labels)
            } else {
                None
            };
            if let Some(hidden) = hidden {
                let mut buffer = self.buffer(&[Span::new(&hidden, theme.fg_muted)], meta_style);
                let w = text_width(&buffer);
                self.blit(&mut pixmap, &mut buffer, (right - w, y), None);
            }
            y += meta_h;
        }

        if bezel.show_rail && rail_element.visible.unwrap_or(true) {
            y += gap;
            draw_rail(
                &mut pixmap,
                (left, y, inner, band_h),
                view,
                selected,
                theme,
                m,
                RailStyle {
                    gap: bezel.rail_gap,
                    tick_width: bezel.rail_tick_width,
                },
            );
            y += band_h;
        }

        if bezel.show_hints && hints_element.visible.unwrap_or(true) {
            y += gap;
            let mut hints = content::configured_hints(
                total,
                selected,
                view.wraparound,
                view.sticky,
                &config.ui.keys,
                &config.ui.hints,
                &config.ui.labels,
            );
            if bezel.show_modifier_hint && !config.modifiers.items.is_empty() {
                if !config.modifiers.enabled {
                    hints.insert(
                        0,
                        content::Hint {
                            keys: Vec::new(),
                            label: "Modifiers available · enable modifiers.enabled".into(),
                            enabled: true,
                        },
                    );
                } else if let Some(entry) = selected_entry {
                    let (slots, _) = flycut_core::modifiers::available_modifiers(config, entry);
                    let available: Vec<String> =
                        slots.into_iter().flat_map(|(_, ids)| ids).collect();
                    let active = &entry.metadata.active_modifiers;
                    if !available.is_empty() || !active.is_empty() {
                        let labels = |ids: &[String]| {
                            ids.iter()
                                .map(|id| {
                                    flycut_core::modifiers::builtin_modifier(id).map_or_else(
                                        || id.clone(),
                                        |modifier| modifier.label.to_owned(),
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(" · ")
                        };
                        let status = if active.is_empty() {
                            format!("Available: {}", labels(&available))
                        } else {
                            format!(
                                "Active: {} · Available: {}",
                                labels(active),
                                labels(&available)
                            )
                        };
                        hints.insert(
                            0,
                            content::Hint {
                                keys: vec!["Shift".into()],
                                label: status,
                                enabled: true,
                            },
                        );
                    }
                }
            }
            self.draw_hints(
                &mut pixmap,
                (left, y, inner, band_h),
                &hints,
                theme,
                m,
                KeycapStyle {
                    padding: bezel.keycap_padding,
                    radius: bezel.keycap_radius,
                    border_width: bezel.keycap_border_width,
                },
            );
        }

        Ok(RenderedBezel { pixmap, layout })
    }

    fn buffer(&mut self, spans: &[Span<'_>], style: TextStyle<'_>) -> Buffer {
        let mut buffer = Buffer::new(
            &mut self.fonts,
            Metrics::new(style.size, style.line_height.max(style.size)),
        );
        buffer.set_size(style.width.map(|w| w.max(1.0)), None);
        buffer.set_wrap(style.wrap);
        if let Some(lines) = style.max_lines {
            buffer.set_ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(lines)));
        }
        let family = family(style.family);
        let default = Attrs::new().family(family);
        let attrs: Vec<(&str, Attrs<'_>)> = spans
            .iter()
            .map(|span| {
                let mut attrs = Attrs::new()
                    .family(family)
                    .color(text_color(span.color, span.opacity));
                if span.strong {
                    attrs = attrs.weight(Weight::SEMIBOLD);
                }
                (span.text, attrs)
            })
            .collect();
        buffer.set_rich_text(attrs, &default, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        buffer
    }

    /// Draw a buffer at `origin`, optionally clipped to `(x, y, w, h)`.
    fn blit(
        &mut self,
        pixmap: &mut Pixmap,
        buffer: &mut Buffer,
        origin: (f32, f32),
        clip: Option<(f32, f32, f32, f32)>,
    ) {
        let (pw, ph) = (pixmap.width() as f32, pixmap.height() as f32);
        let (cx, cy, cw, ch) = clip.unwrap_or((0.0, 0.0, pw, ph));
        let bounds = (
            cx.max(0.0) as i32,
            cy.max(0.0) as i32,
            (cx + cw).min(pw) as i32,
            (cy + ch).min(ph) as i32,
        );
        let ox = origin.0.round() as i32;
        let oy = origin.1.round() as i32;
        buffer.draw(
            &mut self.fonts,
            &mut self.cache,
            TextColor::rgba(0, 0, 0, 255),
            |x, y, w, h, color| blend_rect(pixmap, (ox + x, oy + y, w, h), color, bounds),
        );
    }

    /// Draw a chip at `(x, y, height)` and return its width.
    fn chip(
        &mut self,
        pixmap: &mut Pixmap,
        (x, y, h): (f32, f32, f32),
        label: &str,
        theme: &ResolvedTheme,
        m: Metricsf,
        ChipStyle {
            dot,
            padding,
            radius,
        }: ChipStyle,
    ) -> f32 {
        let style = TextStyle {
            family: &theme.font_chip,
            size: m.small,
            line_height: h,
            width: None,
            wrap: Wrap::None,
            max_lines: Some(1),
        };
        let mut buffer = self.buffer(&[Span::new(label, theme.fg_muted)], style);
        let pad = f32::from(padding) * (m.f / 16.0);
        let dot_w = if dot { 2.5 * m.u } else { 0.0 };
        let w = text_width(&buffer) + 2.0 * pad + dot_w;
        if let Some(rect) = Rect::from_xywh(x, y, w, h) {
            fill_rounded(
                pixmap,
                rect,
                f32::from(radius) * (m.f / 16.0),
                theme.surface,
                1.0,
            );
        }
        if dot {
            let r = 0.75 * m.u;
            if let Some(circle) = PathBuilder::from_circle(x + pad + r, y + h / 2.0, r) {
                fill_path(pixmap, &circle, theme.accent, 1.0);
            }
        }
        self.blit(pixmap, &mut buffer, (x + pad + dot_w, y), None);
        w
    }

    fn draw_hints(
        &mut self,
        pixmap: &mut Pixmap,
        (x, y, w, h): (f32, f32, f32, f32),
        hints: &[content::Hint],
        theme: &ResolvedTheme,
        m: Metricsf,
        KeycapStyle {
            padding: keycap_padding,
            radius: keycap_radius,
            border_width: keycap_border_width,
        }: KeycapStyle,
    ) {
        let style = TextStyle {
            family: &theme.font_keycaps,
            size: m.small,
            line_height: h,
            width: None,
            wrap: Wrap::None,
            max_lines: Some(1),
        };
        let cap_h = 4.5 * m.u;
        let mut cursor = x;
        for hint in hints {
            let opacity = if hint.enabled { 1.0 } else { 0.45 };
            let mut pieces = Vec::new();
            for key in &hint.keys {
                let buffer = self.buffer(&[Span::new(key, theme.keycap_fg).faded(opacity)], style);
                pieces.push((buffer, true));
            }
            let label = self.buffer(
                &[Span::new(&hint.label, theme.fg_muted).faded(opacity)],
                style,
            );
            pieces.push((label, false));
            let needed: f32 = pieces
                .iter()
                .map(|(buffer, key)| text_width(buffer) + if *key { 3.0 * m.u } else { m.u })
                .sum();
            if cursor + needed > x + w {
                break;
            }
            for (mut buffer, key) in pieces {
                let text_w = text_width(&buffer);
                if key {
                    let cap_pad = f32::from(keycap_padding) * (m.f / 16.0);
                    let cap_radius = f32::from(keycap_radius) * (m.f / 16.0);
                    let cap_w = text_w + 2.0 * cap_pad;
                    if let Some(rect) = Rect::from_xywh(cursor, y + (h - cap_h) / 2.0, cap_w, cap_h)
                    {
                        fill_rounded(pixmap, rect, cap_radius, theme.keycap_bg, opacity);
                        stroke_rounded(
                            pixmap,
                            rect,
                            cap_radius,
                            f32::from(keycap_border_width) * (m.f / 16.0),
                            theme.border,
                        );
                    }
                    self.blit(pixmap, &mut buffer, (cursor + cap_pad, y), None);
                    cursor += cap_w + m.u;
                } else {
                    self.blit(pixmap, &mut buffer, (cursor, y), None);
                    cursor += text_w + 3.0 * m.u;
                }
            }
        }
    }
}

fn fit_preview_size(
    image_width: u32,
    image_height: u32,
    max_width: f32,
    max_height: f32,
    max_scale: f32,
) -> (f32, f32) {
    let width = image_width.max(1) as f32;
    let height = image_height.max(1) as f32;
    let factor = (max_width.max(1.0) / width)
        .min(max_height.max(1.0) / height)
        .min(max_scale.max(0.01));
    (width * factor, height * factor)
}

/// Spans for the body text by entry type.
fn body_spans<'a>(body: &'a str, kind: EntryKind, theme: &ResolvedTheme) -> Vec<Span<'a>> {
    match kind {
        EntryKind::Empty => vec![Span::new(body, theme.fg_muted)],
        EntryKind::Whitespace => vec![Span::new(body, theme.fg_faint)],
        EntryKind::Link => {
            let (prefix, host, tail) = content::split_link(body);
            vec![
                Span::new(prefix, theme.fg_muted),
                Span::new(host, theme.fg).strong(),
                Span::new(tail, theme.fg_muted),
            ]
        }
        EntryKind::Text
        | EntryKind::Path
        | EntryKind::Email
        | EntryKind::Color
        | EntryKind::Number
        | EntryKind::Code
        | EntryKind::Image => vec![Span::new(body, theme.fg)],
    }
}

/// Configured chip appearance (`bezel.chip_*`).
#[derive(Clone, Copy)]
struct ChipStyle {
    dot: bool,
    padding: u8,
    radius: u8,
}

/// Configured keycap appearance (`bezel.keycap_*`).
#[derive(Clone, Copy)]
struct KeycapStyle {
    padding: u8,
    radius: u8,
    border_width: u8,
}

/// Configured rail tick geometry (`bezel.rail_*`).
#[derive(Clone, Copy)]
struct RailStyle {
    gap: u8,
    tick_width: u8,
}

/// One tick per entry, newest at the left; the selected tick is tall and accent.
fn draw_rail(
    pixmap: &mut Pixmap,
    (x, y, w, h): (f32, f32, f32, f32),
    view: &BezelView<'_>,
    selected: usize,
    theme: &ResolvedTheme,
    m: Metricsf,
    RailStyle {
        gap: rail_gap,
        tick_width: rail_tick_width,
    }: RailStyle,
) {
    let total = view.entries.len();
    if total == 0 {
        return;
    }
    let tick_w = f32::from(rail_tick_width) * (m.f / 16.0);
    let pitch = tick_w + f32::from(rail_gap) * (m.f / 16.0);
    let wall_w = 0.5 * m.u;
    // Leave room for a wall or chevron at each end.
    let usable = (w - 2.0 * pitch).max(pitch);
    let capacity = (usable / pitch).floor() as usize;
    let window = content::rail_window(total, selected, capacity, view.wraparound);
    let mid = y + h / 2.0;
    let start = x + pitch;
    for slot in 0..window.count {
        let index = window.first + slot;
        let is_selected = index == selected;
        let tall = if is_selected { 4.0 * m.u } else { 2.0 * m.u };
        let dim =
            (slot == 0 && window.more_before) || (slot + 1 == window.count && window.more_after);
        let (color, alpha) = if is_selected {
            (theme.accent, 1.0)
        } else if dim {
            (theme.fg_faint, 0.55)
        } else {
            (theme.fg_faint, 1.0)
        };
        let tick_x = start + slot as f32 * pitch;
        if let Some(rect) = Rect::from_xywh(tick_x, mid - tall / 2.0, tick_w, tall) {
            fill_rounded(pixmap, rect, tick_w / 2.0, color, alpha);
        }
    }
    let end = start + window.count as f32 * pitch;
    let wall = |pixmap: &mut Pixmap, at: f32| {
        if let Some(rect) = Rect::from_xywh(at, mid - 2.0 * m.u, wall_w, 4.0 * m.u) {
            fill_rounded(pixmap, rect, wall_w / 2.0, theme.border, 1.0);
        }
    };
    if window.wall_start {
        wall(pixmap, x);
    }
    if window.wall_end {
        wall(pixmap, end);
    }
    if view.wraparound && total > 1 {
        // Faint chevrons: history continues past each end.
        let size = m.u;
        for (tip, dir) in [(x, -1.0_f32), (end + size, 1.0)] {
            let mut path = PathBuilder::new();
            path.move_to(tip - dir * size, mid - size);
            path.line_to(tip, mid);
            path.line_to(tip - dir * size, mid + size);
            if let Some(path) = path.finish() {
                let mut paint = Paint::default();
                paint.set_color(color(theme.fg_faint, 1.0));
                paint.anti_alias = true;
                let stroke = Stroke {
                    width: (m.u / 3.0).max(1.0),
                    ..Stroke::default()
                };
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
    }
}

fn family(family: &FontFamily) -> Family<'_> {
    match family {
        FontFamily::Named(name) => Family::Name(name),
        FontFamily::Monospace => Family::Monospace,
        FontFamily::SansSerif => Family::SansSerif,
    }
}

fn text_width(buffer: &Buffer) -> f32 {
    buffer
        .layout_runs()
        .map(|run| run.line_w)
        .fold(0.0, f32::max)
}

fn text_color(rgb: Rgb, opacity: f32) -> TextColor {
    let alpha = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
    TextColor::rgba(rgb.red, rgb.green, rgb.blue, alpha)
}

fn color(rgb: Rgb, alpha: f32) -> Color {
    Color::from_rgba8(
        rgb.red,
        rgb.green,
        rgb.blue,
        (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

fn rounded_rect(rect: Rect, radius: f32) -> Option<Path> {
    let r = radius
        .max(0.0)
        .min(rect.width() / 2.0)
        .min(rect.height() / 2.0);
    // Cubic Bézier circle approximation.
    let c = r * 0.552_284_8;
    let (l, t, rt, b) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let mut path = PathBuilder::new();
    path.move_to(l + r, t);
    path.line_to(rt - r, t);
    path.cubic_to(rt - r + c, t, rt, t + r - c, rt, t + r);
    path.line_to(rt, b - r);
    path.cubic_to(rt, b - r + c, rt - r + c, b, rt - r, b);
    path.line_to(l + r, b);
    path.cubic_to(l + r - c, b, l, b - r + c, l, b - r);
    path.line_to(l, t + r);
    path.cubic_to(l, t + r - c, l + r - c, t, l + r, t);
    path.close();
    path.finish()
}

fn fill_path(pixmap: &mut Pixmap, path: &Path, rgb: Rgb, alpha: f32) {
    let mut paint = Paint::default();
    paint.set_color(color(rgb, alpha));
    paint.anti_alias = true;
    pixmap.fill_path(path, &paint, FillRule::Winding, Transform::identity(), None);
}

fn fill_rounded(pixmap: &mut Pixmap, rect: Rect, radius: f32, rgb: Rgb, alpha: f32) {
    if let Some(path) = rounded_rect(rect, radius) {
        fill_path(pixmap, &path, rgb, alpha);
    }
}

fn stroke_rounded(pixmap: &mut Pixmap, rect: Rect, radius: f32, width: f32, rgb: Rgb) {
    let half = width / 2.0;
    let Some(inset) = Rect::from_ltrb(
        rect.left() + half,
        rect.top() + half,
        rect.right() - half,
        rect.bottom() - half,
    ) else {
        return;
    };
    if let Some(path) = rounded_rect(inset, (radius - half).max(0.0)) {
        let mut paint = Paint::default();
        paint.set_color(color(rgb, 1.0));
        paint.anti_alias = true;
        let stroke = Stroke {
            width,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

/// Source-over blend a glyph coverage rect into premultiplied pixels.
fn blend_rect(
    pixmap: &mut Pixmap,
    (x, y, w, h): (i32, i32, u32, u32),
    color: TextColor,
    (x0, y0, x1, y1): (i32, i32, i32, i32),
) {
    let [red, green, blue, alpha] = color.as_rgba();
    if alpha == 0 {
        return;
    }
    let width = i32::try_from(pixmap.width()).unwrap_or(i32::MAX);
    let a = u32::from(alpha);
    let premultiply = |channel: u8| u32::from(channel) * a / 255;
    let (sr, sg, sb) = (premultiply(red), premultiply(green), premultiply(blue));
    let pixels = pixmap.pixels_mut();
    let right = x
        .saturating_add(i32::try_from(w).unwrap_or(i32::MAX))
        .min(x1);
    let bottom = y
        .saturating_add(i32::try_from(h).unwrap_or(i32::MAX))
        .min(y1);
    for py in y.max(y0)..bottom {
        for px in x.max(x0)..right {
            let Ok(index) = usize::try_from(py * width + px) else {
                continue;
            };
            let Some(dst) = pixels.get_mut(index) else {
                continue;
            };
            let keep = 255 - a;
            let over =
                |src: u32, dst: u8| u8::try_from(src + u32::from(dst) * keep / 255).unwrap_or(255);
            let out_a = over(a, dst.alpha());
            let blended = PremultipliedColorU8::from_rgba(
                over(sr, dst.red()).min(out_a),
                over(sg, dst.green()).min(out_a),
                over(sb, dst.blue()).min(out_a),
                out_a,
            );
            if let Some(blended) = blended {
                *dst = blended;
            }
        }
    }
}

#[cfg(test)]
mod preview_tests {
    use super::fit_preview_size;

    #[test]
    fn preview_fits_wide_and_tall_images_to_both_configured_bounds() {
        assert_eq!(
            fit_preview_size(1600, 400, 500.0, 300.0, 1.0),
            (500.0, 125.0)
        );
        assert_eq!(
            fit_preview_size(400, 1600, 500.0, 300.0, 1.0),
            (75.0, 300.0)
        );
    }

    #[test]
    fn preview_respects_max_scale_without_upscaling_by_default() {
        assert_eq!(fit_preview_size(40, 20, 500.0, 300.0, 1.0), (40.0, 20.0));
        assert_eq!(fit_preview_size(40, 20, 500.0, 300.0, 2.0), (80.0, 40.0));
    }
}
