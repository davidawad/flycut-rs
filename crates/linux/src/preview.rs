//! Linux previews for copied files and clipboard image payloads.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

const CELL_GAP: u32 = 8;

/// Parse `text/uri-list` and GNOME copied-files clipboard data into local paths.
#[must_use]
pub fn parse_file_uris(value: &str) -> Vec<PathBuf> {
    value
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty() && !line.starts_with('#') && *line != "copy" && *line != "cut"
        })
        .filter_map(file_uri_path)
        .collect()
}

fn file_uri_path(uri: &str) -> Option<PathBuf> {
    let path = uri.strip_prefix("file://")?;
    let path = if let Some(local) = path.strip_prefix("localhost/") {
        format!("/{local}")
    } else if path.starts_with('/') {
        path.to_owned()
    } else {
        return None;
    };
    percent_decode(&path).map(PathBuf::from)
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let pair = bytes.get(index + 1..index + 3)?;
            let hex = std::str::from_utf8(pair).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// Build a contact sheet from copied files, using freedesktop thumbnails and installed helpers.
///
/// The returned payload is PNG so the normal bounded image history path can display it.
///
/// # Errors
/// Returns an error when no file can be previewed or the contact sheet cannot be encoded.
pub fn preview_files(paths: &[PathBuf], thumbnail_px: u32) -> io::Result<Vec<u8>> {
    let limit = thumbnail_px.max(1);
    let mut thumbnails = Vec::new();
    for path in paths {
        if let Ok(image) = preview_file(path, limit) {
            thumbnails.push(image.thumbnail(limit, limit).to_rgba8());
        }
    }
    contact_sheet(&thumbnails, limit)
}

/// Decode a clipboard image MIME payload, including formats supplied by the enabled image codecs.
///
/// # Errors
/// Returns an error when the payload is unsupported or invalid.
pub fn preview_image(mime: &str, bytes: &[u8], thumbnail_px: u32) -> io::Result<Vec<u8>> {
    let image = if mime.eq_ignore_ascii_case("image/svg+xml") {
        render_svg(bytes, thumbnail_px.max(1))?
    } else {
        match image::load_from_memory(bytes) {
            Ok(image) => image,
            Err(error) => {
                let path = temporary_image_path(mime);
                fs::write(&path, bytes)?;
                let decoded = preview_file(&path, thumbnail_px.max(1));
                let _ = fs::remove_file(path);
                decoded.map_err(|_| invalid_image(error))?
            }
        }
    };
    encode_png(image.thumbnail(thumbnail_px.max(1), thumbnail_px.max(1)))
}

/// Describe a file with the metadata shown alongside its preview.
#[must_use]
pub fn file_metadata(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let kind = mime_for_path(path);
    let size = fs::metadata(path).map_or(0, |metadata| metadata.len());
    let details = match kind {
        "application/pdf" => pdf_page_count(path).map(|pages| format!(" · {pages} pages")),
        mime if mime.starts_with("video/") => {
            video_duration(path).map(|duration| format!(" · {duration}"))
        }
        mime if mime.starts_with("image/") => image::open(path)
            .ok()
            .map(|image| format!(" · {}×{}", image.width(), image.height())),
        _ => None,
    }
    .unwrap_or_default();
    format!(
        "{name} · {kind} · {}{details} · {}",
        format_size(size),
        path.display()
    )
}

fn pdf_page_count(path: &Path) -> Option<u32> {
    let output = Command::new("pdfinfo").arg(path).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .find_map(|line| line.strip_prefix("Pages:"))?
        .trim()
        .parse()
        .ok()
}

fn video_duration(path: &Path) -> Option<String> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(path)
        .output()
        .ok()?;
    let seconds = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<f64>()
        .ok()?;
    Some(format!("{:.0}s", seconds.round()))
}

fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{} KiB", bytes.saturating_add(1023) / 1024)
    }
}

fn preview_file(path: &Path, limit: u32) -> io::Result<DynamicImage> {
    if let Some(image) = read_thumbnail_cache(path)? {
        return Ok(image);
    }
    if path.is_dir() {
        return load_folder_icon()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no installed folder icon"));
    }
    let output = temporary_png_path();
    let result = run_thumbnailer(path, &output, limit).or_else(|_| match mime_for_path(path) {
        "application/pdf" => run_pdf_thumbnailer(path, &output, limit),
        mime if mime.starts_with("video/") => run_video_thumbnailer(path, &output, limit),
        mime if mime.starts_with("image/") => run_ffmpeg_image_thumbnailer(path, &output, limit)
            .or_else(|_| run_heif_thumbnailer(path, &output)),
        _ => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no installed format thumbnailer",
        )),
    });
    if result.is_ok() {
        if let Ok(image) = image::open(&output) {
            let _ = fs::remove_file(&output);
            let _ = save_thumbnail_cache(path, &image);
            return Ok(image);
        }
    }
    let _ = fs::remove_file(&output);
    let bytes = fs::read(path)?;
    let image = if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
    {
        render_svg(&bytes, limit)?
    } else {
        match image::load_from_memory(&bytes) {
            Ok(image) => image,
            Err(_) => load_file_icon(path).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "file has no installed thumbnailer, decoder, or icon",
                )
            })?,
        }
    };
    let _ = save_thumbnail_cache(path, &image);
    Ok(image)
}

