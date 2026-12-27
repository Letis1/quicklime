use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Pos2, Vec2};

use crate::codec::{AnimatedFormat, ImageMetadata, SaveFormat, SaveOptions};
use crate::ops::{
    CensorMode, ColorAdjustments, CropAspectPreset, CropHandle, CropRect, PrintSettings,
    QrCodeDetection, QuickFilter, ResizeFilter, SpatialFilter,
};
use crate::platform::{FileSystemMeta, PrinterInfo, WallpaperStyle, WindowsIntegrationStatus};
use crate::render::ZoomMode;
use crate::settings::{
    FILES_SIDEBAR_DEFAULT_WIDTH, INFO_PANEL_DEFAULT_WIDTH, KeyBinding, KeyMap, Settings,
    ShortcutAction, ShortcutCategory,
};
use crate::source::{
    EntryId, EntryRevision, EntrySummary, FolderSortOrder, SortDirection, SortKey,
};

/// High-level actions emitted by the UI chrome and handled by the application controller.
#[derive(Debug, Clone)]
pub enum UiAction {
    OpenFileDialog,
    PrevImage,
    NextImage,
    SelectEntry(usize),
    ZoomIn,
    ZoomOut,
    ZoomShrinkToFit,
    ZoomFitWindow,
    ZoomActual,
    ToggleSmooth,
    ApplyMonochrome,
    ApplyQuickFilter(QuickFilter),
    AutoFillLevels,
    OpenWallpaperDialog,
    SetWallpaper(WallpaperStyle),
    CancelWallpaperDialog,
    OpenPrintDialog,
    OpenPrinterProperties,
    SubmitPrint,
    CancelPrintDialog,
    CopyImage,
    PasteImage,
    StartDragOut,
    OpenRenameDialog,
    SubmitRename(String),
    CancelRename,
    RevealInExplorer,
    OpenWindowsIntegration,
    CloseWindowsIntegration,
    SetImageAssociations(bool),
    SetArchiveContextMenu(bool),
    SetFolderContextMenu(bool),
    OpenWindowsDefaultApps,
    OpenSettings,
    CloseSettings,
    ApplySettings(Box<Settings>),
    RevealSettingsFile,
    DeleteImage,
    RestoreLastDeleted,
    ConfirmPermanentDelete,
    CancelPermanentDelete,
    SetSortKey(SortKey),
    SetSortDirection(SortDirection),
    ToggleMatchExplorerSort,
    ToggleFullscreen,
    ToggleFilesSidebar,
    ToggleInfoPanel,
    AnimTogglePlay,
    AnimStepPrev,
    AnimStepNext,
    VideoTogglePlay,
    VideoSeek(f64),
    VideoStepPrev,
    VideoStepNext,
    VideoToggleMute,
    VideoSetVolume(f32),
    VideoToggleLoop,
    VideoPlayGated,
    OpenActiveInDefaultApp,
    SubmitArchivePassword {
        path: PathBuf,
        password: String,
        resume_entry_index: Option<usize>,
    },
    CancelArchivePassword,
    ToggleCropMode,
    ApplyCrop,
    CropToClipboard,
    CropToFile,
    CancelCrop,
    ToggleCensorMode,
    ApplyCensor,
    CancelCensor,
    ToggleColorAdjustMode,
    ApplyColorAdjust,
    CancelColorAdjust,
    ToggleQrReader,
    CloseQrReader,
    RescanQrReader,
    OpenQrUrl(String),
    RotateCw,
    RotateCcw,
    Rotate180,
    FlipHorizontal,
    FlipVertical,
    OpenResizeDialog,
    ApplyResize {
        width: u32,
        height: u32,
        filter: ResizeFilter,
    },
    CancelResize,
    EditUndo,
    EditRedo,
    SaveImage,
    SaveImageAs,
    SavePanelOptionsChanged,
    ConfirmSavePanel,
    CancelSavePanel,
    UnsavedSave,
    UnsavedSaveAs,
    UnsavedDiscard,
    UnsavedCancel,
}

/// Gate card state displayed instead of auto-playing a video above the size threshold.
#[derive(Debug, Clone)]
pub struct VideoGateState {
    pub display_name: String,
    pub byte_size: u64,
    pub format_name: &'static str,
    pub threshold_mb: u64,
    pub can_open_external: bool,
}

