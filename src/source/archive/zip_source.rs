use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use zip::ZipArchive;
use zip::result::ZipError;

use super::{
    ArchiveOpenError, MAX_ARCHIVE_ENTRY_BYTES, entry_file_name, extract_supported_extension,
    is_ignored_archive_entry, normalize_archive_path, read_bounded, read_bounded_cancellable,
};
use crate::source::natural_sort::natural_path_cmp;
use crate::source::{
    EntryId, EntryMeta, EntryRevision, EntrySummary, ImageSource, SourceCapabilities, SourceError,
};

#[derive(Debug, Clone)]
struct RawZipEntryMeta {
    raw_name: Vec<u8>,
    is_dir: bool,
    is_utf8: bool,
    encrypted: bool,
    byte_size: u64,
}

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
    entry_passwords: Mutex<HashMap<usize, String>>,
    duplicate_entries_omitted: usize,
    entries: Vec<ZipEntry>,
    archive: Mutex<ZipArchive<BufReader<File>>>,
}

impl ZipSource {
    /// Opens a ZIP/CBZ archive at `path`, verifying `password` if any image entries are encrypted.
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self, ArchiveOpenError> {
        let mut cd_file = File::open(path).map_err(|err| {
            ArchiveOpenError::Other(format!("failed to open {}: {err}", path.display()))
        })?;
        let cd_reader = File::open(path).map_err(|err| {
            ArchiveOpenError::Other(format!("failed to open {}: {err}", path.display()))
        })?;
        let mut archive = ZipArchive::new(BufReader::new(cd_reader))
            .map_err(|err| ArchiveOpenError::Other(format!("invalid ZIP archive: {err}")))?;

        let raw_entry_total = read_eocd_total_entries(&mut cd_file).unwrap_or(archive.len() as u64);
        let duplicate_entries_omitted =
            usize::try_from(raw_entry_total.saturating_sub(archive.len() as u64))
                .unwrap_or(usize::MAX);

        let raw_entries = scan_central_directory(&mut cd_file, archive.len())
            .unwrap_or_else(|| fallback_scan_raw_entries(&mut archive));

        let legacy_encoding = detect_legacy_filename_encoding(&raw_entries);

        let mut entries = Vec::new();
        for (idx, meta) in raw_entries.into_iter().enumerate() {
            if meta.is_dir {
                continue;
            }
            let decoded_name = decode_zip_filename(&meta, legacy_encoding);
            let normalized = normalize_archive_path(&decoded_name);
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
                byte_size: meta.byte_size,
                extension,
                encrypted: meta.encrypted,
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
            entry_passwords: Mutex::new(HashMap::new()),
            duplicate_entries_omitted,
            entries,
            archive: Mutex::new(archive),
        })
    }
}

fn fallback_scan_raw_entries(archive: &mut ZipArchive<BufReader<File>>) -> Vec<RawZipEntryMeta> {
    let mut out = Vec::with_capacity(archive.len());
    for idx in 0..archive.len() {
        let Ok(file) = archive.by_index_raw(idx) else {
            out.push(RawZipEntryMeta {
                raw_name: Vec::new(),
                is_dir: true,
                is_utf8: true,
                encrypted: false,
                byte_size: 0,
            });
            continue;
        };
        let raw_name = file.name_raw().to_vec();
        let is_utf8 = std::str::from_utf8(&raw_name).is_ok();
        out.push(RawZipEntryMeta {
            raw_name,
            is_dir: file.is_dir(),
            is_utf8,
            encrypted: file.encrypted(),
            byte_size: file.size(),
        });
    }
    out
}

