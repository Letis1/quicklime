use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::cache::{CacheKey, SourceId, cache_key_for};
use crate::codec::{
    DEFAULT_JPEG_QUALITY, DecodedFrame, DecodedImage, ImageMetadata, LoopCount, SaveFormat,
    encode_rgba_to_format, write_file_atomic,
};
use crate::ops::{
    DEFAULT_SOURCE_DPI, DeletedFileRecord, FileUndoStack, PrintOrientation, PrintSettings,
    dirs_match, extract_dpi_from_metadata, validate_rename_filename,
};
use crate::platform::{
    self, ClipboardContent, DragOutOutcome, PrintJob, PrintJobOutcome, RecycleOutcome,
    RestoreError, WallpaperStyle,
};
use crate::settings;
use crate::source::folder::{MAX_ENCODED_FILE_BYTES, read_bytes_and_revision_with_limit};
use crate::source::{
    EntryId, EntryRevision, ImageSource, MemorySource, SUPPORTED_ARCHIVE_EXTENSIONS,
    SUPPORTED_IMAGE_EXTENSIONS, SUPPORTED_VIDEO_EXTENSIONS, is_archive_path,
};
use crate::ui::{
    DeleteConfirmState, PermanentDeleteReason, PrintModalState, RenameState, WallpaperModalState,
    build_wallpaper_preview_image,
};

use super::edit::PendingUnsavedAction;
use super::source::entry_is_video;
use super::{AppEvent, QuicklimeApp, absolutize_path, archive_password_key, paths_match};

pub(crate) struct FileOpOutcome {
    op_id: u64,
    edit_generation: u64,
    source_id: SourceId,
    folder_dir: PathBuf,
    kind: FileOpResultKind,
}

pub(crate) enum FileOpResultKind {
    Recycle {
        entry_id: EntryId,
        revision: EntryRevision,
        path: PathBuf,
        display_name: String,
        file_size: Option<u64>,
        result: Result<RecycleOutcome, String>,
    },
    PermanentDelete {
        entry_id: EntryId,
        result: Result<(), String>,
    },
    Restore {
        record: DeletedFileRecord,
        result: Result<PathBuf, RestoreError>,
    },
    Rename {
        old_id: EntryId,
        old_key: CacheKey,
        result: Result<PathBuf, String>,
    },
}

pub(crate) struct ClipboardEncodedResult {
    seq: u64,
    width: u32,
    height: u32,
    toast_override: Option<String>,
    payload: Result<(Vec<u8>, Vec<u8>), String>,
}

pub(super) enum DragOutFile {
    Existing(PathBuf),
    Staged { file: PathBuf, stage_dir: PathBuf },
    CachedAnim(PathBuf),
}

impl DragOutFile {
    pub(super) fn path(&self) -> &Path {
        match self {
            Self::Existing(path) | Self::Staged { file: path, .. } | Self::CachedAnim(path) => path,
        }
    }
}

pub(super) struct OsOpsState {
    pub(super) copy_seq: Arc<AtomicU64>,
    pub(super) file_undo_stack: FileUndoStack,
    pub(super) next_file_op_id: u64,
    pub(super) active_file_op_id: Option<u64>,
    pub(super) drag_temp_dir: Option<PathBuf>,
    pub(super) drag_temp_seq: u64,
    pub(super) last_drag_out: Option<(PathBuf, Instant)>,
    pub(super) last_wallpaper_style: Option<WallpaperStyle>,
    pub(super) last_print_settings: Option<PrintSettings>,
    pub(super) pending_print_image: Option<(u32, u32, Vec<u8>)>,
}

impl OsOpsState {
    pub(super) fn new() -> Self {
        Self {
            copy_seq: Arc::new(AtomicU64::new(0)),
            file_undo_stack: FileUndoStack::default(),
            next_file_op_id: 0,
            active_file_op_id: None,
            drag_temp_dir: None,
            drag_temp_seq: 0,
            last_drag_out: None,
            last_wallpaper_style: None,
            last_print_settings: None,
            pending_print_image: None,
        }
    }
}

impl QuicklimeApp {
    pub(super) fn request_open_file_dialog(&self) {
        let _ = self.proxy.send_event(AppEvent::OpenFileDialog);
    }

    pub(super) fn request_drag_out(&self) {
        let _ = self.proxy.send_event(AppEvent::StartDragOut);
    }

    pub(super) fn request_open_printer_properties(&self) {
        let _ = self.proxy.send_event(AppEvent::OpenPrinterProperties);
    }

