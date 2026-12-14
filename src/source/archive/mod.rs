pub mod rar_source;
pub mod sevenz_source;
pub mod zip_source;

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::SystemTime;

use super::{ImageSource, SourceError, is_supported_media_extension};

/// Snapshot of an open archive's size and mtime used to detect external replacement before reopen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArchiveFileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl ArchiveFileStamp {
    pub(crate) fn capture(path: &Path) -> Result<Self, ArchiveOpenError> {
        let meta = std::fs::metadata(path).map_err(|err| {
            ArchiveOpenError::Other(format!("failed to open {}: {err}", path.display()))
        })?;
        Ok(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }

    pub(crate) fn verify(&self, path: &Path) -> Result<(), SourceError> {
        let meta = std::fs::metadata(path).map_err(|err| {
            SourceError::Other(format!("failed to read {}: {err}", path.display()))
        })?;
        let current = Self {
            len: meta.len(),
            modified: meta.modified().ok(),
        };
        if &current != self {
            return Err(SourceError::Other(format!(
                "archive '{}' changed on disk after opening; reopen to refresh",
                path.display()
            )));
        }
        Ok(())
    }
}

/// Maximum encoded size allowed for a single extracted archive entry (2 GiB).
pub const MAX_ARCHIVE_ENTRY_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// RAM budget for retaining raw bytes decoded from solid 7z/RAR blocks (128 MiB).
pub const SOLID_CACHE_BUDGET_BYTES: usize = 128 * 1024 * 1024;

/// Temp disk spill budget for overflowing solid-block entries (2 GiB).
pub const SOLID_DISK_SPILL_BUDGET_BYTES: u64 = 2 * 1024 * 1024 * 1024;