/// Reads the EOCD / ZIP64 EOCD total entry count to detect duplicate member names deduplicated by `zip`.
fn read_eocd_total_entries(file: &mut File) -> Option<u64> {
    const EOCD_SIG: u32 = 0x0605_4B50;
    const ZIP64_LOCATOR_SIG: u32 = 0x0706_4B50;
    const ZIP64_EOCD_SIG: u32 = 0x0606_4B50;

    let file_len = file.seek(SeekFrom::End(0)).ok()?;
    if file_len < 22 {
        return None;
    }

    let tail_len = file_len.min(65_557);
    let tail_start = file_len - tail_len;
    file.seek(SeekFrom::Start(tail_start)).ok()?;
    let mut tail = vec![0u8; tail_len as usize];
    file.read_exact(&mut tail).ok()?;

    let mut pos = tail.len().saturating_sub(22);
    let eocd_pos = loop {
        if le_u32(&tail[pos..]) == EOCD_SIG {
            let comment_len = le_u16(&tail[pos + 20..]) as usize;
            if pos + 22 + comment_len == tail.len() {
                break Some(pos);
            }
        }
        if pos == 0 {
            break None;
        }
        pos -= 1;
    }?;

    let total_entries_16 = le_u16(&tail[eocd_pos + 10..]);
    let mut total_entries = u64::from(total_entries_16);

    let eocd_abs = tail_start + eocd_pos as u64;
    if eocd_abs >= 20 {
        let mut locator = [0u8; 20];
        file.seek(SeekFrom::Start(eocd_abs - 20)).ok()?;
        if file.read_exact(&mut locator).is_ok() && le_u32(&locator[0..]) == ZIP64_LOCATOR_SIG {
            let zip64_eocd_off = le_u64(&locator[8..]);
            if zip64_eocd_off.checked_add(56)? <= eocd_abs - 20 {
                let mut z64 = [0u8; 56];
                file.seek(SeekFrom::Start(zip64_eocd_off)).ok()?;
                file.read_exact(&mut z64).ok()?;
                if le_u32(&z64[0..]) == ZIP64_EOCD_SIG {
                    total_entries = le_u64(&z64[32..]);
                }
            }
        }
    }
    Some(total_entries)
}

