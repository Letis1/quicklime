use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use sevenz_rust2::{Archive, ArchiveEntry, BlockDecoder, Error as SevenZError, Password};

use super::{
    ArchiveFileStamp, ArchiveOpenError, MAX_ARCHIVE_ENTRY_BYTES, SOLID_CACHE_BUDGET_BYTES,
    SOLID_DISK_SPILL_BUDGET_BYTES, SolidSpillStore, entry_file_name, extract_supported_extension,
    is_ignored_archive_entry, normalize_archive_path, read_bounded, read_bounded_cancellable,
};
use crate::source::natural_sort::natural_path_cmp;
use crate::source::{
    EntryId, EntryMeta, EntryRevision, EntrySummary, ImageSource, SourceCapabilities, SourceError,
    is_supported_video_extension,
};

#[derive(Debug, Clone)]
struct SevenZEntry {
    file_index: usize,
    block_index: Option<usize>,
    internal_path: String,
    display_name: String,
    byte_size: u64,
    extension: String,
    encrypted: bool,
}

struct SevenZArchiveData {
    path: PathBuf,
    stamp: ArchiveFileStamp,
    password: Password,
    archive: Archive,
    entries: Vec<SevenZEntry>,
    file_index_to_entry: HashMap<usize, usize>,
}

struct SevenZCursorShared {
    req: Option<usize>,
    reply: Option<Result<Vec<u8>, SourceError>>,
    shutdown: bool,
    finished: bool,
}