/// Ephemeral notification displayed inside the canvas without blocking input.
#[derive(Debug, Clone)]
pub struct Toast {
    pub message: String,
    pub expires_at: Instant,
}

/// Reason a file deletion requires explicit permanent-delete confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermanentDeleteReason {
    ExplicitShiftDelete,
    RecycleBinUnavailable(String),
}

/// Modal prompt state confirming permanent deletion of an entry.
#[derive(Debug, Clone)]
pub struct DeleteConfirmState {
    pub entry_id: EntryId,
    pub expected_revision: EntryRevision,
    pub path: PathBuf,
    pub display_name: String,
    pub file_size: Option<u64>,
    pub reason: PermanentDeleteReason,
    pub request_focus: bool,
}

/// Modal prompt state for unlocking an encrypted archive.
#[derive(Debug, Clone)]
pub struct PasswordPromptState {
    pub archive_path: PathBuf,
    pub archive_name: String,
    pub password: String,
    pub error_message: Option<String>,
    pub request_focus: bool,
    pub resume_entry_index: Option<usize>,
}

/// Modal prompt state for renaming the active disk-backed image file.
#[derive(Debug, Clone)]
pub struct RenameState {
    pub entry_id: EntryId,
    pub expected_revision: EntryRevision,
    pub old_path: PathBuf,
    pub old_name: String,
    pub new_name: String,
    pub error_message: Option<String>,
    pub request_focus: bool,
}

/// Modal state for managing per-user Windows Shell integrations.
#[derive(Debug, Clone)]
pub struct WindowsIntegrationState {
    pub status: WindowsIntegrationStatus,
    pub status_message: Option<String>,
    pub error_message: Option<String>,
}

/// Active tab inside the Preferences & Keybindings dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Video,
    Shortcuts,
}

impl SettingsTab {
    pub const ALL: [Self; 3] = [Self::General, Self::Video, Self::Shortcuts];

    pub const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Video => "Video",
            Self::Shortcuts => "Shortcuts",
        }
    }
}

/// Identifies which shortcut action and binding slot is currently recording a keystroke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShortcutCaptureTarget {
    pub action: ShortcutAction,
    pub slot_index: Option<usize>,
}

/// Inline conflict prompt shown when a recorded keystroke is already bound to another action.
#[derive(Debug, Clone)]
pub struct ShortcutConflictPrompt {
    pub target: ShortcutCaptureTarget,
    pub binding: KeyBinding,
    pub conflicts: Vec<ShortcutAction>,
}

/// Modal state for the graphical Preferences & Keybinding Editor dialog.
#[derive(Debug, Clone)]
pub struct SettingsModalState {
    pub tab: SettingsTab,
    pub draft: Settings,
    pub settings_path: Option<PathBuf>,
    pub is_portable: bool,
    pub load_error: Option<String>,
    pub shortcut_filter: String,
    pub shortcut_category: Option<ShortcutCategory>,
    pub capturing: Option<ShortcutCaptureTarget>,
    pub conflict_prompt: Option<ShortcutConflictPrompt>,
}

impl SettingsModalState {
    /// Creates a new Preferences modal prefilled from the active [`Settings`].
    pub fn new(
        current: Settings,
        settings_path: Option<PathBuf>,
        is_portable: bool,
        load_error: Option<String>,
    ) -> Self {
        Self {
            tab: SettingsTab::General,
            draft: current,
            settings_path,
            is_portable,
            load_error,
            shortcut_filter: String::new(),
            shortcut_category: None,
            capturing: None,
            conflict_prompt: None,
        }
    }
}

/// Active pointer-drag gesture inside the interactive Crop overlay.
#[derive(Debug, Clone, Copy)]
pub struct CropDragState {
    pub handle: CropHandle,
    pub press_screen: Pos2,
    pub start_px: [f32; 2],
    pub start_rect: Option<CropRect>,
    pub moved: bool,
}

/// Interactive non-occluding Crop Mode state.
#[derive(Debug, Clone)]
pub struct CropUiState {
    pub rect: Option<CropRect>,
    pub preset: CropAspectPreset,
    pub swapped: bool,
    pub show_thirds: bool,
    pub drag: Option<CropDragState>,
}

impl CropUiState {
    /// Initializes Crop Mode in draw-first state with no selection yet.
    pub fn empty() -> Self {
        Self {
            rect: None,
            preset: CropAspectPreset::Free,
            swapped: false,
            show_thirds: true,
            drag: None,
        }
    }
}