/// Reads the ZIP Central Directory in a single contiguous read to avoid per-entry local header seeks.
fn scan_central_directory(file: &mut File, expected_count: usize) -> Option<Vec<RawZipEntryMeta>> {
    const EOCD_SIG: u32 = 0x0605_4B50;
    const ZIP64_LOCATOR_SIG: u32 = 0x0706_4B50;
    const ZIP64_EOCD_SIG: u32 = 0x0606_4B50;
    const CD_HEADER_SIG: u32 = 0x0201_4B50;
    const MAX_CD_BYTES: u64 = 64 * 1024 * 1024;

    let file_len = file.seek(SeekFrom::End(0)).ok()?;
    if file_len < 22 {
        return None;
    }

    let tail_len = file_len.min(65_557);
    let tail_start = file_len - tail_len;
    file.seek(SeekFrom::Start(tail_start)).ok()?;
    let mut tail = vec![0u8; tail_len as usize];
    file.read_exact(&mut tail).ok()?;

    let mut eocd_rel = None;
    let mut pos = tail.len().saturating_sub(22);
    loop {
        if le_u32(&tail[pos..]) == EOCD_SIG {
            let comment_len = le_u16(&tail[pos + 20..]) as usize;
            if pos + 22 + comment_len == tail.len() {
                eocd_rel = Some(pos);
                break;
            }
        }
        if pos == 0 {
            break;
        }
        pos -= 1;
    }

    let eocd_pos = eocd_rel?;
    let eocd = &tail[eocd_pos..];
    let disk_num = le_u16(&eocd[4..]);
    let cd_disk = le_u16(&eocd[6..]);
    let total_entries_16 = le_u16(&eocd[10..]);
    let cd_size_32 = le_u32(&eocd[12..]);
    let cd_offset_32 = le_u32(&eocd[16..]);

    let mut total_entries = u64::from(total_entries_16);
    let mut cd_size = u64::from(cd_size_32);
    let mut cd_offset = u64::from(cd_offset_32);

    let eocd_abs = tail_start + eocd_pos as u64;
    if eocd_abs >= 20 {
        let mut locator = [0u8; 20];
        file.seek(SeekFrom::Start(eocd_abs - 20)).ok()?;
        if file.read_exact(&mut locator).is_ok() && le_u32(&locator[0..]) == ZIP64_LOCATOR_SIG {
            let zip64_eocd_off = le_u64(&locator[8..]);
            if zip64_eocd_off.checked_add(56)? <= eocd_abs - 20 {
                let mut z64 = [0u8; 56];
                file.seek(SeekFrom::Start(zip64_eocd_off)).ok()?;
                file.read_exact(&mut z64).ok()?;
                if le_u32(&z64[0..]) == ZIP64_EOCD_SIG {
                    let z64_disk = le_u32(&z64[16..]);
                    let z64_cd_disk = le_u32(&z64[20..]);
                    if z64_disk != 0 || z64_cd_disk != 0 {
                        return None;
                    }
                    total_entries = le_u64(&z64[32..]);
                    cd_size = le_u64(&z64[40..]);
                    cd_offset = le_u64(&z64[48..]);
                }
            }
        }
    } else if disk_num != 0 || cd_disk != 0 {
        return None;
    }

    if total_entries != expected_count as u64 || cd_size > MAX_CD_BYTES {
        return None;
    }

    let actual_cd_offset = if cd_offset
        .checked_add(cd_size)
        .is_some_and(|end| end <= file_len)
    {
        let mut probe = [0u8; 4];
        if file.seek(SeekFrom::Start(cd_offset)).is_ok()
            && file.read_exact(&mut probe).is_ok()
            && le_u32(&probe) == CD_HEADER_SIG
        {
            cd_offset
        } else {
            eocd_abs.checked_sub(cd_size)?
        }
    } else {
        eocd_abs.checked_sub(cd_size)?
    };
    if actual_cd_offset.checked_add(cd_size)? > file_len {
        return None;
    }

    file.seek(SeekFrom::Start(actual_cd_offset)).ok()?;
    let mut cd_buf = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd_buf).ok()?;

    let mut entries = Vec::with_capacity(expected_count);
    let mut offset = 0usize;
    for _ in 0..expected_count {
        if offset + 46 > cd_buf.len() || le_u32(&cd_buf[offset..]) != CD_HEADER_SIG {
            return None;
        }
        let version_made_by = le_u16(&cd_buf[offset + 4..]);
        let host_os = version_made_by >> 8;
        let flags = le_u16(&cd_buf[offset + 8..]);
        let uncomp_32 = le_u32(&cd_buf[offset + 24..]);
        let name_len = le_u16(&cd_buf[offset + 28..]) as usize;
        let extra_len = le_u16(&cd_buf[offset + 30..]) as usize;
        let comment_len = le_u16(&cd_buf[offset + 32..]) as usize;
        let ext_attr = le_u32(&cd_buf[offset + 38..]);

        let name_start = offset + 46;
        let extra_start = name_start.checked_add(name_len)?;
        let comment_start = extra_start.checked_add(extra_len)?;
        let next_offset = comment_start.checked_add(comment_len)?;
        if next_offset > cd_buf.len() {
            return None;
        }

        let header_name = &cd_buf[name_start..extra_start];
        let extra = &cd_buf[extra_start..comment_start];
        let byte_size = if uncomp_32 == u32::MAX {
            parse_zip64_uncompressed_size(extra).unwrap_or(u64::from(uncomp_32))
        } else {
            u64::from(uncomp_32)
        };

        let (raw_name, is_utf8) =
            if let Some(utf8_override) = parse_unicode_path_extra(extra, header_name) {
                (utf8_override, true)
            } else {
                (header_name.to_vec(), (flags & 0x0800) != 0)
            };

        let is_dir = raw_name.ends_with(b"/")
            || raw_name.ends_with(b"\\")
            || (matches!(host_os, 0 | 10 | 11 | 14) && (ext_attr & 0x10) != 0)
            || (host_os == 3 && ((ext_attr >> 16) & 0o17_0000) == 0o04_0000);

        entries.push(RawZipEntryMeta {
            raw_name,
            is_dir,
            is_utf8,
            encrypted: (flags & 0x0001) != 0,
            byte_size,
        });
        offset = next_offset;
    }

    Some(entries)
}

fn parse_unicode_path_extra(extra: &[u8], raw_name: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 0usize;
    while pos + 4 <= extra.len() {
        let header_id = le_u16(&extra[pos..]);
        let data_size = le_u16(&extra[pos + 2..]) as usize;
        pos += 4;
        if pos + data_size > extra.len() {
            return None;
        }
        if header_id == 0x7075 && data_size >= 5 && extra[pos] == 1 {
            let stored_crc = le_u32(&extra[pos + 1..]);
            let utf8_bytes = &extra[pos + 5..pos + data_size];
            if stored_crc == ieee_crc32(raw_name) && std::str::from_utf8(utf8_bytes).is_ok() {
                return Some(utf8_bytes.to_vec());
            }
        }
        pos += data_size;
    }
    None
}