    pub(super) fn open_print_dialog(&mut self) {
        if self.ui_state.has_modal()
            || self.media.video_player.is_some()
            || self.ui_state.video_gate.is_some()
        {
            return;
        }
        let Some((img_w, img_h, rgba)) = self.export_active_rgba() else {
            self.ui_state
                .show_toast("No image loaded", Duration::from_secs(2));
            self.request_redraw();
            return;
        };

        let printers = platform::enumerate_printers();
        let mut settings = self.os_ops.last_print_settings.clone().unwrap_or_default();
        settings.orientation = PrintOrientation::auto_for_image(img_w, img_h);
        settings.copies = 1;
        settings.source_dpi =
            extract_dpi_from_metadata(&self.ui_state.image_metadata).unwrap_or(DEFAULT_SOURCE_DPI);

        let printer_still_installed = !settings.printer_name.is_empty()
            && printers
                .iter()
                .any(|p| p.name.eq_ignore_ascii_case(&settings.printer_name));
        if !printer_still_installed {
            settings.printer_name = printers
                .iter()
                .find(|p| p.is_default)
                .or_else(|| printers.first())
                .map(|p| p.name.clone())
                .unwrap_or_default();
        }

        let document_name = self
            .ui_state
            .display_name
            .clone()
            .or_else(|| {
                self.ui_state
                    .active_path
                    .as_deref()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_else(|| "Quicklime Image".to_owned());

        let preview_image = build_wallpaper_preview_image(img_w, img_h, &rgba);
        self.os_ops.pending_print_image = Some((img_w, img_h, rgba));
        self.ui_state.print_modal = Some(PrintModalState::new(
            printers,
            settings,
            (img_w, img_h),
            document_name,
            preview_image,
        ));
        self.request_redraw();
    }

    pub(super) fn close_print_modal(&mut self) {
        self.ui_state.print_modal = None;
        self.os_ops.pending_print_image = None;
    }

    pub(super) fn open_printer_properties(&mut self) {
        let Some((printer_name, settings, existing_devmode)) =
            self.ui_state.print_modal.as_ref().map(|m| {
                (
                    m.settings.printer_name.clone(),
                    m.settings.clone(),
                    m.custom_devmode.clone(),
                )
            })
        else {
            return;
        };

        let res = platform::open_printer_properties(
            self.owner_hwnd(),
            &printer_name,
            &settings,
            existing_devmode.as_deref(),
        );
        if let Some(modal) = &mut self.ui_state.print_modal {
            match res {
                Ok(Some(updated)) => {
                    modal.custom_devmode = Some(updated.devmode);
                    if let Some(ori) = updated.orientation {
                        modal.settings.orientation = ori;
                    }
                    if let Some(paper) = updated.paper_size {
                        modal.settings.paper_size = paper;
                    }
                    if let Some(copies) = updated.copies {
                        modal.settings.copies = copies;
                    }
                    modal.error_message = None;
                }
                Ok(None) => {}
                Err(err) => {
                    modal.error_message = Some(err);
                }
            }
        }
        self.request_redraw();
    }

    pub(super) fn submit_print_from_modal(&mut self) {
        let Some(modal) = self.ui_state.print_modal.take() else {
            self.os_ops.pending_print_image = None;
            return;
        };
        if modal.settings.printer_name.trim().is_empty() {
            self.ui_state.print_modal = Some(modal);
            self.ui_state
                .show_toast("No printer selected", Duration::from_secs(3));
            self.request_redraw();
            return;
        }
        let Some((width, height, rgba)) = self.os_ops.pending_print_image.take() else {
            self.ui_state
                .show_toast("No image loaded", Duration::from_secs(2));
            self.request_redraw();
            return;
        };

        self.os_ops.last_print_settings = Some(modal.settings.clone());
        let job = PrintJob {
            document_name: modal.document_name,
            width,
            height,
            rgba,
            settings: modal.settings,
            devmode: modal.custom_devmode,
        };
        self.request_redraw();

        let proxy = self.proxy.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("quicklime-print".to_owned())
            .spawn(move || {
                let outcome = platform::print_image(job);
                let _ = proxy.send_event(AppEvent::PrintFinished(outcome));
            })
        {
            self.ui_state
                .show_toast(format!("Print failed: {err}"), Duration::from_secs(3));
            self.request_redraw();
        }
    }

    pub(super) fn handle_print_finished(&mut self, outcome: Result<PrintJobOutcome, String>) {
        match outcome {
            Ok(PrintJobOutcome::Submitted {
                printer_name,
                copies,
            }) => {
                let msg = if copies > 1 {
                    format!("Sent {copies} copies to {printer_name}")
                } else {
                    format!("Sent to {printer_name}")
                };
                self.ui_state.show_toast(msg, Duration::from_secs(2));
            }
            Ok(PrintJobOutcome::Cancelled) => {}
            Err(err) => {
                self.ui_state
                    .show_toast(format!("Print failed: {err}"), Duration::from_secs(4));
            }
        }
        self.request_redraw();
    }

    pub(super) fn open_wallpaper_dialog(&mut self) {
        if self.ui_state.has_modal() || self.media.video_player.is_some() {
            return;
        }
        let Some((img_w, img_h, rgba)) = self.export_active_rgba() else {
            self.ui_state
                .show_toast("No image loaded", Duration::from_secs(2));
            self.request_redraw();
            return;
        };
        let monitor_size = self
            .window
            .as_ref()
            .and_then(|w| w.current_monitor().or_else(|| w.primary_monitor()))
            .map(|m| {
                let sz = m.size();
                (sz.width.max(1), sz.height.max(1))
            })
            .unwrap_or((1920, 1080));
        let style = self
            .os_ops
            .last_wallpaper_style
            .or_else(platform::query_desktop_wallpaper_style)
            .unwrap_or(WallpaperStyle::Fill);
        let bg_color = platform::query_desktop_background_color().unwrap_or([18, 22, 28]);
        let preview_image = build_wallpaper_preview_image(img_w, img_h, &rgba);
        self.ui_state.wallpaper_modal = Some(WallpaperModalState::new(
            style,
            (img_w, img_h),
            monitor_size,
            bg_color,
            preview_image,
        ));
        self.request_redraw();
    }

    pub(super) fn apply_wallpaper_from_modal(&mut self, style: WallpaperStyle) {
        self.os_ops.last_wallpaper_style = Some(style);
        self.ui_state.wallpaper_modal = None;
        self.set_active_as_wallpaper(style);
    }

    pub(super) fn set_active_as_wallpaper(&mut self, style: WallpaperStyle) {
        if self.media.video_player.is_some() {
            return;
        }
        let Some((width, height, rgba)) = self.export_active_rgba() else {
            self.ui_state
                .show_toast("No image loaded", Duration::from_secs(2));
            self.request_redraw();
            return;
        };
        let Some(dest) = settings::default_wallpaper_path() else {
            self.ui_state.show_toast(
                "Wallpaper failed: unable to resolve settings folder",
                Duration::from_secs(3),
            );
            self.request_redraw();
            return;
        };

        let proxy = self.proxy.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("quicklime-wallpaper".to_owned())
            .spawn(move || {
                let outcome = (|| -> Result<WallpaperStyle, String> {
                    if let Some(parent) = dest.parent() {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| format!("failed to create wallpaper directory: {e}"))?;
                    }
                    let encoded = encode_rgba_to_format(
                        width,
                        height,
                        &rgba,
                        SaveFormat::Png,
                        DEFAULT_JPEG_QUALITY,
                    )?;
                    write_file_atomic(&dest, &encoded)?;
                    platform::set_desktop_wallpaper(&dest, style)?;
                    Ok(style)
                })();
                let _ = proxy.send_event(AppEvent::WallpaperFinished(outcome));
            })
        {
            self.ui_state
                .show_toast(format!("Wallpaper failed: {err}"), Duration::from_secs(3));
            self.request_redraw();
        }
    }

    pub(super) fn handle_wallpaper_finished(&mut self, outcome: Result<WallpaperStyle, String>) {
        if let Err(err) = outcome {
            self.ui_state
                .show_toast(format!("Wallpaper failed: {err}"), Duration::from_secs(3));
            self.request_redraw();
        }
    }

    pub(super) fn copy_active_image_to_clipboard(&mut self) {
        let Some((width, height, rgba)) = self.export_active_rgba() else {
            self.ui_state
                .show_toast("No image loaded to copy", Duration::from_secs(2));
            self.request_redraw();
            return;
        };
        self.copy_rgba_to_clipboard(width, height, rgba, None);
    }

    pub(super) fn copy_rgba_to_clipboard(
        &mut self,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        toast_override: Option<String>,
    ) {
        let seq = self.os_ops.copy_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let latest_seq = Arc::clone(&self.os_ops.copy_seq);
        let proxy = self.proxy.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("quicklime-clipboard-encode".to_owned())
            .spawn(move || {
                if latest_seq.load(Ordering::SeqCst) != seq {
                    return;
                }
                let encoded = (|| -> Result<(Vec<u8>, Vec<u8>), String> {
                    let png_bytes = platform::encode_rgba_to_png(width, height, &rgba)?;
                    let dib_bytes = platform::rgba_to_dib24(width, height, &rgba)?;
                    Ok((png_bytes, dib_bytes))
                })();
                if latest_seq.load(Ordering::SeqCst) == seq {
                    let _ = proxy.send_event(AppEvent::ClipboardEncoded(Box::new(
                        ClipboardEncodedResult {
                            seq,
                            width,
                            height,
                            toast_override,
                            payload: encoded,
                        },
                    )));
                }
            })
        {
            self.ui_state
                .show_toast(format!("Copy failed: {err}"), Duration::from_secs(3));
            self.request_redraw();
        }
    }

    pub(super) fn handle_clipboard_encoded(&mut self, result: ClipboardEncodedResult) {
        if result.seq != self.os_ops.copy_seq.load(Ordering::SeqCst) {
            return;
        }
        match result.payload.and_then(|(png_bytes, dib_bytes)| {
            platform::publish_encoded_to_clipboard(self.owner_hwnd(), &png_bytes, &dib_bytes)
        }) {
            Ok(()) => self.ui_state.show_toast(
                result.toast_override.unwrap_or_else(|| {
                    format!("Copied {}×{} to clipboard", result.width, result.height)
                }),
                Duration::from_secs(2),
            ),
            Err(err) => self
                .ui_state
                .show_toast(format!("Copy failed: {err}"), Duration::from_secs(3)),
        }
        self.request_redraw();
    }

    pub(super) fn open_dropped_path(&mut self, path: PathBuf) {
        if is_ephemeral_temp_path(&path) && !path.is_dir() && !is_archive_path(&path) {
            match snapshot_dropped_temp_file(&path) {
                Ok(mem_source) => {
                    let source = Arc::new(mem_source);
                    if !self.guard_unsaved(PendingUnsavedAction::OpenMemory {
                        source: Arc::clone(&source),
                        source_kind: "Dropped",
                    }) {
                        return;
                    }
                    self.open_memory_source_immediate(source, "Dropped");
                }
                Err(err) => {
                    self.apply_open_error(path, err);
                }
            }
            return;
        }
        self.open_path(path);
    }

    pub(super) fn open_memory_source_immediate(
        &mut self,
        source: Arc<MemorySource>,
        source_kind: &'static str,
    ) {
        let label = source.source_label().to_owned();
        let dyn_source: Arc<dyn ImageSource> = source;
        self.source.open_generation += 1;
        self.ui_state.opening_label = None;
        self.apply_opened_source(
            dyn_source,
            None,
            false,
            label,
            None,
            None,
            0,
            "Dropped image is empty.",
        );
        self.ui_state.source_kind = source_kind;
    }

    pub(super) fn paste_from_clipboard(&mut self) {
        if !self.guard_unsaved(PendingUnsavedAction::PasteImage) {
            return;
        }
        self.paste_from_clipboard_immediate();
    }

    pub(super) fn paste_from_clipboard_immediate(&mut self) {
        match platform::read_from_clipboard() {
            Ok(Some(ClipboardContent::Files(paths))) => {
                if let Some(path) = paths.into_iter().find(|p| p.exists()) {
                    self.open_path_immediate(path);
                } else {
                    self.ui_state.show_toast(
                        "Clipboard file path no longer exists",
                        Duration::from_secs(3),
                    );
                    self.request_redraw();
                }
            }
            Ok(Some(ClipboardContent::Png(bytes))) => {
                let source: Arc<dyn ImageSource> = Arc::new(MemorySource::from_encoded(
                    "Clipboard",
                    "clipboard.png",
                    Some("png".to_string()),
                    bytes,
                ));
                self.source.open_generation += 1;
                self.ui_state.opening_label = None;
                self.apply_opened_source(
                    source,
                    None,
                    false,
                    "Clipboard".to_owned(),
                    None,
                    None,
                    0,
                    "Clipboard image is empty.",
                );
                self.ui_state.source_kind = "Clipboard";
            }
            Ok(Some(ClipboardContent::Rgba {
                width,
                height,
                rgba,
            })) => {
                let mut display_rgba = rgba.clone();
                crate::codec::color::compile_rgba_transform(None, &self.color_target)
                    .apply_in_place(&mut display_rgba);
                let decoded = Arc::new(DecodedImage {
                    frames: vec![Arc::new(DecodedFrame {
                        width,
                        height,
                        rgba: display_rgba,
                        delay: Duration::from_millis(100),
                    })],
                    overview: None,
                    svg: None,
                    format_name: "Clipboard",
                    loop_count: LoopCount::Infinite,
                    is_multi_page: false,
                    truncated_frames: false,
                    metadata: ImageMetadata::default(),
                    color_target: self.color_target.clone(),
                    stream: None,
                });
                let source: Arc<dyn ImageSource> = Arc::new(MemorySource::from_rgba_buffer(
                    "Clipboard",
                    "clipboard.png",
                    width,
                    height,
                    rgba,
                ));
                let next_id = SourceId(self.source.source_id.0 + 1);
                if let Some(key) = cache_key_for(source.as_ref(), next_id, 0) {
                    self.cache.insert(key, decoded);
                }
                self.source.open_generation += 1;
                self.ui_state.opening_label = None;
                self.apply_opened_source(
                    source,
                    None,
                    false,
                    "Clipboard".to_owned(),
                    None,
                    None,
                    0,
                    "Clipboard image is empty.",
                );
                self.ui_state.source_kind = "Clipboard";
            }
            Ok(None) => {
                self.ui_state.show_toast(
                    "Clipboard has no supported image or file",
                    Duration::from_secs(2),
                );
                self.request_redraw();
            }
            Err(err) => {
                self.ui_state
                    .show_toast(format!("Paste failed: {err}"), Duration::from_secs(3));
                self.request_redraw();
            }
        }
    }

    pub(super) fn ensure_drag_temp_dir(&mut self) -> Result<PathBuf, String> {
        if let Some(dir) = &self.os_ops.drag_temp_dir
            && dir.is_dir()
        {
            return Ok(dir.clone());
        }
        let temp_root = std::env::temp_dir();
        let pid = std::process::id();
        let base_nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for attempt in 0..16u128 {
            let dir = temp_root.join(format!("quicklime_drag_{pid}_{}", base_nanos + attempt));
            match std::fs::create_dir(&dir) {
                Ok(()) => {
                    self.os_ops.drag_temp_dir = Some(dir.clone());
                    return Ok(dir);
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(format!("failed to create drag temp directory: {err}")),
            }
        }
        Err("failed to allocate unique drag temp directory".to_string())
    }

    pub(super) fn allocate_drag_stage_path(
        &mut self,
        filename: &str,
    ) -> Result<(PathBuf, PathBuf), String> {
        let root = self.ensure_drag_temp_dir()?;
        self.os_ops.drag_temp_seq += 1;
        let sub = root.join(self.os_ops.drag_temp_seq.to_string());
        std::fs::create_dir_all(&sub)
            .map_err(|err| format!("failed to create drag stage subdirectory: {err}"))?;
        Ok((sub.join(filename), sub))
    }

    pub(super) fn prepare_drag_out_file(&mut self) -> Result<DragOutFile, String> {
        if self.edit.session.is_none() && self.edit.anim_edit.is_some() {
            let (_, staged_file) = self.resolve_edited_anim_staged()?;
            return Ok(DragOutFile::CachedAnim(staged_file));
        }

        // Save As marks edits clean without changing the backing file.
        if self.edit.session.is_none()
            && let Some(source) = &self.source.source
        {
            if let Some(path) = source.entry_path(self.source.active_index)
                && path.is_file()
            {
                return Ok(DragOutFile::Existing(path));
            }

            let raw_name = source
                .entry_meta(self.source.active_index)
                .map(|m| m.display_name)
                .unwrap_or_else(|| "quicklime_image.png".to_string());
            let filename = platform::sanitize_drag_filename(&raw_name, "quicklime_image.png");
            if let Ok(bytes) = source.read_bytes(self.source.active_index) {
                let (staged, stage_dir) = self.allocate_drag_stage_path(&filename)?;
                std::fs::write(&staged, bytes)
                    .map_err(|err| format!("failed to stage drag-out file: {err}"))?;
                return Ok(DragOutFile::Staged {
                    file: staged,
                    stage_dir,
                });
            }
        }

        let (width, height, rgba) = self
            .export_active_rgba()
            .ok_or_else(|| "no decoded image available to drag out".to_string())?;
        let png_bytes = platform::encode_rgba_to_png(width, height, &rgba)?;
        let stage_name = self
            .ui_state
            .display_name
            .as_deref()
            .and_then(|n| Path::new(n).file_stem()?.to_str())
            .map(|stem| {
                platform::sanitize_drag_filename(&format!("{stem}.png"), "quicklime_image.png")
            })
            .unwrap_or_else(|| "quicklime_image.png".to_owned());
        let (staged, stage_dir) = self.allocate_drag_stage_path(&stage_name)?;
        std::fs::write(&staged, png_bytes)
            .map_err(|err| format!("failed to stage drag-out PNG: {err}"))?;
        Ok(DragOutFile::Staged {
            file: staged,
            stage_dir,
        })
    }

    pub(super) fn run_drag_out(&mut self) {
        match self.prepare_drag_out_file() {
            Ok(drag_file) => {
                let path = drag_file.path().to_path_buf();
                self.os_ops.last_drag_out = Some((path.clone(), Instant::now()));
                match platform::start_file_drag_out(&path) {
                    Ok(DragOutOutcome::Copied) => {
                        self.os_ops.last_drag_out = Some((path, Instant::now()));
                    }
                    Ok(DragOutOutcome::Cancelled) => {
                        self.os_ops.last_drag_out = None;
                        if let DragOutFile::Staged { stage_dir, .. } = drag_file {
                            let _ = std::fs::remove_dir_all(stage_dir);
                        }
                    }
                    Err(err) => {
                        self.os_ops.last_drag_out = None;
                        if let DragOutFile::Staged { stage_dir, .. } = drag_file {
                            let _ = std::fs::remove_dir_all(stage_dir);
                        }
                        self.ui_state
                            .show_toast(format!("Drag out failed: {err}"), Duration::from_secs(3));
                    }
                }
            }
            Err(err) => {
                self.ui_state
                    .show_toast(format!("Drag out failed: {err}"), Duration::from_secs(3));
            }
        }

        // OLE DoDragDrop swallows WM_LBUTTONUP inside its modal loop; release egui drag capture.
        if let Some(egui_state) = &mut self.egui_state {
            let pos = self
                .camera
                .last_cursor_pos
                .and_then(|[x, y]| {
                    self.window.as_ref().map(|w| {
                        let scale = w.scale_factor() as f32;
                        egui::pos2(x / scale, y / scale)
                    })
                })
                .unwrap_or(egui::Pos2::ZERO);
            let input = egui_state.egui_input_mut();
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
            input.events.push(egui::Event::PointerGone);
        }
        self.request_redraw();
    }

    pub(super) fn open_file_dialog(&mut self) {
        let all_supported: Vec<&str> = SUPPORTED_IMAGE_EXTENSIONS
            .iter()
            .chain(SUPPORTED_VIDEO_EXTENSIONS.iter())
            .chain(SUPPORTED_ARCHIVE_EXTENSIONS.iter())
            .copied()
            .collect();
        let mut dialog = rfd::FileDialog::new()
            .set_title("Open Media or Archive")
            .add_filter("Media & Archives", &all_supported)
            .add_filter("Supported Images", SUPPORTED_IMAGE_EXTENSIONS)
            .add_filter("Videos", SUPPORTED_VIDEO_EXTENSIONS)
            .add_filter("Archives (ZIP, 7z, RAR)", SUPPORTED_ARCHIVE_EXTENSIONS)
            .add_filter("All Files", &["*"]);
        if let Some(window) = &self.window {
            dialog = dialog.set_parent(window.as_ref());
        }
        if let Some(path) = dialog.pick_file() {
            self.open_path(path);
        }
    }

    pub(super) fn has_file_op_in_flight(&self) -> bool {
        self.os_ops.active_file_op_id.is_some()
    }

    pub(super) fn sync_undo_ui_state(&mut self) {
        self.ui_state.undo_delete_name = self
            .os_ops
            .file_undo_stack
            .peek()
            .map(|record| record.display_name.clone());
    }

    pub(super) fn spawn_file_op_worker(
        &mut self,
        status_label: &'static str,
        folder_dir: PathBuf,
        task: impl FnOnce(SourceId) -> FileOpResultKind + Send + 'static,
        on_panic: impl FnOnce() -> FileOpResultKind + Send + 'static,
    ) -> Result<(), String> {
        self.os_ops.next_file_op_id += 1;
        let op_id = self.os_ops.next_file_op_id;
        let edit_generation = self.edit.generation;
        let source_id = self.source.source_id;
        let proxy = self.proxy.clone();
        self.os_ops.active_file_op_id = Some(op_id);
        self.source.folder_rescan_pending |= self.source.folder_rescan_in_flight;
        self.ui_state.file_op_label = Some(status_label);
        self.request_redraw();

        let spawn_res = std::thread::Builder::new()
            .name("quicklime-file-op".to_owned())
            .spawn(move || {
                let kind = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    task(source_id)
                })) {
                    Ok(res) => res,
                    Err(_) => on_panic(),
                };
                let _ = proxy.send_event(AppEvent::FileOpFinished(Box::new(FileOpOutcome {
                    op_id,
                    edit_generation,
                    source_id,
                    folder_dir,
                    kind,
                })));
            });

