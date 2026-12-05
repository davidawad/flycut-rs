//! Content-addressed clipboard image storage and bounded thumbnail decoding.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use image::ImageFormat;
use sha2::{Digest, Sha256};

use crate::history::ImageEntry;

/// Persistent store for original image payloads and rendered thumbnail PNGs.
#[derive(Clone, Debug)]
pub struct ImageStore {
    root: PathBuf,
}

impl ImageStore {
    /// Create a store rooted at `root`.
    #[must_use]
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_owned(),
        }
    }

    /// Decode, downscale, and persist an image and its thumbnail.
    ///
    /// The original payload is retained byte-for-byte. The thumbnail is always PNG.
    pub fn put(
        &self,
        bytes: &[u8],
        mime: &str,
        max_bytes: usize,
        thumbnail_px: u32,
    ) -> io::Result<ImageEntry> {
        if bytes.is_empty() || bytes.len() > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "image payload exceeds configured size",
            ));
        }
        let format = format_for_mime(mime).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "unsupported image MIME type")
        })?;
        let bmp_bytes = (mime
            .split(';')
            .next()
            .unwrap_or(mime)
            .trim()
            .eq_ignore_ascii_case("image/bmp")
            && !bytes.starts_with(b"BM"))
        .then(|| dib_as_bmp(bytes))
        .transpose()?;
        let encoded = bmp_bytes.as_deref().unwrap_or(bytes);
        let decoded = image::load_from_memory_with_format(encoded, format).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("decoding clipboard image: {error}"),
            )
        })?;
        let (width, height) = (decoded.width(), decoded.height());
        if width == 0 || height == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "image has empty dimensions",
            ));
        }
        let limit = thumbnail_px.max(1);
        let thumbnail = decoded.thumbnail(limit, limit);
        let mut thumbnail_png = std::io::Cursor::new(Vec::new());
        thumbnail
            .write_to(&mut thumbnail_png, ImageFormat::Png)
            .map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("encoding image thumbnail: {error}"),
                )
            })?;
        let digest = format!("{:x}", Sha256::digest(bytes));
        fs::create_dir_all(&self.root)?;
        let original_path = self.original_path(&digest);
        let thumbnail_path = self.thumbnail_path(&digest);
        if !original_path.exists() {
            fs::write(original_path, bytes)?;
        }
        if !thumbnail_path.exists() {
            fs::write(thumbnail_path, thumbnail_png.get_ref())?;
        }
        Ok(ImageEntry {
            hash: digest,
            mime: mime.to_owned(),
            width,
            height,
            size_bytes: bytes.len() as u64,
            thumbnail_png: thumbnail_png.into_inner(),
        })
    }

    /// Read the original bytes for pasting, verifying the content address.
    pub fn get(&self, image: &ImageEntry) -> io::Result<Vec<u8>> {
        let bytes = fs::read(self.original_path(&image.hash))?;
        let digest = format!("{:x}", Sha256::digest(&bytes));
        if digest != image.hash {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "stored image hash mismatch",
            ));
        }
        Ok(bytes)
    }

    /// Restore the non-serialized thumbnail bytes for a history entry.
    pub fn load_thumbnail(&self, image: &mut ImageEntry) -> io::Result<()> {
        image.thumbnail_png = fs::read(self.thumbnail_path(&image.hash))?;
        Ok(())
    }

    fn original_path(&self, hash: &str) -> PathBuf {
        self.root.join(format!("{hash}.image"))
    }
    fn thumbnail_path(&self, hash: &str) -> PathBuf {
        self.root.join(format!("{hash}.thumb.png"))
    }
}

/// MIME support for clipboard formats that carry encoded raster images.
#[must_use]
pub fn format_for_mime(mime: &str) -> Option<ImageFormat> {
    match mime.split(';').next()?.trim().to_ascii_lowercase().as_str() {
        "image/png" => Some(ImageFormat::Png),
        "image/jpeg" | "image/jpg" => Some(ImageFormat::Jpeg),
        "image/tiff" => Some(ImageFormat::Tiff),
        "image/bmp" => Some(ImageFormat::Bmp),
        _ => None,
    }
}

fn dib_as_bmp(dib: &[u8]) -> io::Result<Vec<u8>> {
    if dib.len() < 40 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "truncated Windows DIB header",
        ));
    }
    let header_size = u32::from_le_bytes(dib[0..4].try_into().expect("four byte header")) as usize;
    if header_size < 40 || header_size > dib.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported Windows DIB header",
        ));
    }
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().expect("two byte bit count"));
    let compression = u32::from_le_bytes(dib[16..20].try_into().expect("four byte compression"));
    let colors_used = u32::from_le_bytes(dib[32..36].try_into().expect("four byte color count"));
    let palette_count = if colors_used != 0 {
        colors_used as usize
    } else if bit_count <= 8 {
        1usize << bit_count
    } else {
        0
    };
    let masks = if header_size == 40 && compression == 3 {
        12
    } else {
        0
    };
    let pixel_offset = 14usize
        .checked_add(header_size)
        .and_then(|value| value.checked_add(masks))
        .and_then(|value| value.checked_add(palette_count.checked_mul(4)?))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "DIB dimensions overflow"))?;
    if pixel_offset < 14 || pixel_offset - 14 > dib.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "truncated Windows DIB pixels",
        ));
    }
    let file_size = 14usize
        .checked_add(dib.len())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "DIB size overflow"))?;
    let mut bmp = Vec::with_capacity(file_size);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(
        &(u32::try_from(file_size).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "DIB exceeds BMP size limit")
        })?)
        .to_le_bytes(),
    );
    bmp.extend_from_slice(&[0; 4]);
    bmp.extend_from_slice(
        &(u32::try_from(pixel_offset)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "DIB offset overflow"))?)
        .to_le_bytes(),
    );
    bmp.extend_from_slice(dib);
    Ok(bmp)
}