/// Interactive non-occluding Pixelate / Blur / Black Censor Mode state.
#[derive(Debug, Clone)]
pub struct CensorUiState {
    pub rect: Option<CropRect>,
    pub mode: CensorMode,
    pub strength: u32,
    pub drag: Option<CropDragState>,
}

impl CensorUiState {
    /// Initializes Censor Mode in draw-first state remembering `mode` and `strength`.
    pub fn new(mode: CensorMode, strength: u32) -> Self {
        Self {
            rect: None,
            mode,
            strength: strength.clamp(2, 128),
            drag: None,
        }
    }
}

/// Interactive non-occluding Adjust panel state combining Color, Levels, and spatial effects.
#[derive(Debug, Clone, Copy, Default)]
pub struct ColorAdjustUiState {
    pub params: ColorAdjustments,
    pub spatial_filter: Option<SpatialFilter>,
    pub compare_original: bool,
}

impl ColorAdjustUiState {
    /// Returns true when neither color adjustments nor a spatial effect alter the image.
    pub fn is_identity(&self) -> bool {
        self.params.is_identity() && self.spatial_filter.is_none_or(SpatialFilter::is_identity)
    }
}

/// Non-occluding QR Code Reader panel & viewport overlay state.
#[derive(Debug, Clone, Default)]
pub struct QrReaderUiState {
    pub scanning: bool,
    pub detections: Vec<QrCodeDetection>,
    pub selected_index: Option<usize>,
    pub hovered_index: Option<usize>,
}

impl QrReaderUiState {
    /// Initializes QR Reader state in active scanning state.
    pub fn scanning() -> Self {
        Self {
            scanning: true,
            detections: Vec::new(),
            selected_index: None,
            hovered_index: None,
        }
    }
}

/// Non-occluding Save As / Export options panel state with live estimated byte size.
#[derive(Debug, Clone)]
pub struct SavePanelState {
    pub title: &'static str,
    pub default_stem: String,
    pub format: SaveFormat,
    pub options: SaveOptions,
    pub image_dimensions: (u32, u32),
    pub has_alpha: bool,
    pub original_file_size: Option<u64>,
    pub jpeg_lossless_eligible: bool,
    pub anim_format: Option<AnimatedFormat>,
    pub anim_frame_count: usize,
    pub save_animated: bool,
    pub estimated_bytes: Option<u64>,
    pub estimating: bool,
    pub estimate_error: Option<String>,
    pub used_lossless_jpeg: bool,
    pub used_animated: bool,
}

impl SavePanelState {
    /// Returns true if the selected format matches the active image's editable animation container.
    pub fn is_anim_format_selected(&self) -> bool {
        self.anim_format
            .is_some_and(|af| af.to_save_format() == self.format)
    }

    /// Returns true when the current export configuration outputs a multi-frame animation.
    pub fn effective_animated(&self) -> bool {
        self.save_animated && self.is_anim_format_selected()
    }

    /// Returns true when JPEG export will use the lossless DCT fast-path instead of re-encoding.
    pub fn effective_jpeg_lossless(&self) -> bool {
        self.format == SaveFormat::Jpeg
            && self.jpeg_lossless_eligible
            && self.options.jpeg_lossless
            && !self.effective_animated()
    }

    /// Returns the suggested output filename for the currently chosen format.
    pub fn output_filename(&self) -> String {
        format!("{}.{}", self.default_stem, self.format.extension())
    }
}

/// Playback state shown by the non-occluding video control bar and Info panel.
#[derive(Debug, Clone)]
pub struct VideoUiState {
    pub playing: bool,
    pub ended: bool,
    pub looping: bool,
    pub muted: bool,
    pub volume: f32,
    pub current_time: f64,
    pub duration: f64,
    pub has_audio: bool,
    pub scrub_preview: Option<f64>,
    pub last_scrub_seek_at: Option<Instant>,
}

impl VideoUiState {
    /// Initializes loading-state video controls using the persisted playback defaults.
    pub fn loading(looping: bool, muted: bool, volume: f32) -> Self {
        Self {
            playing: false,
            ended: false,
            looping,
            muted,
            volume: volume.clamp(0.0, 1.0),
            current_time: 0.0,
            duration: 0.0,
            has_audio: false,
            scrub_preview: None,
            last_scrub_seek_at: None,
        }
    }
}