/// Persistent worker driving one solid 7z `BlockDecoder` on demand so page 1 returns
/// immediately without extracting later entries in the same solid block.
struct SevenZSolidCursor {
    block_index: usize,
    last_file_index: Option<usize>,
    shared: Arc<(Mutex<SevenZCursorShared>, Condvar)>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl SevenZSolidCursor {
    fn spawn(
        block_index: usize,
        entry_encrypted: bool,
        data: Arc<SevenZArchiveData>,
        store: Arc<Mutex<SolidSpillStore>>,
    ) -> Self {
        let shared = Arc::new((
            Mutex::new(SevenZCursorShared {
                req: None,
                reply: None,
                shutdown: false,
                finished: false,
            }),
            Condvar::new(),
        ));
        let worker_shared = Arc::clone(&shared);
        let worker = std::thread::Builder::new()
            .name("quicklime-7z-solid".to_owned())
            .spawn(move || {
                run_sevenz_block_cursor(block_index, entry_encrypted, data, store, worker_shared);
            })
            .ok();
        Self {
            block_index,
            last_file_index: None,
            shared,
            worker,
        }
    }

    fn is_finished(&self) -> bool {
        self.shared
            .0
            .lock()
            .expect("7z cursor state mutex poisoned")
            .finished
    }

    fn extract(&mut self, target_file_index: usize) -> Result<Vec<u8>, SourceError> {
        if self.worker.is_none() {
            return Err(SourceError::Other(
                "failed to spawn 7z solid decoder thread".to_owned(),
            ));
        }

        let result = {
            let (lock, cv) = &*self.shared;
            let mut state = lock.lock().expect("7z cursor state mutex poisoned");
            if state.finished {
                return Err(SourceError::Other(
                    "7z solid block cursor ended unexpectedly".to_owned(),
                ));
            }
            state.req = Some(target_file_index);
            state.reply = None;
            cv.notify_all();
            while state.reply.is_none() {
                state = cv.wait(state).expect("7z cursor condvar poisoned");
            }
            state
                .reply
                .take()
                .expect("7z cursor reply missing after wake")
        };

        if result.is_ok() {
            self.last_file_index = Some(target_file_index);
        }
        result
    }
}

impl Drop for SevenZSolidCursor {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.shared;
            let mut state = lock.lock().expect("7z cursor state mutex poisoned");
            state.shutdown = true;
            cv.notify_all();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run_sevenz_block_cursor(
    block_index: usize,
    entry_encrypted: bool,
    data: Arc<SevenZArchiveData>,
    store: Arc<Mutex<SolidSpillStore>>,
    shared: Arc<(Mutex<SevenZCursorShared>, Condvar)>,
) {
    let had_password = !data.password.is_empty();
    let mut file = match data.stamp.verify(&data.path).and_then(|()| {
        File::open(&data.path).map_err(|err| {
            SourceError::Other(format!("failed to open {}: {err}", data.path.display()))
        })
    }) {
        Ok(f) => f,
        Err(err) => {
            let (lock, cv) = &*shared;
            let mut state = lock.lock().expect("7z cursor state mutex poisoned");
            state.finished = true;
            state.req = None;
            state.reply = Some(Err(err));
            cv.notify_all();
            return;
        }
    };

    let decoder = BlockDecoder::new(1, block_index, &data.archive, &data.password, &mut file);
    let decode_res = decoder.for_each_entries(&mut |arch_entry, reader| {
        let target_file_index = {
            let (lock, cv) = &*shared;
            let mut state = lock.lock().expect("7z cursor state mutex poisoned");
            while state.req.is_none() && !state.shutdown {
                state = cv.wait(state).expect("7z cursor condvar poisoned");
            }
            if state.shutdown {
                return Ok(false);
            }
            state.req.expect("7z request checked")
        };

        let matched_entry_idx = entry_file_index(&data.archive.files, arch_entry)
            .and_then(|file_idx| data.file_index_to_entry.get(&file_idx).copied())
            .or_else(|| {
                data.entries.iter().position(|e| {
                    e.block_index == Some(block_index)
                        && e.byte_size == arch_entry.size()
                        && normalize_archive_path(arch_entry.name()) == e.internal_path
                })
            });

        let Some(entry_idx) = matched_entry_idx else {
            std::io::copy(reader, &mut std::io::sink())?;
            return Ok(true);
        };

        let meta = &data.entries[entry_idx];
        let already_stored = store
            .lock()
            .expect("7z spill store mutex poisoned")
            .contains(entry_idx);

        if meta.file_index == target_file_index {
            let bytes = read_bounded(reader, MAX_ARCHIVE_ENTRY_BYTES, Some(meta.byte_size))
                .map_err(|err| std::io::Error::other(err.to_string()))?;
            store
                .lock()
                .expect("7z spill store mutex poisoned")
                .insert(entry_idx, bytes.clone());
            let (lock, cv) = &*shared;
            let mut state = lock.lock().expect("7z cursor state mutex poisoned");
            state.req = None;
            state.reply = Some(Ok(bytes));
            cv.notify_all();
        } else if !already_stored
            && !is_supported_video_extension(&meta.extension)
            && meta.byte_size <= MAX_ARCHIVE_ENTRY_BYTES
        {
            let bytes = read_bounded(reader, MAX_ARCHIVE_ENTRY_BYTES, Some(meta.byte_size))
                .map_err(|err| std::io::Error::other(err.to_string()))?;
            store
                .lock()
                .expect("7z spill store mutex poisoned")
                .insert(entry_idx, bytes);
        } else {
            std::io::copy(reader, &mut std::io::sink())?;
        }

        Ok(true)
    });

    let (lock, cv) = &*shared;
    let mut state = lock.lock().expect("7z cursor state mutex poisoned");
    state.finished = true;
    if state.req.take().is_some() && state.reply.is_none() {
        let err = match decode_res {
            Err(err) => {
                if entry_encrypted {
                    SourceError::from(map_sevenz_error(err, had_password))
                } else {
                    SourceError::Other(format!("failed decoding 7z block: {err}"))
                }
            }
            Ok(_) => {
                SourceError::Other(format!("7z entry was not produced by block {block_index}"))
            }
        };
        state.reply = Some(Err(err));
    }
    cv.notify_all();
}

/// Read-only `ImageSource` backed by a `.7z` or `.cb7` archive.
pub struct SevenZSource {
    label: String,
    data: Arc<SevenZArchiveData>,
    block_image_counts: HashMap<usize, usize>,
    decode_lock: Mutex<()>,
    store: Arc<Mutex<SolidSpillStore>>,
    solid_cursor: Mutex<Option<SevenZSolidCursor>>,
}

impl SevenZSource {
    /// Opens a 7z/CB7 archive at `path`, verifying `password` if headers or entries are encrypted.
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self, ArchiveOpenError> {
        let stamp = ArchiveFileStamp::capture(path)?;
        let pw = password.map(Password::from).unwrap_or_else(Password::empty);
        let mut reader = BufReader::new(File::open(path).map_err(|err| {
            ArchiveOpenError::Other(format!("failed to open {}: {err}", path.display()))
        })?);

        let archive = Archive::read(&mut reader, &pw)
            .map_err(|err| map_sevenz_error(err, password.is_some()))?;

        let mut entries = Vec::new();
        for (file_idx, entry) in archive.files.iter().enumerate() {
            if entry.is_directory() || !entry.has_stream() {
                continue;
            }
            let normalized = normalize_archive_path(entry.name());
            if is_ignored_archive_entry(&normalized) {
                continue;
            }
            let Some(extension) = extract_supported_extension(&normalized) else {
                continue;
            };
            let block_index = archive
                .stream_map
                .file_block_index
                .get(file_idx)
                .copied()
                .flatten();
            let encrypted = block_index
                .and_then(|bi| archive.blocks.get(bi))
                .is_some_and(|block| {
                    block.coders.iter().any(|coder| {
                        coder.encoder_method_id() == sevenz_rust2::EncoderMethod::AES256_SHA256.id()
                    })
                });
            entries.push(SevenZEntry {
                file_index: file_idx,
                block_index,
                display_name: entry_file_name(&normalized),
                internal_path: normalized,
                byte_size: entry.size(),
                extension,
                encrypted,
            });
        }

        entries.sort_by(|a, b| natural_path_cmp(&a.internal_path, &b.internal_path));

        let file_index_to_entry: HashMap<usize, usize> = entries
            .iter()
            .enumerate()
            .map(|(entry_idx, e)| (e.file_index, entry_idx))
            .collect();

        let mut block_image_counts: HashMap<usize, usize> = HashMap::new();
        for entry in &entries {
            if let Some(bi) = entry.block_index {
                *block_image_counts.entry(bi).or_insert(0) += 1;
            }
        }

        let data = Arc::new(SevenZArchiveData {
            path: path.to_path_buf(),
            stamp,
            password: pw,
            archive,
            entries,
            file_index_to_entry,
        });
        let first_encrypted_idx = data.entries.iter().position(|e| e.encrypted);

        let source = Self {
            label: path.display().to_string(),
            data,
            block_image_counts,
            decode_lock: Mutex::new(()),
            store: Arc::new(Mutex::new(SolidSpillStore::new(
                SOLID_CACHE_BUDGET_BYTES,
                SOLID_DISK_SPILL_BUDGET_BYTES,
            ))),
            solid_cursor: Mutex::new(None),
        };

        if let Some(enc_idx) = first_encrypted_idx {
            if password.is_none() {
                return Err(ArchiveOpenError::PasswordRequired);
            }
            source
                .decode_entry_block(enc_idx)
                .map_err(|err| match err {
                    SourceError::PasswordRequired => ArchiveOpenError::PasswordRequired,
                    SourceError::WrongPassword => ArchiveOpenError::WrongPassword,
                    SourceError::Cancelled => {
                        ArchiveOpenError::Other("operation cancelled".to_owned())
                    }
                    SourceError::NotFound(msg)
                    | SourceError::PermissionDenied(msg)
                    | SourceError::TooLarge(msg) => ArchiveOpenError::Other(msg),
                    SourceError::Other(msg) => {
                        if looks_like_password_failure(&msg) {
                            ArchiveOpenError::WrongPassword
                        } else {
                            ArchiveOpenError::Other(msg)
                        }
                    }
                })?;
        }

        Ok(source)
    }

