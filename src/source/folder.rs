use std::cmp::Ordering;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::natural_sort::natural_cmp;
use super::{
    EntryId, EntryMeta, EntryRevision, EntrySummary, FolderSortOrder, ImageSource, SortDirection,
    SortKey, SourceCapabilities, SourceError, is_supported_media_extension, normalized_path_id,
};

/// Maximum encoded file size loaded from disk per image (2 GiB).
pub const MAX_ENCODED_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone)]
struct FolderEntry {
    id: EntryId,
    path: PathBuf,
    name: String,
    extension: Option<String>,
    byte_size: Option<u64>,
    modified: Option<SystemTime>,
}

/// Filesystem directory-backed `ImageSource` supporting configurable folder sort orders.
pub struct FolderSource {
    dir: PathBuf,
    label: String,
    sort_order: FolderSortOrder,
    entries: Vec<FolderEntry>,
    id_to_index: HashMap<EntryId, usize>,
}

impl FolderSource {
    /// Returns the watched directory path backing this folder source.
    pub fn dir_path(&self) -> &Path {
        &self.dir
    }

    /// Returns the active sort order of this folder snapshot.
    pub fn sort_order(&self) -> FolderSortOrder {
        self.sort_order
    }

    /// Returns a new `FolderSource` snapshot sorted by `sort_order`.
    pub fn resorted(&self, sort_order: FolderSortOrder) -> Self {
        let mut entries = self.entries.clone();
        entries.sort_by(|a, b| compare_folder_entries(a, b, sort_order));
        let id_to_index = entries
            .iter()
            .enumerate()
            .map(|(idx, entry)| (entry.id.clone(), idx))
            .collect();
        Self {
            dir: self.dir.clone(),
            label: self.label.clone(),
            sort_order,
            entries,
            id_to_index,
        }
    }

    /// Re-scans the backing directory from disk using the current sort order.
    pub fn rescan(&self) -> Result<Self, String> {
        let (rescanned, _) = Self::scan(&self.dir, self.sort_order, Some(self))?;
        Ok(rescanned)
    }

    /// Returns true if `self` and `other` have identical sort order, entries, and file revisions.
    pub fn content_matches(&self, other: &Self) -> bool {
        if self.sort_order != other.sort_order || self.entries.len() != other.entries.len() {
            return false;
        }
        self.entries
            .iter()
            .zip(&other.entries)
            .all(|(a, b)| a.id == b.id && a.byte_size == b.byte_size && a.modified == b.modified)
    }

    /// Returns a new `FolderSource` snapshot with `id` removed while preserving sort order.
    pub fn without_entry(&self, id: &EntryId) -> Self {
        let entries: Vec<FolderEntry> = self
            .entries
            .iter()
            .filter(|e| &e.id != id)
            .cloned()
            .collect();
        let id_to_index = entries
            .iter()
            .enumerate()
            .map(|(idx, entry)| (entry.id.clone(), idx))
            .collect();
        Self {
            dir: self.dir.clone(),
            label: self.label.clone(),
            sort_order: self.sort_order,
            entries,
            id_to_index,
        }
    }

    /// Returns a new `FolderSource` snapshot with `path` inserted according to `self.sort_order`,
    /// along with the inserted entry's index.
    pub fn with_restored_file(&self, path: &Path) -> Result<(Self, usize), String> {
        let meta = std::fs::metadata(path)
            .map_err(|err| format!("failed to stat restored file {}: {err}", path.display()))?;
        if !meta.is_file() {
            return Err(format!(
                "restored path is not a regular file: {}",
                path.display()
            ));
        }

        let entry_path = match path.file_name() {
            Some(file_name) => self.dir.join(file_name),
            None => path.to_path_buf(),
        };
        let name = entry_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| entry_path.display().to_string());
        let ext = entry_path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        let id = normalized_path_id(&entry_path);
        let new_entry = FolderEntry {
            id: id.clone(),
            path: entry_path,
            name,
            extension: ext,
            byte_size: Some(meta.len()),
            modified: meta.modified().ok(),
        };

