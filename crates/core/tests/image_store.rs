use std::io::Cursor;

use flycut_core::image_store::ImageStore;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

#[test]
fn content_addressed_images_keep_original_and_create_bounded_thumbnail() {
    let directory = std::env::temp_dir().join(format!("flycut-image-store-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let mut encoded = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(RgbaImage::from_pixel(800, 400, Rgba([20, 90, 180, 255])))
        .write_to(&mut encoded, ImageFormat::Png)
        .expect("encode fixture");
    let bytes = encoded.into_inner();
    let store = ImageStore::new(&directory);
    let mut entry = store
        .put(&bytes, "image/png", bytes.len(), 128)
        .expect("store image");
    assert_eq!((entry.width, entry.height), (800, 400));
    assert!(entry.thumbnail_png.len() < bytes.len());
    assert_eq!(store.get(&entry).expect("read original"), bytes);
    let duplicate = store
        .put(&bytes, "image/png", bytes.len(), 128)
        .expect("deduplicate image");
    assert_eq!(entry.hash, duplicate.hash);
    entry.thumbnail_png.clear();
    store.load_thumbnail(&mut entry).expect("restore thumbnail");
    assert_eq!(entry.thumbnail_png, duplicate.thumbnail_png);
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn windows_dib_payload_is_thumbnailed_without_changing_original_bytes() {
    let directory = std::env::temp_dir().join(format!("flycut-dib-store-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let mut dib = Vec::new();
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&8i32.to_le_bytes());
    dib.extend_from_slice(&4i32.to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&24u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&96u32.to_le_bytes());
    dib.extend_from_slice(&[0; 16]);
    dib.extend(std::iter::repeat_n(0x55, 96));
    let store = ImageStore::new(&directory);
    let entry = store
        .put(&dib, "image/bmp", dib.len(), 32)
        .expect("store DIB");
    assert_eq!((entry.width, entry.height), (8, 4));
    assert_eq!(store.get(&entry).expect("read original DIB"), dib);
    let _ = std::fs::remove_dir_all(directory);
}
