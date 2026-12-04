use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use zip::ZipArchive;
use zip::result::ZipError;

use super::{
    ArchiveOpenError, MAX_ARCHIVE_ENTRY_BYTES, entry_file_name, extract_supported_extension,
    is_ignored_archive_entry, normalize_archive_path, read_bounded,
};
use crate::source::natural_sort::natural_path_cmp;
use crate::source::{ArchiveEntrySummary, EntryMeta, ImageSource, SourceError};

#[derive(Debug, Clone)]
struct ZipEntry {
    archive_index: usize,
    internal_path: String,
    display_name: String,
    byte_size: u64,
    extension: String,
    encrypted: bool,
}

/// Read-only `ImageSource` backed by a `.zip` or `.cbz` archive.
pub struct ZipSource {
    label: String,
    password: Option<String>,
    entries: Vec<ZipEntry>,
    archive: Mutex<ZipArchive<BufReader<File>>>,
}

impl ZipSource {
    /// Opens a ZIP/CBZ archive at `path`, verifying `password` if any image entries are encrypted.
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self, ArchiveOpenError> {
        let file = File::open(path).map_err(|err| {
            ArchiveOpenError::Other(format!("failed to open {}: {err}", path.display()))
        })?;
        let mut archive = ZipArchive::new(BufReader::new(file))
            .map_err(|err| ArchiveOpenError::Other(format!("invalid ZIP archive: {err}")))?;

        let mut entries = Vec::new();
        for idx in 0..archive.len() {
            let file = archive.by_index_raw(idx).map_err(|err| {
                ArchiveOpenError::Other(format!("failed reading ZIP entry {idx}: {err}"))
            })?;
            if file.is_dir() {
                continue;
            }
            let raw_name = match file.name() {
                Ok(name) => name.into_owned(),
                Err(_) => String::from_utf8_lossy(file.name_raw()).into_owned(),
            };
            let normalized = normalize_archive_path(&raw_name);
            if is_ignored_archive_entry(&normalized) {
                continue;
            }
            let Some(extension) = extract_supported_extension(&normalized) else {
                continue;
            };
            entries.push(ZipEntry {
                archive_index: idx,
                display_name: entry_file_name(&normalized),
                internal_path: normalized,
                byte_size: file.size(),
                extension,
                encrypted: file.encrypted(),
            });
        }

        entries.sort_by(|a, b| natural_path_cmp(&a.internal_path, &b.internal_path));

        if let Some(first_enc) = entries.iter().find(|e| e.encrypted) {
            let Some(pw) = password else {
                return Err(ArchiveOpenError::PasswordRequired);
            };
            verify_zip_entry(&mut archive, first_enc, pw)?;
        }

        Ok(Self {
            label: path.display().to_string(),
            password: password.map(str::to_owned),
            entries,
            archive: Mutex::new(archive),
        })
    }
}

fn verify_zip_entry(
    archive: &mut ZipArchive<BufReader<File>>,
    entry: &ZipEntry,
    password: &str,
) -> Result<(), ArchiveOpenError> {
    if entry.byte_size > MAX_ARCHIVE_ENTRY_BYTES {
        // Oversized entries still shouldn't skip header password checks if possible; let read fail normally.
        let _ = archive
            .by_index_decrypt(entry.archive_index, password.as_bytes())
            .map_err(|err| map_zip_open_error(err, true))?;
        return Ok(());
    }
    let reader = archive
        .by_index_decrypt(entry.archive_index, password.as_bytes())
        .map_err(|err| map_zip_open_error(err, true))?;
    read_bounded(reader, MAX_ARCHIVE_ENTRY_BYTES, Some(entry.byte_size))
        .map_err(|err| map_zip_read_error(err, true))?;
    Ok(())
}

fn map_zip_read_error(err: SourceError, encrypted: bool) -> ArchiveOpenError {
    match err {
        SourceError::PasswordRequired => ArchiveOpenError::PasswordRequired,
        SourceError::WrongPassword => ArchiveOpenError::WrongPassword,
        SourceError::Other(msg) => {
            if encrypted
                && (msg.to_ascii_lowercase().contains("password")
                    || msg.to_ascii_lowercase().contains("hmac")
                    || msg.to_ascii_lowercase().contains("crc"))
            {
                ArchiveOpenError::WrongPassword
            } else {
                ArchiveOpenError::Other(msg)
            }
        }
    }
}

fn map_zip_open_error(err: ZipError, had_password: bool) -> ArchiveOpenError {
    match err {
        ZipError::InvalidPassword => {
            if had_password {
                ArchiveOpenError::WrongPassword
            } else {
                ArchiveOpenError::PasswordRequired
            }
        }
        other => ArchiveOpenError::Other(format!("failed to read ZIP entry: {other}")),
    }
}