fn thumbnail_cache_path(path: &Path) -> Option<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    let uri = format!("file://{}", path.to_string_lossy());
    let digest = format!("{:x}", md5::compute(uri.as_bytes()));
    Some(
        cache
            .join("thumbnails/normal")
            .join(format!("{digest}.png")),
    )
}

fn read_thumbnail_cache(path: &Path) -> io::Result<Option<DynamicImage>> {
    let Some(cache) = thumbnail_cache_path(path) else {
        return Ok(None);
    };
    let source_modified = fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok();
    let cache_modified = fs::metadata(&cache)
        .and_then(|metadata| metadata.modified())
        .ok();
    if source_modified
        .zip(cache_modified)
        .is_some_and(|(source, cached)| source > cached)
    {
        return Ok(None);
    }
    match image::open(cache) {
        Ok(image) => Ok(Some(image)),
        Err(_) => Ok(None),
    }
}

fn save_thumbnail_cache(path: &Path, image: &DynamicImage) -> io::Result<()> {
    let Some(cache) = thumbnail_cache_path(path) else {
        return Ok(());
    };
    let Some(parent) = cache.parent() else {
        return Ok(());
    };
    fs::create_dir_all(parent)?;
    image
        .save_with_format(cache, ImageFormat::Png)
        .map_err(invalid_image)
}

fn run_thumbnailer(path: &Path, output: &Path, size: u32) -> io::Result<()> {
    let mime = mime_for_path(path);
    let directory = Path::new("/usr/share/thumbnailers");
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let text = fs::read_to_string(entry.path())?;
        let Some((mimes, exec)) = thumbnailer_fields(&text) else {
            continue;
        };
        if !mimes.split(';').any(|value| value.trim() == mime) {
            continue;
        }
        if invoke_thumbnailer(exec, path, output, size).is_ok() && output.exists() {
            return Ok(());
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no freedesktop thumbnailer matched the file",
    ))
}

fn thumbnailer_fields(text: &str) -> Option<(&str, &str)> {
    let section = text.split("[Thumbnailer Entry]").nth(1)?;
    let mut mime = None;
    let mut exec = None;
    for line in section.lines().map(str::trim) {
        if let Some(value) = line.strip_prefix("MimeType=") {
            mime = Some(value);
        } else if let Some(value) = line.strip_prefix("Exec=") {
            exec = Some(value);
        }
    }
    Some((mime?, exec?))
}

fn invoke_thumbnailer(exec: &str, path: &Path, output: &Path, size: u32) -> io::Result<()> {
    let words = shlex::split(exec)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid thumbnailer command"))?;
    let Some(program) = words.first() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "empty thumbnailer command",
        ));
    };
    let mut command = Command::new(program);
    let mut has_input = false;
    let mut has_output = false;
    for word in &words[1..] {
        let argument = word
            .replace("%i", path.to_string_lossy().as_ref())
            .replace("%o", output.to_string_lossy().as_ref())
            .replace("%s", &size.to_string())
            .replace("%u", &format!("file://{}", path.to_string_lossy()))
            .replace("%%", "%");
        has_input |= word.contains("%i") || word.contains("%u");
        has_output |= word.contains("%o");
        if !word.contains("%c") && !word.contains("%k") {
            command.arg(argument);
        }
    }
    if !has_input || !has_output {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "thumbnailer must use input and output placeholders",
        ));
    }
    let status = command.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("freedesktop thumbnailer failed"))
    }
}

fn run_pdf_thumbnailer(path: &Path, output: &Path, size: u32) -> io::Result<()> {
    let prefix = output.with_extension("");
    let status = Command::new("pdftoppm")
        .args(["-f", "1", "-l", "1", "-singlefile", "-scale-to"])
        .arg(size.to_string())
        .arg(path)
        .arg(&prefix)
        .status()?;
    if !status.success() {
        return Err(io::Error::other("pdftoppm failed"));
    }
    let generated = prefix.with_extension("png");
    if generated != output {
        fs::rename(generated, output)?;
    }
    Ok(())
}