    fn decode_entry_block(&self, index: usize) -> Result<Vec<u8>, SourceError> {
        self.decode_entry_block_inner(index, None)
    }

    fn decode_entry_block_inner(
        &self,
        index: usize,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<u8>, SourceError> {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(SourceError::Cancelled);
        }
        let entry = self
            .data
            .entries
            .get(index)
            .ok_or_else(|| SourceError::Other(format!("entry index {index} out of bounds")))?;

        if entry.byte_size > MAX_ARCHIVE_ENTRY_BYTES {
            return Err(SourceError::Other(format!(
                "archive entry '{}' ({} bytes) exceeds {}-byte limit",
                entry.internal_path, entry.byte_size, MAX_ARCHIVE_ENTRY_BYTES
            )));
        }

        {
            let mut store = self.store.lock().expect("7z spill store mutex poisoned");
            if let Some(cached) = store.get(index) {
                return Ok(cached);
            }
        }

        // Serialize block decoding so parallel prefetch workers do not decode the same solid stream concurrently.
        let _decode_guard = self.decode_lock.lock().expect("7z decode mutex poisoned");
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(SourceError::Cancelled);
        }
        {
            let mut store = self.store.lock().expect("7z spill store mutex poisoned");
            if let Some(cached) = store.get(index) {
                return Ok(cached);
            }
        }

