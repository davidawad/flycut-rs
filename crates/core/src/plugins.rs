//! Opt-in in-process clipboard plugins shipped with Flycut.

use crate::{config::Config, transforms::TransformEntry};
use image::ImageFormat;
use lopdf::{Document, LoadOptions};
use regex::Regex;
use std::{io::Cursor, process::Command};

const MAX_PDF_BYTES: usize = 100 * 1024 * 1024;
// Matches the shared transform input bound for untrusted clipboard payloads.
const MAX_PLUGIN_BYTES: u64 = 100 * 1024 * 1024;

/// A registered built-in plugin that can run during clipboard capture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuiltinPlugin {
    /// Remove open passwords and owner permission restrictions from PDFs.
    PdfUnlock,
    /// Remove image metadata by decoding and re-encoding the image.
    StripImageMetadata,
    /// Resize and/or change a copied image's encoding.
    ImageConvert,
    /// Convert color text or extract a copied image palette.
    ColorConvert,
    /// Remove common URL tracking parameters from copied text.
    UrlClean,
    /// Redact common API keys and token assignments from copied text.
    RedactSecrets,
}

const REGISTRY: &[BuiltinPlugin] = &[
    BuiltinPlugin::StripImageMetadata,
    BuiltinPlugin::ImageConvert,
    BuiltinPlugin::ColorConvert,
    BuiltinPlugin::UrlClean,
    BuiltinPlugin::RedactSecrets,
    BuiltinPlugin::PdfUnlock,
];

/// Run configured built-in pre-copy plugins against an entry.
pub(crate) fn apply_pre_copy(config: &Config, entry: &mut TransformEntry) {
    for plugin in REGISTRY {
        match plugin {
            BuiltinPlugin::StripImageMetadata if config.plugins.strip_image_metadata.enabled => {
                if accepts_kind(
                    &config.plugins.strip_image_metadata.kinds,
                    &entry.kind,
                    "image",
                ) {
                    if let Some(input) = entry_bytes(entry) {
                        if let Some((bytes, mime)) = reencode_image(&input, None, 0) {
                            entry.bytes = Some(bytes);
                            entry.mime = Some(mime);
                        }
                    }
                }
            }
            BuiltinPlugin::ImageConvert if config.plugins.image_convert.enabled => {
                if accepts_kind(&config.plugins.image_convert.kinds, &entry.kind, "image") {
                    if let Some(input) = entry_bytes(entry) {
                        let dimension = config.plugins.image_convert.max_dimension;
                        if let Some((bytes, mime)) = reencode_image(
                            &input,
                            Some(&config.plugins.image_convert.format),
                            dimension,
                        ) {
                            entry.bytes = Some(bytes);
                            entry.mime = Some(mime);
                        }
                    }
                }
            }
            BuiltinPlugin::ColorConvert if config.plugins.color_convert.enabled => {
                if entry.kind == "text"
                    && accepts_kind(&config.plugins.color_convert.kinds, &entry.kind, "text")
                {
                    if let Some(text) = entry.text.as_deref() {
                        if let Some(converted) =
                            convert_color_text(text, &config.plugins.color_convert.format)
                        {
                            entry.text = Some(converted);
                        }
                    }
                } else if entry.kind == "image"
                    && accepts_kind(&config.plugins.color_convert.kinds, &entry.kind, "image")
                    && config.plugins.color_convert.format == "palette"
                {
                    if let Some(input) = entry_bytes(entry) {
                        if let Some(palette) = image_palette(&input) {
                            entry.kind = "text".into();
                            entry.mime = Some("text/plain".into());
                            entry.text = Some(palette);
                            entry.bytes = None;
                            entry.path = None;
                        }
                    }
                }
            }
            BuiltinPlugin::UrlClean if config.plugins.url_clean.enabled => {
                if accepts_kind(&config.plugins.url_clean.kinds, &entry.kind, "text") {
                    if let Some(text) = entry.text.as_deref() {
                        if let Some(cleaned) =
                            crate::transforms::apply_named(config, "url_clean", text, None, None)
                        {
                            entry.text = Some(cleaned);
                        }
                    }
                }
            }
            BuiltinPlugin::RedactSecrets if config.plugins.redact_secrets.enabled => {
                if accepts_kind(&config.plugins.redact_secrets.kinds, &entry.kind, "text") {
                    if let Some(text) = entry.text.as_deref() {
                        entry.text = Some(redact_secrets(text));
                    }
                }
            }
            BuiltinPlugin::PdfUnlock
                if config.plugins.pdf_unlock.enabled
                    && entry.kind == "pdf"
                    && entry.mime.as_deref() == Some("application/pdf") =>
            {
                if let Some(input) = entry_bytes(entry) {
                    if let Some(bytes) = unlock_pdf(&input, &config.plugins.pdf_unlock) {
                        entry.bytes = Some(bytes);
                    }
                }
            }
            _ => {}
        }
    }
}