        if let Err(err) = spawn_res {
            self.os_ops.active_file_op_id = None;
            self.ui_state.file_op_label = None;
            let msg = format!("File operation failed: {err}");
            self.ui_state.show_toast(&msg, Duration::from_secs(3));
            self.request_redraw();
            return Err(msg);
        }
        Ok(())
    }

    pub(super) fn request_delete_active(&mut self, permanent: bool) {
        if self.edit.has_unsaved_edits()
            && self.source.active_folder.is_some()
            && !self.source.active_file_unavailable()
            && !self.ui_state.has_modal()
            && let Some(entry_id) = self.source.active_entry_id.clone()
            && !self.guard_unsaved(PendingUnsavedAction::Delete {
                entry_id,
                permanent,
            })
        {
            return;
        }
        self.delete_active_immediate(permanent);
    }

    pub(super) fn delete_active_immediate(&mut self, permanent: bool) {
        if self.source.active_file_unavailable() {
            self.ui_state
                .show_toast("Original file unavailable", Duration::from_secs(3));
            self.request_redraw();
            return;
        }
        if self.has_file_op_in_flight()
            || self.ui_state.has_modal()
            || self.ui_state.opening_label.is_some()
            || self.ui_state.loading
        {
            return;
        }
        let Some(source) = &self.source.source else {
            return;
        };
        if source.archive_format().is_some() {
            self.ui_state.show_toast(
                "Deleting images inside an archive is not supported",
                Duration::from_secs(3),
            );
            self.request_redraw();
            return;
        }
        if !source.capabilities().can_delete_entry {
            let msg = if self.ui_state.source_kind == "Clipboard" {
                "Clipboard images are not backed by a file on disk"
            } else {
                "In-memory images are not backed by a file on disk"
            };
            self.ui_state.show_toast(msg, Duration::from_secs(3));
            self.request_redraw();
            return;
        }
        if source.is_empty() {
            return;
        }

        let Some(folder) = &self.source.active_folder else {
            return;
        };
        let folder_dir = folder.dir_path().to_path_buf();
        let index = self.source.active_index.min(folder.len().saturating_sub(1));
        let Some(entry_id) = folder.entry_id(index) else {
            return;
        };
        let Some(path) = folder.entry_path(index) else {
            return;
        };
        let revision = self
            .source
            .backing_revision
            .unwrap_or_else(|| folder.entry_revision(index));
        let meta = folder.entry_meta(index);
        let display_name = meta
            .as_ref()
            .map(|m| m.display_name.clone())
            .unwrap_or_else(|| path.display().to_string());
        let file_size = meta.and_then(|m| m.byte_size);

        if permanent {
            self.ui_state.delete_confirm = Some(DeleteConfirmState {
                entry_id,
                expected_revision: revision,
                path,
                display_name,
                file_size,
                reason: PermanentDeleteReason::ExplicitShiftDelete,
                request_focus: true,
            });
            self.request_redraw();
            return;
        }

        let players_to_release = self.take_video_players_for_path(&path);
        let panic_id = entry_id.clone();
        let panic_path = path.clone();
        let panic_name = display_name.clone();
        if self
            .spawn_file_op_worker(
                "Deleting...",
                folder_dir,
                move |_| {
                    for mut player in players_to_release {
                        player.shutdown_blocking();
                    }
                    let result = if EntryRevision::from_path(&path) == Some(revision) {
                        platform::move_to_recycle_bin(&path)
                    } else {
                        Err("File changed or is no longer available".to_owned())
                    };
                    FileOpResultKind::Recycle {
                        entry_id,
                        revision,
                        path,
                        display_name,
                        file_size,
                        result,
                    }
                },
                move || FileOpResultKind::Recycle {
                    entry_id: panic_id,
                    revision,
                    path: panic_path,
                    display_name: panic_name,
                    file_size,
                    result: Err("unexpected internal error during Recycle Bin delete".to_owned()),
                },
            )
            .is_err()
        {
            self.reopen_active_video_if_released();
        }
    }

    pub(super) fn confirm_permanent_delete(&mut self) {
        let Some(confirm) = self.ui_state.delete_confirm.take() else {
            return;
        };
        if self.has_file_op_in_flight() {
            return;
        }
        let Some(folder) = &self.source.active_folder else {
            self.request_redraw();
            return;
        };
        if folder.index_of(&confirm.entry_id).is_none() {
            self.ui_state.show_toast(
                format!("{} is no longer in the active folder", confirm.display_name),
                Duration::from_secs(3),
            );
            self.request_redraw();
            return;
        }

        let folder_dir = folder.dir_path().to_path_buf();
        let players_to_release = self.take_video_players_for_path(&confirm.path);
        let entry_id = confirm.entry_id;
        let expected_revision = confirm.expected_revision;
        let path = confirm.path;
        let panic_id = entry_id.clone();
        if self
            .spawn_file_op_worker(
                "Deleting...",
                folder_dir,
                move |_| {
                    for mut player in players_to_release {
                        player.shutdown_blocking();
                    }
                    let result = delete_permanently_if_revision_matches(&path, expected_revision);
                    FileOpResultKind::PermanentDelete { entry_id, result }
                },
                move || FileOpResultKind::PermanentDelete {
                    entry_id: panic_id,
                    result: Err("unexpected internal error during permanent delete".to_owned()),
                },
            )
            .is_err()
        {
            self.reopen_active_video_if_released();
        }
    }

    pub(super) fn request_restore_last_deleted(&mut self) {
        if self.has_file_op_in_flight()
            || self.ui_state.has_modal()
            || self.ui_state.opening_label.is_some()
        {
            return;
        }
        let Some(folder) = &self.source.active_folder else {
            return;
        };
        let folder_dir = folder.dir_path().to_path_buf();
        let Some(record) = self.os_ops.file_undo_stack.pop() else {
            self.ui_state
                .show_toast("Nothing to restore", Duration::from_secs(2));
            self.request_redraw();
            return;
        };
        self.sync_undo_ui_state();

        let fallback_spawn = record.clone();
        let fallback_panic = record.clone();
        if self
            .spawn_file_op_worker(
                "Restoring...",
                folder_dir,
                move |_| {
                    let result = platform::restore_from_recycle_bin(&record.recycled);
                    FileOpResultKind::Restore { record, result }
                },
                move || FileOpResultKind::Restore {
                    record: fallback_panic,
                    result: Err(RestoreError::Other(
                        "unexpected internal error during restore".to_owned(),
                    )),
                },
            )
            .is_err()
        {
            self.os_ops.file_undo_stack.push(fallback_spawn);
            self.sync_undo_ui_state();
        }
    }

    pub(super) fn request_open_rename_modal(&mut self) {
        if self.source.active_file_unavailable() {
            self.ui_state
                .show_toast("Original file unavailable", Duration::from_secs(3));
            self.request_redraw();
            return;
        }
        if self.has_file_op_in_flight()
            || self.ui_state.has_modal()
            || self.ui_state.opening_label.is_some()
            || self.ui_state.loading
        {
            return;
        }
        let Some(source) = &self.source.source else {
            return;
        };
        if source.archive_format().is_some() {
            self.ui_state.show_toast(
                "Renaming images inside an archive is not supported",
                Duration::from_secs(3),
            );
            self.request_redraw();
            return;
        }
        if !source.capabilities().can_rename_entry {
            let msg = if self.ui_state.source_kind == "Clipboard" {
                "Clipboard images are not backed by a file on disk"
            } else {
                "In-memory images are not backed by a file on disk"
            };
            self.ui_state.show_toast(msg, Duration::from_secs(3));
            self.request_redraw();
            return;
        }
        let Some(folder) = &self.source.active_folder else {
            return;
        };
        if folder.is_empty() {
            return;
        }
        let index = self.source.active_index.min(folder.len().saturating_sub(1));
        let Some(entry_id) = folder.entry_id(index) else {
            return;
        };
        let Some(old_path) = folder.entry_path(index) else {
            return;
        };
        let expected_revision = self
            .source
            .backing_revision
            .unwrap_or_else(|| folder.entry_revision(index));
        let old_name = folder
            .entry_meta(index)
            .map(|m| m.display_name)
            .or_else(|| {
                old_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_owned)
            })
            .unwrap_or_default();

        self.ui_state.rename_prompt = Some(RenameState {
            entry_id,
            expected_revision,
            old_path,
            new_name: old_name.clone(),
            old_name,
            error_message: None,
            request_focus: true,
        });
        self.request_redraw();
    }

    pub(super) fn submit_rename(&mut self, raw_new_name: String) {
        if self.has_file_op_in_flight() {
            return;
        }
        let Some(rename) = self.ui_state.rename_prompt.as_ref().cloned() else {
            return;
        };
        let validated = match validate_rename_filename(&raw_new_name) {
            Ok(name) => name,
            Err(err) => {
                if let Some(rp) = &mut self.ui_state.rename_prompt {
                    rp.error_message = Some(err);
                    rp.request_focus = true;
                }
                self.request_redraw();
                return;
            }
        };

        if validated == rename.old_name {
            self.ui_state.rename_prompt = None;
            self.request_redraw();
            return;
        }

        let Some(parent) = rename.old_path.parent() else {
            if let Some(rp) = &mut self.ui_state.rename_prompt {
                rp.error_message = Some("Cannot determine parent folder.".to_owned());
            }
            self.request_redraw();
            return;
        };
        let new_path = parent.join(&validated);

        let is_case_only_windows =
            cfg!(windows) && rename.old_name.eq_ignore_ascii_case(&validated);
        if !is_case_only_windows && std::fs::symlink_metadata(&new_path).is_ok() {
            if let Some(rp) = &mut self.ui_state.rename_prompt {
                rp.error_message = Some(format!("A file named \"{validated}\" already exists."));
                rp.request_focus = true;
            }
            self.request_redraw();
            return;
        }

        let Some(folder) = &self.source.active_folder else {
            self.ui_state.rename_prompt = None;
            self.request_redraw();
            return;
        };
        let folder_dir = folder.dir_path().to_path_buf();
        let players_to_release = self.take_video_players_for_path(&rename.old_path);
        let old_id = rename.entry_id;
        let old_key = CacheKey {
            source_id: self.source.source_id,
            entry_id: old_id.clone(),
            revision: rename.expected_revision,
        };
        let expected_rev = rename.expected_revision;
        let old_path = rename.old_path;
        let panic_id = old_id.clone();
        let panic_key = old_key.clone();

        if self
            .spawn_file_op_worker(
                "Renaming...",
                folder_dir,
                move |_| {
                    for mut player in players_to_release {
                        player.shutdown_blocking();
                    }
                    let result =
                        rename_file_if_revision_matches(&old_path, expected_rev, &new_path)
                            .map(|()| new_path);
                    FileOpResultKind::Rename {
                        old_id,
                        old_key,
                        result,
                    }
                },
                move || FileOpResultKind::Rename {
                    old_id: panic_id,
                    old_key: panic_key,
                    result: Err("unexpected internal error during rename".to_owned()),
                },
            )
            .is_err()
        {
            self.reopen_active_video_if_released();
        }
    }

    fn reopen_active_video_if_released(&mut self) {
        if self.media.video_player.is_none()
            && self.media.active_image.is_none()
            && self.ui_state.video_gate.is_none()
            && let Some(source) = self.source.source.clone()
            && entry_is_video(source.as_ref(), self.source.active_index)
        {
            self.open_video_entry(&source, self.source.active_index);
        }
    }

    pub(super) fn reveal_active_in_explorer(&mut self) {
        let target = self
            .ui_state
            .active_path
            .as_deref()
            .or(self.source.active_archive_path.as_deref());
        let Some(path) = target else {
            self.ui_state
                .show_toast("No file on disk to reveal", Duration::from_secs(2));
            self.request_redraw();
            return;
        };
        if let Err(err) = platform::reveal_in_explorer(path) {
            self.ui_state.show_toast(err, Duration::from_secs(3));
            self.request_redraw();
        }
    }

    pub(super) fn update_windows_integration_feedback(
        &mut self,
        res: Result<(), String>,
        success_msg: &'static str,
    ) {
        let status = platform::query_windows_integration_status();
        if let Some(integ) = &mut self.ui_state.windows_integration {
            integ.status = status;
            match res {
                Ok(()) => {
                    integ.status_message = Some(success_msg.to_owned());
                    integ.error_message = None;
                }
                Err(err) => {
                    integ.error_message = Some(err);
                    integ.status_message = None;
                }
            }
        }
        self.request_redraw();
    }

    pub(super) fn handle_file_op_finished(&mut self, outcome: FileOpOutcome) {
        if self.os_ops.active_file_op_id == Some(outcome.op_id) {
            self.os_ops.active_file_op_id = None;
            self.ui_state.file_op_label = None;
        }
        let same_source = outcome.source_id == self.source.source_id;
        let same_folder = self
            .source
            .active_folder
            .as_ref()
            .is_some_and(|f| dirs_match(f.dir_path(), &outcome.folder_dir));
        if same_source || same_folder {
            self.apply_file_op_outcome(outcome, same_source);
        }

        if self.source.folder_rescan_pending && !self.has_file_op_in_flight() {
            self.start_folder_rescan_if_ready();
        }
        self.request_redraw();
    }

    fn apply_file_op_outcome(&mut self, outcome: FileOpOutcome, same_source: bool) {
        match outcome.kind {
            FileOpResultKind::Recycle {
                entry_id,
                revision,
                path,
                display_name,
                file_size,
                result,
            } => match result {
                Ok(RecycleOutcome::Recycled(recycled)) => {
                    self.os_ops.file_undo_stack.push(DeletedFileRecord {
                        entry_id: entry_id.clone(),
                        display_name: display_name.clone(),
                        recycled,
                    });
                    self.sync_undo_ui_state();
                    self.reconcile_entry_removed(&entry_id, &path, outcome.edit_generation);
                }
                Ok(RecycleOutcome::RecycledWithoutRestoreId) => {
                    self.reconcile_entry_removed(&entry_id, &path, outcome.edit_generation);
                }
                Ok(RecycleOutcome::NotRecyclable(reason)) => {
                    self.reopen_active_video_if_released();
                    if same_source && !self.ui_state.has_modal() {
                        self.ui_state.delete_confirm = Some(DeleteConfirmState {
                            entry_id,
                            expected_revision: revision,
                            path,
                            display_name,
                            file_size,
                            reason: PermanentDeleteReason::RecycleBinUnavailable(reason),
                            request_focus: true,
                        });
                    } else {
                        self.ui_state.show_toast(
                            format!("{display_name} was not deleted: {reason}"),
                            Duration::from_secs(3),
                        );
                    }
                }
                Err(err) => {
                    self.reopen_active_video_if_released();
                    self.ui_state
                        .show_toast(format!("Delete failed: {err}"), Duration::from_secs(3));
                }
            },
            FileOpResultKind::PermanentDelete { entry_id, result } => match result {
                Ok(()) => {
                    let dummy_path = match &entry_id {
                        EntryId::FilePath(p) => p.as_path(),
                        _ => std::path::Path::new(""),
                    };
                    let resolved_id = self
                        .source
                        .active_folder
                        .as_ref()
                        .and_then(|f| f.entry_id_matching_path(&entry_id, dummy_path))
                        .unwrap_or_else(|| entry_id.clone());
                    self.cache.remove_entry(self.source.source_id, &resolved_id);
                    self.reconcile_entry_removed(&resolved_id, dummy_path, outcome.edit_generation);
                }
                Err(err) => {
                    self.reopen_active_video_if_released();
                    self.ui_state.show_toast(
                        format!("Permanent delete failed: {err}"),
                        Duration::from_secs(3),
                    );
                }
            },
            FileOpResultKind::Restore { record, result } => match result {
                Ok(restored_path) => {
                    let Some(folder) = self.source.active_folder.clone() else {
                        return;
                    };
                    match folder.with_restored_file(&restored_path) {
                        Ok((updated, restored_index)) => {
                            let updated_arc = Arc::new(updated);
                            let source: Arc<dyn ImageSource> = updated_arc.clone();
                            if let Some(active_id) = &self.source.active_entry_id
                                && let Some(index) = updated_arc.index_of(active_id)
                            {
                                self.source.active_index = index;
                                self.ui_state.entry_index = index;
                                self.ui_state.entry_count = updated_arc.len();
                            }
                            self.source.active_folder = Some(updated_arc);
                            self.ui_state
                                .update_entries_preserving_filter(source.entry_summaries());
                            self.source.source = Some(source);
                            self.update_window_title();
                            self.select_entry(restored_index);
                        }
                        Err(err) => {
                            self.ui_state.show_toast(
                                format!("Restored file could not be loaded: {err}"),
                                Duration::from_secs(3),
                            );
                        }
                    }
                }
                Err(RestoreError::NotFoundInRecycleBin(msg)) => {
                    self.ui_state.show_toast(
                        format!("Cannot restore {}: {msg}", record.display_name),
                        Duration::from_secs(3),
                    );
                }
                Err(RestoreError::Collision(msg)) | Err(RestoreError::Other(msg)) => {
                    let display_name = record.display_name.clone();
                    self.os_ops.file_undo_stack.push(record);
                    self.sync_undo_ui_state();
                    self.ui_state.show_toast(
                        format!("Cannot restore {display_name}: {msg}"),
                        Duration::from_secs(3),
                    );
                }
            },
            FileOpResultKind::Rename {
                old_id,
                old_key,
                result,
            } => match result {
                Ok(new_path) => {
                    self.ui_state.rename_prompt = None;
                    let Some(folder) = self.source.active_folder.clone() else {
                        return;
                    };
                    match folder.with_renamed_file(&old_id, &new_path) {
                        Ok((updated, maybe_new_idx)) => {
                            let was_active = self.source.active_entry_id.as_ref() == Some(&old_id);
                            if was_active
                                && !self.edit.has_unsaved_edits()
                                && let Some(index) = maybe_new_idx
                                && (entry_is_video(&updated, index)
                                    || entry_is_video(folder.as_ref(), self.source.active_index))
                            {
                                let folder = Arc::new(updated);
                                self.ui_state
                                    .update_entries_preserving_filter(folder.entry_summaries());
                                self.source.active_folder = Some(folder.clone());
                                self.source.source = Some(folder);
                                self.select_entry_immediate(index);
                                return;
                            }
                            if let Some(new_idx) = maybe_new_idx
                                && !entry_is_video(&updated, new_idx)
                                && let Some(new_key) =
                                    cache_key_for(&updated, self.source.source_id, new_idx)
                                && new_key.revision == old_key.revision
                            {
                                if was_active {
                                    self.source.active_entry_id = Some(new_key.entry_id.clone());
                                }
                                if same_source {
                                    self.cache.rename_entry(&old_key, new_key);
                                }
                            } else {
                                self.cache.remove_entry(self.source.source_id, &old_id);
                            }
                            self.apply_folder_rescan_result(Ok(updated));
                            self.sync_edit_ui_state();
                        }
                        Err(err) => {
                            self.ui_state.show_toast(
                                format!("Renamed file could not be reloaded: {err}"),
                                Duration::from_secs(3),
                            );
                        }
                    }
                }
                Err(err) => {
                    self.reopen_active_video_if_released();
                    if let Some(rp) = &mut self.ui_state.rename_prompt {
                        rp.error_message = Some(err);
                        rp.request_focus = true;
                    } else {
                        self.ui_state
                            .show_toast(format!("Rename failed: {err}"), Duration::from_secs(3));
                    }
                }
            },
        }
    }
}