        let Some(block_index) = entry.block_index else {
            return Ok(Vec::new());
        };

        let total_in_block = self
            .block_image_counts
            .get(&block_index)
            .copied()
            .unwrap_or(0);
        if total_in_block > 1 {
            let mut cursor_guard = self
                .solid_cursor
                .lock()
                .expect("7z solid cursor mutex poisoned");
            let needs_respawn = match cursor_guard.as_ref() {
                Some(cursor) => {
                    cursor.block_index != block_index
                        || cursor.is_finished()
                        || cursor
                            .last_file_index
                            .is_some_and(|last| last >= entry.file_index)
                }
                None => true,
            };
            if needs_respawn {
                *cursor_guard = None;
                *cursor_guard = Some(SevenZSolidCursor::spawn(
                    block_index,
                    entry.encrypted,
                    Arc::clone(&self.data),
                    Arc::clone(&self.store),
                ));
            }
            if let Some(cursor) = cursor_guard.as_mut() {
                return cursor.extract(entry.file_index);
            }
        }

        self.data.stamp.verify(&self.data.path)?;
        let mut file = File::open(&self.data.path).map_err(|err| {
            SourceError::Other(format!(
                "failed to open {}: {err}",
                self.data.path.display()
            ))
        })?;
        let decoder = BlockDecoder::new(
            1,
            block_index,
            &self.data.archive,
            &self.data.password,
            &mut file,
        );

        let mut target_bytes: Option<Vec<u8>> = None;
        let target_file_index = entry.file_index;
        let had_password = !self.data.password.is_empty();
        let entry_encrypted = entry.encrypted;

        let decode_res = decoder.for_each_entries(&mut |arch_entry, reader| {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                return Ok(false);
            }
            let matched_entry_idx = entry_file_index(&self.data.archive.files, arch_entry)
                .and_then(|file_idx| self.data.file_index_to_entry.get(&file_idx).copied())
                .or_else(|| {
                    self.data.entries.iter().position(|e| {
                        e.block_index == Some(block_index)
                            && e.byte_size == arch_entry.size()
                            && normalize_archive_path(arch_entry.name()) == e.internal_path
                    })
                });

            let Some(entry_idx) = matched_entry_idx else {
                std::io::copy(reader, &mut std::io::sink())?;
                return Ok(true);
            };

            let meta = &self.data.entries[entry_idx];
            if meta.file_index == target_file_index {
                let bytes = match cancel {
                    Some(c) => read_bounded_cancellable(
                        reader,
                        MAX_ARCHIVE_ENTRY_BYTES,
                        Some(meta.byte_size),
                        c,
                    ),
                    None => read_bounded(reader, MAX_ARCHIVE_ENTRY_BYTES, Some(meta.byte_size)),
                }
                .map_err(|err| std::io::Error::other(err.to_string()))?;
                target_bytes = Some(bytes.clone());
                self.store
                    .lock()
                    .expect("7z spill store mutex poisoned")
                    .insert(entry_idx, bytes);
                return Ok(false);
            }

            let already_stored = self
                .store
                .lock()
                .expect("7z spill store mutex poisoned")
                .contains(entry_idx);
            if !already_stored
                && !is_supported_video_extension(&meta.extension)
                && meta.byte_size <= MAX_ARCHIVE_ENTRY_BYTES
            {
                let bytes = read_bounded(reader, MAX_ARCHIVE_ENTRY_BYTES, Some(meta.byte_size))
                    .map_err(|err| std::io::Error::other(err.to_string()))?;
                self.store
                    .lock()
                    .expect("7z spill store mutex poisoned")
                    .insert(entry_idx, bytes);
            } else {
                std::io::copy(reader, &mut std::io::sink())?;
            }

            Ok(true)
        });

        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(SourceError::Cancelled);
        }

