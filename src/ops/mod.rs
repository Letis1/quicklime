pub mod edit;
pub mod filters;
pub mod print;
pub mod qr;

use std::path::{Path, PathBuf};

pub use edit::{
    AnimEditSession, AnimEditState, AnimGeometricOp, CensorMode, ColorAdjustments,
    CropAspectPreset, CropHandle, CropRect, CropTransform, EditSession, MAX_EDIT_DIMENSION,
    Orientation, ResizeFilter, apply_color_adjustments_rgba, apply_crop_drag,
    apply_monochrome_rgba, bake_color_adjustments_rgba_in_place, bake_monochrome_rgba,
    censor_rgba_region, crop_rgba, fit_crop_to_aspect, flip_horizontal, flip_vertical,
    nudge_crop_rect, render_censor_preview_rgba, resize_rgba, rotate_90_ccw, rotate_90_cw,
    rotate_180, srgb_rgb_to_luma_u8,
};
#[allow(unused_imports)]
pub use edit::{AnimResize, apply_color_adjustments_rgb};
#[allow(unused_imports)]
pub use filters::{
    QuickFilter, SpatialFilter, SpatialFilterKind, apply_auto_contrast_rgba,
    apply_auto_levels_rgba, apply_negative_rgba, apply_quick_filter_rgba, apply_sepia_rgba,
    apply_spatial_filter_rgba, bake_spatial_filter_rgba_in_place, compute_auto_contrast_bounds,
    compute_auto_levels_bounds, gaussian_kernel_weights,
};
#[allow(unused_imports)]
pub use print::{
    DEFAULT_SOURCE_DPI, DevicePixelRect, HorizontalAlign, MAX_CUSTOM_SCALE_PCT, MAX_MARGIN_MM,
    MAX_PRINT_COPIES, MIN_CUSTOM_SCALE_PCT, MM_PER_INCH, PaperSize, PrintAlignment, PrintLayout,
    PrintMarginsMm, PrintOrientation, PrintScaleMode, PrintSettings, PrintUnit,
    PrinterDeviceMetrics, RectMm, SourcePixelRect, SourceUvRect, VerticalAlign,
    compute_print_layout, extract_dpi_from_metadata,
};
#[allow(unused_imports)]
pub use qr::{
    ContactQr, QrCodeDetection, QrEccLevel, QrPayload, WifiQr, parse_qr_payload,
    scan_qr_codes_rgba, scan_qr_codes_rgba_cancelable,
};

use crate::platform::RecycledItem;
use crate::source::EntryId;

const MAX_UNDO_RECORDS: usize = 200;

/// Metadata required to restore a deleted file and re-select it in the active folder.
#[derive(Debug, Clone)]
pub struct DeletedFileRecord {
    #[allow(dead_code)]
    pub entry_id: EntryId,
    pub display_name: String,
    pub recycled: RecycledItem,
}

/// Per-folder LIFO undo stack for Recycle Bin deletions.
#[derive(Debug, Default)]
pub struct FileUndoStack {
    folder_dir: Option<PathBuf>,
    records: Vec<DeletedFileRecord>,
}

