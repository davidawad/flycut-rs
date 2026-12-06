use std::{error::Error, fs, path::PathBuf};

use flycut_core::{
    config::Config,
    history::{Entry, ImageEntry},
};
use flycut_render::{BezelRenderer, BezelView, Pixmap};
use flycut_ui::{tokens::resolve, Appearance, Theme};
use tiny_skia::{Color, Paint, Rect, Transform};

const SAMPLE: &str = "A clipboard preview with a useful snippet\nhttps://example.com/docs";

fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let output_dir = std::env::args_os()
        .nth(1)
        .map_or_else(|| PathBuf::from("docs/showcase"), PathBuf::from);
    fs::create_dir_all(&output_dir)?;

    render_text(&output_dir, "bezel.png", Config::default())?;

    let mut omarchy = Config::default();
    omarchy.ui.style.preset = "omarchy".into();
    omarchy.bezel.corner_radius = 0;
    omarchy.bezel.border_width = 2;
    omarchy.bezel.border_color = "#8aadf4".into();
    omarchy.bezel.shadow = false;
    render_text(&output_dir, "omarchy.png", omarchy)?;

    render_image(&output_dir, "image-entry.png")?;
    Ok(())
}

fn render_text(
    output_dir: &std::path::Path,
    filename: &str,
    config: Config,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let entry = Entry {
        id: Default::default(),
        revision: 1,
        metadata: Default::default(),
        text: SAMPLE.into(),
        captured_at_ms: 0,
        favorite: false,
        image: None,
        file: None,
        representations: Vec::new(),
    };
    render(output_dir, filename, entry, config)
}

fn render_image(
    output_dir: &std::path::Path,
    filename: &str,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let mut thumbnail = Pixmap::new(480, 270)
        .ok_or_else(|| std::io::Error::other("could not allocate sample image"))?;
    thumbnail.fill(Color::from_rgba8(184, 218, 237, 255));
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(72, 132, 119, 255));
    let hillside = Rect::from_xywh(0.0, 130.0, 480.0, 140.0)
        .ok_or_else(|| std::io::Error::other("invalid sample image bounds"))?;
    thumbnail.fill_rect(hillside, &paint, Transform::identity(), None);
    paint.set_color(Color::from_rgba8(202, 166, 120, 255));
    let sun = Rect::from_xywh(360.0, 36.0, 54.0, 54.0)
        .ok_or_else(|| std::io::Error::other("invalid sample image bounds"))?;
    thumbnail.fill_rect(sun, &paint, Transform::identity(), None);
    let thumbnail_png = thumbnail.encode_png()?;
    let entry = Entry {
        id: Default::default(),
        revision: 1,
        metadata: Default::default(),
        text: String::new(),
        captured_at_ms: 0,
        favorite: false,
        image: Some(ImageEntry {
            hash: "sample-image".into(),
            mime: "image/png".into(),
            width: thumbnail.width(),
            height: thumbnail.height(),
            size_bytes: thumbnail_png.len() as u64,
            thumbnail_png,
        }),
        file: None,
        representations: Vec::new(),
    };
    render(output_dir, filename, entry, Config::default())
}

fn render(
    output_dir: &std::path::Path,
    filename: &str,
    entry: Entry,
    config: Config,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let theme = Theme {
        appearance: Appearance::Dark,
        background: Some("#20242c".into()),
        foreground: Some("#e6e9ef".into()),
        accent: Some("#8aadf4".into()),
        source: "showcase",
        ..Theme::default()
    };
    let resolved = resolve(&theme, &config);
    let mut renderer = BezelRenderer::new_embedded();
    let rendered = renderer.render(
        (960, 540),
        1,
        &BezelView {
            entries: std::slice::from_ref(&entry),
            selected: 0,
            sticky: true,
            min_body_lines: 0,
            wraparound: false,
        },
        &resolved,
        &config,
    )?;
    rendered.pixmap.save_png(output_dir.join(filename))?;
    Ok(())
}
