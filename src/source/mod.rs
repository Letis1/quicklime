pub mod folder;
pub mod natural_sort;

use std::path::PathBuf;

pub use folder::FolderSource;

/// Lightweight metadata describing an entry inside an `ImageSource`.
#[derive(Debug, Clone)]
pub struct EntryMeta {
    pub display_name: String,
    #[allow(dead_code)]
    pub full_label: String,
    pub byte_size: Option<u64>,
    pub extension: Option<String>,
}

/// Virtual container of ordered, readable image entries (filesystem directory or archive).
pub trait ImageSource: Send + Sync {
    /// Human-readable label for the container (e.g., folder or archive path).
    #[allow(dead_code)]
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
    fn read_bytes(&self, index: usize) -> Result<Vec<u8>, String>;

    /// Returns the filesystem path for disk-backed entries, or `None` for virtual entries.
    #[allow(dead_code)]
    fn entry_path(&self, index: usize) -> Option<PathBuf>;
}

/// Supported image file extensions (lowercase, without leading dot) for directory scanning.
pub const SUPPORTED_IMAGE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "apng", "gif", "webp", "jxl", "bmp", "dib", "tif", "tiff",
    "ico", "cur", "tga", "pcx", "ppm", "pgm", "pbm", "pnm", "qoi", "svg", "svgz", "avif", "heic",
    "heif", "hif", "jxr", "wdp", "wmf", "emf", "exr", "hdr", "dds", "ff", "dng", "cr2", "cr3",
    "nef", "arw", "orf", "raf", "rw2",
];

/// Returns true if `ext` (case-insensitive, without leading dot) is a recognized image extension.
pub fn is_supported_image_extension(ext: &str) -> bool {
    SUPPORTED_IMAGE_EXTENSIONS
        .iter()
        .any(|&candidate| candidate.eq_ignore_ascii_case(ext))
}
