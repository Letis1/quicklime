pub mod archive;
pub mod folder;
pub mod memory;
pub mod natural_sort;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

pub use folder::FolderSource;
pub use memory::MemorySource;

/// Stable identifier for an image entry independent of its current list/sort position.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EntryId {
    /// Filesystem entry keyed by exact native path.
    FilePath(PathBuf),
    /// Archive member keyed by stable backend member ordinal/index.
    ArchiveMember(usize),
    /// In-memory source image (such as clipboard paste) keyed by monotonic instance ID.
    Memory(u64),
}

/// Content fingerprint used to invalidate cached decodes when a backing file changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct EntryRevision {
    pub byte_size: u64,
    pub modified: Option<SystemTime>,
}

impl EntryRevision {
    /// Reads the current size and modification time of a file on disk.
    pub fn from_path(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        meta.is_file().then(|| Self {
            byte_size: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

/// Operations supported by an `ImageSource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(dead_code)]
pub struct SourceCapabilities {
    pub can_delete_entry: bool,
    pub can_rename_entry: bool,
    pub can_watch_changes: bool,
    pub can_resort: bool,
}

/// Primary sort criterion for folder entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    #[default]
    Name,
    DateModified,
    Size,
    Type,
}

impl SortKey {
    /// Human-readable label for menus and status notifications.
    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::DateModified => "Date Modified",
            Self::Size => "Size",
            Self::Type => "Type",
        }
    }
}

/// Sort direction for folder entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortDirection {
    #[default]
    Ascending,
    Descending,
}

impl SortDirection {
    /// Full human-readable direction label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Ascending => "Ascending",
            Self::Descending => "Descending",
        }
    }
}

/// Active sort criterion and direction for a folder source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FolderSortOrder {
    pub key: SortKey,
    pub direction: SortDirection,
}

/// Wraps `path` in an `EntryId::FilePath` preserving exact native filename casing and code units
/// so distinct entries in case-sensitive directories never collide.
pub fn normalized_path_id(path: &Path) -> EntryId {
    EntryId::FilePath(path.to_path_buf())
}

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
    Cancelled,
    NotFound(String),
    PermissionDenied(String),
    TooLarge(String),
    Other(String),
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PasswordRequired => write!(f, "archive password required"),
            Self::WrongPassword => write!(f, "incorrect archive password"),
            Self::Cancelled => write!(f, "operation cancelled"),
            Self::NotFound(msg) | Self::PermissionDenied(msg) | Self::TooLarge(msg) => {
                f.write_str(msg)
            }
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

    /// Reads the raw encoded bytes of `index`, aborting early if `cancel` becomes true.
    fn read_bytes_cancellable(
        &self,
        index: usize,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Vec<u8>, SourceError> {
        if cancel.load(Ordering::Acquire) {
            return Err(SourceError::Cancelled);
        }
        self.read_bytes(index)
    }

    /// Returns the filesystem path for disk-backed entries, or `None` for virtual entries.
    fn entry_path(&self, index: usize) -> Option<PathBuf>;

    /// Returns a position-independent identifier for the entry at `index`.
    fn entry_id(&self, index: usize) -> Option<EntryId>;

    /// Returns the content revision (size + modification timestamp) for the entry at `index`.
    fn entry_revision(&self, _index: usize) -> EntryRevision {
        EntryRevision::default()
    }

    /// Resolves `id` back to its current sorted list index inside this source.
    #[allow(dead_code)]
    fn index_of(&self, id: &EntryId) -> Option<usize> {
        (0..self.len()).find(|&i| self.entry_id(i).as_ref() == Some(id))
    }

    /// Reports which file management, watching, and sorting capabilities this source supports.
    #[allow(dead_code)]
    fn capabilities(&self) -> SourceCapabilities {
        SourceCapabilities::default()
    }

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

/// Supported video file extensions (lowercase, without leading dot) for directory and archive scanning.
pub const SUPPORTED_VIDEO_EXTENSIONS: &[&str] = &["mp4", "m4v", "mov", "webm", "mkv", "wmv", "avi"];

/// Returns true if `ext` (case-insensitive, without leading dot) is a recognized image extension.
pub fn is_supported_image_extension(ext: &str) -> bool {
    SUPPORTED_IMAGE_EXTENSIONS
        .iter()
        .any(|&candidate| candidate.eq_ignore_ascii_case(ext))
}

/// Returns true if `ext` (case-insensitive, without leading dot) is a recognized video extension.
pub fn is_supported_video_extension(ext: &str) -> bool {
    SUPPORTED_VIDEO_EXTENSIONS
        .iter()
        .any(|&candidate| candidate.eq_ignore_ascii_case(ext))
}

/// Returns true if `ext` (case-insensitive, without leading dot) is a recognized image or video extension.
pub fn is_supported_media_extension(ext: &str) -> bool {
    is_supported_image_extension(ext) || is_supported_video_extension(ext)
}

/// Returns true if `path` has a supported video extension.
pub fn is_video_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(is_supported_video_extension)
}

/// Maps a video file extension to a short uppercase format label.
pub fn video_format_label(ext: Option<&str>) -> &'static str {
    let Some(ext) = ext else {
        return "VIDEO";
    };
    if ext.eq_ignore_ascii_case("mp4") {
        "MP4"
    } else if ext.eq_ignore_ascii_case("m4v") {
        "M4V"
    } else if ext.eq_ignore_ascii_case("mov") {
        "MOV"
    } else if ext.eq_ignore_ascii_case("webm") {
        "WEBM"
    } else if ext.eq_ignore_ascii_case("mkv") {
        "MKV"
    } else if ext.eq_ignore_ascii_case("wmv") {
        "WMV"
    } else if ext.eq_ignore_ascii_case("avi") {
        "AVI"
    } else {
        "VIDEO"
    }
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