fn rename_file_if_revision_matches(
    old_path: &Path,
    expected: EntryRevision,
    new_path: &Path,
) -> Result<(), String> {
    let sym = std::fs::symlink_metadata(old_path)
        .map_err(|err| format!("failed to inspect {}: {err}", old_path.display()))?;
    if sym.is_dir() || std::fs::metadata(old_path).is_ok_and(|m| m.is_dir()) {
        return Err(format!(
            "refusing to rename directory: {}",
            old_path.display()
        ));
    }
    let meta = std::fs::metadata(old_path).unwrap_or(sym);
    let current = EntryRevision {
        byte_size: meta.len(),
        modified: meta.modified().ok(),
    };
    if current != expected {
        return Err("file changed on disk while rename was open; cancelled".to_owned());
    }
    platform::rename_file_no_replace(old_path, new_path)
}

fn delete_permanently_if_revision_matches(
    path: &Path,
    expected: EntryRevision,
) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("failed to inspect {}: {err}", path.display()))?;
    if meta.is_dir() || std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err(format!("refusing to delete directory: {}", path.display()));
    }
    if !meta.is_file() && !meta.file_type().is_symlink() {
        return Err(format!("file does not exist: {}", path.display()));
    }
    let current = EntryRevision {
        byte_size: meta.len(),
        modified: meta.modified().ok(),
    };
    if current != expected {
        return Err(
            "file changed on disk while confirmation was open; permanent delete cancelled"
                .to_owned(),
        );
    }
    platform::delete_permanently(path)
}

