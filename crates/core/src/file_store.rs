//! File clipboard references and optional bounded snapshots.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Policy for retaining a copied file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoragePolicy {
    /// Keep a path reference and read from the original location when pasting.
    Reference,
    /// Snapshot files no larger than this limit; reference larger files.
    SnapshotUpTo(usize),
}

/// Durable metadata for a copied file or folder.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FileEntry {
    /// Original filesystem path used to publish the file URL.
    pub path: PathBuf,
    /// Display name captured with the clipboard event.
    pub name: String,
    /// MIME or platform type offered by the source application, when known.
    pub mime: Option<String>,
    /// Size at capture time; folders have size zero when unavailable.
    pub size_bytes: u64,
    /// Content-addressed snapshot path, omitted when the source path is referenced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<PathBuf>,
}

/// Stores small file snapshots while preserving path references for larger files.
#[derive(Clone, Debug)]
pub struct FileStore {
    root: PathBuf,
}

impl FileStore {
    /// Create a file store rooted at `root`.
    #[must_use]
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_owned(),
        }
    }

    /// Record a file path and optionally snapshot it within the configured byte limit.
    ///
    /// # Errors
    /// Returns an error when the path metadata cannot be read or a required snapshot fails.
    pub fn capture(
        &self,
        path: impl AsRef<Path>,
        mime: Option<String>,
        policy: StoragePolicy,
    ) -> io::Result<FileEntry> {
        let path = path.as_ref().to_owned();
        let metadata = fs::metadata(&path)?;
        let size_bytes = if metadata.is_file() {
            metadata.len()
        } else {
            0
        };
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let snapshot = match policy {
            StoragePolicy::Reference => None,
            StoragePolicy::SnapshotUpTo(limit)
                if metadata.is_file() && size_bytes <= limit as u64 =>
            {
                let bytes = fs::read(&path)?;
                fs::create_dir_all(&self.root)?;
                let digest = format!("{:x}", Sha256::digest(&bytes));
                let stored_path = self.root.join(format!("{digest}.file"));
                if !stored_path.exists() {
                    fs::write(&stored_path, bytes)?;
                }
                Some(stored_path)
            }
            StoragePolicy::SnapshotUpTo(_) => None,
        };
        Ok(FileEntry {
            path,
            name,
            mime,
            size_bytes,
            snapshot,
        })
    }

    /// Read the retained snapshot, falling back to the original path reference.
    ///
    /// # Errors
    /// Returns an error when neither the snapshot nor its source path can be read.
    pub fn read(&self, entry: &FileEntry) -> io::Result<Vec<u8>> {
        match &entry.snapshot {
            Some(path) => fs::read(path),
            None => fs::read(&entry.path),
        }
    }
}

/// Content-addressed original bytes for a non-image clipboard representation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RepresentationEntry {
    /// MIME type that must be re-offered when pasting.
    pub mime: String,
    /// Content-addressed payload path.
    pub path: PathBuf,
    /// Original byte length.
    pub size_bytes: u64,
}

/// Persists original rich-text and other opaque clipboard representations.
#[derive(Clone, Debug)]
pub struct RepresentationStore {
    root: PathBuf,
}

impl RepresentationStore {
    /// Create a representation store rooted at `root`.
    #[must_use]
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_owned(),
        }
    }

    /// Persist original bytes when they are within the per-kind limit.
    ///
    /// # Errors
    /// Returns `InvalidInput` when the payload is empty or over its configured limit.
    /// Returns an error when creating or writing the content-addressed payload fails.
    pub fn put(
        &self,
        mime: &str,
        bytes: &[u8],
        max_bytes: usize,
    ) -> io::Result<RepresentationEntry> {
        if bytes.is_empty() || bytes.len() > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "clipboard representation exceeds configured size",
            ));
        }
        let digest = format!("{:x}", Sha256::digest(bytes));
        fs::create_dir_all(&self.root)?;
        let path = self.root.join(format!("{digest}.payload"));
        if !path.exists() {
            fs::write(&path, bytes)?;
        }
        Ok(RepresentationEntry {
            mime: mime.to_owned(),
            path,
            size_bytes: bytes.len() as u64,
        })
    }

    /// Load original bytes for re-offering under the stored MIME type.
    ///
    /// # Errors
    /// Returns an error when the retained representation cannot be read.
    pub fn get(&self, entry: &RepresentationEntry) -> io::Result<Vec<u8>> {
        fs::read(&entry.path)
    }
}

impl FileEntry {
    /// Return a `text/uri-list` payload suitable for a file-manager pasteboard.
    #[must_use]
    pub fn uri_list(&self) -> String {
        format!("{}\r\n", file_uri(&self.path))
    }
}

fn file_uri(path: &Path) -> String {
    let path = path.to_string_lossy();
    let encoded = path
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' | b':' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect::<String>();
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}
