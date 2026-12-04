pub mod rar_source;
pub mod sevenz_source;
pub mod zip_source;

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use super::{ImageSource, SourceError, is_supported_image_extension};

/// Maximum encoded size allowed for a single extracted archive entry (256 MiB).
pub const MAX_ARCHIVE_ENTRY_BYTES: u64 = 256 * 1024 * 1024;

/// Memory budget for retaining raw bytes decoded from solid 7z/RAR blocks (128 MiB).
pub const SOLID_CACHE_BUDGET_BYTES: usize = 128 * 1024 * 1024;

/// Errors returned while opening an archive container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveOpenError {
    PasswordRequired,
    WrongPassword,
    Other(String),
}

impl fmt::Display for ArchiveOpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PasswordRequired => write!(f, "archive password required"),
            Self::WrongPassword => write!(f, "incorrect archive password"),
            Self::Other(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for ArchiveOpenError {}

impl From<ArchiveOpenError> for SourceError {
    fn from(err: ArchiveOpenError) -> Self {
        match err {
            ArchiveOpenError::PasswordRequired => Self::PasswordRequired,
            ArchiveOpenError::WrongPassword => Self::WrongPassword,
            ArchiveOpenError::Other(msg) => Self::Other(msg),
        }
    }
}

/// Opens a `.zip`/`.cbz`, `.7z`/`.cb7`, or `.rar`/`.cbr` archive as an `ImageSource`.
pub fn open_archive(
    path: &Path,
    password: Option<&str>,
) -> Result<Arc<dyn ImageSource>, ArchiveOpenError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    match ext.as_str() {
        "zip" | "cbz" => Ok(Arc::new(zip_source::ZipSource::open(path, password)?)),
        "7z" | "cb7" => Ok(Arc::new(sevenz_source::SevenZSource::open(path, password)?)),
        "rar" | "cbr" => Ok(Arc::new(rar_source::RarSource::open(path, password)?)),
        _ => Err(ArchiveOpenError::Other(format!(
            "unsupported archive format: {}",
            path.display()
        ))),
    }
}

pub(crate) fn normalize_archive_path(raw: &str) -> String {
    raw.replace('\\', "/")
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect::<Vec<_>>()
        .join("/")
}

pub(crate) fn is_ignored_archive_entry(normalized: &str) -> bool {
    if normalized.is_empty() || normalized.ends_with('/') {
        return true;
    }
    let mut last = "";
    for seg in normalized.split('/') {
        if seg.eq_ignore_ascii_case("__MACOSX") {
            return true;
        }
        last = seg;
    }
    last.starts_with("._")
}

pub(crate) fn entry_file_name(normalized: &str) -> String {
    normalized
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(normalized)
        .to_owned()
}

pub(crate) fn extract_supported_extension(normalized: &str) -> Option<String> {
    let ext = Path::new(normalized).extension()?.to_str()?;
    if is_supported_image_extension(ext) {
        Some(ext.to_ascii_lowercase())
    } else {
        None
    }
}

pub(crate) fn read_bounded<R: Read>(
    reader: R,
    max_bytes: u64,
    size_hint: Option<u64>,
) -> Result<Vec<u8>, SourceError> {
    if let Some(hint) = size_hint
        && hint > max_bytes
    {
        return Err(SourceError::Other(format!(
            "archive entry size ({hint} bytes) exceeds {max_bytes}-byte limit"
        )));
    }

    let initial_cap = size_hint
        .map(|s| s.min(8 * 1024 * 1024) as usize)
        .unwrap_or(0);
    let mut buf = Vec::with_capacity(initial_cap);
    reader
        .take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|err| SourceError::Other(format!("failed reading archive entry: {err}")))?;

    if (buf.len() as u64) > max_bytes {
        return Err(SourceError::Other(format!(
            "archive entry exceeds {max_bytes}-byte limit"
        )));
    }

    Ok(buf)
}

pub(crate) struct SolidByteCache {
    entries: HashMap<usize, Vec<u8>>,
    order: VecDeque<usize>,
    total_bytes: usize,
    max_bytes: usize,
}

impl SolidByteCache {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            total_bytes: 0,
            max_bytes,
        }
    }

    pub(crate) fn get(&mut self, index: usize) -> Option<Vec<u8>> {
        let data = self.entries.get(&index)?.clone();
        if let Some(pos) = self.order.iter().position(|&k| k == index) {
            self.order.remove(pos);
        }
        self.order.push_back(index);
        Some(data)
    }

    pub(crate) fn insert(&mut self, index: usize, data: Vec<u8>) {
        let len = data.len();
        if len > self.max_bytes {
            return;
        }
        if let Some(old) = self.entries.remove(&index) {
            self.total_bytes = self.total_bytes.saturating_sub(old.len());
            if let Some(pos) = self.order.iter().position(|&k| k == index) {
                self.order.remove(pos);
            }
        }
        while self.total_bytes + len > self.max_bytes {
            let Some(victim) = self.order.pop_front() else {
                break;
            };
            if let Some(removed) = self.entries.remove(&victim) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.len());
            }
        }
        self.total_bytes += len;
        self.entries.insert(index, data);
        self.order.push_back(index);
    }
}
