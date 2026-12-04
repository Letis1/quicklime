use std::path::{Path, PathBuf};

use super::natural_sort::natural_cmp;
use super::{EntryMeta, ImageSource, is_supported_image_extension};

#[derive(Debug, Clone)]
struct FolderEntry {
    path: PathBuf,
    name: String,
    byte_size: Option<u64>,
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

        let read_dir = std::fs::read_dir(&dir)
            .map_err(|err| format!("failed to read directory {}: {err}", dir.display()))?;

        let mut entries = Vec::new();
        for dir_entry in read_dir.flatten() {
            let entry_path = dir_entry.path();
            let Ok(file_type) = dir_entry.file_type() else {
                continue;
            };
            if !file_type.is_file() {
                continue;
            }
            let ext = entry_path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase);
            let is_target = target_file
                .as_deref()
                .is_some_and(|t| paths_match(&entry_path, t));
            let supported = ext.as_deref().is_some_and(is_supported_image_extension);

            if !supported && !is_target {
                continue;
            }

            let name = dir_entry.file_name().to_string_lossy().into_owned();
            let byte_size = dir_entry.metadata().ok().map(|m| m.len());
            entries.push(FolderEntry {
                path: entry_path,
                name,
                byte_size,
                extension: ext,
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
            let byte_size = std::fs::metadata(target).ok().map(|m| m.len());
            entries.push(FolderEntry {
                path: target.clone(),
                name,
                byte_size,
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
        Some(EntryMeta {
            display_name: entry.name.clone(),
            full_label: entry.path.display().to_string(),
            byte_size: entry.byte_size,
            extension: entry.extension.clone(),
        })
    }

    fn read_bytes(&self, index: usize) -> Result<Vec<u8>, String> {
        let entry = self
            .entries
            .get(index)
            .ok_or_else(|| format!("entry index {index} out of bounds"))?;
        std::fs::read(&entry.path)
            .map_err(|err| format!("failed to read {}: {err}", entry.path.display()))
    }

    fn entry_path(&self, index: usize) -> Option<PathBuf> {
        self.entries.get(index).map(|e| e.path.clone())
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
