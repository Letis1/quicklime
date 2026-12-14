use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;

use unrar::error::{Code, UnrarError};
use unrar::{Archive, CursorBeforeHeader, OpenArchive, Process};

use super::{
    ArchiveFileStamp, ArchiveOpenError, MAX_ARCHIVE_ENTRY_BYTES, SOLID_CACHE_BUDGET_BYTES,
    SOLID_DISK_SPILL_BUDGET_BYTES, SolidSpillStore, entry_file_name, extract_supported_extension,
    is_ignored_archive_entry, normalize_archive_path,
};
use crate::source::natural_sort::natural_path_cmp;
use crate::source::{
    EntryId, EntryMeta, EntryRevision, EntrySummary, ImageSource, SourceCapabilities, SourceError,
    is_supported_video_extension,
};

#[derive(Debug, Clone)]
struct RarEntry {
    raw_index: usize,
    internal_path: String,
    display_name: String,
    byte_size: u64,
    extension: String,
    encrypted: bool,
}

struct RarArchiveData {
    path: PathBuf,
    stamp: ArchiveFileStamp,
    password: Option<String>,
    entries: Vec<RarEntry>,
    raw_to_entry: HashMap<usize, usize>,
}

struct RarStreamRequest {
    target_index: usize,
    cancel: Option<Arc<AtomicBool>>,
    reply: mpsc::Sender<Result<Vec<u8>, SourceError>>,
}

struct SolidRarStream {
    tx: Option<mpsc::Sender<RarStreamRequest>>,
    worker: Option<JoinHandle<()>>,
}

impl SolidRarStream {
    fn spawn(data: Arc<RarArchiveData>, store: Arc<Mutex<SolidSpillStore>>) -> Self {
        let (tx, rx) = mpsc::channel::<RarStreamRequest>();
        let worker = std::thread::Builder::new()
            .name("quicklime-rar-solid".to_owned())
            .spawn(move || solid_rar_worker(rx, data, store))
            .expect("failed to spawn solid RAR stream worker");
        Self {
            tx: Some(tx),
            worker: Some(worker),
        }
    }