/// Modal prompt state for resizing the active image.
#[derive(Debug, Clone)]
pub struct ResizeModalState {
    pub orig_w: u32,
    pub orig_h: u32,
    pub width: u32,
    pub height: u32,
    pub percent_w: f32,
    pub percent_h: f32,
    pub use_percent: bool,
    pub lock_aspect: bool,
    pub filter: ResizeFilter,
    pub request_focus: bool,
}

impl ResizeModalState {
    /// Creates a new Resize dialog prefilled with the current `(width, height)`.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            orig_w: width.max(1),
            orig_h: height.max(1),
            width: width.max(1),
            height: height.max(1),
            percent_w: 100.0,
            percent_h: 100.0,
            use_percent: false,
            lock_aspect: true,
            filter: ResizeFilter::Lanczos3,
            request_focus: true,
        }
    }
}

/// Modal prompt state guarding navigation or close when unsaved edits exist.
#[derive(Debug, Clone)]
pub struct UnsavedModalState {
    pub display_name: String,
    pub can_save_in_place: bool,
    pub action_description: String,
}

const MAX_WALLPAPER_PREVIEW_DIM: u32 = 960;

/// Modal prompt state for previewing and applying the active image as desktop wallpaper.
#[derive(Clone)]
pub struct WallpaperModalState {
    pub style: WallpaperStyle,
    pub image_size: (u32, u32),
    pub monitor_size: (u32, u32),
    pub desktop_bg_color: [u8; 3],
    pub preview_image: Option<Arc<egui::ColorImage>>,
    pub(super) preview_tex_clamp: Option<egui::TextureHandle>,
    pub(super) preview_tex_repeat: Option<egui::TextureHandle>,
}

impl WallpaperModalState {
    /// Creates a new Wallpaper dialog prefilled with `style`, image/monitor dimensions, and preview image.
    pub fn new(
        style: WallpaperStyle,
        image_size: (u32, u32),
        monitor_size: (u32, u32),
        desktop_bg_color: [u8; 3],
        preview_image: Option<Arc<egui::ColorImage>>,
    ) -> Self {
        Self {
            style,
            image_size: (image_size.0.max(1), image_size.1.max(1)),
            monitor_size: (monitor_size.0.max(1), monitor_size.1.max(1)),
            desktop_bg_color,
            preview_image,
            preview_tex_clamp: None,
            preview_tex_repeat: None,
        }
    }
}

/// Modal prompt state for configuring and previewing a print job.
#[derive(Clone)]
pub struct PrintModalState {
    pub printers: Vec<PrinterInfo>,
    pub settings: PrintSettings,
    pub custom_devmode: Option<Vec<u8>>,
    pub image_size: (u32, u32),
    pub document_name: String,
    pub preview_image: Option<Arc<egui::ColorImage>>,
    pub(super) preview_tex: Option<egui::TextureHandle>,
    pub error_message: Option<String>,
}

impl PrintModalState {
    /// Creates a new Print dialog prefilled with available printers, settings, and preview image.
    pub fn new(
        printers: Vec<PrinterInfo>,
        settings: PrintSettings,
        image_size: (u32, u32),
        document_name: String,
        preview_image: Option<Arc<egui::ColorImage>>,
    ) -> Self {
        Self {
            printers,
            settings,
            custom_devmode: None,
            image_size: (image_size.0.max(1), image_size.1.max(1)),
            document_name,
            preview_image,
            preview_tex: None,
            error_message: None,
        }
    }
}

