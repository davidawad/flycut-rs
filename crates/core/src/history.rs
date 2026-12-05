//! Clipboard history with deduplication and bounded retention.

use crate::file_store::RepresentationEntry;
use serde::{Deserialize, Serialize};

/// Image metadata stored in history. Image bytes live in the content-addressed image store.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ImageEntry {
    /// SHA-256 digest used as the content address.
    pub hash: String,
    /// Clipboard MIME representation used when captured.
    pub mime: String,
    /// Original image width in pixels.
    pub width: u32,
    /// Original image height in pixels.
    pub height: u32,
    /// Original payload size in bytes.
    pub size_bytes: u64,
    /// Decoded thumbnail PNG, loaded from the image store and never serialized.
    #[serde(skip)]
    pub thumbnail_png: Vec<u8>,
}

/// A copied file represented by its original path and an optional OS preview.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FileEntry {
    /// Original filesystem path, used to restore file paste semantics.
    pub paths: Vec<String>,
    /// Human-readable name of the first file or folder.
    pub name: String,
    /// File kind description, usually a UTI or extension.
    pub kind: String,
    /// Sum of the copied file sizes in bytes.
    pub size_bytes: u64,
    /// Quick Look thumbnail PNG, loaded at runtime and omitted from history JSON.
    #[serde(skip)]
    pub preview_png: Vec<u8>,
}

/// One clipboard item.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Entry {
    /// Clipboard content.
    pub text: String,
    /// Unix time in milliseconds when first captured.
    pub captured_at_ms: u64,
    /// Whether this item is pinned as a favorite.
    pub favorite: bool,
    /// Image metadata; the image payload itself is stored outside history JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageEntry>,
    /// Copied file metadata; original files remain at their paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<FileEntry>,
    /// Opaque original clipboard representations such as HTML or RTF.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub representations: Vec<RepresentationEntry>,
}

/// Ordered clipboard history, newest first.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct History {
    entries: Vec<Entry>,
}

impl History {
    /// Create empty history.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Borrow entries newest first.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Attach a stored original representation to an existing clipboard entry.
    pub fn attach_representation(
        &mut self,
        index: usize,
        representation: RepresentationEntry,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(index) else {
            return false;
        };
        entry
            .representations
            .retain(|stored| stored.mime != representation.mime);
        entry.representations.push(representation);
        true
    }

    /// Is history empty?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Capture clipboard text unless it is empty or marked sensitive by the platform.
    pub fn capture(
        &mut self,
        text: String,
        captured_at_ms: u64,
        limit: usize,
        remove_duplicates: bool,
    ) -> bool {
        if text.is_empty() || limit == 0 {
            return false;
        }
        if remove_duplicates {
            self.entries.retain(|entry| {
                entry.image.is_some() || entry.file.is_some() || entry.text != text
            });
        }
        self.entries.insert(
            0,
            Entry {
                text,
                captured_at_ms,
                favorite: false,
                image: None,
                file: None,
                representations: Vec::new(),
            },
        );
        self.entries.truncate(limit);
        true
    }

    /// Capture an image unless it exceeds configured limits or history capacity is zero.
    pub fn capture_image(
        &mut self,
        image: ImageEntry,
        captured_at_ms: u64,
        limit: usize,
        max_entries: usize,
        remove_duplicates: bool,
    ) -> bool {
        self.capture_image_with_text(
            String::new(),
            image,
            captured_at_ms,
            limit,
            max_entries,
            remove_duplicates,
        )
    }

    /// Capture an image with a display line describing its source and metadata.
    pub fn capture_image_with_text(
        &mut self,
        text: String,
        image: ImageEntry,
        captured_at_ms: u64,
        limit: usize,
        max_entries: usize,
        remove_duplicates: bool,
    ) -> bool {
        if limit == 0 || max_entries == 0 {
            return false;
        }
        if remove_duplicates {
            self.entries
                .retain(|entry| entry.image.as_ref().map(|value| &value.hash) != Some(&image.hash));
        }
        self.entries.insert(
            0,
            Entry {
                text,
                captured_at_ms,
                favorite: false,
                image: Some(image),
                file: None,
                representations: Vec::new(),
            },
        );
        self.entries.truncate(limit);
        let mut image_count = 0;
        self.entries.retain(|entry| {
            if entry.image.is_none() {
                return true;
            }
            image_count += 1;
            image_count <= max_entries
        });
        true
    }

    /// Capture a file copy unless the history capacity or file-entry limit is zero.
    pub fn capture_files(
        &mut self,
        file: FileEntry,
        captured_at_ms: u64,
        limit: usize,
        max_entries: usize,
        remove_duplicates: bool,
    ) -> bool {
        if limit == 0 || max_entries == 0 || file.paths.is_empty() {
            return false;
        }
        if remove_duplicates {
            self.entries
                .retain(|entry| entry.file.as_ref().map(|value| &value.paths) != Some(&file.paths));
        }
        self.entries.insert(
            0,
            Entry {
                text: file.name.clone(),
                captured_at_ms,
                favorite: false,
                image: None,
                file: Some(file),
                representations: Vec::new(),
            },
        );
        self.entries.truncate(limit);
        let mut file_count = 0;
        self.entries.retain(|entry| {
            if entry.file.is_none() {
                return true;
            }
            file_count += 1;
            file_count <= max_entries
        });
        true
    }

    /// Remove and return an entry at a zero-based index.
    pub fn remove(&mut self, index: usize) -> Option<Entry> {
        (index < self.entries.len()).then(|| self.entries.remove(index))
    }

    /// Promote a selected entry to newest position after paste.
    pub fn pasted(&mut self, index: usize, move_to_top: bool) -> Option<&Entry> {
        if index >= self.entries.len() {
            return None;
        }
        if move_to_top && index != 0 {
            let entry = self.entries.remove(index);
            self.entries.insert(0, entry);
        }
        self.entries.first()
    }

    /// Set favorite state for an entry.
    pub fn set_favorite(&mut self, index: usize, favorite: bool) -> bool {
        if let Some(entry) = self.entries.get_mut(index) {
            entry.favorite = favorite;
            true
        } else {
            false
        }
    }
}