    fn extract(
        &self,
        target_index: usize,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Vec<u8>, SourceError> {
        let Some(tx) = &self.tx else {
            return Err(SourceError::Other("RAR solid worker shut down".to_owned()));
        };
        let (reply_tx, reply_rx) = mpsc::channel();
        tx.send(RarStreamRequest {
            target_index,
            cancel,
            reply: reply_tx,
        })
        .map_err(|_| SourceError::Other("RAR solid worker unavailable".to_owned()))?;
        reply_rx
            .recv()
            .map_err(|_| SourceError::Other("RAR solid worker aborted request".to_owned()))?
    }
}

impl Drop for SolidRarStream {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

/// Read-only `ImageSource` backed by a `.rar` or `.cbr` archive.
pub struct RarSource {
    label: String,
    is_solid: bool,
    data: Arc<RarArchiveData>,
    store: Arc<Mutex<SolidSpillStore>>,
    extract_lock: Mutex<()>,
    solid_stream: Mutex<Option<SolidRarStream>>,
}

impl RarSource {
    /// Opens a RAR/CBR archive at `path`, verifying `password` if headers or entries are encrypted.
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self, ArchiveOpenError> {
        if password.is_some_and(|pw| pw.contains('\0')) {
            return Err(ArchiveOpenError::WrongPassword);
        }
        let stamp = ArchiveFileStamp::capture(path)?;
        let archive = open_rar_archive(path, password)
            .open_for_listing()
            .map_err(|err| map_unrar_error(&err, password.is_some()))?;
        let is_solid = archive.is_solid();

        let mut entries = Vec::new();
        let mut raw_index = 0usize;
        let mut cursor = archive;

        loop {
            match cursor.read_header() {
                Ok(Some(header)) => {
                    let entry = header.entry();
                    let is_dir = entry.is_directory();
                    let encrypted = entry.is_encrypted();
                    let byte_size = entry.unpacked_size;
                    let raw_name = entry.filename.to_string_lossy().into_owned();

                    if !is_dir {
                        let normalized = normalize_archive_path(&raw_name);
                        if !is_ignored_archive_entry(&normalized)
                            && let Some(extension) = extract_supported_extension(&normalized)
                        {
                            entries.push(RarEntry {
                                raw_index,
                                display_name: entry_file_name(&normalized),
                                internal_path: normalized,
                                byte_size,
                                extension,
                                encrypted,
                            });
                        }
                    }

                    raw_index += 1;
                    cursor = header
                        .skip()
                        .map_err(|err| map_unrar_error(&err, password.is_some()))?;
                }
                Ok(None) => break,
                Err(err) => return Err(map_unrar_error(&err, password.is_some())),
            }
        }

        entries.sort_by(|a, b| natural_path_cmp(&a.internal_path, &b.internal_path));

        let raw_to_entry: HashMap<usize, usize> = entries
            .iter()
            .enumerate()
            .map(|(entry_idx, entry)| (entry.raw_index, entry_idx))
            .collect();

        let source = Self {
            label: path.display().to_string(),
            is_solid,
            data: Arc::new(RarArchiveData {
                path: path.to_path_buf(),
                stamp,
                password: password.map(str::to_owned),
                entries,
                raw_to_entry,
            }),
            store: Arc::new(Mutex::new(SolidSpillStore::new(
                SOLID_CACHE_BUDGET_BYTES,
                SOLID_DISK_SPILL_BUDGET_BYTES,
            ))),
            extract_lock: Mutex::new(()),
            solid_stream: Mutex::new(None),
        };

        if let Some((enc_idx, _)) = source
            .data
            .entries
            .iter()
            .enumerate()
            .find(|(_, e)| e.encrypted)
        {
            if password.is_none() {
                return Err(ArchiveOpenError::PasswordRequired);
            }
            source
                .extract_entry(enc_idx, None)
                .map_err(|err| match err {
                    SourceError::PasswordRequired => ArchiveOpenError::PasswordRequired,
                    SourceError::WrongPassword => ArchiveOpenError::WrongPassword,
                    SourceError::Cancelled => {
                        ArchiveOpenError::Other("operation cancelled".to_owned())
                    }
                    SourceError::NotFound(msg)
                    | SourceError::PermissionDenied(msg)
                    | SourceError::TooLarge(msg)
                    | SourceError::Other(msg) => ArchiveOpenError::Other(msg),
                })?;
        }

        Ok(source)
    }

    fn extract_entry(
        &self,
        index: usize,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<Vec<u8>, SourceError> {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(SourceError::Cancelled);
        }
        let target = self
            .data
            .entries
            .get(index)
            .ok_or_else(|| SourceError::Other(format!("entry index {index} out of bounds")))?;

        if target.byte_size > MAX_ARCHIVE_ENTRY_BYTES {
            return Err(SourceError::Other(format!(
                "archive entry '{}' ({} bytes) exceeds {}-byte limit",
                target.internal_path, target.byte_size, MAX_ARCHIVE_ENTRY_BYTES
            )));
        }

        {
            let mut store = self.store.lock().expect("rar spill store mutex poisoned");
            if let Some(cached) = store.get(index) {
                return Ok(cached);
            }
        }

        if self.is_solid {
            let mut guard = self.solid_stream.lock().expect("rar solid mutex poisoned");
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                return Err(SourceError::Cancelled);
            }
            let stream = guard.get_or_insert_with(|| {
                SolidRarStream::spawn(Arc::clone(&self.data), Arc::clone(&self.store))
            });
            return stream.extract(index, cancel.map(Arc::clone));
        }

        let _extract_guard = self
            .extract_lock
            .lock()
            .expect("rar extract mutex poisoned");
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(SourceError::Cancelled);
        }
        {
            let mut store = self.store.lock().expect("rar spill store mutex poisoned");
            if let Some(cached) = store.get(index) {
                return Ok(cached);
            }
        }

        self.data.stamp.verify(&self.data.path)?;
        let had_password = self.data.password.is_some();
        let mut cursor = open_rar_archive(&self.data.path, self.data.password.as_deref())
            .open_for_processing()
            .map_err(|err| SourceError::from(map_unrar_error(&err, had_password)))?;

