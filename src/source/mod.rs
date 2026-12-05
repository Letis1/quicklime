pub mod archive;
pub mod folder;
pub mod memory;
pub mod natural_sort;

use std::fmt;
use std::path::{Path, PathBuf};

pub use folder::FolderSource;
pub use memory::MemorySource;

/// Lightweight metadata describing an entry inside an `ImageSource`.
#[derive(Debug, Clone)]
pub struct EntryMeta {
    pub display_name: String,
    pub full_label: String,
    pub byte_size: Option<u64>,
    pub extension: Option<String>,
}

/// Summary row for listing source contents in the inspector drawer.
#[derive(Debug, Clone)]
pub struct EntrySummary {
    pub display_path: String,
    pub byte_size: Option<u64>,
}

/// Errors produced when reading an entry from an `ImageSource`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    PasswordRequired,
    WrongPassword,
    Other(String),
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PasswordRequired => write!(f, "archive password required"),
            Self::WrongPassword => write!(f, "incorrect archive password"),
            Self::Other(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for SourceError {}

/// Virtual container of ordered, readable image entries (filesystem directory or archive).
pub trait ImageSource: Send + Sync {
    /// Human-readable label for the container (e.g., folder or archive path).
    fn source_label(&self) -> &str;

    /// Total number of entries in this source.
    fn len(&self) -> usize;

    /// Returns true if the source has no entries.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns metadata for the entry at `index`.
    fn entry_meta(&self, index: usize) -> Option<EntryMeta>;

    /// Reads the raw encoded bytes of the entry at `index`.
    fn read_bytes(&self, index: usize) -> Result<Vec<u8>, SourceError>;

    /// Returns the filesystem path for disk-backed entries, or `None` for virtual entries.
    fn entry_path(&self, index: usize) -> Option<PathBuf>;

    /// Returns the archive container format label (e.g. `"ZIP"`, `"7Z"`, `"RAR"`), or `None` for folders.
    fn archive_format(&self) -> Option<&'static str> {
        None
    }

    /// Returns true when entries may share a solid sequential compression stream (7z/RAR),
    /// where wraparound prefetching from the first entry to the last should be suppressed.
    fn is_sequential_archive(&self) -> bool {
        false
    }

    /// Returns lightweight entry summaries for the Files inspector drawer.
    fn entry_summaries(&self) -> Vec<EntrySummary> {
        Vec::new()
    }

    /// Optional non-fatal warning noticed when opening this source (e.g. duplicate ZIP entries).
    fn open_warning(&self) -> Option<String> {
        None
    }

    /// Unlocks a specific encrypted entry with a per-entry password when supported by the backend.
    fn unlock_entry(&self, _index: usize, _password: &str) -> Result<(), SourceError> {
        Err(SourceError::Other(
            "per-entry unlock not supported".to_owned(),
        ))
    }
}

/// Supported image file extensions (lowercase, without leading dot) for directory scanning.
pub const SUPPORTED_IMAGE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "apng", "gif", "webp", "jxl", "bmp", "dib", "tif", "tiff",
    "ico", "cur", "tga", "pcx", "ppm", "pgm", "pbm", "pnm", "qoi", "svg", "svgz", "avif", "heic",
    "heif", "hif", "jxr", "wdp", "wmf", "emf", "exr", "hdr", "dds", "ff", "dng", "cr2", "cr3",
    "nef", "arw", "orf", "raf", "rw2",
];

/// Supported archive and comic book container extensions (lowercase, without leading dot).
pub const SUPPORTED_ARCHIVE_EXTENSIONS: &[&str] = &["zip", "cbz", "7z", "cb7", "rar", "cbr"];

/// Returns true if `ext` (case-insensitive, without leading dot) is a recognized image extension.
pub fn is_supported_image_extension(ext: &str) -> bool {
    SUPPORTED_IMAGE_EXTENSIONS
        .iter()
        .any(|&candidate| candidate.eq_ignore_ascii_case(ext))
}

/// Returns true if `ext` (case-insensitive, without leading dot) is a supported archive extension.
pub fn is_supported_archive_extension(ext: &str) -> bool {
    SUPPORTED_ARCHIVE_EXTENSIONS
        .iter()
        .any(|&candidate| candidate.eq_ignore_ascii_case(ext))
}

/// Returns true if `path` has a supported archive extension.
pub fn is_archive_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(is_supported_archive_extension)
}