fn accepts_kind(configured: &[String], actual: &str, native: &str) -> bool {
    configured.iter().any(|kind| kind == actual) || configured.is_empty() && actual == native
}

fn entry_bytes(entry: &TransformEntry) -> Option<Vec<u8>> {
    if let Some(bytes) = entry.bytes.as_ref() {
        return u64::try_from(bytes.len())
            .is_ok_and(|size| size <= MAX_PLUGIN_BYTES)
            .then(|| bytes.clone());
    }
    let path = entry.path.as_deref()?;
    if std::fs::metadata(path).ok()?.len() > MAX_PLUGIN_BYTES {
        return None;
    }
    std::fs::read(path).ok()
}

fn reencode_image(
    input: &[u8],
    requested_format: Option<&str>,
    max_dimension: u32,
) -> Option<(Vec<u8>, String)> {
    let image = image::load_from_memory(input).ok()?;
    let format = requested_format
        .and_then(ImageFormat::from_extension)
        .or_else(|| image::guess_format(input).ok())?;
    let image = if max_dimension > 0 {
        image.thumbnail(max_dimension, max_dimension)
    } else {
        image
    };
    let mut output = Cursor::new(Vec::new());
    image.write_to(&mut output, format).ok()?;
    Some((output.into_inner(), format.to_mime_type().to_owned()))
}

fn image_palette(input: &[u8]) -> Option<String> {
    let image = image::load_from_memory(input)
        .ok()?
        .thumbnail(64, 64)
        .to_rgb8();
    let mut colors = std::collections::BTreeSet::new();
    for pixel in image.pixels() {
        colors.insert((pixel[0], pixel[1], pixel[2]));
        if colors.len() == 8 {
            break;
        }
    }
    (!colors.is_empty()).then(|| {
        colors
            .into_iter()
            .map(|(r, g, b)| format!("#{r:02X}{g:02X}{b:02X}"))
            .collect::<Vec<_>>()
            .join("\n")
    })
}

fn redact_secrets(text: &str) -> String {
    let patterns = [
        r"\bAKIA[0-9A-Z]{16}\b",
        r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|sk-[A-Za-z0-9]{20,})\b",
        r#"(?i)\b(api[_-]?key|access[_-]?token|secret|password)\s*[:=]\s*[\"']?[^\s\"']{8,}"#,
    ];
    let mut redacted = text.to_owned();
    for pattern in patterns {
        if let Ok(regex) = Regex::new(pattern) {
            redacted = regex.replace_all(&redacted, "[REDACTED]").into_owned();
        }
    }
    redacted
}