fn ieee_crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn parse_zip64_uncompressed_size(extra: &[u8]) -> Option<u64> {
    let mut pos = 0usize;
    while pos + 4 <= extra.len() {
        let header_id = le_u16(&extra[pos..]);
        let data_size = le_u16(&extra[pos + 2..]) as usize;
        pos += 4;
        if pos + data_size > extra.len() {
            return None;
        }
        if header_id == 0x0001 && data_size >= 8 {
            return Some(le_u64(&extra[pos..pos + 8]));
        }
        pos += data_size;
    }
    None
}

fn detect_legacy_filename_encoding(
    entries: &[RawZipEntryMeta],
) -> Option<&'static encoding_rs::Encoding> {
    const MAX_SAMPLE_BYTES: usize = 256 * 1024;
    let mut sample = Vec::new();

    for meta in entries {
        if meta.is_utf8
            || !meta.raw_name.iter().any(|&b| b >= 0x80)
            || std::str::from_utf8(&meta.raw_name).is_ok()
        {
            continue;
        }
        if sample.len() + meta.raw_name.len() + 1 > MAX_SAMPLE_BYTES {
            break;
        }
        sample.extend_from_slice(&meta.raw_name);
        sample.push(b'\n');
    }

    if sample.is_empty() {
        return None;
    }

    let mut detector = EncodingDetector::new(Iso2022JpDetection::Allow);
    detector.feed(&sample, true);
    Some(detector.guess(None, Utf8Detection::Deny))
}

fn decode_zip_filename(
    meta: &RawZipEntryMeta,
    legacy_encoding: Option<&'static encoding_rs::Encoding>,
) -> String {
    if meta.is_utf8 {
        return String::from_utf8_lossy(&meta.raw_name).into_owned();
    }
    if !meta.raw_name.iter().any(|&b| b >= 0x80) {
        return String::from_utf8_lossy(&meta.raw_name).into_owned();
    }
    if let Ok(valid_utf8) = std::str::from_utf8(&meta.raw_name) {
        return valid_utf8.to_owned();
    }
    if let Some(enc) = legacy_encoding {
        let (decoded, _, _) = enc.decode(&meta.raw_name);
        return decoded.into_owned();
    }
    String::from_utf8_lossy(&meta.raw_name).into_owned()
}

fn le_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn le_u64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