        let mut entries: Vec<FolderEntry> = self
            .entries
            .iter()
            .filter(|e| e.id != id)
            .cloned()
            .collect();
        let insert_idx = entries
            .binary_search_by(|existing| {
                compare_folder_entries(existing, &new_entry, self.sort_order)
            })
            .unwrap_or_else(|idx| idx);
        entries.insert(insert_idx, new_entry);

        let id_to_index = entries
            .iter()
            .enumerate()
            .map(|(idx, entry)| (entry.id.clone(), idx))
            .collect();

        Ok((
            Self {
                dir: self.dir.clone(),
                label: self.label.clone(),
                sort_order: self.sort_order,
                entries,
                id_to_index,
            },
            insert_idx,
        ))
    }

    /// Returns a new `FolderSource` snapshot updating a renamed file in-place (or removing it if no longer an image).
    pub fn with_renamed_file(
        &self,
        old_id: &EntryId,
        new_path: &Path,
    ) -> Result<(Self, Option<usize>), String> {
        let meta = std::fs::metadata(new_path)
            .map_err(|err| format!("failed to stat renamed file {}: {err}", new_path.display()))?;
        if !meta.is_file() {
            return Err(format!(
                "renamed path is not a regular file: {}",
                new_path.display()
            ));
        }

        let entry_path = match new_path.file_name() {
            Some(file_name) => self.dir.join(file_name),
            None => new_path.to_path_buf(),
        };
        let name = entry_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| entry_path.display().to_string());
        let ext = entry_path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        let new_id = normalized_path_id(&entry_path);

        let mut entries: Vec<FolderEntry> = self
            .entries
            .iter()
            .filter(|e| &e.id != old_id && e.id != new_id && !paths_match(&e.path, &entry_path))
            .cloned()
            .collect();

        let is_supported = ext.as_deref().is_some_and(is_supported_media_extension);
        let new_index = if is_supported {
            let new_entry = FolderEntry {
                id: new_id,
                path: entry_path,
                name,
                extension: ext,
                byte_size: Some(meta.len()),
                modified: meta.modified().ok(),
            };
            let insert_idx = entries
                .binary_search_by(|existing| {
                    compare_folder_entries(existing, &new_entry, self.sort_order)
                })
                .unwrap_or_else(|idx| idx);
            entries.insert(insert_idx, new_entry);
            Some(insert_idx)
        } else {
            None
        };

        let id_to_index = entries
            .iter()
            .enumerate()
            .map(|(idx, entry)| (entry.id.clone(), idx))
            .collect();

        Ok((
            Self {
                dir: self.dir.clone(),
                label: self.label.clone(),
                sort_order: self.sort_order,
                entries,
                id_to_index,
            },
            new_index,
        ))
    }

    /// Resolves `id` or an exact native filename match from `path` in this snapshot.
    pub fn entry_id_matching_path(&self, id: &EntryId, path: &Path) -> Option<EntryId> {
        if self.id_to_index.contains_key(id) {
            return Some(id.clone());
        }
        let file_name = path.file_name()?;
        self.entries
            .iter()
            .find(|e| e.path.file_name() == Some(file_name))
            .map(|e| e.id.clone())
    }

    /// Opens `path` (a file or directory) in natural ascending name order and returns the initial index.
    #[allow(dead_code)]
    pub fn open(path: &Path) -> Result<(Self, usize), String> {
        Self::open_with_sort(path, FolderSortOrder::default())
    }

    /// Opens `path` (a file or directory) sorted by `sort_order` and returns the initial entry index.
    pub fn open_with_sort(
        path: &Path,
        sort_order: FolderSortOrder,
    ) -> Result<(Self, usize), String> {
        Self::scan(path, sort_order, None)
    }

    fn scan(
        path: &Path,
        sort_order: FolderSortOrder,
        previous: Option<&Self>,
    ) -> Result<(Self, usize), String> {
        let abs_path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        };

        let meta = std::fs::metadata(&abs_path)
            .map_err(|err| format_fs_open_error("open", &abs_path, &err))?;

        let (dir, target_file) = if meta.is_dir() {
            (abs_path, None)
        } else {
            let parent = abs_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."));
            (parent, Some(abs_path))
        };

        let target_file_name = target_file
            .as_deref()
            .and_then(|t| t.file_name())
            .map(OsStr::to_os_string);

        let read_dir = std::fs::read_dir(&dir)
            .map_err(|err| format_fs_open_error("read directory", &dir, &err))?;

        let mut entries = Vec::new();
        for dir_entry in read_dir.flatten() {
            let Ok(file_type) = dir_entry.file_type() else {
                continue;
            };
            let is_file_or_file_symlink = file_type.is_file()
                || (file_type.is_symlink()
                    && std::fs::metadata(dir_entry.path()).is_ok_and(|m| m.is_file()));
            if !is_file_or_file_symlink {
                continue;
            }

            let file_name = dir_entry.file_name();
            let ext_str = Path::new(&file_name).extension().and_then(|e| e.to_str());
            let supported = ext_str.is_some_and(is_supported_media_extension);
            let is_target = target_file_name
                .as_deref()
                .is_some_and(|t| names_match(&file_name, t));

            // Explicitly opened entries remain visible even with an unrecognized extension.
            if !supported
                && !is_target
                && !previous.is_some_and(|folder| {
                    folder
                        .id_to_index
                        .contains_key(&normalized_path_id(&dir_entry.path()))
                })
            {
                continue;
            }

            let file_meta = dir_entry.metadata().ok();
            let entry_path = dir_entry.path();
            entries.push(FolderEntry {
                id: normalized_path_id(&entry_path),
                path: entry_path,
                name: file_name.to_string_lossy().into_owned(),
                extension: ext_str.map(str::to_ascii_lowercase),
                byte_size: file_meta.as_ref().map(|m| m.len()),
                modified: file_meta.and_then(|m| m.modified().ok()),
            });
        }

        // Ensure an explicitly opened file is always included even if directory enumeration skipped it.
        if let Some(target) = &target_file
            && target.is_file()
            && !entries.iter().any(|e| paths_match(&e.path, target))
        {
            let name = target
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| target.display().to_string());
            let ext = target
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase);
            let target_meta = std::fs::metadata(target).ok();
            entries.push(FolderEntry {
                id: normalized_path_id(target),
                path: target.clone(),
                name,
                extension: ext,
                byte_size: target_meta.as_ref().map(|m| m.len()),
                modified: target_meta.and_then(|m| m.modified().ok()),
            });
        }

        entries.sort_by(|a, b| compare_folder_entries(a, b, sort_order));

        let active_index = match target_file.as_deref() {
            Some(target) => entries
                .iter()
                .position(|e| e.path == target)
                .or_else(|| entries.iter().position(|e| paths_match(&e.path, target)))
                .ok_or_else(|| format!("file not found: {}", target.display()))?,
            None => 0,
        };

        let id_to_index: HashMap<EntryId, usize> = entries
            .iter()
            .enumerate()
            .map(|(idx, entry)| (entry.id.clone(), idx))
            .collect();

        Ok((
            Self {
                label: dir.display().to_string(),
                dir,
                sort_order,
                entries,
                id_to_index,
            },
            active_index,
        ))
    }
}

