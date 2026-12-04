use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sevenz_rust2::{Archive, BlockDecoder, Error as SevenZError, Password};

use super::{
    ArchiveOpenError, MAX_ARCHIVE_ENTRY_BYTES, SOLID_CACHE_BUDGET_BYTES, SolidByteCache,
    entry_file_name, extract_supported_extension, is_ignored_archive_entry, normalize_archive_path,
    read_bounded,
};
use crate::source::natural_sort::natural_path_cmp;
use crate::source::{ArchiveEntrySummary, EntryMeta, ImageSource, SourceError};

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

/// Read-only `ImageSource` backed by a `.7z` or `.cb7` archive.
pub struct SevenZSource {
    path: PathBuf,
    label: String,
    password: Password,
    archive: Archive,
    entries: Vec<SevenZEntry>,
    cache: Mutex<SolidByteCache>,
}

impl SevenZSource {
    /// Opens a 7z/CB7 archive at `path`, verifying `password` if headers or entries are encrypted.
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self, ArchiveOpenError> {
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

        let source = Self {
            path: path.to_path_buf(),
            label: path.display().to_string(),
            password: pw,
            archive,
            entries,
            cache: Mutex::new(SolidByteCache::new(SOLID_CACHE_BUDGET_BYTES)),
        };

        if let Some((enc_idx, _)) = source.entries.iter().enumerate().find(|(_, e)| e.encrypted) {
            if password.is_none() {
                return Err(ArchiveOpenError::PasswordRequired);
            }
            source
                .decode_entry_block(enc_idx)
                .map_err(|err| match err {
                    SourceError::PasswordRequired => ArchiveOpenError::PasswordRequired,
                    SourceError::WrongPassword => ArchiveOpenError::WrongPassword,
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
        let entry = self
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
            let mut cache = self.cache.lock().expect("7z solid cache mutex poisoned");
            if let Some(cached) = cache.get(index) {
                return Ok(cached);
            }
        }

        let Some(block_index) = entry.block_index else {
            return Ok(Vec::new());
        };

        let mut file = File::open(&self.path).map_err(|err| {
            SourceError::Other(format!("failed to open {}: {err}", self.path.display()))
        })?;
        let decoder = BlockDecoder::new(1, block_index, &self.archive, &self.password, &mut file);

        let mut target_bytes: Option<Vec<u8>> = None;
        let mut extracted_siblings: Vec<(usize, Vec<u8>)> = Vec::new();
        let target_file_index = entry.file_index;
        let had_password = !self.password.is_empty();
        let entry_encrypted = entry.encrypted;

        decoder
            .for_each_entries(&mut |arch_entry, reader| {
                // Find the current entry's file index in archive.files via pointer or name+size.
                let matched_entry_idx = self.entries.iter().position(|e| {
                    e.block_index == Some(block_index)
                        && e.byte_size == arch_entry.size()
                        && normalize_archive_path(arch_entry.name()) == e.internal_path
                });

                let Some(entry_idx) = matched_entry_idx else {
                    std::io::copy(reader, &mut std::io::sink())?;
                    return Ok(true);
                };

                let meta = &self.entries[entry_idx];
                if meta.file_index == target_file_index {
                    let bytes = read_bounded(reader, MAX_ARCHIVE_ENTRY_BYTES, Some(meta.byte_size))
                        .map_err(|err| std::io::Error::other(err.to_string()))?;
                    target_bytes = Some(bytes.clone());
                    extracted_siblings.push((entry_idx, bytes));
                } else if meta.byte_size <= MAX_ARCHIVE_ENTRY_BYTES {
                    let bytes = read_bounded(reader, MAX_ARCHIVE_ENTRY_BYTES, Some(meta.byte_size))
                        .map_err(|err| std::io::Error::other(err.to_string()))?;
                    extracted_siblings.push((entry_idx, bytes));
                } else {
                    std::io::copy(reader, &mut std::io::sink())?;
                }
                Ok(true)
            })
            .map_err(|err| {
                if entry_encrypted {
                    SourceError::from(map_sevenz_error(err, had_password))
                } else {
                    SourceError::Other(format!("failed decoding 7z block: {err}"))
                }
            })?;

        if !extracted_siblings.is_empty() {
            let mut cache = self.cache.lock().expect("7z solid cache mutex poisoned");
            for (idx, bytes) in extracted_siblings {
                cache.insert(idx, bytes);
            }
        }

        target_bytes.ok_or_else(|| {
            SourceError::Other(format!(
                "7z entry '{}' was not produced by block {block_index}",
                entry.internal_path
            ))
        })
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
        self.decode_entry_block(index)
    }

    fn entry_path(&self, _index: usize) -> Option<PathBuf> {
        None
    }

    fn archive_format(&self) -> Option<&'static str> {
        Some("7Z")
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
        let summaries = src.archive_entry_summaries();
        assert_eq!(summaries[0].display_path, "ch1/2.png");
        assert_eq!(summaries[1].display_path, "ch1/10.png");

        assert_eq!(src.read_bytes(0).expect("read 2.png"), png_a);
        assert_eq!(src.read_bytes(1).expect("read 10.png"), png_b);
        drop(src);
        let _ = std::fs::remove_file(&path);
    }
}