        let mut raw_idx = 0usize;
        while let Some(header) = {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                return Err(SourceError::Cancelled);
            }
            cursor
                .read_header()
                .map_err(|err| SourceError::from(map_unrar_error(&err, had_password)))?
        } {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                return Err(SourceError::Cancelled);
            }
            if raw_idx == target.raw_index {
                let (bytes, _next) = header
                    .read()
                    .map_err(|err| SourceError::from(map_unrar_error(&err, had_password)))?;
                if (bytes.len() as u64) > MAX_ARCHIVE_ENTRY_BYTES {
                    return Err(SourceError::Other(format!(
                        "archive entry '{}' exceeds {}-byte limit",
                        target.internal_path, MAX_ARCHIVE_ENTRY_BYTES
                    )));
                }
                self.store
                    .lock()
                    .expect("rar spill store mutex poisoned")
                    .insert(index, bytes.clone());
                return Ok(bytes);
            }
            raw_idx += 1;
            cursor = header
                .skip()
                .map_err(|err| SourceError::from(map_unrar_error(&err, had_password)))?;
        }

        Err(SourceError::Other(format!(
            "RAR entry '{}' not found at index {}",
            target.internal_path, target.raw_index
        )))
    }
}

fn solid_rar_worker(
    rx: mpsc::Receiver<RarStreamRequest>,
    data: Arc<RarArchiveData>,
    store: Arc<Mutex<SolidSpillStore>>,
) {
    let mut active_cursor: Option<(usize, OpenArchive<Process, CursorBeforeHeader>)> = None;

    for req in rx {
        if req
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Acquire))
        {
            let _ = req.reply.send(Err(SourceError::Cancelled));
            continue;
        }
        let result = advance_solid_rar(&mut active_cursor, &data, &store, req.target_index);
        let _ = req.reply.send(result);
    }
}

fn advance_solid_rar(
    active_cursor: &mut Option<(usize, OpenArchive<Process, CursorBeforeHeader>)>,
    data: &RarArchiveData,
    store: &Mutex<SolidSpillStore>,
    target_index: usize,
) -> Result<Vec<u8>, SourceError> {
    {
        let mut guard = store.lock().expect("rar spill store mutex poisoned");
        if let Some(cached) = guard.get(target_index) {
            return Ok(cached);
        }
    }

    let target = data
        .entries
        .get(target_index)
        .ok_or_else(|| SourceError::Other(format!("entry index {target_index} out of bounds")))?;
    let had_password = data.password.is_some();

    let (mut raw_idx, mut cursor) = match active_cursor.take() {
        Some((next_raw, cur)) if next_raw <= target.raw_index => (next_raw, cur),
        _ => {
            data.stamp.verify(&data.path)?;
            let cur = open_rar_archive(&data.path, data.password.as_deref())
                .open_for_processing()
                .map_err(|err| SourceError::from(map_unrar_error(&err, had_password)))?;
            (0, cur)
        }
    };

    loop {
        match cursor.read_header() {
            Ok(Some(header)) => {
                if raw_idx == target.raw_index {
                    let (bytes, next) = header
                        .read()
                        .map_err(|err| SourceError::from(map_unrar_error(&err, had_password)))?;
                    if (bytes.len() as u64) > MAX_ARCHIVE_ENTRY_BYTES {
                        return Err(SourceError::Other(format!(
                            "archive entry '{}' exceeds {}-byte limit",
                            target.internal_path, MAX_ARCHIVE_ENTRY_BYTES
                        )));
                    }
                    store
                        .lock()
                        .expect("rar spill store mutex poisoned")
                        .insert(target_index, bytes.clone());
                    *active_cursor = Some((raw_idx + 1, next));
                    return Ok(bytes);
                }

                if let Some(&entry_idx) = data.raw_to_entry.get(&raw_idx) {
                    let meta = &data.entries[entry_idx];
                    let already_stored = store
                        .lock()
                        .expect("rar spill store mutex poisoned")
                        .contains(entry_idx);
                    if !already_stored
                        && !is_supported_video_extension(&meta.extension)
                        && meta.byte_size <= MAX_ARCHIVE_ENTRY_BYTES
                    {
                        let (bytes, next) = header.read().map_err(|err| {
                            SourceError::from(map_unrar_error(&err, had_password))
                        })?;
                        if (bytes.len() as u64) <= MAX_ARCHIVE_ENTRY_BYTES {
                            store
                                .lock()
                                .expect("rar spill store mutex poisoned")
                                .insert(entry_idx, bytes);
                        }
                        raw_idx += 1;
                        cursor = next;
                        continue;
                    }
                }

                raw_idx += 1;
                cursor = header
                    .skip()
                    .map_err(|err| SourceError::from(map_unrar_error(&err, had_password)))?;
            }
            Ok(None) => {
                return Err(SourceError::Other(format!(
                    "RAR entry '{}' not found at index {}",
                    target.internal_path, target.raw_index
                )));
            }
            Err(err) => return Err(SourceError::from(map_unrar_error(&err, had_password))),
        }
    }
}