impl ImageSource for ZipSource {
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

        let mut archive = self.archive.lock().expect("zip archive mutex poisoned");
        if entry.encrypted {
            let Some(pw) = &self.password else {
                return Err(SourceError::PasswordRequired);
            };
            let reader = archive
                .by_index_decrypt(entry.archive_index, pw.as_bytes())
                .map_err(|err| SourceError::from(map_zip_open_error(err, true)))?;
            read_bounded(reader, MAX_ARCHIVE_ENTRY_BYTES, Some(entry.byte_size))
                .map_err(|err| SourceError::from(map_zip_read_error(err, true)))
        } else {
            let reader = archive
                .by_index(entry.archive_index)
                .map_err(|err| SourceError::from(map_zip_open_error(err, false)))?;
            read_bounded(reader, MAX_ARCHIVE_ENTRY_BYTES, Some(entry.byte_size))
        }
    }

    fn entry_path(&self, _index: usize) -> Option<PathBuf> {
        None
    }

    fn archive_format(&self) -> Option<&'static str> {
        Some("ZIP")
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
    use std::io::Write;
    use std::path::PathBuf;

    use super::ZipSource;
    use crate::source::ImageSource;
    use crate::source::archive::ArchiveOpenError;

    fn unique_temp_path(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "quicklime_zip_test_{}_{}_{name}",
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
    fn zip_source_filters_junk_sorts_naturally_and_handles_aes_passwords() {
        let plain_path = unique_temp_path("plain.cbz");
        let file = std::fs::File::create(&plain_path).expect("create plain cbz");
        let mut writer = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();

        writer.start_file("readme.txt", opts).expect("start readme");
        writer.write_all(b"ignore me").expect("write readme");
        writer
            .start_file("__MACOSX/ch1/._01.png", opts)
            .expect("start macosx");
        writer.write_all(b"junk").expect("write macosx");
        writer.start_file("ch10/2.png", opts).expect("start ch10/2");
        writer
            .write_all(&tiny_png([10, 20, 30]))
            .expect("write ch10/2");
        writer.start_file("ch2/1.png", opts).expect("start ch2/1");
        writer
            .write_all(&tiny_png([40, 50, 60]))
            .expect("write ch2/1");
        writer.start_file("ch1/10.png", opts).expect("start ch1/10");
        writer
            .write_all(&tiny_png([70, 80, 90]))
            .expect("write ch1/10");
        writer.start_file("ch1/2.png", opts).expect("start ch1/2");
        writer
            .write_all(&tiny_png([100, 110, 120]))
            .expect("write ch1/2");
        writer.finish().expect("finish plain cbz");

        let src = ZipSource::open(&plain_path, None).expect("open plain cbz");
        assert_eq!(src.archive_format(), Some("ZIP"));
        assert_eq!(src.len(), 4);
        assert!(src.entry_path(0).is_none());
        let summaries = src.archive_entry_summaries();
        let ordered: Vec<&str> = summaries.iter().map(|s| s.display_path.as_str()).collect();
        assert_eq!(
            ordered,
            ["ch1/2.png", "ch1/10.png", "ch2/1.png", "ch10/2.png"]
        );

        let first_bytes = src.read_bytes(0).expect("read first entry");
        let decoded = crate::codec::decode_bytes(&first_bytes, Some("png")).expect("decode png");
        assert_eq!(&decoded.frames[0].rgba[..4], &[100, 110, 120, 255]);
        drop(src);
        let _ = std::fs::remove_file(&plain_path);

        let enc_path = unique_temp_path("encrypted.zip");
        let file = std::fs::File::create(&enc_path).expect("create enc zip");
        let mut writer = zip::ZipWriter::new(file);
        let enc_opts = zip::write::SimpleFileOptions::default()
            .with_aes_encryption(zip::AesMode::Aes256, "hunter2");
        writer
            .start_file("secret.png", enc_opts)
            .expect("start secret");
        writer
            .write_all(&tiny_png([200, 150, 50]))
            .expect("write secret");
        writer.finish().expect("finish enc zip");

        assert!(matches!(
            ZipSource::open(&enc_path, None),
            Err(ArchiveOpenError::PasswordRequired)
        ));
        assert!(matches!(
            ZipSource::open(&enc_path, Some("wrong")),
            Err(ArchiveOpenError::WrongPassword)
        ));
        let enc_src = ZipSource::open(&enc_path, Some("hunter2")).expect("unlock zip");
        let bytes = enc_src.read_bytes(0).expect("read encrypted png");
        let decoded = crate::codec::decode_bytes(&bytes, Some("png")).expect("decode enc png");
        assert_eq!(&decoded.frames[0].rgba[..4], &[200, 150, 50, 255]);
        drop(enc_src);
        let _ = std::fs::remove_file(&enc_path);
    }
}