fn compare_folder_entries(a: &FolderEntry, b: &FolderEntry, order: FolderSortOrder) -> Ordering {
    let primary = match order.key {
        SortKey::Name => natural_cmp(&a.name, &b.name),
        SortKey::DateModified => a.modified.cmp(&b.modified),
        SortKey::Size => a.byte_size.cmp(&b.byte_size),
        SortKey::Type => a
            .extension
            .as_deref()
            .unwrap_or("")
            .cmp(b.extension.as_deref().unwrap_or("")),
    };
    let oriented = match order.direction {
        SortDirection::Ascending => primary,
        SortDirection::Descending => primary.reverse(),
    };
    if oriented != Ordering::Equal || order.key == SortKey::Name {
        oriented
    } else {
        natural_cmp(&a.name, &b.name)
    }
}

impl ImageSource for FolderSource {
    fn source_label(&self) -> &str {
        &self.label
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn entry_meta(&self, index: usize) -> Option<EntryMeta> {
        let entry = self.entries.get(index)?;
        Some(EntryMeta {
            display_name: entry.name.clone(),
            full_label: entry.path.display().to_string(),
            byte_size: entry.byte_size,
            extension: entry.extension.clone(),
        })
    }

    fn read_bytes(&self, index: usize) -> Result<Vec<u8>, SourceError> {
        let entry = self
            .entries
            .get(index)
            .ok_or_else(|| SourceError::Other(format!("entry index {index} out of bounds")))?;
        read_bytes_with_limit(&entry.path, MAX_ENCODED_FILE_BYTES)
    }

    fn entry_path(&self, index: usize) -> Option<PathBuf> {
        self.entries.get(index).map(|e| e.path.clone())
    }

    fn entry_id(&self, index: usize) -> Option<EntryId> {
        self.entries.get(index).map(|e| e.id.clone())
    }

    fn entry_revision(&self, index: usize) -> EntryRevision {
        self.entries
            .get(index)
            .map(|e| EntryRevision {
                byte_size: e.byte_size.unwrap_or(0),
                modified: e.modified,
            })
            .unwrap_or_default()
    }

    fn index_of(&self, id: &EntryId) -> Option<usize> {
        self.id_to_index.get(id).copied()
    }

    fn capabilities(&self) -> SourceCapabilities {
        SourceCapabilities {
            can_delete_entry: true,
            can_rename_entry: true,
            can_watch_changes: true,
            can_resort: true,
        }
    }

    fn entry_summaries(&self) -> Vec<EntrySummary> {
        self.entries
            .iter()
            .map(|e| EntrySummary {
                display_path: e.name.clone(),
                byte_size: e.byte_size,
            })
            .collect()
    }
}

fn format_fs_open_error(op: &str, path: &Path, err: &std::io::Error) -> String {
    if err.kind() == std::io::ErrorKind::NotFound {
        format!("path not found: {}", path.display())
    } else if is_permission_or_lock_error(err) {
        format!(
            "access denied while trying to {op} {}: {err}",
            path.display()
        )
    } else {
        format!("failed to {op} {}: {err}", path.display())
    }
}

fn is_sharing_or_lock_error(err: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        matches!(err.raw_os_error(), Some(32 | 33))
    }
    #[cfg(not(windows))]
    {
        let _ = err;
        false
    }
}