pub(super) fn should_ignore_self_drop(
    dropped: &Path,
    last_drag_out: Option<&(PathBuf, Instant)>,
    drag_temp_dir: Option<&Path>,
    now: Instant,
) -> bool {
    if let Some(root) = drag_temp_dir {
        let norm_dropped = archive_password_key(&absolutize_path(dropped));
        let norm_root = archive_password_key(&absolutize_path(root));
        if norm_dropped.starts_with(norm_root) {
            return true;
        }
    }

    if let Some((dragged, at)) = last_drag_out
        && now.saturating_duration_since(*at) < Duration::from_millis(500)
        && paths_match(dropped, dragged)
    {
        return true;
    }

    false
}

fn normalize_path_for_prefix(path: &Path) -> PathBuf {
    let abs = absolutize_path(path);
    let raw = abs.to_string_lossy();
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.into_owned()
    };

    let normalized_sep = if cfg!(windows) {
        stripped.replace('/', r"\")
    } else {
        stripped
    };

    let mut out = PathBuf::new();
    for comp in Path::new(&normalized_sep).components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Prefix(prefix) => {
                if cfg!(windows) {
                    out.push(prefix.as_os_str().to_string_lossy().to_lowercase());
                } else {
                    out.push(prefix.as_os_str());
                }
            }
            Component::RootDir => out.push(comp.as_os_str()),
            Component::Normal(part) => {
                if cfg!(windows) {
                    out.push(part.to_string_lossy().to_lowercase());
                } else {
                    out.push(part);
                }
            }
        }
    }
    out
}