fn run_video_thumbnailer(path: &Path, output: &Path, size: u32) -> io::Result<()> {
    let status = Command::new("ffmpegthumbnailer")
        .arg("-i")
        .arg(path)
        .arg("-o")
        .arg(output)
        .arg("-s")
        .arg(size.to_string())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("ffmpegthumbnailer failed"))
    }
}

fn run_ffmpeg_image_thumbnailer(path: &Path, output: &Path, size: u32) -> io::Result<()> {
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-vf"])
        .arg(format!(
            "scale={size}:{size}:force_original_aspect_ratio=decrease"
        ))
        .arg(output)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("ffmpeg image thumbnail failed"))
    }
}

fn run_heif_thumbnailer(path: &Path, output: &Path) -> io::Result<()> {
    let status = Command::new("heif-convert")
        .arg(path)
        .arg(output)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("libheif image conversion failed"))
    }
}

fn mime_for_path(path: &Path) -> &'static str {
    if path.is_dir() {
        return "inode/directory";
    }
    match path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "odp" => "application/vnd.oasis.opendocument.presentation",
        "pages" => "application/vnd.apple.pages",
        "numbers" => "application/vnd.apple.numbers",
        "key" => "application/vnd.apple.keynote",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "tif" | "tiff" => "image/tiff",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "avif" => "image/avif",
        "jxl" => "image/jxl",
        "ico" => "image/x-icon",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    }
}

fn load_file_icon(path: &Path) -> Option<DynamicImage> {
    let mime = mime_for_path(path).replace('/', "-");
    let roots = [
        PathBuf::from("/usr/share/icons/hicolor/48x48/mimetypes"),
        PathBuf::from("/usr/share/icons/Adwaita/48x48/legacy"),
        PathBuf::from("/usr/share/pixmaps"),
    ];
    roots
        .iter()
        .flat_map(|root| {
            [
                root.join(format!("{mime}.png")),
                root.join("application-octet-stream.png"),
            ]
        })
        .find_map(|icon| image::open(icon).ok())
}

fn load_folder_icon() -> Option<DynamicImage> {
    [
        "/usr/share/icons/hicolor/48x48/places/folder.png",
        "/usr/share/icons/Adwaita/48x48/places/folder.png",
    ]
    .iter()
    .find_map(|icon| image::open(icon).ok())
}

fn render_svg(bytes: &[u8], limit: u32) -> io::Result<DynamicImage> {
    let options = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(bytes, &options).map_err(invalid_image)?;
    let size = tree.size().to_int_size();
    let scale = (limit as f32 / size.width().max(size.height()) as f32).min(1.0);
    let width = ((size.width() as f32 * scale).ceil() as u32).max(1);
    let height = ((size.height() as f32 * scale).ceil() as u32).max(1);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| io::Error::other("allocating SVG thumbnail failed"))?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    image::load_from_memory(&pixmap.encode_png().map_err(invalid_image)?).map_err(invalid_image)
}

fn contact_sheet(images: &[RgbaImage], size: u32) -> io::Result<Vec<u8>> {
    if images.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "no copied files had a preview",
        ));
    }
    let count = images.len().min(16);
    let columns = (count as f32).sqrt().ceil() as u32;
    let rows = u32::try_from(count).unwrap_or(16).div_ceil(columns);
    let cell = size.max(1);
    let width = columns * cell + (columns + 1) * CELL_GAP;
    let height = rows * cell + (rows + 1) * CELL_GAP;
    let mut sheet = RgbaImage::from_pixel(width, height, Rgba([36, 39, 43, 255]));
    for (index, image) in images.iter().take(count).enumerate() {
        let column = index as u32 % columns;
        let row = index as u32 / columns;
        let x = CELL_GAP + column * (cell + CELL_GAP) + (cell - image.width()) / 2;
        let y = CELL_GAP + row * (cell + CELL_GAP) + (cell - image.height()) / 2;
        image::imageops::overlay(&mut sheet, image, i64::from(x), i64::from(y));
    }
    encode_png(DynamicImage::ImageRgba8(sheet))
}

fn encode_png(image: DynamicImage) -> io::Result<Vec<u8>> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut cursor, ImageFormat::Png)
        .map_err(invalid_image)?;
    Ok(cursor.into_inner())
}

fn invalid_image(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

fn temporary_png_path() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    std::env::temp_dir().join(format!(
        "flycut-thumbnail-{}-{nanos}.png",
        std::process::id()
    ))
}

fn temporary_image_path(mime: &str) -> PathBuf {
    let extension = match mime {
        "image/heic" | "image/heif" => "heic",
        "image/avif" => "avif",
        "image/jxl" => "jxl",
        "image/svg+xml" => "svg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/tiff" => "tiff",
        "image/bmp" => "bmp",
        "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
        _ => "img",
    };
    temporary_png_path().with_extension(extension)
}