fn convert_color_text(text: &str, format: &str) -> Option<String> {
    let regex =
        Regex::new(r"(?i)#?([0-9a-f]{6})|rgb\(\s*(\d{1,3})\s*,\s*(\d{1,3})\s*,\s*(\d{1,3})\s*\)")
            .ok()?;
    let mut found = false;
    let mut converted = regex
        .replace_all(text, |captures: &regex::Captures<'_>| {
            let rgb = if let Some(hex) = captures.get(1) {
                let value = u32::from_str_radix(hex.as_str(), 16).unwrap_or_default();
                ((value >> 16) as u8, (value >> 8) as u8, value as u8)
            } else {
                let parse = |index| {
                    captures
                        .get(index)
                        .and_then(|value| value.as_str().parse::<u16>().ok())
                        .unwrap_or_default()
                        .min(255) as u8
                };
                (parse(2), parse(3), parse(4))
            };
            found = true;
            format_rgb(rgb, format)
        })
        .into_owned();
    let hsl = Regex::new(r"(?i)hsl\(\s*(-?[0-9.]+)(?:deg)?\s+([0-9.]+)%\s+([0-9.]+)%\s*\)").ok()?;
    converted = hsl
        .replace_all(&converted, |captures: &regex::Captures<'_>| {
            let value = |index| {
                captures
                    .get(index)
                    .and_then(|part| part.as_str().parse::<f64>().ok())
                    .unwrap_or_default()
            };
            found = true;
            format_rgb(hsl_to_rgb(value(1), value(2), value(3)), format)
        })
        .into_owned();
    let oklch =
        Regex::new(r"(?i)oklch\(\s*([0-9.]+)%?\s+([0-9.]+)\s+(-?[0-9.]+)(?:deg)?\s*\)").ok()?;
    converted = oklch
        .replace_all(&converted, |captures: &regex::Captures<'_>| {
            let value = |index| {
                captures
                    .get(index)
                    .and_then(|part| part.as_str().parse::<f64>().ok())
                    .unwrap_or_default()
            };
            let lightness = value(1)
                / if captures
                    .get(0)
                    .is_some_and(|whole| whole.as_str().contains('%'))
                {
                    100.0
                } else {
                    1.0
                };
            found = true;
            format_rgb(oklch_to_rgb(lightness, value(2), value(3)), format)
        })
        .into_owned();
    found.then_some(converted)
}