/// Builds a bounded-resolution `egui::ColorImage` suitable for the wallpaper and print preview widgets.
pub fn build_wallpaper_preview_image(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Option<Arc<egui::ColorImage>> {
    if width == 0 || height == 0 {
        return None;
    }
    let expected_len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if rgba.len() != expected_len {
        return None;
    }

    if width <= MAX_WALLPAPER_PREVIEW_DIM && height <= MAX_WALLPAPER_PREVIEW_DIM {
        return Some(Arc::new(egui::ColorImage::from_rgba_unmultiplied(
            [width as usize, height as usize],
            rgba,
        )));
    }

    let max_side = width.max(height) as f64;
    let scale = f64::from(MAX_WALLPAPER_PREVIEW_DIM) / max_side;
    let pw = ((f64::from(width) * scale).round() as u32).clamp(1, MAX_WALLPAPER_PREVIEW_DIM);
    let ph = ((f64::from(height) * scale).round() as u32).clamp(1, MAX_WALLPAPER_PREVIEW_DIM);

    let img = image::ImageBuffer::<image::Rgba<u8>, &[u8]>::from_raw(width, height, rgba)?;
    let resized = image::imageops::resize(&img, pw, ph, image::imageops::FilterType::Triangle);
    Some(Arc::new(egui::ColorImage::from_rgba_unmultiplied(
        [pw as usize, ph as usize],
        resized.as_raw(),
    )))
}

/// Pre-flattened tree node used by the virtualized `Files` inspector drawer.
#[derive(Debug, Clone)]
pub enum FileTreeNode {
    Folder {
        path: String,
        name: String,
        depth: usize,
        image_count: usize,
        parent: Option<usize>,
    },
    File {
        entry_index: usize,
        name: String,
        depth: usize,
        parent: Option<usize>,
    },
}

/// UI-facing view state rendered by the non-occluding chrome.
pub struct UiState {
    pub active_path: Option<PathBuf>,
    pub source_label: Option<String>,
    pub active_full_label: Option<String>,
    pub display_name: Option<String>,
    pub source_kind: &'static str,
    pub archive_format: Option<&'static str>,
    pub entries: Vec<EntrySummary>,
    pub entry_search_paths: Vec<String>,
    pub file_tree: Vec<FileTreeNode>,
    pub file_tree_dirty: bool,
    pub visible_rows: Vec<usize>,
    pub visible_rows_dirty: bool,
    pub cached_filter: String,
    pub expanded_folders: HashSet<String>,
    pub file_filter: String,
    pub entry_index: usize,
    pub entry_count: usize,
    pub image_dimensions: Option<(u32, u32)>,
    pub file_size: Option<u64>,
    pub format_name: Option<&'static str>,
    pub fullscreen: bool,
    pub files_sidebar_open: bool,
    pub files_sidebar_width: f32,
    pub info_panel_open: bool,
    pub info_panel_width: f32,
    pub zoom_mode: ZoomMode,
    pub zoom_percent: f32,
    pub smooth_scaling: bool,
    pub viewport_surface_size: [u32; 2],
    pub viewport_pan_offset: [f32; 2],
    pub edit_dirty: bool,
    pub can_edit_undo: bool,
    pub can_edit_redo: bool,
    pub can_save_in_place: bool,
    pub crop: Option<CropUiState>,
    pub censor: Option<CensorUiState>,
    pub color_adjust: Option<ColorAdjustUiState>,
    pub qr_reader: Option<QrReaderUiState>,
    pub save_panel: Option<SavePanelState>,
    pub opening_label: Option<String>,
    pub loading: bool,
    pub error_title: Option<String>,
    pub error_message: Option<String>,
    pub anim_frame_index: usize,
    pub anim_frame_count: usize,
    pub anim_playing: bool,
    pub anim_is_multi_page: bool,
    pub anim_seeking: bool,
    pub anim_seek_progress: Option<f32>,
    pub video: Option<VideoUiState>,
    pub video_gate: Option<VideoGateState>,
    pub image_metadata: ImageMetadata,
    pub fs_metadata: Option<FileSystemMeta>,
    pub expanded_metadata_keys: HashSet<String>,
    pub can_delete_entry: bool,
    pub can_rename_entry: bool,
    pub can_resort: bool,
    pub sort_order: FolderSortOrder,
    pub match_explorer_sort: bool,
    pub sort_matched_explorer: bool,
    pub undo_delete_name: Option<String>,
    pub file_op_label: Option<&'static str>,
    pub toast: Option<Toast>,
    pub context_menu_pos: Option<Pos2>,
    pub password_prompt: Option<PasswordPromptState>,
    pub delete_confirm: Option<DeleteConfirmState>,
    pub rename_prompt: Option<RenameState>,
    pub resize_modal: Option<ResizeModalState>,
    pub unsaved_modal: Option<UnsavedModalState>,
    pub wallpaper_modal: Option<WallpaperModalState>,
    pub print_modal: Option<PrintModalState>,
    pub windows_integration: Option<WindowsIntegrationState>,
    pub settings_modal: Option<SettingsModalState>,
    pub keybindings: KeyMap,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            active_path: None,
            source_label: None,
            active_full_label: None,
            display_name: None,
            source_kind: "Folder",
            archive_format: None,
            entries: Vec::new(),
            entry_search_paths: Vec::new(),
            file_tree: Vec::new(),
            file_tree_dirty: false,
            visible_rows: Vec::new(),
            visible_rows_dirty: false,
            cached_filter: String::new(),
            expanded_folders: HashSet::new(),
            file_filter: String::new(),
            entry_index: 0,
            entry_count: 0,
            image_dimensions: None,
            file_size: None,
            format_name: None,
            fullscreen: false,
            files_sidebar_open: false,
            files_sidebar_width: FILES_SIDEBAR_DEFAULT_WIDTH,
            info_panel_open: false,
            info_panel_width: INFO_PANEL_DEFAULT_WIDTH,
            zoom_mode: ZoomMode::ShrinkToFit,
            zoom_percent: 100.0,
            smooth_scaling: true,
            viewport_surface_size: [0, 0],
            viewport_pan_offset: [0.0, 0.0],
            edit_dirty: false,
            can_edit_undo: false,
            can_edit_redo: false,
            can_save_in_place: false,
            crop: None,
            censor: None,
            color_adjust: None,
            qr_reader: None,
            save_panel: None,
            opening_label: None,
            loading: false,
            error_title: None,
            error_message: None,
            anim_frame_index: 0,
            anim_frame_count: 0,
            anim_playing: false,
            anim_is_multi_page: false,
            anim_seeking: false,
            anim_seek_progress: None,
            video: None,
            video_gate: None,
            image_metadata: ImageMetadata::default(),
            fs_metadata: None,
            expanded_metadata_keys: HashSet::new(),
            can_delete_entry: false,
            can_rename_entry: false,
            can_resort: false,
            sort_order: FolderSortOrder::default(),
            match_explorer_sort: true,
            sort_matched_explorer: false,
            undo_delete_name: None,
            file_op_label: None,
            toast: None,
            context_menu_pos: None,
            password_prompt: None,
            delete_confirm: None,
            rename_prompt: None,
            resize_modal: None,
            unsaved_modal: None,
            wallpaper_modal: None,
            print_modal: None,
            windows_integration: None,
            settings_modal: None,
            keybindings: KeyMap::default(),
        }
    }
}

