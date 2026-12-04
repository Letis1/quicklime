use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use unrar::Archive;
use unrar::error::{Code, UnrarError};

use super::{
    ArchiveOpenError, MAX_ARCHIVE_ENTRY_BYTES, SOLID_CACHE_BUDGET_BYTES, SolidByteCache,
    entry_file_name, extract_supported_extension, is_ignored_archive_entry, normalize_archive_path,
};
use crate::source::natural_sort::natural_path_cmp;
use crate::source::{ArchiveEntrySummary, EntryMeta, ImageSource, SourceError};

#[derive(Debug, Clone)]
struct RarEntry {
    raw_index: usize,
    internal_path: String,
    display_name: String,
    byte_size: u64,
    extension: String,
    encrypted: bool,
}

/// Read-only `ImageSource` backed by a `.rar` or `.cbr` archive.
pub struct RarSource {
    path: PathBuf,
    label: String,
    password: Option<String>,
    is_solid: bool,
    entries: Vec<RarEntry>,
    raw_to_entry: HashMap<usize, usize>,
    cache: Mutex<SolidByteCache>,
}

impl RarSource {
    /// Opens a RAR/CBR archive at `path`, verifying `password` if headers or entries are encrypted.
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self, ArchiveOpenError> {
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
            path: path.to_path_buf(),
            label: path.display().to_string(),
            password: password.map(str::to_owned),
            is_solid,
            entries,
            raw_to_entry,
            cache: Mutex::new(SolidByteCache::new(SOLID_CACHE_BUDGET_BYTES)),
        };

        if let Some((enc_idx, _)) = source.entries.iter().enumerate().find(|(_, e)| e.encrypted) {
            if password.is_none() {
                return Err(ArchiveOpenError::PasswordRequired);
            }
            source.extract_entry(enc_idx).map_err(|err| match err {
                SourceError::PasswordRequired => ArchiveOpenError::PasswordRequired,
                SourceError::WrongPassword => ArchiveOpenError::WrongPassword,
                SourceError::Other(msg) => ArchiveOpenError::Other(msg),
            })?;
        }

        Ok(source)
    }

    fn extract_entry(&self, index: usize) -> Result<Vec<u8>, SourceError> {
        let target = self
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
            let mut cache = self.cache.lock().expect("rar cache mutex poisoned");
            if let Some(cached) = cache.get(index) {
                return Ok(cached);
            }
        }

        let had_password = self.password.is_some();
        let mut cursor = open_rar_archive(&self.path, self.password.as_deref())
            .open_for_processing()
            .map_err(|err| SourceError::from(map_unrar_error(&err, had_password)))?;

        let mut raw_idx = 0usize;
        let mut extracted_target: Option<Vec<u8>> = None;
        let lookahead_end = (index + 4).min(self.entries.len().saturating_sub(1));
        let mut pending_lookahead: usize = if self.is_solid {
            ((index + 1)..=lookahead_end)
                .filter(|&neighbor| {
                    let meta = &self.entries[neighbor];
                    meta.raw_index > target.raw_index && meta.byte_size <= MAX_ARCHIVE_ENTRY_BYTES
                })
                .count()
        } else {
            0
        };
        let mut lookahead_buffers: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut lookahead_bytes: u64 = 0;
        const MAX_LOOKAHEAD_BYTES: u64 = 32 * 1024 * 1024;

        while let Some(header) = cursor
            .read_header()
            .map_err(|err| SourceError::from(map_unrar_error(&err, had_password)))?
        {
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
                extracted_target = Some(bytes.clone());
                lookahead_buffers.push((index, bytes));
                if pending_lookahead == 0 {
                    break;
                }
                cursor = next;
                raw_idx += 1;
                continue;
            }

            if self.is_solid
                && let Some(&entry_idx) = self.raw_to_entry.get(&raw_idx)
            {
                let neighbor = &self.entries[entry_idx];
                let should_prefetch = entry_idx > index
                    && entry_idx <= lookahead_end
                    && neighbor.byte_size <= MAX_ARCHIVE_ENTRY_BYTES
                    && lookahead_bytes + neighbor.byte_size <= MAX_LOOKAHEAD_BYTES;
                if should_prefetch {
                    let (bytes, next) = header
                        .read()
                        .map_err(|err| SourceError::from(map_unrar_error(&err, had_password)))?;
                    if (bytes.len() as u64) <= MAX_ARCHIVE_ENTRY_BYTES {
                        lookahead_bytes += bytes.len() as u64;
                        lookahead_buffers.push((entry_idx, bytes));
                    }
                    if raw_idx > target.raw_index {
                        pending_lookahead = pending_lookahead.saturating_sub(1);
                    }
                    cursor = next;
                    raw_idx += 1;
                    if extracted_target.is_some() && pending_lookahead == 0 {
                        break;
                    }
                    continue;
                } else if raw_idx > target.raw_index
                    && entry_idx > index
                    && entry_idx <= lookahead_end
                {
                    pending_lookahead = pending_lookahead.saturating_sub(1);
                }
            }

            raw_idx += 1;
            cursor = header
                .skip()
                .map_err(|err| SourceError::from(map_unrar_error(&err, had_password)))?;
            if extracted_target.is_some() && pending_lookahead == 0 {
                break;
            }
        }

        if !lookahead_buffers.is_empty() {
            let mut cache = self.cache.lock().expect("rar cache mutex poisoned");
            for (cached_idx, bytes) in lookahead_buffers {
                cache.insert(cached_idx, bytes);
            }
        }

        extracted_target.ok_or_else(|| {
            SourceError::Other(format!(
                "RAR entry '{}' not found at index {}",
                target.internal_path, target.raw_index
            ))
        })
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
        self.entries.len()
    }

    fn entry_meta(&self, index: usize) -> Option<EntryMeta> {
        let entry = self.entries.get(index)?;
        Some(EntryMeta {
            display_name: entry.display_name.clone(),
            full_label: format!("{} :: {}", self.label, entry.internal_path),
            byte_size: Some(entry.byte_size),
            extension: Some(entry.extension.clone()),
        })
    }

    fn read_bytes(&self, index: usize) -> Result<Vec<u8>, SourceError> {
        self.extract_entry(index)
    }

    fn entry_path(&self, _index: usize) -> Option<PathBuf> {
        None
    }

    fn archive_format(&self) -> Option<&'static str> {
        Some("RAR")
    }

    fn archive_entry_summaries(&self) -> Vec<ArchiveEntrySummary> {
        self.entries
            .iter()
            .map(|e| ArchiveEntrySummary {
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
}
