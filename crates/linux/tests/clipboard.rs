use flycut_linux::{
    clipboard::{accepts_text_offer, select_binary_mime, select_image_mime, select_text_mime},
    preview::parse_file_uris,
};

#[test]
fn text_mime_selection_prefers_utf8_plain_text() {
    let mimes = vec![
        "image/png".to_owned(),
        "text/html".to_owned(),
        "text/plain".to_owned(),
        "text/plain;charset=utf-8".to_owned(),
    ];

    assert_eq!(
        select_text_mime(&mimes).as_deref(),
        Some("text/plain;charset=utf-8")
    );
    assert!(accepts_text_offer(&mimes, None));
}

#[test]
fn image_mime_selection_prefers_png_and_honors_allowlist() {
    let mimes = vec![
        "image/tiff".to_owned(),
        "image/png".to_owned(),
        "image/jpeg".to_owned(),
    ];
    assert_eq!(
        select_image_mime(&mimes, "image/jpeg,image/png").as_deref(),
        Some("image/png")
    );
    assert_eq!(select_image_mime(&mimes, "image/webp"), None);
    assert_eq!(
        select_image_mime(&["text/plain".to_owned()], "image/png"),
        None
    );
}

#[test]
fn image_mime_selection_supports_bmp_after_preferred_formats() {
    let mimes = vec!["image/bmp".to_owned()];
    assert_eq!(
        select_image_mime(&mimes, "image/bmp").as_deref(),
        Some("image/bmp")
    );
}

#[test]
fn image_mime_selection_supports_modern_formats_and_svg() {
    let mimes = vec![
        "image/svg+xml".to_owned(),
        "image/avif".to_owned(),
        "image/webp".to_owned(),
    ];
    assert_eq!(
        select_image_mime(&mimes, "image/svg+xml,image/webp"),
        Some("image/webp".to_owned())
    );
    assert_eq!(
        select_image_mime(&mimes, "image/svg+xml"),
        Some("image/svg+xml".to_owned())
    );
}

#[test]
fn file_uri_list_and_gnome_copy_protocol_decode_local_paths() {
    assert_eq!(
        parse_file_uris("copy\nfile:///home/user/one%20file.pdf\n# comment\nfile://localhost/tmp/two.png\nfile://remote/share/file"),
        vec![
            std::path::PathBuf::from("/home/user/one file.pdf"),
            std::path::PathBuf::from("/tmp/two.png"),
        ]
    );
}

#[test]
fn svg_clipboard_payload_renders_to_png_thumbnail() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10" fill="#ff0000"/></svg>"##;
    let png = flycut_linux::preview::preview_image("image/svg+xml", svg, 8).expect("render SVG");
    assert!(
        png.starts_with(b"\x89PNG\r\n\x1a\n"),
        "preview should be PNG"
    );
}

#[test]
fn built_in_raster_decoders_render_gif_webp_and_tiff() {
    let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        8,
        5,
        image::Rgba([190, 80, 30, 255]),
    ));
    for (format, mime) in [
        (image::ImageFormat::Gif, "image/gif"),
        (image::ImageFormat::WebP, "image/webp"),
        (image::ImageFormat::Tiff, "image/tiff"),
    ] {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut bytes, format)
            .expect("encode raster fixture");
        let preview = flycut_linux::preview::preview_image(mime, bytes.get_ref(), 32)
            .expect("decode raster fixture");
        assert!(
            preview.starts_with(b"\x89PNG\r\n\x1a\n"),
            "{mime} preview should be PNG"
        );
    }
}

#[test]
fn copied_file_previews_form_a_cached_contact_sheet() {
    let path = std::env::temp_dir().join(format!("flycut-preview-{}.png", std::process::id()));
    let image = image::RgbaImage::from_pixel(32, 24, image::Rgba([30, 120, 210, 255]));
    image.save(&path).expect("write preview fixture");
    let preview = flycut_linux::preview::preview_files(std::slice::from_ref(&path), 64)
        .expect("build contact sheet");
    assert!(
        preview.starts_with(b"\x89PNG\r\n\x1a\n"),
        "contact sheet should be PNG"
    );
    assert!(flycut_linux::preview::file_metadata(&path).contains("flycut-preview"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn text_mime_selection_supports_legacy_plain_formats_only() {
    assert_eq!(
        select_text_mime(&["UTF8_STRING".to_owned()]).as_deref(),
        Some("UTF8_STRING")
    );
    assert_eq!(select_text_mime(&["text/html".to_owned()]), None);
    assert_eq!(select_text_mime(&["image/png".to_owned()]), None);
}

#[test]
fn opaque_mime_selection_captures_pdf_and_skips_text_and_image_types() {
    let mimes = vec![
        "text/html".to_owned(),
        "image/png".to_owned(),
        "application/pdf".to_owned(),
    ];
    assert_eq!(
        select_binary_mime(&mimes).as_deref(),
        Some("application/pdf")
    );
    assert_eq!(
        select_binary_mime(&["text/plain".to_owned(), "image/jpeg".to_owned()]),
        None
    );
}

#[test]
fn password_manager_secret_hint_rejects_text_offer() {
    assert!(!accepts_text_offer(
        &["text/plain;charset=utf-8".to_owned()],
        Some("secret")
    ));
    assert!(accepts_text_offer(
        &["text/plain;charset=utf-8".to_owned()],
        Some("public")
    ));
}