fn has_browser_cache_ancestor(norm_path: &Path) -> bool {
    let Some(parent) = norm_path.parent() else {
        return false;
    };
    parent.components().any(|comp| match comp {
        Component::Normal(part) => {
            let s = part.to_string_lossy();
            s.eq_ignore_ascii_case("inetcache")
                || s.eq_ignore_ascii_case("content.ie5")
                || s.eq_ignore_ascii_case("temporary internet files")
        }
        _ => false,
    })
}

fn system_temp_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push_root = |p: PathBuf| {
        if !p.as_os_str().is_empty() {
            if let Ok(canon) = std::fs::canonicalize(&p) {
                roots.push(canon);
            }
            roots.push(p);
        }
    };

    push_root(std::env::temp_dir());
    for var in ["TEMP", "TMP"] {
        if let Some(val) = std::env::var_os(var) {
            push_root(PathBuf::from(val));
        }
    }
    #[cfg(windows)]
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local_app_data)
            .join("Microsoft")
            .join("Windows");
        push_root(base.join("INetCache"));
        push_root(base.join("Temporary Internet Files"));
    }
    roots
}

pub(super) fn is_ephemeral_temp_path_with_roots(path: &Path, temp_roots: &[PathBuf]) -> bool {
    let mut candidates = Vec::with_capacity(2);
    candidates.push(normalize_path_for_prefix(path));
    if let Ok(canon) = std::fs::canonicalize(path) {
        candidates.push(normalize_path_for_prefix(&canon));
    } else if let Some(parent) = path.parent()
        && let Some(file_name) = path.file_name()
        && let Ok(canon_parent) = std::fs::canonicalize(parent)
    {
        candidates.push(normalize_path_for_prefix(&canon_parent.join(file_name)));
    }

    if candidates
        .iter()
        .any(|cand| has_browser_cache_ancestor(cand))
    {
        return true;
    }

    for root in temp_roots {
        let mut root_norms = Vec::with_capacity(2);
        root_norms.push(normalize_path_for_prefix(root));
        if let Ok(canon_root) = std::fs::canonicalize(root) {
            root_norms.push(normalize_path_for_prefix(&canon_root));
        }
        for norm_root in &root_norms {
            if norm_root.as_os_str().is_empty() {
                continue;
            }
            if candidates
                .iter()
                .any(|cand| cand != norm_root && cand.starts_with(norm_root))
            {
                return true;
            }
        }
    }

    false
}