fn verify_zip_entry(
    archive: &mut ZipArchive<BufReader<File>>,
    entry: &ZipEntry,
    password: &str,
) -> Result<(), ArchiveOpenError> {
    if entry.byte_size > MAX_ARCHIVE_ENTRY_BYTES {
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
        SourceError::Cancelled => ArchiveOpenError::Other("operation cancelled".to_owned()),
        SourceError::NotFound(msg)
        | SourceError::PermissionDenied(msg)
        | SourceError::TooLarge(msg) => ArchiveOpenError::Other(msg),
        SourceError::Other(msg) => {
            let lower = msg.to_ascii_lowercase();
            if encrypted
                && (lower.contains("password")
                    || lower.contains("hmac")
                    || lower.contains("crc")
                    || lower.contains("checksum")
                    || lower.contains("deflate")
                    || lower.contains("corrupt")
                    || lower.contains("invalid data"))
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
            let per_entry_pw = self
                .entry_passwords
                .lock()
                .expect("zip entry passwords mutex poisoned")
                .get(&index)
                .cloned();
            let Some(pw) = per_entry_pw.as_deref().or(self.password.as_deref()) else {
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

    fn read_bytes_cancellable(
        &self,
        index: usize,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Vec<u8>, SourceError> {
        if cancel.load(Ordering::Acquire) {
            return Err(SourceError::Cancelled);
        }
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
        if cancel.load(Ordering::Acquire) {
            return Err(SourceError::Cancelled);
        }
        if entry.encrypted {
            let per_entry_pw = self
                .entry_passwords
                .lock()
                .expect("zip entry passwords mutex poisoned")
                .get(&index)
                .cloned();
            let Some(pw) = per_entry_pw.as_deref().or(self.password.as_deref()) else {
                return Err(SourceError::PasswordRequired);
            };
            let reader = archive
                .by_index_decrypt(entry.archive_index, pw.as_bytes())
                .map_err(|err| SourceError::from(map_zip_open_error(err, true)))?;
            read_bounded_cancellable(
                reader,
                MAX_ARCHIVE_ENTRY_BYTES,
                Some(entry.byte_size),
                cancel.as_ref(),
            )
            .map_err(|err| {
                if matches!(err, SourceError::Cancelled) {
                    err
                } else {
                    SourceError::from(map_zip_read_error(err, true))
                }
            })
        } else {
            let reader = archive
                .by_index(entry.archive_index)
                .map_err(|err| SourceError::from(map_zip_open_error(err, false)))?;
            read_bounded_cancellable(
                reader,
                MAX_ARCHIVE_ENTRY_BYTES,
                Some(entry.byte_size),
                cancel.as_ref(),
            )
        }
    }

    fn entry_path(&self, _index: usize) -> Option<PathBuf> {
        None
    }

    fn entry_id(&self, index: usize) -> Option<EntryId> {
        self.entries
            .get(index)
            .map(|e| EntryId::ArchiveMember(e.archive_index))
    }

    fn entry_revision(&self, index: usize) -> EntryRevision {
        self.entries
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
        Some("ZIP")
    }

    fn entry_summaries(&self) -> Vec<EntrySummary> {
        self.entries
            .iter()
            .map(|e| EntrySummary {
                display_path: e.internal_path.clone(),
                byte_size: Some(e.byte_size),
            })
            .collect()
    }

    fn open_warning(&self) -> Option<String> {
        (self.duplicate_entries_omitted > 0).then(|| {
            format!(
                "ZIP archive contained {} duplicate entry path(s); duplicate entries cannot be shown",
                self.duplicate_entries_omitted
            )
        })
    }

    fn unlock_entry(&self, index: usize, password: &str) -> Result<(), SourceError> {
        let entry = self
            .entries
            .get(index)
            .ok_or_else(|| SourceError::Other(format!("entry index {index} out of bounds")))?;
        if !entry.encrypted {
            return Ok(());
        }
        let mut archive = self.archive.lock().expect("zip archive mutex poisoned");
        verify_zip_entry(&mut archive, entry, password).map_err(SourceError::from)?;
        self.entry_passwords
            .lock()
            .expect("zip entry passwords mutex poisoned")
            .insert(index, password.to_owned());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::ZipSource;
    use crate::source::archive::ArchiveOpenError;
    use crate::source::{ImageSource, SourceError};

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

    fn build_minimal_legacy_zip(entries: &[(&[u8], &[u8], &[u8])]) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut cd = Vec::new();

        for &(name, extra, data) in entries {
            let local_offset = buf.len() as u32;
            // Local File Header (flag bits = 0 => legacy non-UTF8, compression = 0 Store).
            buf.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
            buf.extend_from_slice(&20u16.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
            buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
            buf.extend_from_slice(&(extra.len() as u16).to_le_bytes());
            buf.extend_from_slice(name);
            buf.extend_from_slice(extra);
            buf.extend_from_slice(data);

            // Central Directory Header.
            cd.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&(extra.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name);
            cd.extend_from_slice(extra);
        }

        let cd_offset = buf.len() as u32;
        let cd_size = cd.len() as u32;
        let count = entries.len() as u16;
        buf.extend_from_slice(&cd);

        // End of Central Directory.
        buf.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&count.to_le_bytes());
        buf.extend_from_slice(&count.to_le_bytes());
        buf.extend_from_slice(&cd_size.to_le_bytes());
        buf.extend_from_slice(&cd_offset.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf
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
        let summaries = src.entry_summaries();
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

    #[test]
    fn zip_source_decodes_legacy_shift_jis_mixed_utf8_and_unicode_extra_cleanly() {
        let sjis_10 = encoding_rs::SHIFT_JIS
            .encode("転生したらスライムだった件 10/00001.png")
            .0
            .into_owned();
        let sjis_2 = encoding_rs::SHIFT_JIS
            .encode("転生したらスライムだった件 2/00001.png")
            .0
            .into_owned();
        let sjis_1 = encoding_rs::SHIFT_JIS
            .encode("転生したらスライムだった件 1/00001.png")
            .0
            .into_owned();
        let unflagged_utf8 = "第1話/01.png".as_bytes();

        // Info-ZIP 0x7075 Unicode Path extra field overriding an ASCII placeholder name.
        let placeholder_name = b"????/01.png";
        let extra_utf8 = "補遺/01.png".as_bytes();
        let crc = super::ieee_crc32(placeholder_name);
        let mut extra_7075 = Vec::new();
        extra_7075.extend_from_slice(&0x7075u16.to_le_bytes());
        extra_7075.extend_from_slice(&((5 + extra_utf8.len()) as u16).to_le_bytes());
        extra_7075.push(1u8);
        extra_7075.extend_from_slice(&crc.to_le_bytes());
        extra_7075.extend_from_slice(extra_utf8);

        let img = tiny_png([30, 140, 210]);

        let zip_bytes = build_minimal_legacy_zip(&[
            (&sjis_10, &[], &img),
            (&sjis_2, &[], &img),
            (&sjis_1, &[], &img),
            (unflagged_utf8, &[], &img),
            (placeholder_name, &extra_7075, &img),
        ]);
        let path = unique_temp_path("legacy_sjis_mixed.zip");
        std::fs::write(&path, &zip_bytes).expect("write legacy sjis mixed zip");

        let src = ZipSource::open(&path, None).expect("open legacy sjis mixed zip");
        let paths: Vec<String> = src
            .entry_summaries()
            .into_iter()
            .map(|s| s.display_path)
            .collect();
        assert_eq!(
            paths,
            [
                "第1話/01.png",
                "補遺/01.png",
                "転生したらスライムだった件 1/00001.png",
                "転生したらスライムだった件 2/00001.png",
                "転生したらスライムだった件 10/00001.png",
            ]
        );
        drop(src);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn zip_source_reports_duplicate_member_names_warning() {
        let path = unique_temp_path("duplicate_names.cbz");
        let img1 = tiny_png([255, 0, 0]);
        let img2 = tiny_png([0, 255, 0]);

        let zip_bytes =
            build_minimal_legacy_zip(&[(b"page.png", &[], &img1), (b"page.png", &[], &img2)]);
        std::fs::write(&path, &zip_bytes).expect("write dup zip");

        let src = ZipSource::open(&path, None).expect("open dup zip");
        assert!(src.open_warning().is_some());
        drop(src);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn zip_source_unlocks_later_entry_with_different_password() {
        let path = unique_temp_path("multi_pw.cbz");
        let img1 = tiny_png([255, 0, 0]);
        let img2 = tiny_png([0, 0, 255]);

        {
            let file = std::fs::File::create(&path).expect("create multi_pw zip");
            let mut writer = zip::ZipWriter::new(file);
            let opts1 = zip::write::SimpleFileOptions::default()
                .with_aes_encryption(zip::AesMode::Aes256, "first-secret");
            writer.start_file("01.png", opts1).expect("start 01.png");
            writer.write_all(&img1).expect("write 01.png");

            let opts2 = zip::write::SimpleFileOptions::default()
                .with_aes_encryption(zip::AesMode::Aes256, "second-secret");
            writer.start_file("02.png", opts2).expect("start 02.png");
            writer.write_all(&img2).expect("write 02.png");
            writer.finish().expect("finish multi_pw zip");
        }

        let src = ZipSource::open(&path, Some("first-secret")).expect("open with first pw");
        assert_eq!(src.read_bytes(0).expect("read 01.png"), img1);
        assert!(src.read_bytes(1).is_err(), "02.png needs its own password");
        src.unlock_entry(1, "second-secret")
            .expect("unlock 02.png with second password");
        assert_eq!(src.read_bytes(1).expect("read 02.png"), img2);

        drop(src);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn zip_source_read_bytes_cancellable_aborts_after_lock_wait() {
        let path = unique_temp_path("cancel_wait.cbz");
        let img = tiny_png([20, 200, 90]);
        let zip_bytes = build_minimal_legacy_zip(&[(b"01.png", &[], &img)]);
        std::fs::write(&path, &zip_bytes).expect("write zip");

        let src = Arc::new(ZipSource::open(&path, None).expect("open zip"));
        let cancel = Arc::new(AtomicBool::new(false));
        let guard = src.archive.lock().expect("lock archive");

        let src_worker = Arc::clone(&src);
        let cancel_worker = Arc::clone(&cancel);
        let handle =
            std::thread::spawn(move || src_worker.read_bytes_cancellable(0, &cancel_worker));
        std::thread::sleep(std::time::Duration::from_millis(20));
        cancel.store(true, Ordering::Release);
        drop(guard);

        let result = handle.join().expect("join cancel worker");
        assert_eq!(result, Err(SourceError::Cancelled));

        drop(src);
        let _ = std::fs::remove_file(&path);
    }
}