fn is_permission_or_lock_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::PermissionDenied
        || is_sharing_or_lock_error(err)
        || (cfg!(windows) && err.raw_os_error() == Some(5))
}

fn classify_fs_read_error(path: &Path, err: &std::io::Error) -> SourceError {
    if err.kind() == std::io::ErrorKind::NotFound {
        SourceError::NotFound(format!("File no longer exists: {}", path.display()))
    } else if is_permission_or_lock_error(err) {
        SourceError::PermissionDenied(format!(
            "Access denied or file is locked: {}",
            path.display()
        ))
    } else {
        SourceError::Other(format!("failed to read {}: {err}", path.display()))
    }
}

pub(crate) fn read_bytes_and_revision_with_limit(
    path: &Path,
    max_bytes: u64,
) -> Result<(Vec<u8>, EntryRevision), SourceError> {
    let mut delays_ms = [40u64, 80, 160].into_iter();

    loop {
        let attempt_res = (|| -> std::io::Result<Result<(Vec<u8>, EntryRevision), SourceError>> {
            let file = std::fs::File::open(path)?;
            let meta = file.metadata()?;
            if meta.len() > max_bytes {
                return Ok(Err(SourceError::TooLarge(format!(
                    "{} ({:.1} MiB) exceeds {} MiB limit",
                    path.display(),
                    meta.len() as f64 / (1024.0 * 1024.0),
                    max_bytes / (1024 * 1024)
                ))));
            }
            let modified = meta.modified().ok();
            let cap = (meta.len() as usize).min(max_bytes as usize);
            let mut buf = Vec::with_capacity(cap);
            file.take(max_bytes.saturating_add(1))
                .read_to_end(&mut buf)?;
            if buf.len() as u64 > max_bytes {
                return Ok(Err(SourceError::TooLarge(format!(
                    "{} exceeds {} MiB limit",
                    path.display(),
                    max_bytes / (1024 * 1024)
                ))));
            }
            let revision = EntryRevision {
                byte_size: buf.len() as u64,
                modified,
            };
            Ok(Ok((buf, revision)))
        })();

        match attempt_res {
            Ok(inner) => return inner,
            Err(err) => {
                if is_permission_or_lock_error(&err)
                    && let Some(delay) = delays_ms.next()
                {
                    std::thread::sleep(Duration::from_millis(delay));
                    continue;
                }
                return Err(classify_fs_read_error(path, &err));
            }
        }
    }
}