pub(super) fn is_ephemeral_temp_path(path: &Path) -> bool {
    is_ephemeral_temp_path_with_roots(path, &system_temp_roots())
}

pub(super) fn snapshot_dropped_temp_file(path: &Path) -> Result<MemorySource, String> {
    let meta = std::fs::metadata(path)
        .map_err(|err| format!("failed to inspect dropped file {}: {err}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "dropped path is not a regular file: {}",
            path.display()
        ));
    }

    let (bytes, _) = read_bytes_and_revision_with_limit(path, MAX_ENCODED_FILE_BYTES)
        .map_err(|err| err.to_string())?;
    let display_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("dropped_image")
        .to_owned();
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    Ok(MemorySource::from_encoded(
        "Dropped",
        display_name,
        extension,
        bytes,
    ))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use super::{
        is_ephemeral_temp_path, is_ephemeral_temp_path_with_roots, should_ignore_self_drop,
        snapshot_dropped_temp_file,
    };
    use crate::codec::decode_bytes;
    use crate::platform::encode_rgba_to_png;
    use crate::source::ImageSource;

    #[test]
    fn self_drop_guard_suppresses_immediate_matching_and_staged_drops() {
        let now = Instant::now();
        let dragged = PathBuf::from(r"C:\Pictures\Page01.png");
        let recent = (dragged.clone(), now);

        assert!(should_ignore_self_drop(
            &PathBuf::from(r"c:\pictures\page01.png"),
            Some(&recent),
            None,
            now + Duration::from_millis(100),
        ));
        assert!(!should_ignore_self_drop(
            &dragged,
            Some(&recent),
            None,
            now + Duration::from_millis(600),
        ));
        assert!(!should_ignore_self_drop(
            &PathBuf::from(r"C:\Pictures\Other.png"),
            Some(&recent),
            None,
            now + Duration::from_millis(50),
        ));

        let stage_root = PathBuf::from(r"C:\Temp\quicklime_drag_123");
        assert!(should_ignore_self_drop(
            &PathBuf::from(r"c:\temp\quicklime_drag_123\1\page.png"),
            None,
            Some(&stage_root),
            now + Duration::from_secs(10),
        ));
    }

    #[test]
    fn permanent_delete_aborts_if_file_changed_while_modal_open() {
        let unique = format!(
            "quicklime_perm_rev_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let file = dir.join("target.png");
        std::fs::write(&file, b"original-bytes").expect("write original");
        let meta = std::fs::metadata(&file).expect("stat original");
        let expected = crate::source::EntryRevision {
            byte_size: meta.len(),
            modified: meta.modified().ok(),
        };

        std::fs::write(&file, b"replaced-with-newer-contents").expect("replace file");
        let res = super::delete_permanently_if_revision_matches(&file, expected);
        assert!(res.is_err(), "modified file must not be deleted");
        assert!(file.exists(), "replacement file must remain on disk");

        let dir_res = super::delete_permanently_if_revision_matches(
            &dir,
            crate::source::EntryRevision::default(),
        );
        assert!(dir_res.is_err(), "directory paths must be rejected");
        assert!(dir.is_dir(), "directory must remain intact");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_path_detection_handles_windows_case_nested_browser_cache_and_non_temp() {
        let roots = vec![PathBuf::from(r"C:\Users\Alice\AppData\Local\Temp")];

        // Case-insensitive match directly under temp and in nested subdirectories.
        assert!(is_ephemeral_temp_path_with_roots(
            &PathBuf::from(r"c:\users\alice\appdata\local\temp\browser_drop.png"),
            &roots,
        ));
        assert!(is_ephemeral_temp_path_with_roots(
            &PathBuf::from(r"C:\USERS\ALICE\AppData\Local\Temp\chrome_drag\sub\photo.webp"),
            &roots,
        ));
        assert!(is_ephemeral_temp_path_with_roots(
            &PathBuf::from(r"\\?\C:\Users\Alice\AppData\Local\Temp\verbatim.jpg"),
            &roots,
        ));
        assert!(is_ephemeral_temp_path_with_roots(
            &PathBuf::from("c:/users/alice/appdata/local/temp/slashes.gif"),
            &roots,
        ));

        // Browser drag cache paths (INetCache / Content.IE5 / Temporary Internet Files).
        assert!(is_ephemeral_temp_path_with_roots(
            &PathBuf::from(
                r"C:\Users\Alice\AppData\Local\Microsoft\Windows\INetCache\IE\ABCD1234\cat.jpg",
            ),
            &roots,
        ));
        assert!(is_ephemeral_temp_path_with_roots(
            &PathBuf::from(
                r"C:\Users\Alice\AppData\Local\Microsoft\Windows\Temporary Internet Files\Content.IE5\XYZ\img.png",
            ),
            &roots,
        ));

        // Temp root itself, sibling prefix directory, traversal outside temp, and normal folders must NOT match.
        assert!(!is_ephemeral_temp_path_with_roots(
            &PathBuf::from(r"C:\Users\Alice\AppData\Local\Temp"),
            &roots,
        ));
        assert!(!is_ephemeral_temp_path_with_roots(
            &PathBuf::from(r"C:\Users\Alice\AppData\Local\Temp2\photo.png"),
            &roots,
        ));
        assert!(!is_ephemeral_temp_path_with_roots(
            &PathBuf::from(r"C:\Users\Alice\AppData\Local\Temp\..\Pictures\photo.png"),
            &roots,
        ));
        assert!(!is_ephemeral_temp_path_with_roots(
            &PathBuf::from(r"C:\Users\Alice\Pictures\Vacation\photo.png"),
            &roots,
        ));
        assert!(!is_ephemeral_temp_path_with_roots(
            &PathBuf::from(r"C:\Users\Alice\Pictures\INetCache.png"),
            &roots,
        ));
    }

    #[test]
    fn temp_drop_snapshot_preserves_metadata_and_survives_immediate_deletion() {
        let unique = format!(
            "quicklime_temp_drop_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp subdir");

        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
        ];
        let png_bytes = encode_rgba_to_png(2, 2, &rgba).expect("encode test png");

        let file_path = dir.join("BrowserImage.PNG");
        std::fs::write(&file_path, &png_bytes).expect("write temp png");
        assert!(is_ephemeral_temp_path(&file_path));

        let source = snapshot_dropped_temp_file(&file_path).expect("snapshot temp drop");

        // Simulate browser deleting the temporary file right after drop completes.
        std::fs::remove_file(&file_path).expect("delete temp png");
        assert!(!file_path.exists());

        assert_eq!(source.source_label(), "Dropped");
        assert_eq!(source.len(), 1);
        assert_eq!(source.entry_path(0), None);
        assert!(!source.capabilities().can_watch_changes);

        let meta = source.entry_meta(0).expect("entry meta");
        assert_eq!(meta.display_name, "BrowserImage.PNG");
        assert_eq!(meta.extension.as_deref(), Some("png"));
        assert_eq!(meta.byte_size, Some(png_bytes.len() as u64));

        let read_back = source
            .read_bytes(0)
            .expect("read snapshotted bytes after delete");
        assert_eq!(read_back, png_bytes);
        let decoded = decode_bytes(&read_back, meta.extension.as_deref()).expect("decode snapshot");
        assert_eq!(decoded.dimensions(), (2, 2));
        assert_eq!(decoded.format_name, "PNG");

        // Extensionless temp files also decode cleanly via magic bytes after deletion.
        let extless_path = dir.join("browser_download");
        std::fs::write(&extless_path, &png_bytes).expect("write extensionless temp png");
        let extless_source =
            snapshot_dropped_temp_file(&extless_path).expect("snapshot extensionless temp drop");
        std::fs::remove_file(&extless_path).expect("delete extensionless temp png");
        let extless_meta = extless_source.entry_meta(0).expect("extless meta");
        assert_eq!(extless_meta.display_name, "browser_download");
        assert_eq!(extless_meta.extension, None);
        let extless_decoded = decode_bytes(
            &extless_source.read_bytes(0).expect("read extless bytes"),
            extless_meta.extension.as_deref(),
        )
        .expect("decode extensionless png by magic");
        assert_eq!(extless_decoded.dimensions(), (2, 2));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