impl UiState {
    /// Returns true when a video entry (playing or gated by size) is selected.
    pub fn is_video(&self) -> bool {
        self.video.is_some() || self.video_gate.is_some()
    }

    /// Returns true when a modal overlay is currently open.
    pub fn has_modal(&self) -> bool {
        self.save_panel.is_some()
            || self.password_prompt.is_some()
            || self.delete_confirm.is_some()
            || self.rename_prompt.is_some()
            || self.resize_modal.is_some()
            || self.unsaved_modal.is_some()
            || self.wallpaper_modal.is_some()
            || self.print_modal.is_some()
            || self.windows_integration.is_some()
            || self.settings_modal.is_some()
    }

    /// Returns true while the Preferences shortcut recorder is actively waiting for a keystroke.
    pub fn is_capturing_shortcut(&self) -> bool {
        self.settings_modal
            .as_ref()
            .is_some_and(|m| m.capturing.is_some())
    }

    /// Returns the primary display shortcut string for `action` (empty if unbound).
    pub fn shortcut_label(&self, action: ShortcutAction) -> String {
        self.keybindings.primary_label(action)
    }

    /// Formats a tooltip `base` with the active primary shortcut in parentheses when bound.
    pub fn shortcut_tip(&self, base: &str, action: ShortcutAction) -> String {
        let key = self.shortcut_label(action);
        if key.is_empty() {
            base.to_owned()
        } else {
            format!("{base} ({key})")
        }
    }

    /// Replaces the entry list and invalidates the lazy `Files` drawer tree cache.
    pub fn set_entries(&mut self, entries: Vec<EntrySummary>) {
        self.entry_search_paths = entries
            .iter()
            .map(|e| e.display_path.to_ascii_lowercase())
            .collect();
        self.entries = entries;
        self.file_tree.clear();
        self.file_tree_dirty = true;
        self.visible_rows.clear();
        self.visible_rows_dirty = true;
        self.file_filter.clear();
        self.cached_filter.clear();
        self.expanded_folders.clear();
    }