pub(crate) fn read_bytes_with_limit(path: &Path, max_bytes: u64) -> Result<Vec<u8>, SourceError> {
    read_bytes_and_revision_with_limit(path, max_bytes).map(|(bytes, _)| bytes)
}

fn names_match(a: &OsStr, b: &OsStr) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

#[cfg(test)]
mod tests {
    use super::FolderSource;

    #[test]
    fn opening_missing_file_returns_error_instead_of_sibling() {
        let unique = format!(
            "quicklime_folder_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        std::fs::write(dir.join("existing.png"), b"not-empty").expect("create sibling file");

        let res = FolderSource::open(&dir.join("missing.png"));
        let _ = std::fs::remove_dir_all(&dir);

        assert!(
            res.is_err(),
            "missing explicit file should return Err instead of falling back to existing.png"
        );
    }

    #[test]
    fn folder_source_stable_entry_id_and_revision_track_file_edits() {
        use crate::source::ImageSource;

        let unique = format!(
            "quicklime_folder_identity_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let b_path = dir.join("02_b.png");
        let c_path = dir.join("03_c.png");
        std::fs::write(&b_path, b"b-v1").expect("write b");
        std::fs::write(&c_path, b"c-v1").expect("write c");

        let (src1, _) = FolderSource::open(&b_path).expect("open v1");
        let b_id = src1.entry_id(0).expect("b id");
        let b_rev = src1.entry_revision(0);
        let c_id = src1.entry_id(1).expect("c id");
        let c_rev1 = src1.entry_revision(1);

        // Insert a new earlier file and modify c with a different size.
        std::fs::write(dir.join("01_a.png"), b"a-v1").expect("write a");
        std::fs::write(&c_path, b"c-version-2-longer").expect("overwrite c");

        let (src2, _) = FolderSource::open(&b_path).expect("open v2");
        assert_eq!(src2.index_of(&b_id), Some(1), "b shifted from 0 to 1");
        assert_eq!(
            src2.entry_revision(1),
            b_rev,
            "untouched file revision must remain identical"
        );
        assert_eq!(src2.index_of(&c_id), Some(2), "c shifted from 1 to 2");
        assert_ne!(
            src2.entry_revision(2),
            c_rev1,
            "modified file must produce a new revision"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_source_without_entry_and_with_restored_file_preserve_order() {
        use crate::source::ImageSource;

        let unique = format!(
            "quicklime_folder_snapshot_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let a_path = dir.join("img2.png");
        let b_path = dir.join("img10.png");
        let c_path = dir.join("img100.png");
        std::fs::write(&a_path, b"a").expect("write a");
        std::fs::write(&b_path, b"b").expect("write b");
        std::fs::write(&c_path, b"c").expect("write c");

        let (src, _) = FolderSource::open(&a_path).expect("open folder");
        assert_eq!(src.len(), 3);
        let b_id = src.entry_id(1).expect("b id");

        let removed = src.without_entry(&b_id);
        assert_eq!(removed.len(), 2);
        assert_eq!(removed.index_of(&b_id), None);
        assert_eq!(removed.entry_meta(1).unwrap().display_name, "img100.png");

        // Deleting down to zero produces a valid empty snapshot.
        let a_id = removed.entry_id(0).unwrap();
        let c_id = removed.entry_id(1).unwrap();
        let empty = removed.without_entry(&a_id).without_entry(&c_id);
        assert_eq!(empty.len(), 0);

        // Restoring b_path puts it back at index 1 in natural order.
        let (restored, idx) = removed.with_restored_file(&b_path).expect("restore b");
        assert_eq!(idx, 1);
        assert_eq!(restored.len(), 3);
        assert_eq!(restored.index_of(&b_id), Some(1));
        assert_eq!(restored.entry_meta(1).unwrap().display_name, "img10.png");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_source_keeps_case_sensitive_siblings_distinct() {
        use std::collections::HashMap;
        use std::path::PathBuf;

        use super::{FolderEntry, normalized_path_id};
        use crate::source::ImageSource;

        let dir = PathBuf::from(r"C:\case_sensitive_dir");
        let upper_path = dir.join("Photo.png");
        let lower_path = dir.join("photo.png");

        let upper_id = normalized_path_id(&upper_path);
        let lower_id = normalized_path_id(&lower_path);
        assert_ne!(upper_id, lower_id);

        let entries = vec![
            FolderEntry {
                id: upper_id.clone(),
                path: upper_path.clone(),
                name: "Photo.png".to_owned(),
                extension: Some("png".to_owned()),
                byte_size: Some(1024),
                modified: None,
            },
            FolderEntry {
                id: lower_id.clone(),
                path: lower_path.clone(),
                name: "photo.png".to_owned(),
                extension: Some("png".to_owned()),
                byte_size: Some(1024),
                modified: None,
            },
        ];
        let id_to_index = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id.clone(), i))
            .collect::<HashMap<_, _>>();
        let src = FolderSource {
            dir,
            label: r"C:\case_sensitive_dir".to_owned(),
            sort_order: crate::source::FolderSortOrder::default(),
            entries,
            id_to_index,
        };

        assert_eq!(src.index_of(&upper_id), Some(0));
        assert_eq!(src.index_of(&lower_id), Some(1));
        assert_eq!(
            src.entry_id_matching_path(&upper_id, &upper_path),
            Some(upper_id.clone())
        );
        assert_eq!(
            src.entry_id_matching_path(&lower_id, &lower_path),
            Some(lower_id.clone())
        );

        let without_upper = src.without_entry(&upper_id);
        assert_eq!(without_upper.len(), 1);
        assert_eq!(without_upper.index_of(&upper_id), None);
        assert_eq!(without_upper.index_of(&lower_id), Some(0));
        assert_eq!(
            without_upper.entry_meta(0).unwrap().display_name,
            "photo.png"
        );
        // Removing Photo.png must not fall back to matching photo.png by case-insensitive name.
        assert_eq!(
            without_upper.entry_id_matching_path(&upper_id, &upper_path),
            None
        );
    }

    #[test]
    fn folder_source_resorts_across_all_keys_and_rescans_changes() {
        use std::collections::HashMap;
        use std::time::{Duration, UNIX_EPOCH};

        use super::{FolderEntry, FolderSource, normalized_path_id};
        use crate::source::{FolderSortOrder, ImageSource, SortDirection, SortKey};

        let t1 = UNIX_EPOCH + Duration::from_secs(100);
        let t2 = UNIX_EPOCH + Duration::from_secs(200);
        let dir = std::path::PathBuf::from(r"C:\sort_test");
        let entries = vec![
            FolderEntry {
                id: normalized_path_id(&dir.join("alpha.png")),
                path: dir.join("alpha.png"),
                name: "alpha.png".to_owned(),
                extension: Some("png".to_owned()),
                byte_size: Some(300),
                modified: Some(t1),
            },
            FolderEntry {
                id: normalized_path_id(&dir.join("beta.jpg")),
                path: dir.join("beta.jpg"),
                name: "beta.jpg".to_owned(),
                extension: Some("jpg".to_owned()),
                byte_size: Some(100),
                modified: Some(t2),
            },
            FolderEntry {
                id: normalized_path_id(&dir.join("gamma.jpg")),
                path: dir.join("gamma.jpg"),
                name: "gamma.jpg".to_owned(),
                extension: Some("jpg".to_owned()),
                byte_size: Some(100),
                modified: Some(t2),
            },
        ];
        let id_to_index = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id.clone(), i))
            .collect::<HashMap<_, _>>();
        let src = FolderSource {
            dir,
            label: r"C:\sort_test".to_owned(),
            sort_order: FolderSortOrder::default(),
            entries,
            id_to_index,
        };

        let names = |s: &FolderSource| -> Vec<String> {
            (0..s.len())
                .map(|i| s.entry_meta(i).unwrap().display_name)
                .collect()
        };

        // Size ascending: ties (100 bytes) break by ascending natural name.
        let by_size = src.resorted(FolderSortOrder {
            key: SortKey::Size,
            direction: SortDirection::Ascending,
        });
        assert_eq!(names(&by_size), vec!["beta.jpg", "gamma.jpg", "alpha.png"]);
        assert_eq!(by_size.index_of(&src.entry_id(0).unwrap()), Some(2));

        // Date modified descending: newer t2 first, tie-broken by ascending natural name.
        let by_date_desc = src.resorted(FolderSortOrder {
            key: SortKey::DateModified,
            direction: SortDirection::Descending,
        });
        assert_eq!(
            names(&by_date_desc),
            vec!["beta.jpg", "gamma.jpg", "alpha.png"]
        );

        // Type ascending: jpg before png.
        let by_type = src.resorted(FolderSortOrder {
            key: SortKey::Type,
            direction: SortDirection::Ascending,
        });
        assert_eq!(names(&by_type), vec!["beta.jpg", "gamma.jpg", "alpha.png"]);

        // Name descending.
        let by_name_desc = src.resorted(FolderSortOrder {
            key: SortKey::Name,
            direction: SortDirection::Descending,
        });
        assert_eq!(
            names(&by_name_desc),
            vec!["gamma.jpg", "beta.jpg", "alpha.png"]
        );

        // Disk rescan + restored file under Size Descending.
        let unique = format!(
            "quicklime_rescan_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let temp_dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&temp_dir).expect("create temp dir");
        let small = temp_dir.join("small.png");
        let large = temp_dir.join("large.png");
        let medium = temp_dir.join("medium.png");
        std::fs::write(&small, b"1").expect("write small");
        std::fs::write(&large, b"1234567890").expect("write large");

        let (disk_src, _) = FolderSource::open_with_sort(
            &temp_dir,
            FolderSortOrder {
                key: SortKey::Size,
                direction: SortDirection::Descending,
            },
        )
        .expect("open disk_src");
        assert_eq!(names(&disk_src), vec!["large.png", "small.png"]);
        assert!(disk_src.content_matches(&disk_src.rescan().expect("unchanged rescan")));

        std::fs::write(&medium, b"12345").expect("write medium");
        let rescanned = disk_src.rescan().expect("rescan after add");
        assert!(!disk_src.content_matches(&rescanned));
        assert_eq!(
            names(&rescanned),
            vec!["large.png", "medium.png", "small.png"]
        );

        let without_med = rescanned.without_entry(&rescanned.entry_id(1).unwrap());
        let (restored, idx) = without_med
            .with_restored_file(&medium)
            .expect("restore medium under size desc");
        assert_eq!(idx, 1);
        assert_eq!(
            names(&restored),
            vec!["large.png", "medium.png", "small.png"]
        );

        let explicit = temp_dir.join("explicit.other");
        std::fs::write(&explicit, b"explicit").unwrap();
        std::fs::write(temp_dir.join("ignored.other"), b"ignored").unwrap();
        let (opened, _) = FolderSource::open(&explicit).unwrap();
        assert_eq!(opened.len(), 4);
        assert!(opened.content_matches(&opened.rescan().unwrap()));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn read_bytes_reports_not_found_and_too_large() {
        use std::time::UNIX_EPOCH;

        use super::read_bytes_with_limit;
        use crate::source::SourceError;

        let unique = format!(
            "quicklime_read_limits_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let temp_dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&temp_dir).expect("create temp dir");

        let missing = temp_dir.join("missing.png");
        assert!(matches!(
            read_bytes_with_limit(&missing, 1024),
            Err(SourceError::NotFound(_))
        ));

        let big = temp_dir.join("big.bin");
        std::fs::write(&big, vec![0u8; 2048]).expect("write big file");
        assert!(matches!(
            read_bytes_with_limit(&big, 1024),
            Err(SourceError::TooLarge(_))
        ));
        assert_eq!(
            read_bytes_with_limit(&big, 4096)
                .expect("within limit")
                .len(),
            2048
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn with_renamed_file_updates_sort_position_and_handles_non_image_extension() {
        use std::time::UNIX_EPOCH;

        use crate::source::ImageSource;

        let names = |src: &FolderSource| -> Vec<String> {
            (0..src.len())
                .filter_map(|i| src.entry_meta(i).map(|m| m.display_name))
                .collect()
        };

        let unique = format!(
            "quicklime_rename_src_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let temp_dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&temp_dir).expect("create temp dir");
        let a_path = temp_dir.join("01_a.png");
        let c_path = temp_dir.join("03_c.png");
        std::fs::write(&a_path, b"aaa").expect("write a");
        std::fs::write(&c_path, b"ccc").expect("write c");

        let (src, _) = FolderSource::open(&a_path).expect("open");
        let a_id = src.entry_id(0).expect("a_id");

        let z_path = temp_dir.join("99_z.png");
        std::fs::rename(&a_path, &z_path).expect("rename to 99_z");
        let (src2, new_idx) = src.with_renamed_file(&a_id, &z_path).expect("with_renamed");
        assert_eq!(new_idx, Some(1));
        assert_eq!(names(&src2), vec!["03_c.png", "99_z.png"]);

        let z_id = src2.entry_id(1).expect("z_id");
        let txt_path = temp_dir.join("99_z.txt");
        std::fs::rename(&z_path, &txt_path).expect("rename to txt");
        let (src3, txt_idx) = src2
            .with_renamed_file(&z_id, &txt_path)
            .expect("rename non-image");
        assert_eq!(txt_idx, None);
        assert_eq!(names(&src3), vec!["03_c.png"]);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn folder_source_enumerates_and_renames_video_files() {
        use std::time::UNIX_EPOCH;

        use crate::source::ImageSource;

        let unique = format!(
            "quicklime_video_src_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let temp_dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&temp_dir).expect("create temp dir");
        let img_path = temp_dir.join("01_photo.png");
        let vid_path = temp_dir.join("02_clip.mp4");
        std::fs::write(&img_path, b"img").expect("write img");
        std::fs::write(&vid_path, b"vid").expect("write vid");

        let (src, idx) = FolderSource::open(&vid_path).expect("open folder on video");
        assert_eq!(idx, 1);
        assert_eq!(src.len(), 2);
        assert_eq!(src.entry_meta(1).unwrap().display_name, "02_clip.mp4");

        let vid_id = src.entry_id(1).expect("vid id");
        let renamed_vid = temp_dir.join("00_intro.mp4");
        std::fs::rename(&vid_path, &renamed_vid).expect("rename vid");
        let (src2, new_idx) = src
            .with_renamed_file(&vid_id, &renamed_vid)
            .expect("with_renamed_file");
        assert_eq!(new_idx, Some(0));
        assert_eq!(src2.entry_meta(0).unwrap().display_name, "00_intro.mp4");

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
