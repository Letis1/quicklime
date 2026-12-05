use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::natural_sort::natural_cmp;
use super::{
    EntryId, EntryMeta, EntryRevision, EntrySummary, ImageSource, SourceCapabilities, SourceError,
    is_supported_image_extension, normalized_path_id,
};

#[derive(Debug, Clone)]
struct FolderEntry {
    id: EntryId,
    path: PathBuf,
    name: String,
    extension: Option<String>,
    byte_size: Option<u64>,
    modified: Option<SystemTime>,
}

/// Filesystem directory-backed `ImageSource` sorted in natural filename order.
pub struct FolderSource {
    dir: PathBuf,
    label: String,
    entries: Vec<FolderEntry>,
    id_to_index: HashMap<EntryId, usize>,
}

impl FolderSource {
    /// Returns the watched directory path backing this folder source.
    #[allow(dead_code)]
    pub fn dir_path(&self) -> &Path {
        &self.dir
    }
    /// Opens `path` (a file or directory) and returns the folder source plus the initial entry index.
    pub fn open(path: &Path) -> Result<(Self, usize), String> {
        let abs_path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        };

        let meta = std::fs::metadata(&abs_path)
            .map_err(|err| format!("failed to open {}: {err}", abs_path.display()))?;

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
            .map_err(|err| format!("failed to read directory {}: {err}", dir.display()))?;

        let mut entries = Vec::new();
        for dir_entry in read_dir.flatten() {
            let Ok(file_type) = dir_entry.file_type() else {
                continue;
            };
            if !file_type.is_file() {
                continue;
            }

            let file_name = dir_entry.file_name();
            let ext_str = Path::new(&file_name).extension().and_then(|e| e.to_str());
            let supported = ext_str.is_some_and(is_supported_image_extension);
            let is_target = target_file_name
                .as_deref()
                .is_some_and(|t| names_match(&file_name, t));

            if !supported && !is_target {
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

        entries.sort_by(|a, b| natural_cmp(&a.name, &b.name));

        let active_index = match target_file.as_deref() {
            Some(target) => entries
                .iter()
                .position(|e| paths_match(&e.path, target))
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
                entries,
                id_to_index,
            },
            active_index,
        ))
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
        std::fs::read(&entry.path).map_err(|err| {
            SourceError::Other(format!("failed to read {}: {err}", entry.path.display()))
        })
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
}