        decode_res.map_err(|err| {
            if entry_encrypted {
                SourceError::from(map_sevenz_error(err, had_password))
            } else {
                SourceError::Other(format!("failed decoding 7z block: {err}"))
            }
        })?;

        target_bytes.ok_or_else(|| {
            SourceError::Other(format!(
                "7z entry '{}' was not produced by block {block_index}",
                entry.internal_path
            ))
        })
    }
}

impl Drop for SevenZSource {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.solid_cursor.lock() {
            *guard = None;
        }
    }
}

fn entry_file_index(files: &[ArchiveEntry], arch_entry: &ArchiveEntry) -> Option<usize> {
    let stride = std::mem::size_of::<ArchiveEntry>();
    if stride == 0 || files.is_empty() {
        return None;
    }
    let base = files.as_ptr() as usize;
    let end = base.checked_add(std::mem::size_of_val(files))?;
    let ptr = (arch_entry as *const ArchiveEntry) as usize;
    if ptr >= base && ptr < end && (ptr - base).is_multiple_of(stride) {
        Some((ptr - base) / stride)
    } else {
        None
    }
}

fn looks_like_password_failure(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("password") || lower.contains("decrypt") || lower.contains("crc")
}

fn map_sevenz_error(err: SevenZError, had_password: bool) -> ArchiveOpenError {
    match err {
        SevenZError::PasswordRequired => ArchiveOpenError::PasswordRequired,
        SevenZError::MaybeBadPassword(_) => {
            if had_password {
                ArchiveOpenError::WrongPassword
            } else {
                ArchiveOpenError::PasswordRequired
            }
        }
        other => {
            let msg = other.to_string();
            if looks_like_password_failure(&msg) {
                if had_password {
                    ArchiveOpenError::WrongPassword
                } else {
                    ArchiveOpenError::PasswordRequired
                }
            } else {
                ArchiveOpenError::Other(format!("7z error: {msg}"))
            }
        }
    }
}