static NEXT_SPILL_DIR_ID: AtomicU64 = AtomicU64::new(1);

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
    if is_supported_media_extension(ext) {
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

pub(crate) fn read_bounded_cancellable<R: Read>(
    mut reader: R,
    max_bytes: u64,
    size_hint: Option<u64>,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, SourceError> {
    if cancel.load(Ordering::Acquire) {
        return Err(SourceError::Cancelled);
    }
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
    let mut chunk = [0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(SourceError::Cancelled);
        }
        let n = reader
            .read(&mut chunk)
            .map_err(|err| SourceError::Other(format!("failed reading archive entry: {err}")))?;
        if n == 0 {
            break;
        }
        if (buf.len() as u64).saturating_add(n as u64) > max_bytes {
            return Err(SourceError::Other(format!(
                "archive entry exceeds {max_bytes}-byte limit"
            )));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Ok(buf)
}

/// Two-tier LRU store for solid archive entries: bounded RAM with automatic spill to a temp directory.
pub(crate) struct SolidSpillStore {
    ram_entries: HashMap<usize, Vec<u8>>,
    ram_order: VecDeque<usize>,
    ram_bytes: usize,
    ram_budget: usize,
    disk_dir: Option<PathBuf>,
    disk_entries: HashMap<usize, (PathBuf, u64)>,
    disk_order: VecDeque<usize>,
    disk_bytes: u64,
    disk_budget: u64,
}

impl SolidSpillStore {
    pub(crate) fn new(ram_budget: usize, disk_budget: u64) -> Self {
        Self {
            ram_entries: HashMap::new(),
            ram_order: VecDeque::new(),
            ram_bytes: 0,
            ram_budget,
            disk_dir: None,
            disk_entries: HashMap::new(),
            disk_order: VecDeque::new(),
            disk_bytes: 0,
            disk_budget,
        }
    }

    pub(crate) fn contains(&self, index: usize) -> bool {
        self.ram_entries.contains_key(&index) || self.disk_entries.contains_key(&index)
    }

    pub(crate) fn get(&mut self, index: usize) -> Option<Vec<u8>> {
        if let Some(data) = self.ram_entries.get(&index) {
            let copy = data.clone();
            touch_order(&mut self.ram_order, index);
            return Some(copy);
        }

        let (path, size) = self.disk_entries.get(&index)?.clone();
        let Ok(bytes) = std::fs::read(&path) else {
            self.disk_entries.remove(&index);
            remove_order(&mut self.disk_order, index);
            self.disk_bytes = self.disk_bytes.saturating_sub(size);
            let _ = std::fs::remove_file(&path);
            return None;
        };

        if bytes.len() > self.ram_budget {
            touch_order(&mut self.disk_order, index);
            return Some(bytes);
        }

        self.disk_entries.remove(&index);
        remove_order(&mut self.disk_order, index);
        self.disk_bytes = self.disk_bytes.saturating_sub(size);
        let _ = std::fs::remove_file(&path);

        self.insert_ram_or_spill(index, bytes.clone());
        Some(bytes)
    }

    pub(crate) fn insert(&mut self, index: usize, data: Vec<u8>) {
        self.remove_existing(index);
        self.insert_ram_or_spill(index, data);
    }

    fn insert_ram_or_spill(&mut self, index: usize, data: Vec<u8>) {
        let len = data.len();
        if len > self.ram_budget {
            self.spill_to_disk(index, &data);
            return;
        }

        while self.ram_bytes + len > self.ram_budget {
            let Some(victim_idx) = self.ram_order.pop_front() else {
                break;
            };
            if let Some(victim_data) = self.ram_entries.remove(&victim_idx) {
                self.ram_bytes = self.ram_bytes.saturating_sub(victim_data.len());
                self.spill_to_disk(victim_idx, &victim_data);
            }
        }

        self.ram_bytes += len;
        self.ram_entries.insert(index, data);
        self.ram_order.push_back(index);
    }

    fn remove_existing(&mut self, index: usize) {
        if let Some(old) = self.ram_entries.remove(&index) {
            self.ram_bytes = self.ram_bytes.saturating_sub(old.len());
            remove_order(&mut self.ram_order, index);
        }
        if let Some((path, size)) = self.disk_entries.remove(&index) {
            self.disk_bytes = self.disk_bytes.saturating_sub(size);
            remove_order(&mut self.disk_order, index);
            let _ = std::fs::remove_file(path);
        }
    }

    fn spill_to_disk(&mut self, index: usize, data: &[u8]) {
        let len = data.len() as u64;
        if len == 0 || len > self.disk_budget {
            return;
        }

        let Some(dir) = self.ensure_disk_dir() else {
            return;
        };

        while self.disk_bytes + len > self.disk_budget {
            let Some(victim_idx) = self.disk_order.pop_front() else {
                break;
            };
            if let Some((victim_path, victim_size)) = self.disk_entries.remove(&victim_idx) {
                self.disk_bytes = self.disk_bytes.saturating_sub(victim_size);
                let _ = std::fs::remove_file(victim_path);
            }
        }

        let file_path = dir.join(format!("{index}.bin"));
        if std::fs::write(&file_path, data).is_ok() {
            self.disk_bytes += len;
            self.disk_entries.insert(index, (file_path, len));
            self.disk_order.push_back(index);
        }
    }

    fn ensure_disk_dir(&mut self) -> Option<PathBuf> {
        if let Some(dir) = &self.disk_dir {
            return Some(dir.clone());
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for _ in 0..16 {
            let id = NEXT_SPILL_DIR_ID.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "quicklime-cache-{}-{nanos}-{id}",
                std::process::id()
            ));
            if std::fs::create_dir(&dir).is_ok() {
                self.disk_dir = Some(dir.clone());
                return Some(dir);
            }
        }
        None
    }
}

impl Drop for SolidSpillStore {
    fn drop(&mut self) {
        if let Some(dir) = self.disk_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn touch_order(order: &mut VecDeque<usize>, index: usize) {
    remove_order(order, index);
    order.push_back(index);
}

fn remove_order(order: &mut VecDeque<usize>, index: usize) {
    if let Some(pos) = order.iter().position(|&k| k == index) {
        order.remove(pos);
    }
}

#[cfg(test)]
mod tests {
    use super::SolidSpillStore;

    #[test]
    fn spill_store_overflows_to_disk_evicts_and_cleans_up() {
        let mut store = SolidSpillStore::new(8, 20);
        store.insert(0, vec![1, 2, 3, 4, 5]);
        store.insert(1, vec![6, 7, 8, 9, 10]); // Evicts entry 0 from 8-byte RAM into temp disk.

        let spill_dir = store.disk_dir.clone().expect("spill directory created");
        assert!(spill_dir.exists());
        assert!(store.contains(0));
        assert!(store.contains(1));

        // Reading entry 0 restores it from temp disk into RAM (spilling entry 1 to disk).
        assert_eq!(store.get(0), Some(vec![1, 2, 3, 4, 5]));
        assert_eq!(store.get(1), Some(vec![6, 7, 8, 9, 10]));

        // Inserting larger entries evicts old disk entries beyond the 20-byte disk cap.
        for idx in 2..10 {
            store.insert(idx, vec![idx as u8; 6]);
        }
        assert!(store.disk_bytes <= 20);

        // Reading an entry larger than the RAM budget serves directly from disk without rewriting.
        let oversized = vec![99u8; 12];
        store.insert(10, oversized.clone());
        assert_eq!(store.get(10), Some(oversized.clone()));
        assert_eq!(store.get(10), Some(oversized));

        drop(store);
        assert!(
            !spill_dir.exists(),
            "temp spill dir should be deleted on drop"
        );
    }
}