fn hsl_to_rgb(hue: f64, saturation: f64, lightness: f64) -> (u8, u8, u8) {
    let hue = hue.rem_euclid(360.0);
    let saturation = (saturation / 100.0).clamp(0.0, 1.0);
    let lightness = (lightness / 100.0).clamp(0.0, 1.0);
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let x = chroma * (1.0 - ((hue / 60.0) % 2.0 - 1.0).abs());
    let (r, g, b) = match hue {
        h if h < 60.0 => (chroma, x, 0.0),
        h if h < 120.0 => (x, chroma, 0.0),
        h if h < 180.0 => (0.0, chroma, x),
        h if h < 240.0 => (0.0, x, chroma),
        h if h < 300.0 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = lightness - chroma / 2.0;
    (to_srgb(r + m), to_srgb(g + m), to_srgb(b + m))
}

fn oklch_to_rgb(lightness: f64, chroma: f64, hue: f64) -> (u8, u8, u8) {
    let (a, b) = (
        chroma * hue.to_radians().cos(),
        chroma * hue.to_radians().sin(),
    );
    let l = (lightness + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m = (lightness - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s = (lightness - 0.0894841775 * a - 1.2914855480 * b).powi(3);
    let r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
    let g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
    let blue = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s;
    (to_srgb(r), to_srgb(g), to_srgb(blue))
}

fn to_srgb(linear: f64) -> u8 {
    let linear = linear.clamp(0.0, 1.0);
    let value = if linear <= 0.0031308 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    (value * 255.0).round() as u8
}

fn format_rgb((red, green, blue): (u8, u8, u8), format: &str) -> String {
    match format {
        "rgb" => format!("rgb({red}, {green}, {blue})"),
        "hsl" => {
            let r = f64::from(red) / 255.0;
            let g = f64::from(green) / 255.0;
            let b = f64::from(blue) / 255.0;
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            let delta = max - min;
            let lightness = (max + min) / 2.0;
            let saturation = if delta == 0.0 {
                0.0
            } else {
                delta / (1.0 - (2.0 * lightness - 1.0).abs())
            };
            let hue = if delta == 0.0 {
                0.0
            } else if max == r {
                60.0 * (((g - b) / delta) % 6.0)
            } else if max == g {
                60.0 * ((b - r) / delta + 2.0)
            } else {
                60.0 * ((r - g) / delta + 4.0)
            };
            format!(
                "hsl({:.0} {:.0}% {:.0}%)",
                hue.rem_euclid(360.0),
                saturation * 100.0,
                lightness * 100.0
            )
        }
        "oklch" => {
            let linear = |value: u8| {
                let value = f64::from(value) / 255.0;
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            let (r, g, b) = (linear(red), linear(green), linear(blue));
            let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
            let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
            let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
            let lightness = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
            let a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
            let bb = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;
            let chroma = a.hypot(bb);
            let hue = bb.atan2(a).to_degrees().rem_euclid(360.0);
            format!("oklch({:.3} {:.3} {:.1})", lightness, chroma, hue)
        }
        _ => format!("#{red:02X}{green:02X}{blue:02X}"),
    }
}

fn unlock_pdf(input: &[u8], config: &crate::config::PdfUnlockConfig) -> Option<Vec<u8>> {
    if input.len() > MAX_PDF_BYTES || !input.starts_with(b"%PDF-") {
        return None;
    }

    // An empty user password is common for PDFs protected only by owner permissions.
    let mut passwords = vec![String::new()];
    passwords.extend(config.passwords.iter().cloned());
    try_pdf_passwords(input, &passwords).or_else(|| {
        let command_passwords = command_passwords(&config.password_command);
        try_pdf_passwords(input, &command_passwords)
    })
}

fn try_pdf_passwords(input: &[u8], passwords: &[String]) -> Option<Vec<u8>> {
    for password in passwords {
        let options = LoadOptions::with_password(password);
        let Ok(mut document) = Document::load_mem_with_options(input, options) else {
            continue;
        };
        if document.is_encrypted() {
            continue;
        }
        let mut output = Vec::with_capacity(input.len());
        if document.save_to(&mut output).is_ok() && !output.is_empty() {
            return Some(output);
        }
    }
    None
}

fn command_passwords(command: &[String]) -> Vec<String> {
    let Some((executable, args)) = command.split_first() else {
        return Vec::new();
    };
    let Ok(output) = Command::new(executable).args(args).output() else {
        return Vec::new();
    };
    if !output.status.success() || output.stdout.len() > 64 * 1024 {
        return Vec::new();
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|password| !password.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, EncryptionState, EncryptionVersion, Object, Stream};

    fn encrypted_fixture(owner_password: &str, user_password: &str) -> Vec<u8> {
        let mut document = Document::new();
        document.version = "1.5".into();
        document.trailer.set(
            "ID",
            Object::Array(vec![
                Object::string_literal(b"0123456789abcdef"),
                Object::string_literal(b"fedcba9876543210"),
            ]),
        );
        let pages_id = document.new_object_id();
        let page_id = document.new_object_id();
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf (test) Tj ET".to_vec(),
        ));
        let font_id = document.add_object(
            dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" },
        );
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![Object::Reference(page_id)], "Count" => 1
            }),
        );
        document.objects.insert(page_id, Object::Dictionary(dictionary! {
            "Type" => "Page", "Parent" => Object::Reference(pages_id), "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Contents" => Object::Reference(content_id), "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font_id) } }
        }));
        let catalog_id = document.add_object(
            dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) },
        );
        document.trailer.set("Root", catalog_id);
        let state = EncryptionState::try_from(EncryptionVersion::V2 {
            document: &document,
            owner_password,
            user_password,
            key_length: 128,
            permissions: lopdf::Permissions::all(),
        })
        .expect("fixture encryption parameters are valid");
        document.encrypt(&state).expect("fixture PDF encrypts");
        let mut bytes = Vec::new();
        document
            .save_to(&mut bytes)
            .expect("fixture PDF serializes");
        bytes
    }

    #[test]
    fn owner_only_permissions_are_removed_and_pdf_is_rewritten() {
        let input = encrypted_fixture("owner", "");
        let output = unlock_pdf(&input, &crate::config::PdfUnlockConfig::default())
            .expect("owner-protected PDF with empty open password unlocks");
        assert!(output.starts_with(b"%PDF-"), "output remains a PDF");
        let document = Document::load_mem(&output).expect("output PDF parses");
        assert!(
            !document.is_encrypted(),
            "output has no encryption dictionary"
        );
    }

    #[test]
    fn configured_user_password_unlocks_and_wrong_password_keeps_input() {
        let input = encrypted_fixture("owner", "open-me");
        let wrong = crate::config::PdfUnlockConfig {
            passwords: vec!["wrong".into()],
            ..Default::default()
        };
        assert!(
            unlock_pdf(&input, &wrong).is_none(),
            "wrong passwords leave source unchanged"
        );
        let right = crate::config::PdfUnlockConfig {
            passwords: vec!["open-me".into()],
            ..Default::default()
        };
        let output = unlock_pdf(&input, &right).expect("configured user password unlocks PDF");
        let document = Document::load_mem(&output).expect("output PDF parses");
        assert!(
            !document.is_encrypted(),
            "output has no encryption dictionary"
        );
    }

    #[test]
    fn registry_is_opt_in_and_only_runs_for_pdf_pre_copy_entries() {
        let input = encrypted_fixture("owner", "");
        let mut entry = TransformEntry {
            kind: "pdf".into(),
            mime: Some("application/pdf".into()),
            bytes: Some(input.clone()),
            ..Default::default()
        };
        apply_pre_copy(&Config::default(), &mut entry);
        assert_eq!(
            entry.bytes.as_deref(),
            Some(input.as_slice()),
            "disabled plugin preserves bytes"
        );
        let config = Config {
            plugins: crate::config::PluginsConfig {
                pdf_unlock: crate::config::PdfUnlockConfig {
                    enabled: true,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let outcome = crate::transforms::apply_entry_hooks(
            &config,
            crate::hooks::HookEvent::PreCopy,
            entry,
            None,
            None,
        );
        assert!(
            matches!(outcome, crate::transforms::TransformOutcome::Keep(_)),
            "built-in plugin keeps successfully unlocked PDF"
        );
        let crate::transforms::TransformOutcome::Keep(entry) = outcome else {
            return;
        };
        assert!(
            !Document::load_mem(entry.bytes.as_deref().expect("PDF bytes retained"))
                .expect("rewritten PDF parses")
                .is_encrypted(),
            "enabled pre-copy plugin unlocks PDFs"
        );
        let root = std::env::temp_dir().join(format!("flycut-pdf-unlock-{}", std::process::id()));
        let store = crate::file_store::RepresentationStore::new(&root);
        let stored = store
            .put(
                "application/pdf",
                entry.bytes.as_deref().expect("unlocked PDF bytes retained"),
                usize::MAX,
            )
            .expect("unlocked PDF representation stores");
        let persisted = store.get(&stored).expect("stored PDF representation loads");
        assert!(
            !Document::load_mem(&persisted)
                .expect("stored unlocked PDF parses")
                .is_encrypted(),
            "the representation store contains the unlocked PDF"
        );
        let _ = std::fs::remove_dir_all(root);

        let original = encrypted_fixture("owner", "");
        let paste = crate::transforms::apply_entry_hooks(
            &config,
            crate::hooks::HookEvent::PrePaste,
            TransformEntry {
                kind: "pdf".into(),
                mime: Some("application/pdf".into()),
                bytes: Some(original.clone()),
                ..Default::default()
            },
            None,
            None,
        );
        assert!(
            matches!(paste, crate::transforms::TransformOutcome::Keep(_)),
            "pre-paste remains unchanged"
        );
        let crate::transforms::TransformOutcome::Keep(paste) = paste else {
            return;
        };
        assert_eq!(
            paste.bytes,
            Some(original),
            "PDF plugin only runs at pre-copy"
        );
    }

    #[test]
    fn password_command_supplies_candidates_without_logging_them() {
        let input = encrypted_fixture("owner", "from-command");
        let config = crate::config::PdfUnlockConfig {
            password_command: vec![
                "sh".into(),
                "-c".into(),
                "printf 'wrong\\nfrom-command\\n'".into(),
            ],
            ..Default::default()
        };
        assert!(
            unlock_pdf(&input, &config).is_some(),
            "candidate command unlocks matching PDF"
        );
    }

    #[test]
    fn image_plugins_strip_metadata_convert_dimensions_and_extract_palette() {
        let image = image::DynamicImage::new_rgb8(48, 24);
        let mut input = Cursor::new(Vec::new());
        image
            .write_to(&mut input, ImageFormat::Png)
            .expect("test image encodes");
        let mut entry = TransformEntry {
            kind: "image".into(),
            mime: Some("image/png".into()),
            bytes: Some(input.into_inner()),
            ..Default::default()
        };
        let config = Config {
            plugins: crate::config::PluginsConfig {
                strip_image_metadata: crate::config::KindPluginConfig {
                    enabled: true,
                    kinds: vec!["image".into()],
                },
                image_convert: crate::config::ImageConvertConfig {
                    enabled: true,
                    kinds: vec!["image".into()],
                    format: "jpeg".into(),
                    max_dimension: 12,
                },
                ..Default::default()
            },
            ..Default::default()
        };
        apply_pre_copy(&config, &mut entry);
        assert_eq!(
            entry.mime.as_deref(),
            Some("image/jpeg"),
            "image conversion updates MIME"
        );
        let converted =
            image::load_from_memory(entry.bytes.as_deref().expect("converted image bytes"))
                .expect("converted image decodes");
        assert!(
            converted.width() <= 12 && converted.height() <= 12,
            "image fits maximum dimension"
        );

        let palette_config = Config {
            plugins: crate::config::PluginsConfig {
                color_convert: crate::config::ColorConvertConfig {
                    enabled: true,
                    kinds: vec!["image".into()],
                    format: "palette".into(),
                },
                ..Default::default()
            },
            ..Default::default()
        };
        apply_pre_copy(&palette_config, &mut entry);
        assert_eq!(entry.kind, "text", "palette changes the entry to text");
        assert_eq!(
            entry.mime.as_deref(),
            Some("text/plain"),
            "palette has text MIME"
        );
    }

    #[test]
    fn text_plugins_clean_urls_convert_colors_and_redact_secrets() {
        let converted = convert_color_text("hsl(0 100% 50%) oklch(0.628 0.258 29.2)", "hex")
            .expect("HSL and OKLCH colors are recognized");
        assert!(converted.contains("#FF0000"), "HSL primary converts to hex");
        assert!(
            converted.matches('#').count() == 2,
            "OKLCH input also converts"
        );
        let config = Config {
            plugins: crate::config::PluginsConfig {
                color_convert: crate::config::ColorConvertConfig {
                    enabled: true,
                    kinds: vec!["text".into()],
                    format: "rgb".into(),
                },
                url_clean: crate::config::KindPluginConfig {
                    enabled: true,
                    kinds: vec!["text".into()],
                },
                redact_secrets: crate::config::KindPluginConfig {
                    enabled: true,
                    kinds: vec!["text".into()],
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let mut entry = TransformEntry {
            kind: "text".into(),
            mime: Some("text/plain".into()),
            text: Some(
                "#ff0000 https://example.com/?utm_source=ads&ok=yes AKIA1234567890ABCDEF".into(),
            ),
            ..Default::default()
        };
        apply_pre_copy(&config, &mut entry);
        let text = entry.text.expect("text remains available");
        assert!(
            text.contains("rgb(255, 0, 0)"),
            "color notation is converted"
        );
        assert!(text.contains("?ok=yes"), "tracking parameter is removed");
        assert!(!text.contains("AKIA"), "AWS key is redacted");
    }
}