impl FileUndoStack {
    /// Resets the stack when switching to a different folder or non-folder source.
    pub fn reset_for_dir(&mut self, dir: Option<PathBuf>) {
        let same_dir = match (&self.folder_dir, &dir) {
            (Some(a), Some(b)) => dirs_match(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same_dir {
            self.folder_dir = dir;
            self.records.clear();
        }
    }

    /// Clears all recorded deletions for the current session.
    pub fn clear(&mut self) {
        self.folder_dir = None;
        self.records.clear();
    }

    /// Pushes a deleted file record onto the stack, evicting the oldest entry past capacity.
    pub fn push(&mut self, record: DeletedFileRecord) {
        if self.records.len() >= MAX_UNDO_RECORDS {
            self.records.remove(0);
        }
        self.records.push(record);
    }

    /// Pops the most recently deleted file record.
    pub fn pop(&mut self) -> Option<DeletedFileRecord> {
        self.records.pop()
    }

    /// Returns the most recently deleted file record without removing it.
    pub fn peek(&self) -> Option<&DeletedFileRecord> {
        self.records.last()
    }

    /// Returns true when no restorable deletions are recorded.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Returns the number of restorable deletions currently on the stack.
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.records.len()
    }
}

/// Compares two directory paths losslessly (ASCII case-insensitive UTF-16 on Windows).
pub fn dirs_match(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let fold = |u: u16| {
            if (b'A' as u16..=b'Z' as u16).contains(&u) {
                u + (b'a' - b'A') as u16
            } else {
                u
            }
        };
        let mut wa = a.as_os_str().encode_wide();
        let mut wb = b.as_os_str().encode_wide();
        loop {
            match (wa.next(), wb.next()) {
                (Some(ua), Some(ub)) => {
                    if fold(ua) != fold(ub) {
                        return false;
                    }
                }
                (None, None) => return true,
                _ => return false,
            }
        }
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// Computes the post-deletion selection index inside a list whose previous length was `old_len`.
pub fn next_index_after_delete(deleted_index: usize, old_len: usize) -> Option<usize> {
    if old_len <= 1 {
        None
    } else if deleted_index + 1 < old_len {
        Some(deleted_index)
    } else {
        Some(old_len - 2)
    }
}

/// Validates a single-segment target filename for in-app rename against Windows naming rules.
pub fn validate_rename_filename(raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() {
        return Err("File name cannot be empty.".to_owned());
    }
    if raw == "." || raw == ".." {
        return Err("File name cannot be '.' or '..'.".to_owned());
    }
    if raw.chars().any(|c| c == '/' || c == '\\') {
        return Err("File name cannot contain path separators.".to_owned());
    }
    if raw.chars().any(|c| {
        c == '\0' || c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
    }) {
        return Err("File name contains invalid characters (< > : \" / \\ | ? *).".to_owned());
    }
    if raw.ends_with('.') || raw.ends_with(' ') {
        return Err("File name cannot end with a space or period.".to_owned());
    }

    let stem = raw.split('.').next().unwrap_or(raw);
    let upper = stem.to_ascii_uppercase();
    let is_reserved = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_reserved {
        return Err(format!("\"{stem}\" is a reserved Windows device name."));
    }

    Ok(raw.to_owned())
}

/// Returns the character count of the filename stem before the final extension separator.
pub fn filename_stem_char_len(name: &str) -> usize {
    match name.rfind('.') {
        Some(dot_byte) if dot_byte > 0 => name[..dot_byte].chars().count(),
        _ => name.chars().count(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{DeletedFileRecord, FileUndoStack, MAX_UNDO_RECORDS, next_index_after_delete};
    use crate::platform::RecycledItem;
    use crate::source::EntryId;

    fn make_record(name: &str) -> DeletedFileRecord {
        DeletedFileRecord {
            entry_id: EntryId::FilePath(PathBuf::from(format!("c:/pics/{name}"))),
            display_name: name.to_owned(),
            recycled: RecycledItem {
                original_path: PathBuf::from(format!(r"C:\pics\{name}")),
                recycled_path: PathBuf::from(format!(r"C:\$Recycle.Bin\R_{name}")),
            },
        }
    }

    #[test]
    fn next_index_after_delete_handles_all_positions() {
        assert_eq!(next_index_after_delete(0, 0), None);
        assert_eq!(next_index_after_delete(0, 1), None);
        assert_eq!(next_index_after_delete(0, 3), Some(0));
        assert_eq!(next_index_after_delete(1, 3), Some(1));
        assert_eq!(next_index_after_delete(2, 3), Some(1));
    }

    #[test]
    fn file_undo_stack_lifo_reset_clear_and_capacity() {
        let mut stack = FileUndoStack::default();
        stack.reset_for_dir(Some(PathBuf::from(r"C:\Pics")));
        stack.push(make_record("a.png"));
        stack.push(make_record("b.png"));
        assert_eq!(stack.len(), 2);
        assert_eq!(stack.peek().map(|r| r.display_name.as_str()), Some("b.png"));

        #[cfg(windows)]
        {
            // Re-opening the same folder with different ASCII casing on Windows preserves the stack.
            stack.reset_for_dir(Some(PathBuf::from(r"c:\pics")));
            assert_eq!(stack.len(), 2);
        }

        assert_eq!(
            stack.pop().map(|r| r.display_name),
            Some("b.png".to_owned())
        );
        assert_eq!(
            stack.pop().map(|r| r.display_name),
            Some("a.png".to_owned())
        );
        assert!(stack.is_empty());

        for i in 0..(MAX_UNDO_RECORDS + 5) {
            stack.push(make_record(&format!("{i}.png")));
        }
        assert_eq!(stack.len(), MAX_UNDO_RECORDS);
        assert_eq!(
            stack.pop().map(|r| r.display_name),
            Some(format!("{}.png", MAX_UNDO_RECORDS + 4))
        );

        stack.reset_for_dir(Some(PathBuf::from(r"C:\Other")));
        assert!(stack.is_empty());

        stack.push(make_record("c.png"));
        stack.clear();
        assert!(stack.is_empty());
    }

    #[test]
    fn validate_rename_filename_and_stem_len_handle_windows_rules() {
        use super::{filename_stem_char_len, validate_rename_filename};

        assert_eq!(
            validate_rename_filename("photo 01.png"),
            Ok("photo 01.png".to_owned())
        );
        assert_eq!(
            validate_rename_filename("日本語.jpg"),
            Ok("日本語.jpg".to_owned())
        );

        for invalid in [
            "",
            "   ",
            ".",
            "..",
            "a/b.png",
            r"a\b.png",
            "bad:name.png",
            "bad*name.png",
            "bad?.png",
            "trailing.",
            "trailing ",
            "CON",
            "nul.png",
            "com1.jpg",
            "LPT9.webp",
        ] {
            assert!(
                validate_rename_filename(invalid).is_err(),
                "{invalid:?} should be rejected"
            );
        }

        assert_eq!(filename_stem_char_len("photo.png"), 5);
        assert_eq!(filename_stem_char_len("a.b.jxl"), 3);
        assert_eq!(filename_stem_char_len("no_ext"), 6);
        assert_eq!(filename_stem_char_len(".hidden"), 7);
        assert_eq!(filename_stem_char_len("写真.png"), 2);
    }
}