impl ImageSource for SevenZSource {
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
        self.decode_entry_block(index)
    }

    fn read_bytes_cancellable(
        &self,
        index: usize,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Vec<u8>, SourceError> {
        self.decode_entry_block_inner(index, Some(cancel.as_ref()))
    }

    fn entry_path(&self, _index: usize) -> Option<PathBuf> {
        None
    }

    fn entry_id(&self, index: usize) -> Option<EntryId> {
        self.data
            .entries
            .get(index)
            .map(|e| EntryId::ArchiveMember(e.file_index))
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
        Some("7Z")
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
    use std::path::PathBuf;

    use super::SevenZSource;
    use crate::source::ImageSource;

    fn unique_temp_path(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "quicklime_7z_test_{}_{}_{name}",
            std::process::id(),
            nanos
        ))
    }

    fn tiny_png(rgb: [u8; 3]) -> Vec<u8> {
        let mut out = Vec::new();
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([rgb[0], rgb[1], rgb[2], 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode test png");
        out
    }

    #[test]
    fn sevenz_source_reads_sorted_entries_and_caches_solid_block() {
        let path = unique_temp_path("pages.cb7");
        let png_a = tiny_png([12, 34, 56]);
        let png_b = tiny_png([98, 76, 54]);

        let mut writer = sevenz_rust2::ArchiveWriter::create(&path).expect("create 7z writer");
        writer
            .push_archive_entry(
                sevenz_rust2::ArchiveEntry::new_file("ch1/10.png"),
                Some(png_b.as_slice()),
            )
            .expect("push 10.png");
        writer
            .push_archive_entry(
                sevenz_rust2::ArchiveEntry::new_file("ch1/2.png"),
                Some(png_a.as_slice()),
            )
            .expect("push 2.png");
        writer.finish().expect("finish 7z");

        let src = SevenZSource::open(&path, None).expect("open 7z");
        assert_eq!(src.archive_format(), Some("7Z"));
        assert_eq!(src.len(), 2);
        let summaries = src.entry_summaries();
        assert_eq!(summaries[0].display_path, "ch1/2.png");
        assert_eq!(summaries[1].display_path, "ch1/10.png");

        assert_eq!(src.read_bytes(0).expect("read 2.png"), png_a);
        assert_eq!(src.read_bytes(1).expect("read 10.png"), png_b);
        drop(src);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sevenz_source_distinguishes_duplicate_paths_with_equal_sizes() {
        let path = unique_temp_path("dup_paths.cb7");
        let mut bmp_a = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([10, 20, 30, 255]),
        ))
        .write_to(
            &mut std::io::Cursor::new(&mut bmp_a),
            image::ImageFormat::Bmp,
        )
        .expect("encode bmp a");
        let mut bmp_b = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([200, 180, 50, 255]),
        ))
        .write_to(
            &mut std::io::Cursor::new(&mut bmp_b),
            image::ImageFormat::Bmp,
        )
        .expect("encode bmp b");
        assert_eq!(bmp_a.len(), bmp_b.len());

        let mut writer = sevenz_rust2::ArchiveWriter::create(&path).expect("create dup 7z");
        writer
            .push_archive_entry(
                sevenz_rust2::ArchiveEntry::new_file("ch1/01.bmp"),
                Some(bmp_a.as_slice()),
            )
            .expect("push ch1/01.bmp");
        writer
            .push_archive_entry(
                sevenz_rust2::ArchiveEntry::new_file(r"ch1\01.bmp"),
                Some(bmp_b.as_slice()),
            )
            .expect("push ch1\\01.bmp");
        writer.finish().expect("finish dup 7z");

        let src = SevenZSource::open(&path, None).expect("open dup 7z");
        assert_eq!(src.len(), 2);
        let first = src.read_bytes(0).expect("read first duplicate");
        let second = src.read_bytes(1).expect("read second duplicate");
        assert_ne!(first, second);
        assert!((first == bmp_a && second == bmp_b) || (first == bmp_b && second == bmp_a));
        drop(src);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sevenz_solid_block_first_page_does_not_extract_later_pages() {
        let path = unique_temp_path("solid4.cb7");
        let pages: Vec<Vec<u8>> = (1u8..=4)
            .map(|i| tiny_png([i * 40, 255 - i * 40, i * 25]))
            .collect();

        let entries: Vec<sevenz_rust2::ArchiveEntry> = (1..=4)
            .map(|i| sevenz_rust2::ArchiveEntry::new_file(&format!("0{i}.png")))
            .collect();
        let readers: Vec<sevenz_rust2::SourceReader<std::io::Cursor<Vec<u8>>>> = pages
            .iter()
            .cloned()
            .map(|p| sevenz_rust2::SourceReader::from(std::io::Cursor::new(p)))
            .collect();

        let mut writer = sevenz_rust2::ArchiveWriter::create(&path).expect("create solid 7z");
        writer
            .push_archive_entries(entries, readers)
            .expect("push solid 4 pages");
        writer.finish().expect("finish solid 7z");

        let src = SevenZSource::open(&path, None).expect("open solid 7z");
        assert_eq!(src.len(), 4);
        assert_eq!(src.block_image_counts.get(&0), Some(&4));

        assert_eq!(src.read_bytes(0).expect("read page 1"), pages[0]);
        {
            let store = src.store.lock().expect("store lock");
            assert!(store.contains(0));
            assert!(!store.contains(1), "page 2 should not be extracted yet");
            assert!(!store.contains(2), "page 3 should not be extracted yet");
            assert!(!store.contains(3), "page 4 should not be extracted yet");
        }

        assert_eq!(src.read_bytes(1).expect("read page 2"), pages[1]);
        assert_eq!(src.read_bytes(2).expect("read page 3"), pages[2]);
        assert_eq!(src.read_bytes(3).expect("read page 4"), pages[3]);

        drop(src);
        let _ = std::fs::remove_file(&path);
    }
}
