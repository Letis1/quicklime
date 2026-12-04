use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::natural_sort::natural_cmp;
use super::{EntryMeta, EntrySummary, ImageSource, SourceError, is_supported_image_extension};

#[derive(Debug, Clone)]
struct FolderEntry {
    path: PathBuf,
    name: String,
    extension: Option<String>,
}

/// Filesystem directory-backed `ImageSource` sorted in natural filename order.
pub struct FolderSource {
    label: String,
    entries: Vec<FolderEntry>,
}

impl FolderSource {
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

            entries.push(FolderEntry {
                path: dir_entry.path(),
                name: file_name.to_string_lossy().into_owned(),
                extension: ext_str.map(str::to_ascii_lowercase),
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
            entries.push(FolderEntry {
                path: target.clone(),
                name,
                extension: ext,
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

        Ok((
            Self {
                label: dir.display().to_string(),
                entries,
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
        let byte_size = std::fs::metadata(&entry.path).ok().map(|m| m.len());
        Some(EntryMeta {
            display_name: entry.name.clone(),
            full_label: entry.path.display().to_string(),
            byte_size,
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

    fn entry_summaries(&self) -> Vec<EntrySummary> {
        self.entries
            .iter()
            .map(|e| EntrySummary {
                display_path: e.name.clone(),
                byte_size: None,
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
}