fn open_rar_archive<'a>(path: &'a Path, password: Option<&'a str>) -> Archive<'a> {
    match password {
        Some(pw) => Archive::with_password(path, pw),
        None => Archive::new(path),
    }
}

fn map_unrar_error(err: &UnrarError, had_password: bool) -> ArchiveOpenError {
    match err.code {
        Code::MissingPassword => ArchiveOpenError::PasswordRequired,
        Code::BadPassword => {
            if had_password {
                ArchiveOpenError::WrongPassword
            } else {
                ArchiveOpenError::PasswordRequired
            }
        }
        Code::BadData if had_password => ArchiveOpenError::WrongPassword,
        _ => ArchiveOpenError::Other(format!("RAR error: {err}")),
    }
}

impl ImageSource for RarSource {
    fn source_label(&self) -> &str {
        &self.label
    }

    fn len(&self) -> usize {
        self.data.entries.len()
    }

    fn entry_meta(&self, index: usize) -> Option<EntryMeta> {
        let entry = self.data.entries.get(index)?;
        Some(EntryMeta {
            display_name: entry.display_name.clone(),
            full_label: format!("{} :: {}", self.label, entry.internal_path),
            byte_size: Some(entry.byte_size),
            extension: Some(entry.extension.clone()),
        })
    }

    fn read_bytes(&self, index: usize) -> Result<Vec<u8>, SourceError> {
        self.extract_entry(index, None)
    }

    fn read_bytes_cancellable(
        &self,
        index: usize,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Vec<u8>, SourceError> {
        self.extract_entry(index, Some(cancel))
    }

    fn entry_path(&self, _index: usize) -> Option<PathBuf> {
        None
    }

    fn entry_id(&self, index: usize) -> Option<EntryId> {
        self.data
            .entries
            .get(index)
            .map(|e| EntryId::ArchiveMember(e.raw_index))
    }

    fn entry_revision(&self, index: usize) -> EntryRevision {
        self.data
            .entries
            .get(index)
            .map(|e| EntryRevision {
                byte_size: e.byte_size,
                modified: None,
            })
            .unwrap_or_default()
    }

    fn capabilities(&self) -> SourceCapabilities {
        SourceCapabilities {
            can_resort: true,
            ..Default::default()
        }
    }

    fn archive_format(&self) -> Option<&'static str> {
        Some("RAR")
    }

    fn is_sequential_archive(&self) -> bool {
        true
    }

    fn entry_summaries(&self) -> Vec<EntrySummary> {
        self.data
            .entries
            .iter()
            .map(|e| EntrySummary {
                display_path: e.internal_path.clone(),
                byte_size: Some(e.byte_size),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::RarSource;
    use crate::source::archive::ArchiveOpenError;

    #[test]
    fn corrupt_rar_returns_clean_error() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "quicklime_corrupt_{}_{}.rar",
            std::process::id(),
            nanos
        ));
        std::fs::write(&path, b"not a valid rar archive").expect("write dummy file");
        let res = RarSource::open(&path, None);
        let _ = std::fs::remove_file(&path);
        assert!(matches!(res, Err(ArchiveOpenError::Other(_))));
    }

    #[test]
    fn rar_source_rejects_nul_password_without_panicking() {
        let path = std::env::temp_dir().join("quicklime_nul_pw_test.rar");
        let res = RarSource::open(&path, Some("bad\0pw"));
        assert!(matches!(res, Err(ArchiveOpenError::WrongPassword)));
    }
}