    /// Updates entries in-place while keeping the user's active filter and expanded folders.
    pub fn update_entries_preserving_filter(&mut self, entries: Vec<EntrySummary>) {
        self.entry_search_paths = entries
            .iter()
            .map(|e| e.display_path.to_ascii_lowercase())
            .collect();
        self.entries = entries;
        self.file_tree.clear();
        self.file_tree_dirty = true;
        self.visible_rows.clear();
        self.visible_rows_dirty = true;
    }

    pub(super) fn ensure_file_tree_ready(&mut self) {
        if !self.file_tree_dirty {
            return;
        }
        self.file_tree = super::files_sidebar::build_file_tree(&self.entries);
        self.file_tree_dirty = false;
        self.visible_rows_dirty = true;

        let mut folder_paths = self.file_tree.iter().filter_map(|node| match node {
            FileTreeNode::Folder { path, .. } => Some(path.as_str()),
            FileTreeNode::File { .. } => None,
        });
        if let Some(first_folder) = folder_paths.next()
            && folder_paths.next().is_none()
        {
            self.expanded_folders.insert(first_folder.to_owned());
        }
    }

    pub(super) fn ensure_visible_rows(&mut self) {
        self.ensure_file_tree_ready();
        if self.file_filter != self.cached_filter {
            self.cached_filter = self.file_filter.clone();
            self.visible_rows_dirty = true;
        }
        if self.visible_rows_dirty {
            let needle = self.cached_filter.trim().to_ascii_lowercase();
            self.visible_rows = super::files_sidebar::compute_visible_tree_rows(
                &self.file_tree,
                &self.entry_search_paths,
                &self.expanded_folders,
                &needle,
            );
            self.visible_rows_dirty = false;
        }
    }

    /// Clears all source entries and the precomputed `Files` tree.
    pub fn clear_entries(&mut self) {
        self.entries.clear();
        self.entry_search_paths.clear();
        self.file_tree.clear();
        self.file_tree_dirty = false;
        self.visible_rows.clear();
        self.visible_rows_dirty = false;
        self.expanded_folders.clear();
        self.file_filter.clear();
        self.cached_filter.clear();
    }

    /// Expands all parent folder nodes leading to `entry_index` so it stays visible in the tree.
    pub fn expand_ancestors_of(&mut self, entry_index: usize) {
        let Some(entry) = self.entries.get(entry_index) else {
            return;
        };
        let mut prefix = String::new();
        let parts: Vec<&str> = entry
            .display_path
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        if parts.len() <= 1 {
            return;
        }
        for folder in &parts[..parts.len() - 1] {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(folder);
            if self.expanded_folders.insert(prefix.clone()) {
                self.visible_rows_dirty = true;
            }
        }
    }

    /// Displays a transient toast notification for `duration`.
    pub fn show_toast(&mut self, message: impl Into<String>, duration: Duration) {
        self.toast = Some(Toast {
            message: message.into(),
            expires_at: Instant::now() + duration,
        });
    }

    /// Clears an expired toast and returns the remaining lifetime if one is active.
    pub fn prune_toast(&mut self, now: Instant) -> Option<Duration> {
        if let Some(toast) = &self.toast {
            if now >= toast.expires_at {
                self.toast = None;
                None
            } else {
                Some(toast.expires_at.saturating_duration_since(now))
            }
        } else {
            None
        }
    }

    pub(super) fn active_file_name(&self) -> Option<&str> {
        self.display_name.as_deref().or_else(|| {
            self.active_path
                .as_deref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
        })
    }

    pub(super) fn copyable_location(&self) -> Option<String> {
        if self.archive_format.is_some() {
            self.active_full_label
                .clone()
                .or_else(|| self.source_label.clone())
        } else {
            self.active_path
                .as_ref()
                .map(|p| p.display().to_string())
                .or_else(|| self.active_full_label.clone())
                .or_else(|| self.source_label.clone())
        }
    }
}

/// Output collected from a single UI layout pass.
pub struct UiFrameOutput {
    /// Unobstructed logical-point rectangle reserved for the custom `wgpu` viewport.
    pub central_rect: egui::Rect,
    /// Actions triggered by toolbar, drawer, or canvas interactions.
    pub actions: Vec<UiAction>,
    /// True when the user double-clicked directly on the image viewport.
    pub canvas_double_clicked: bool,
    /// Logical drag delta while dragging the primary button inside the image viewport.
    pub canvas_drag_delta: Vec2,
}
