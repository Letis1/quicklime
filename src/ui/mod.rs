pub mod icons;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin, Pos2,
    Rect, Sense, Stroke, TextStyle, Vec2,
};

use self::icons::{Icon, draw_icon, icon_button, pill_toggle_button};
use crate::codec::ImageMetadata;
use crate::ops::{
    CensorMode, CropAspectPreset, CropHandle, CropRect, MAX_EDIT_DIMENSION, ResizeFilter,
    apply_crop_drag, filename_stem_char_len, fit_crop_to_aspect, validate_rename_filename,
};
use crate::platform::{FileSystemMeta, WallpaperStyle, WindowsIntegrationStatus};
use crate::render::viewport::ImageScreenMapping;
use crate::render::{CROP_VIEWPORT_PADDING_LOGICAL, ZoomMode, compute_image_screen_mapping};
use crate::settings::{
    FILES_SIDEBAR_DEFAULT_WIDTH, FILES_SIDEBAR_MAX_WIDTH, FILES_SIDEBAR_MIN_WIDTH,
    INFO_PANEL_DEFAULT_WIDTH, INFO_PANEL_MAX_WIDTH, INFO_PANEL_MIN_WIDTH,
};
use crate::source::{
    EntryId, EntryRevision, EntrySummary, FolderSortOrder, SortDirection, SortKey,
    is_supported_image_extension,
};

// Layered darkroom surface & text palette.
const CHROME_BG: Color32 = Color32::from_rgb(26, 28, 33);
const WELL_BG: Color32 = Color32::from_rgb(18, 20, 24);
const ELEVATED_BG: Color32 = Color32::from_rgb(35, 38, 46);
const ELEVATED_HOVER_BG: Color32 = Color32::from_rgb(45, 49, 59);
const ACTIVE_PILL_BG: Color32 = Color32::from_rgb(50, 55, 67);
const POPUP_BG: Color32 = Color32::from_rgb(30, 33, 40);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(42, 46, 56);
const BORDER_STRONG: Color32 = Color32::from_rgb(64, 70, 84);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(232, 236, 244);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(154, 162, 178);
const TEXT_MUTED: Color32 = Color32::from_rgb(104, 111, 126);
const ACCENT: Color32 = Color32::from_rgb(120, 172, 232);
const MENU_WIDTH: f32 = 240.0;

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
    ToggleMonochrome,
    SetWallpaper(WallpaperStyle),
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
    UnsavedSave,
    UnsavedSaveAs,
    UnsavedDiscard,
    UnsavedCancel,
}

/// Ephemeral notification displayed inside the canvas without blocking input.
#[derive(Debug, Clone)]
pub struct Toast {
    pub message: String,
    pub expires_at: Instant,
    pub show_undo: bool,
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
    pub monochrome: bool,
    pub viewport_surface_size: [u32; 2],
    pub viewport_pan_offset: [f32; 2],
    pub edit_dirty: bool,
    pub can_edit_undo: bool,
    pub can_edit_redo: bool,
    pub can_save_in_place: bool,
    pub crop: Option<CropUiState>,
    pub censor: Option<CensorUiState>,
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
    pub windows_integration: Option<WindowsIntegrationState>,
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
            monochrome: false,
            viewport_surface_size: [0, 0],
            viewport_pan_offset: [0.0, 0.0],
            edit_dirty: false,
            can_edit_undo: false,
            can_edit_redo: false,
            can_save_in_place: false,
            crop: None,
            censor: None,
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
            windows_integration: None,
        }
    }
}

impl UiState {
    /// Returns true when a modal overlay is currently open.
    pub fn has_modal(&self) -> bool {
        self.password_prompt.is_some()
            || self.delete_confirm.is_some()
            || self.rename_prompt.is_some()
            || self.resize_modal.is_some()
            || self.unsaved_modal.is_some()
            || self.windows_integration.is_some()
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

    fn ensure_file_tree_ready(&mut self) {
        if !self.file_tree_dirty {
            return;
        }
        self.file_tree = build_file_tree(&self.entries);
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

    fn ensure_visible_rows(&mut self) {
        self.ensure_file_tree_ready();
        if self.file_filter != self.cached_filter {
            self.cached_filter = self.file_filter.clone();
            self.visible_rows_dirty = true;
        }
        if self.visible_rows_dirty {
            let needle = self.cached_filter.trim().to_ascii_lowercase();
            self.visible_rows = compute_visible_tree_rows(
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
            show_undo: false,
        });
    }

    /// Displays a transient toast notification with an inline clickable Undo button.
    pub fn show_undo_toast(&mut self, message: impl Into<String>, duration: Duration) {
        self.toast = Some(Toast {
            message: message.into(),
            expires_at: Instant::now() + duration,
            show_undo: true,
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

    fn active_file_name(&self) -> Option<&str> {
        self.display_name.as_deref().or_else(|| {
            self.active_path
                .as_deref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
        })
    }

    fn copyable_location(&self) -> Option<String> {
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

/// Preloaded secondary system fonts (`seguisym`, `consola`, CJK) fetched off the startup path.
pub struct LoadedFallbackFonts {
    symbols: Option<Vec<u8>>,
    monospace: Option<Vec<u8>>,
    cjk: Option<Vec<u8>>,
}

static PRIMARY_FONT_DATA: OnceLock<Option<Arc<FontData>>> = OnceLock::new();

/// Configures Quicklime's dark, low-glare desktop theme and all fonts synchronously.
#[cfg_attr(not(test), allow(dead_code))]
pub fn apply_theme(ctx: &egui::Context) {
    apply_visual_theme(ctx);
    configure_fonts(ctx);
}

/// Applies the visual theme and only the primary UI font so startup skips ~17 MB of fallback I/O.
pub fn apply_theme_fast(ctx: &egui::Context) {
    apply_visual_theme(ctx);
    configure_primary_fonts(ctx);
}

fn apply_visual_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = CHROME_BG;
    visuals.window_fill = POPUP_BG;
    visuals.extreme_bg_color = WELL_BG;
    visuals.faint_bg_color = ELEVATED_BG;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.window_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, 140),
    };
    visuals.window_shadow = visuals.popup_shadow;

    visuals.widgets.noninteractive.bg_fill = CHROME_BG;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SECONDARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = ELEVATED_BG;
    visuals.widgets.inactive.weak_bg_fill = ELEVATED_BG;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = ELEVATED_HOVER_BG;
    visuals.widgets.hovered.weak_bg_fill = ELEVATED_HOVER_BG;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = ACTIVE_PILL_BG;
    visuals.widgets.active.weak_bg_fill = ACTIVE_PILL_BG;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(120, 172, 232, 36);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);

    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.visuals = visuals;
        style.spacing.item_spacing = Vec2::new(6.0, 4.0);
        style.spacing.button_padding = Vec2::new(10.0, 5.0);
        style.spacing.menu_margin = Margin::same(6);
        style
            .text_styles
            .insert(TextStyle::Body, FontId::new(13.0, FontFamily::Proportional));
        style.text_styles.insert(
            TextStyle::Button,
            FontId::new(12.5, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Small,
            FontId::new(11.5, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Heading,
            FontId::new(20.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Monospace,
            FontId::new(12.0, FontFamily::Monospace),
        );
    });
}

/// Reads fallback symbol, monospace, and CJK fonts from disk (safe to run off the UI thread).
pub fn load_fallback_fonts() -> LoadedFallbackFonts {
    let (_, sym_candidates, mono_candidates, cjk_candidates) = system_font_candidates();
    LoadedFallbackFonts {
        symbols: read_first_font(&sym_candidates),
        monospace: read_first_font(&mono_candidates),
        cjk: read_first_font(&cjk_candidates),
    }
}

/// Installs preloaded fallback fonts alongside the cached primary UI font on `ctx`.
pub fn install_fallback_fonts(ctx: &egui::Context, loaded: LoadedFallbackFonts) {
    let mut fonts = FontDefinitions::empty();

    let prop_data = cached_primary_font();
    let prop_key = prop_data.map(|data| {
        fonts.font_data.insert("ui_proportional".to_owned(), data);
        "ui_proportional".to_owned()
    });
    let sym_key = insert_font_bytes(&mut fonts, "ui_symbols", loaded.symbols);
    let mono_key = insert_font_bytes(&mut fonts, "ui_monospace", loaded.monospace);
    let cjk_key = insert_font_bytes(&mut fonts, "ui_cjk", loaded.cjk);

    let prop_list = fonts.families.entry(FontFamily::Proportional).or_default();
    if let Some(key) = &prop_key {
        prop_list.push(key.clone());
    } else if let Some(key) = &mono_key {
        prop_list.push(key.clone());
    }
    if let Some(key) = &sym_key {
        prop_list.push(key.clone());
    }
    if let Some(key) = &cjk_key {
        prop_list.push(key.clone());
    }

    let mono_list = fonts.families.entry(FontFamily::Monospace).or_default();
    if let Some(key) = &mono_key {
        mono_list.push(key.clone());
    } else if let Some(key) = &prop_key {
        mono_list.push(key.clone());
    }
    if let Some(key) = &sym_key {
        mono_list.push(key.clone());
    }
    if let Some(key) = &cjk_key {
        mono_list.push(key.clone());
    }

    if fonts.font_data.is_empty() {
        eprintln!("warning: no system UI fonts found");
        return;
    }

    ctx.set_fonts(fonts);
}

fn configure_primary_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::empty();
    let Some(prop_data) = cached_primary_font() else {
        eprintln!("warning: no primary UI font found");
        return;
    };
    fonts
        .font_data
        .insert("ui_proportional".to_owned(), prop_data);
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .push("ui_proportional".to_owned());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .push("ui_proportional".to_owned());
    ctx.set_fonts(fonts);
}

/// Loads native operating-system UI, symbol, monospace, and CJK fallback fonts into `ctx`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn configure_fonts(ctx: &egui::Context) {
    let loaded = load_fallback_fonts();
    install_fallback_fonts(ctx, loaded);
}

fn cached_primary_font() -> Option<Arc<FontData>> {
    PRIMARY_FONT_DATA
        .get_or_init(|| {
            let (prop_candidates, _, _, _) = system_font_candidates();
            read_first_font(&prop_candidates).map(|bytes| Arc::new(FontData::from_owned(bytes)))
        })
        .clone()
}

fn insert_font_bytes(
    fonts: &mut FontDefinitions,
    key: &str,
    bytes: Option<Vec<u8>>,
) -> Option<String> {
    let data = bytes?;
    fonts
        .font_data
        .insert(key.to_owned(), Arc::new(FontData::from_owned(data)));
    Some(key.to_owned())
}

fn read_first_font(candidates: &[PathBuf]) -> Option<Vec<u8>> {
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            return Some(bytes);
        }
    }
    None
}

fn system_font_candidates() -> (Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>) {
    if cfg!(target_os = "windows") {
        let fonts_dir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join("Fonts");
        (
            vec![fonts_dir.join("segoeui.ttf"), fonts_dir.join("arial.ttf")],
            vec![fonts_dir.join("seguisym.ttf")],
            vec![
                fonts_dir.join("consola.ttf"),
                fonts_dir.join("lucon.ttf"),
                fonts_dir.join("cour.ttf"),
            ],
            vec![
                fonts_dir.join("YuGothR.ttc"),
                fonts_dir.join("meiryo.ttc"),
                fonts_dir.join("msgothic.ttc"),
                fonts_dir.join("msyh.ttc"),
                fonts_dir.join("malgun.ttf"),
            ],
        )
    } else {
        (
            vec![
                PathBuf::from("/System/Library/Fonts/SFNS.ttf"),
                PathBuf::from("/System/Library/Fonts/Helvetica.ttc"),
                PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"),
                PathBuf::from("/usr/share/fonts/TTF/DejaVuSans.ttf"),
            ],
            vec![],
            vec![
                PathBuf::from("/System/Library/Fonts/Menlo.ttc"),
                PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"),
                PathBuf::from("/usr/share/fonts/TTF/DejaVuSansMono.ttf"),
            ],
            vec![
                PathBuf::from("/System/Library/Fonts/Hiragino Sans GB.ttc"),
                PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"),
                PathBuf::from("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc"),
            ],
        )
    }
}

/// Builds the non-occluding chrome and returns the unobstructed central viewport rect.
pub fn build_ui(ui: &mut egui::Ui, state: &mut UiState) -> UiFrameOutput {
    let mut actions = Vec::new();
    let has_modal = state.has_modal();

    if !state.fullscreen {
        build_top_bar(ui, state, &mut actions, has_modal);
        build_bottom_bar(ui, state, &mut actions, has_modal);
        if state.crop.is_some() {
            build_crop_bar(ui, state, &mut actions, has_modal);
        } else if state.censor.is_some() {
            build_censor_bar(ui, state, &mut actions, has_modal);
        }

        if state.files_sidebar_open {
            let sidebar_frame = Frame::NONE
                .fill(CHROME_BG)
                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                .inner_margin(Margin::same(10));

            let panel_resp = egui::Panel::left("files_sidebar")
                .resizable(true)
                .default_size(
                    state
                        .files_sidebar_width
                        .clamp(FILES_SIDEBAR_MIN_WIDTH, FILES_SIDEBAR_MAX_WIDTH),
                )
                .size_range(FILES_SIDEBAR_MIN_WIDTH..=FILES_SIDEBAR_MAX_WIDTH)
                .frame(sidebar_frame)
                .show(ui, |ui| {
                    if has_modal {
                        ui.disable();
                    }
                    build_files_sidebar(ui, state, &mut actions);
                });
            let measured = panel_resp.response.rect.width();
            if measured.is_finite() && measured > 0.0 {
                state.files_sidebar_width =
                    measured.clamp(FILES_SIDEBAR_MIN_WIDTH, FILES_SIDEBAR_MAX_WIDTH);
            }
        }

        if state.info_panel_open {
            let info_frame = Frame::NONE
                .fill(CHROME_BG)
                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                .inner_margin(Margin::same(10));

            let panel_resp = egui::Panel::right("info_panel")
                .resizable(true)
                .default_size(
                    state
                        .info_panel_width
                        .clamp(INFO_PANEL_MIN_WIDTH, INFO_PANEL_MAX_WIDTH),
                )
                .size_range(INFO_PANEL_MIN_WIDTH..=INFO_PANEL_MAX_WIDTH)
                .frame(info_frame)
                .show(ui, |ui| {
                    if has_modal {
                        ui.disable();
                    }
                    build_info_panel(ui, state, &mut actions);
                });
            let measured = panel_resp.response.rect.width();
            if measured.is_finite() && measured > 0.0 {
                state.info_panel_width = measured.clamp(INFO_PANEL_MIN_WIDTH, INFO_PANEL_MAX_WIDTH);
            }
        }
    } else if state.crop.is_some() {
        build_crop_bar(ui, state, &mut actions, has_modal);
    } else if state.censor.is_some() {
        build_censor_bar(ui, state, &mut actions, has_modal);
    }

    let mut canvas_double_clicked = false;
    let mut canvas_drag_delta = Vec2::ZERO;
    let central_rect = egui::CentralPanel::default()
        .frame(Frame::NONE)
        .show(ui, |ui| {
            let rect = ui.max_rect();
            let response = ui.interact(
                rect,
                ui.scope_id().with("viewport_surface"),
                Sense::click_and_drag(),
            );
            let menu_open = state.context_menu_pos.is_some() || egui::Popup::is_any_open(ui.ctx());
            let box_tool_active = state.crop.is_some() || state.censor.is_some();
            if !has_modal {
                if response.secondary_clicked() {
                    state.context_menu_pos = ui
                        .ctx()
                        .pointer_latest_pos()
                        .or_else(|| response.interact_pointer_pos());
                } else if !menu_open && !box_tool_active {
                    if response.double_clicked() {
                        canvas_double_clicked = true;
                    }
                    let alt_down = ui.input(|i| i.modifiers.alt);
                    if state.image_dimensions.is_some()
                        && alt_down
                        && response.drag_started_by(egui::PointerButton::Primary)
                    {
                        actions.push(UiAction::StartDragOut);
                    } else if response.dragged_by(egui::PointerButton::Primary) && !alt_down {
                        canvas_drag_delta = response.drag_delta();
                    }
                }
            }

            if box_tool_active && !has_modal && !menu_open {
                let middle_drag = response.dragged_by(egui::PointerButton::Middle);
                let space_drag = ui.input(|i| i.key_down(egui::Key::Space))
                    && response.dragged_by(egui::PointerButton::Primary);
                if middle_drag || space_drag {
                    canvas_drag_delta = response.drag_delta();
                }
            }

            if state.active_path.is_none()
                && state.source_label.is_none()
                && state.entry_count == 0
                && !state.loading
                && state.error_message.is_none()
            {
                build_empty_state(ui, rect, &mut actions);
            } else if let Some(err) = &state.error_message {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space((rect.height() * 0.40).max(0.0));
                        ui.set_max_width(480.0);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(
                                    state
                                        .error_title
                                        .as_deref()
                                        .unwrap_or("Unable to decode image"),
                                )
                                .color(Color32::from_rgb(235, 118, 118))
                                .strong(),
                            )
                            .wrap(),
                        );
                        ui.add_space(6.0);
                        ui.add(
                            egui::Label::new(egui::RichText::new(err).color(TEXT_SECONDARY)).wrap(),
                        );
                    });
                });
            } else if let Some(opening) = &state.opening_label {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space((rect.height() * 0.45).max(0.0));
                        ui.label(egui::RichText::new(opening).color(TEXT_SECONDARY));
                    });
                });
            } else if state.loading && state.image_dimensions.is_none() {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space((rect.height() * 0.45).max(0.0));
                        ui.label(egui::RichText::new("Decoding...").color(TEXT_SECONDARY));
                    });
                });
            } else if state.source_label.is_some()
                && state.entry_count == 0
                && !state.loading
                && state.error_message.is_none()
                && state.opening_label.is_none()
            {
                build_empty_folder_state(ui, rect, state, &mut actions);
            }

            if state.crop.is_some() {
                build_crop_overlay(ui, rect, &response, has_modal, state, &mut actions);
            } else if state.censor.is_some() {
                build_censor_overlay(ui, rect, &response, has_modal, state, &mut actions);
            }

            build_toast(ui, rect, state, &mut actions);
            build_anim_seek_indicator(ui, rect, state);
            rect
        })
        .inner;

    build_context_menu_overlay(ui, state, &mut actions);
    build_password_modal(ui, state, &mut actions);
    build_delete_confirm_modal(ui, state, &mut actions);
    build_rename_modal(ui, state, &mut actions);
    build_resize_modal(ui, state, &mut actions);
    build_unsaved_modal(ui, state, &mut actions);
    build_windows_integration_modal(ui, state, &mut actions);

    UiFrameOutput {
        central_rect,
        actions,
        canvas_double_clicked,
        canvas_drag_delta,
    }
}

fn build_top_bar(
    ui: &mut egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
    has_modal: bool,
) {
    let toolbar_frame = Frame::NONE
        .fill(CHROME_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .inner_margin(Margin::symmetric(10, 0));

    egui::Panel::top("top_toolbar")
        .exact_size(40.0)
        .frame(toolbar_frame)
        .show(ui, |ui| {
            if has_modal {
                ui.disable();
            }

            let bar_rect = ui.max_rect();
            let wide_labels = bar_rect.width() >= 760.0;
            let btn_h = 28.0;
            let icon_btn = Vec2::splat(btn_h);

            let has_image_top = state.image_dimensions.is_some();

            // Left zone: Files drawer + Open + Save (when dirty)
            let left_content_rect = ui
                .scope_builder(egui::UiBuilder::new().max_rect(bar_rect), |ui| {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if pill_toggle_button(
                            ui,
                            Icon::SidebarLeft,
                            wide_labels.then_some("Files"),
                            btn_h,
                            state.files_sidebar_open,
                            true,
                            "Files & archive tree (B)",
                        )
                        .clicked()
                        {
                            actions.push(UiAction::ToggleFilesSidebar);
                        }

                        if pill_toggle_button(
                            ui,
                            Icon::FolderOpen,
                            wide_labels.then_some("Open"),
                            btn_h,
                            false,
                            true,
                            "Open image, archive, or folder (Ctrl+O)",
                        )
                        .clicked()
                        {
                            actions.push(UiAction::OpenFileDialog);
                        }

                        if state.edit_dirty {
                            let save_tip = if state.can_save_in_place {
                                "Save edited image (Ctrl+S)"
                            } else {
                                "Save edited image as... (Ctrl+Shift+S)"
                            };
                            if pill_toggle_button(
                                ui,
                                Icon::Save,
                                wide_labels.then_some("Save"),
                                btn_h,
                                false,
                                has_image_top,
                                save_tip,
                            )
                            .clicked()
                            {
                                actions.push(UiAction::SaveImage);
                            }
                        }
                    })
                    .response
                    .rect
                })
                .inner;
            let left_end_x = left_content_rect.max.x;

            // Right zone: Crop + Info + Fullscreen + Options (⋯)
            let right_bounds = Rect::from_min_max(
                Pos2::new((left_end_x + 8.0).min(bar_rect.max.x), bar_rect.min.y),
                bar_rect.max,
            );
            let right_content_rect = ui
                .scope_builder(egui::UiBuilder::new().max_rect(right_bounds), |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;

                        let more_resp = icon_button(
                            ui,
                            Icon::MoreHorizontal,
                            icon_btn,
                            false,
                            true,
                            "Actions & options",
                        );
                        if more_resp.clicked() {
                            state.context_menu_pos = None;
                        }
                        if !has_modal {
                            egui::Popup::menu(&more_resp)
                                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                                .show(|ui| {
                                    ui.set_width(MENU_WIDTH);
                                    ui.set_max_width(MENU_WIDTH);
                                    build_more_popover(ui, state, actions);
                                });
                        }

                        if icon_button(
                            ui,
                            if state.fullscreen {
                                Icon::ExitFullscreen
                            } else {
                                Icon::Fullscreen
                            },
                            icon_btn,
                            false,
                            true,
                            "Toggle fullscreen (F / F11)",
                        )
                        .clicked()
                        {
                            actions.push(UiAction::ToggleFullscreen);
                        }

                        if pill_toggle_button(
                            ui,
                            Icon::Info,
                            wide_labels.then_some("Info"),
                            btn_h,
                            state.info_panel_open,
                            true,
                            "Image info (I)",
                        )
                        .clicked()
                        {
                            actions.push(UiAction::ToggleInfoPanel);
                        }

                        if pill_toggle_button(
                            ui,
                            Icon::Crop,
                            wide_labels.then_some("Crop"),
                            btn_h,
                            state.crop.is_some(),
                            has_image_top,
                            "Crop image (X)",
                        )
                        .clicked()
                        {
                            actions.push(UiAction::ToggleCropMode);
                        }

                        if pill_toggle_button(
                            ui,
                            Icon::Censor,
                            wide_labels.then_some("Censor"),
                            btn_h,
                            state.censor.is_some(),
                            has_image_top,
                            "Blur or pixelate region (C)",
                        )
                        .clicked()
                        {
                            actions.push(UiAction::ToggleCensorMode);
                        }
                    })
                    .response
                    .rect
                })
                .inner;
            let right_start_x = right_content_rect.min.x;

            // Center zone: <  [Draggable File Pill]  >
            let has_file_identity = state.entry_count > 0
                || state.display_name.is_some()
                || state.active_path.is_some();
            if has_file_identity {
                let avail_min_x = left_end_x + 12.0;
                let avail_max_x = right_start_x - 12.0;
                let center_avail = (avail_max_x - avail_min_x).max(0.0);
                let step_w = 26.0;
                let gap = 4.0;
                let min_pill_w = 110.0;
                if center_avail >= step_w * 2.0 + gap * 2.0 + min_pill_w {
                    let block_w = center_avail.min(520.0);
                    let ideal_x = bar_rect.center().x - block_w * 0.5;
                    let block_x =
                        ideal_x.clamp(avail_min_x, (avail_max_x - block_w).max(avail_min_x));
                    let center_rect = Rect::from_min_size(
                        Pos2::new(block_x, bar_rect.min.y),
                        Vec2::new(block_w, bar_rect.height()),
                    );
                    let pill_w = (block_w - step_w * 2.0 - gap * 2.0).max(min_pill_w);
                    let can_navigate = state.entry_count > 1;
                    let has_image = state.image_dimensions.is_some();

                    ui.scope_builder(egui::UiBuilder::new().max_rect(center_rect), |ui| {
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            if icon_button(
                                ui,
                                Icon::ChevronLeft,
                                Vec2::splat(step_w),
                                false,
                                can_navigate,
                                "Previous image (Left / Wheel Up)",
                            )
                            .clicked()
                            {
                                actions.push(UiAction::PrevImage);
                            }

                            build_file_pill(ui, state, actions, pill_w, has_image, has_modal);

                            if icon_button(
                                ui,
                                Icon::ChevronRight,
                                Vec2::splat(step_w),
                                false,
                                can_navigate,
                                "Next image (Right / Wheel Down)",
                            )
                            .clicked()
                            {
                                actions.push(UiAction::NextImage);
                            }
                        });
                    });
                }
            }
        });
}

fn build_file_pill(
    ui: &mut egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
    pill_w: f32,
    has_image: bool,
    has_modal: bool,
) {
    let pill_h = 26.0;
    let sense = if has_image {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(pill_w, pill_h), sense);

    if has_image && resp.hovered() {
        let cursor = if resp.is_pointer_button_down_on() {
            egui::CursorIcon::Grabbing
        } else {
            egui::CursorIcon::Grab
        };
        ui.ctx().set_cursor_icon(cursor);
    }
    if !has_modal && has_image && resp.drag_started_by(egui::PointerButton::Primary) {
        actions.push(UiAction::StartDragOut);
    }

    if ui.is_rect_visible(rect) {
        let (bg, border) = if has_image && resp.is_pointer_button_down_on() {
            (ACTIVE_PILL_BG, Stroke::new(1.0, BORDER_STRONG))
        } else if resp.hovered() {
            (ELEVATED_BG, Stroke::new(1.0, BORDER_STRONG))
        } else {
            (WELL_BG, Stroke::new(1.0, BORDER_SUBTLE))
        };

        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(6),
            bg,
            border,
            egui::StrokeKind::Inside,
        );

        let pad_x = 8.0;
        let mut left_x = rect.min.x + pad_x;
        let mut right_x = rect.max.x - pad_x;

        if has_image {
            let grip_side = 12.0;
            let grip_rect = Rect::from_center_size(
                Pos2::new(left_x + grip_side * 0.5, rect.center().y),
                Vec2::splat(grip_side),
            );
            draw_icon(
                ui,
                grip_rect,
                Icon::GripDots,
                if resp.hovered() {
                    TEXT_SECONDARY
                } else {
                    TEXT_MUTED
                },
            );
            left_x += grip_side + 5.0;
        }

        let small_font = FontId::new(11.5, FontFamily::Proportional);
        let body_font = FontId::new(12.5, FontFamily::Proportional);

        if state.entry_count > 0 {
            let idx_text = format!("{} / {}", state.entry_index + 1, state.entry_count);
            let idx_galley = painter.layout_no_wrap(idx_text, small_font.clone(), TEXT_SECONDARY);
            let idx_w = idx_galley.size().x;
            painter.galley(
                Pos2::new(right_x - idx_w, rect.center().y - idx_galley.size().y * 0.5),
                idx_galley,
                TEXT_SECONDARY,
            );
            right_x -= idx_w + 8.0;
        }

        if let Some(arch_fmt) = state.archive_format
            && right_x - left_x > 80.0
        {
            let tag_galley =
                painter.layout_no_wrap(arch_fmt.to_owned(), small_font, TEXT_SECONDARY);
            let tag_w = tag_galley.size().x + 10.0;
            let tag_rect = Rect::from_min_max(
                Pos2::new(right_x - tag_w, rect.center().y - 8.5),
                Pos2::new(right_x, rect.center().y + 8.5),
            );
            painter.rect(
                tag_rect,
                CornerRadius::same(4),
                ELEVATED_BG,
                Stroke::new(1.0, BORDER_SUBTLE),
                egui::StrokeKind::Inside,
            );
            painter.galley(
                Pos2::new(
                    tag_rect.min.x + 5.0,
                    tag_rect.center().y - tag_galley.size().y * 0.5,
                ),
                tag_galley,
                TEXT_SECONDARY,
            );
            right_x -= tag_w + 8.0;
        }

        let name = state.active_file_name().unwrap_or("Untitled");
        if state.edit_dirty && right_x - left_x > 20.0 {
            painter.circle_filled(Pos2::new(left_x + 3.0, rect.center().y), 3.0, ACCENT);
            left_x += 10.0;
        }
        let name_avail = (right_x - left_x).max(0.0);
        if name_avail > 8.0 {
            let truncated = middle_truncate_to_width(painter, name, &body_font, name_avail);
            let name_galley = painter.layout_no_wrap(truncated, body_font, TEXT_PRIMARY);
            let name_y = rect.center().y - name_galley.size().y * 0.5;
            painter.galley(Pos2::new(left_x, name_y), name_galley, TEXT_PRIMARY);
        }
    }

    let tip = {
        let name = state.active_file_name().unwrap_or("Image");
        let loc = state.copyable_location();
        match (loc, has_image) {
            (Some(path), true) => {
                format!("{name}\n{path}\n\nDrag to copy file to another app (or Alt+Drag image)")
            }
            (Some(path), false) => format!("{name}\n{path}"),
            (None, true) => {
                format!("{name}\n\nDrag to copy file to another app (or Alt+Drag image)")
            }
            (None, false) => name.to_owned(),
        }
    };
    let resp = resp.on_hover_text(tip);
    if !has_modal && resp.secondary_clicked() {
        state.context_menu_pos = ui
            .ctx()
            .pointer_latest_pos()
            .or_else(|| resp.interact_pointer_pos());
    }
}

fn build_bottom_bar(
    ui: &mut egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
    has_modal: bool,
) {
    let status_frame = Frame::NONE
        .fill(CHROME_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .inner_margin(Margin::symmetric(10, 0));

    egui::Panel::bottom("status_bar")
        .exact_size(32.0)
        .frame(status_frame)
        .show(ui, |ui| {
            if has_modal {
                ui.disable();
            }

            let bar_rect = ui.max_rect();
            let has_image = state.image_dimensions.is_some();
            let has_activity = state.file_op_label.is_some()
                || state.opening_label.is_some()
                || state.loading
                || state.error_message.is_some();
            let has_any_source = state.active_path.is_some()
                || state.source_label.is_some()
                || state.entry_count > 0
                || has_image;

            if !has_any_source && !has_activity {
                return;
            }

            // Right zone: unified Zoom + Smooth controls (only when an image is loaded).
            let right_start_x = if has_image {
                let right_content_rect = ui
                    .scope_builder(egui::UiBuilder::new().max_rect(bar_rect), |ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            build_smooth_pill(ui, state, actions);
                            build_zoom_stepper(ui, state, actions);
                            build_zoom_mode_segmented(ui, state, actions);
                        })
                        .response
                        .rect
                    })
                    .inner;
                right_content_rect.min.x
            } else {
                bar_rect.max.x
            };

            // Center zone: playback / page pill when frame_count > 1.
            let mut left_max_x = right_start_x - 10.0;
            if state.anim_frame_count > 1 {
                let btn_count = if state.anim_is_multi_page { 2.0 } else { 3.0 };
                let digits = state
                    .anim_frame_count
                    .max(state.anim_frame_index + 1)
                    .to_string()
                    .len();
                let counter_font = FontId::new(11.5, FontFamily::Proportional);
                let num_w = ui
                    .painter()
                    .layout_no_wrap("8".repeat(digits), counter_font.clone(), TEXT_SECONDARY)
                    .size()
                    .x;
                let slash_w = ui
                    .painter()
                    .layout_no_wrap("/".to_owned(), counter_font.clone(), TEXT_SECONDARY)
                    .size()
                    .x;
                let current_str = (state.anim_frame_index + 1).to_string();
                let total_str = state.anim_frame_count.to_string();
                let total_w = ui
                    .painter()
                    .layout_no_wrap(total_str.clone(), counter_font.clone(), TEXT_SECONDARY)
                    .size()
                    .x;
                let counter_w = (num_w + slash_w + total_w).ceil();
                let pill_w =
                    (btn_count * 20.0 + (btn_count - 1.0) * 2.0 + 6.0 + counter_w + 14.0).ceil();
                let ideal_x = bar_rect.center().x - pill_w * 0.5;
                let max_x = right_start_x - pill_w - 10.0;
                if max_x > bar_rect.min.x + 120.0 {
                    let pill_x = ideal_x.clamp(bar_rect.min.x + 120.0, max_x);
                    let pill_rect = Rect::from_center_size(
                        Pos2::new(pill_x + pill_w * 0.5, bar_rect.center().y),
                        Vec2::new(pill_w, 24.0),
                    );
                    let pill_stroke = if state.anim_seeking {
                        Stroke::new(1.0, ACCENT)
                    } else {
                        Stroke::new(1.0, BORDER_SUBTLE)
                    };
                    ui.painter().rect(
                        pill_rect,
                        CornerRadius::same(6),
                        WELL_BG,
                        pill_stroke,
                        egui::StrokeKind::Inside,
                    );
                    if state.anim_seeking {
                        let frac = state.anim_seek_progress.unwrap_or(0.0).clamp(0.0, 1.0);
                        let track_rect = Rect::from_min_max(
                            Pos2::new(pill_rect.min.x + 2.0, pill_rect.max.y - 2.5),
                            Pos2::new(pill_rect.max.x - 2.0, pill_rect.max.y - 0.5),
                        );
                        if frac > 0.0 {
                            let fill_rect = Rect::from_min_max(
                                track_rect.min,
                                Pos2::new(
                                    track_rect.min.x + track_rect.width() * frac,
                                    track_rect.max.y,
                                ),
                            );
                            ui.painter()
                                .rect_filled(fill_rect, CornerRadius::same(1), ACCENT);
                        }
                    }
                    let inner = pill_rect.shrink2(Vec2::new(6.0, 2.0));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let media_btn = Vec2::splat(20.0);
                            let prev_tip = if state.anim_is_multi_page {
                                "Previous page (,)"
                            } else {
                                "Previous frame (,)"
                            };
                            if icon_button(ui, Icon::StepBack, media_btn, false, true, prev_tip)
                                .clicked()
                            {
                                actions.push(UiAction::AnimStepPrev);
                            }
                            if !state.anim_is_multi_page {
                                let (play_icon, play_tip) = if state.anim_playing {
                                    (Icon::Pause, "Pause animation (P)")
                                } else {
                                    (Icon::Play, "Play animation (P)")
                                };
                                if icon_button(ui, play_icon, media_btn, false, true, play_tip)
                                    .clicked()
                                {
                                    actions.push(UiAction::AnimTogglePlay);
                                }
                            }
                            let next_tip = if state.anim_is_multi_page {
                                "Next page (.)"
                            } else {
                                "Next frame (.)"
                            };
                            if icon_button(ui, Icon::StepForward, media_btn, false, true, next_tip)
                                .clicked()
                            {
                                actions.push(UiAction::AnimStepNext);
                            }
                            ui.add_space(4.0);
                            let (counter_rect, _) =
                                ui.allocate_exact_size(Vec2::new(counter_w, 20.0), Sense::hover());
                            if ui.is_rect_visible(counter_rect) {
                                let painter = ui.painter();
                                let cur_color = if state.anim_seeking {
                                    ACCENT
                                } else {
                                    TEXT_SECONDARY
                                };
                                let cur_galley = painter.layout_no_wrap(
                                    current_str,
                                    counter_font.clone(),
                                    cur_color,
                                );
                                let slash_galley = painter.layout_no_wrap(
                                    "/".to_owned(),
                                    counter_font.clone(),
                                    TEXT_MUTED,
                                );
                                let tot_galley =
                                    painter.layout_no_wrap(total_str, counter_font, TEXT_SECONDARY);
                                let cur_x = counter_rect.min.x + num_w - cur_galley.size().x;
                                let slash_x = counter_rect.min.x + num_w;
                                let tot_x = counter_rect.min.x + num_w + slash_w;
                                painter.galley(
                                    Pos2::new(
                                        cur_x,
                                        counter_rect.center().y - cur_galley.size().y * 0.5,
                                    ),
                                    cur_galley,
                                    cur_color,
                                );
                                painter.galley(
                                    Pos2::new(
                                        slash_x,
                                        counter_rect.center().y - slash_galley.size().y * 0.5,
                                    ),
                                    slash_galley,
                                    TEXT_MUTED,
                                );
                                painter.galley(
                                    Pos2::new(
                                        tot_x,
                                        counter_rect.center().y - tot_galley.size().y * 0.5,
                                    ),
                                    tot_galley,
                                    TEXT_SECONDARY,
                                );
                            }
                        });
                    });
                    left_max_x = pill_rect.min.x - 10.0;
                }
            }

            // Left zone: clean technical metadata + transient activity badge (silent when idle).
            if left_max_x > bar_rect.min.x + 20.0 {
                let left_rect =
                    Rect::from_min_max(bar_rect.min, Pos2::new(left_max_x, bar_rect.max.y));
                ui.scope_builder(egui::UiBuilder::new().max_rect(left_rect), |ui| {
                    ui.set_clip_rect(left_rect);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        if let Some(op) = state.file_op_label {
                            status_chip(ui, op, ACCENT);
                        } else if let Some(opening) = &state.opening_label {
                            status_chip(ui, opening, TEXT_SECONDARY);
                        } else if state.loading {
                            status_chip(ui, "Loading...", TEXT_SECONDARY);
                        } else if state.anim_seeking {
                            status_chip(ui, "Seeking...", ACCENT);
                        } else if state.error_message.is_some() {
                            status_chip(ui, "Error", Color32::from_rgb(235, 118, 118));
                        }

                        let mut parts = Vec::new();
                        if let Some((w, h)) = state.image_dimensions {
                            parts.push(format!("{w} × {h}"));
                        }
                        if let Some(size) = state.file_size {
                            parts.push(format_file_size(size));
                        }
                        if let Some(fmt) = state.format_name {
                            parts.push(fmt.to_owned());
                        }
                        if !parts.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(parts.join("  ·  "))
                                        .small()
                                        .color(TEXT_SECONDARY),
                                )
                                .truncate()
                                .selectable(false),
                            );
                        }
                    });
                });
            }
        });
}

fn status_chip(ui: &mut egui::Ui, text: &str, color: Color32) {
    Frame::NONE
        .fill(WELL_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).small().color(color));
        });
}

fn build_zoom_mode_segmented(ui: &mut egui::Ui, state: &UiState, actions: &mut Vec<UiAction>) {
    let modes = [
        (
            ZoomMode::ShrinkToFit,
            "Shrink",
            "Shrink large images to fit window (0 / /)",
            UiAction::ZoomShrinkToFit,
        ),
        (
            ZoomMode::FitToWindow,
            "Fit",
            "Scale any image to fill window (Shift+0)",
            UiAction::ZoomFitWindow,
        ),
        (
            ZoomMode::ActualSize,
            "1:1",
            "Actual pixel size 100% (1 / *)",
            UiAction::ZoomActual,
        ),
    ];

    let font = FontId::new(11.5, FontFamily::Proportional);
    let mut seg_widths = [0.0f32; 3];
    for (i, (_, label, _, _)) in modes.iter().enumerate() {
        let text_w = ui
            .painter()
            .layout_no_wrap((*label).to_owned(), font.clone(), TEXT_PRIMARY)
            .size()
            .x;
        seg_widths[i] = (text_w + 14.0).ceil();
    }
    let total_w = seg_widths.iter().sum::<f32>() + 4.0;
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, 24.0), Sense::hover());

    if ui.is_rect_visible(track_rect) {
        ui.painter().rect(
            track_rect,
            CornerRadius::same(6),
            WELL_BG,
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
    }

    let mut cur_x = track_rect.min.x + 2.0;
    for (i, (mode, label, tip, action)) in modes.iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            Pos2::new(cur_x, track_rect.min.y + 2.0),
            Vec2::new(seg_widths[i], 20.0),
        );
        cur_x += seg_widths[i];

        let selected = state.zoom_mode == *mode;
        let resp = ui.interact(
            seg_rect,
            ui.scope_id().with(("zoom_seg", i)),
            Sense::click(),
        );
        if ui.is_rect_visible(seg_rect) {
            if selected {
                ui.painter()
                    .rect_filled(seg_rect, CornerRadius::same(4), ACTIVE_PILL_BG);
            } else if resp.hovered() {
                ui.painter()
                    .rect_filled(seg_rect, CornerRadius::same(4), ELEVATED_BG);
            }
            let text_color = if selected {
                Color32::WHITE
            } else if resp.hovered() {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            };
            let galley = ui
                .painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), text_color);
            ui.painter().galley(
                Pos2::new(
                    seg_rect.center().x - galley.size().x * 0.5,
                    seg_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                text_color,
            );
        }
        if resp.on_hover_text(*tip).clicked() {
            actions.push(action.clone());
        }
    }
}

fn build_zoom_stepper(ui: &mut egui::Ui, state: &UiState, actions: &mut Vec<UiAction>) {
    let pct_text = format!("{:.0}%", state.zoom_percent);
    let font = FontId::new(11.5, FontFamily::Proportional);
    let pct_w = ui
        .painter()
        .layout_no_wrap("1000%".to_owned(), font.clone(), TEXT_PRIMARY)
        .size()
        .x
        .max(40.0);
    let track_w = 20.0 + pct_w + 20.0 + 4.0;
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(track_w, 24.0), Sense::hover());

    if ui.is_rect_visible(track_rect) {
        ui.painter().rect(
            track_rect,
            CornerRadius::same(6),
            WELL_BG,
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
    }

    let inner = track_rect.shrink2(Vec2::new(2.0, 2.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;

            if icon_button(
                ui,
                Icon::Minus,
                Vec2::splat(20.0),
                false,
                true,
                "Zoom out (-)",
            )
            .clicked()
            {
                actions.push(UiAction::ZoomOut);
            }

            let (pct_rect, pct_resp) =
                ui.allocate_exact_size(Vec2::new(pct_w, 20.0), Sense::click());
            if ui.is_rect_visible(pct_rect) {
                if pct_resp.hovered() {
                    ui.painter()
                        .rect_filled(pct_rect, CornerRadius::same(4), ELEVATED_BG);
                }
                let color = if pct_resp.hovered() {
                    Color32::WHITE
                } else {
                    TEXT_PRIMARY
                };
                let galley = ui.painter().layout_no_wrap(pct_text, font, color);
                ui.painter().galley(
                    Pos2::new(
                        pct_rect.center().x - galley.size().x * 0.5,
                        pct_rect.center().y - galley.size().y * 0.5,
                    ),
                    galley,
                    color,
                );
            }
            if pct_resp
                .on_hover_text("Click to toggle 100% / Shrink to fit")
                .clicked()
            {
                if state.zoom_mode == ZoomMode::ActualSize {
                    actions.push(UiAction::ZoomShrinkToFit);
                } else {
                    actions.push(UiAction::ZoomActual);
                }
            }

            if icon_button(
                ui,
                Icon::Plus,
                Vec2::splat(20.0),
                false,
                true,
                "Zoom in (+)",
            )
            .clicked()
            {
                actions.push(UiAction::ZoomIn);
            }
        });
    });
}

fn build_smooth_pill(ui: &mut egui::Ui, state: &UiState, actions: &mut Vec<UiAction>) {
    let label = "Smooth";
    let font = FontId::new(11.5, FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, TEXT_PRIMARY);
    let dot_d = 6.0;
    let pad_x = 9.0;
    let gap = 6.0;
    let width = (pad_x * 2.0 + dot_d + gap + galley.size().x).ceil();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::click());

    if ui.is_rect_visible(rect) {
        let (bg, border, text_color) = if state.smooth_scaling {
            (
                if resp.hovered() {
                    ELEVATED_HOVER_BG
                } else {
                    ELEVATED_BG
                },
                Stroke::new(1.0, BORDER_STRONG),
                TEXT_PRIMARY,
            )
        } else {
            (
                if resp.hovered() { ELEVATED_BG } else { WELL_BG },
                Stroke::new(
                    1.0,
                    if resp.hovered() {
                        BORDER_STRONG
                    } else {
                        BORDER_SUBTLE
                    },
                ),
                if resp.hovered() {
                    TEXT_SECONDARY
                } else {
                    TEXT_MUTED
                },
            )
        };

        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(6),
            bg,
            border,
            egui::StrokeKind::Inside,
        );

        let dot_center = Pos2::new(rect.min.x + pad_x + dot_d * 0.5, rect.center().y);
        if state.smooth_scaling {
            painter.circle_filled(dot_center, dot_d * 0.5, ACCENT);
        } else {
            painter.circle_stroke(dot_center, dot_d * 0.5, Stroke::new(1.3, TEXT_MUTED));
        }

        painter.galley(
            Pos2::new(
                rect.min.x + pad_x + dot_d + gap,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            text_color,
        );
    }

    let tip = if state.smooth_scaling {
        "Smooth scaling: On (S) — click for crisp pixel sampling"
    } else {
        "Smooth scaling: Off (S) — crisp nearest-neighbor pixels"
    };
    if resp.on_hover_text(tip).clicked() {
        actions.push(UiAction::ToggleSmooth);
    }
}

fn build_edit_menu_section(
    ui: &mut egui::Ui,
    state: &UiState,
    actions: &mut Vec<UiAction>,
    close_flag: &mut bool,
) {
    let has_image = state.image_dimensions.is_some();

    if menu_action_row(
        ui,
        MENU_WIDTH,
        if state.crop.is_some() {
            "Exit Crop Mode"
        } else {
            "Crop..."
        },
        "X",
        has_image,
        state.crop.is_some(),
    )
    .clicked()
    {
        actions.push(UiAction::ToggleCropMode);
        *close_flag = true;
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        if state.censor.is_some() {
            "Exit Censor Mode"
        } else {
            "Censor (Blur / Pixelate)..."
        },
        "C",
        has_image,
        state.censor.is_some(),
    )
    .clicked()
    {
        actions.push(UiAction::ToggleCensorMode);
        *close_flag = true;
    }

    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.add_space(22.0);
        ui.spacing_mut().item_spacing.x = 4.0;
        let btn = Vec2::splat(26.0);
        if icon_button(
            ui,
            Icon::RotateLeft,
            btn,
            false,
            has_image,
            "Rotate 90° Left (L)",
        )
        .clicked()
        {
            actions.push(UiAction::RotateCcw);
            *close_flag = true;
        }
        if icon_button(
            ui,
            Icon::RotateRight,
            btn,
            false,
            has_image,
            "Rotate 90° Right (R)",
        )
        .clicked()
        {
            actions.push(UiAction::RotateCw);
            *close_flag = true;
        }
        if icon_button(
            ui,
            Icon::FlipHorizontal,
            btn,
            false,
            has_image,
            "Flip Horizontal (H)",
        )
        .clicked()
        {
            actions.push(UiAction::FlipHorizontal);
            *close_flag = true;
        }
        if icon_button(
            ui,
            Icon::FlipVertical,
            btn,
            false,
            has_image,
            "Flip Vertical (V)",
        )
        .clicked()
        {
            actions.push(UiAction::FlipVertical);
            *close_flag = true;
        }
        if icon_button(
            ui,
            Icon::Resize,
            btn,
            false,
            has_image,
            "Resize Image... (Ctrl+R)",
        )
        .clicked()
        {
            actions.push(UiAction::OpenResizeDialog);
            *close_flag = true;
        }
    });
    ui.add_space(2.0);

    if menu_action_row(ui, MENU_WIDTH, "Rotate 180°", "", has_image, false).clicked() {
        actions.push(UiAction::Rotate180);
        *close_flag = true;
    }
    if menu_action_row(ui, MENU_WIDTH, "Resize...", "Ctrl+R", has_image, false).clicked() {
        actions.push(UiAction::OpenResizeDialog);
        *close_flag = true;
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Monochrome",
        "G",
        has_image,
        state.monochrome,
    )
    .clicked()
    {
        actions.push(UiAction::ToggleMonochrome);
    }

    if state.can_edit_undo
        && menu_action_row(ui, MENU_WIDTH, "Undo Edit", "Ctrl+Z", true, false).clicked()
    {
        actions.push(UiAction::EditUndo);
        *close_flag = true;
    }
    if state.can_edit_redo
        && menu_action_row(ui, MENU_WIDTH, "Redo Edit", "Ctrl+Y", true, false).clicked()
    {
        actions.push(UiAction::EditRedo);
        *close_flag = true;
    }

    let can_save = has_image && state.can_save_in_place;
    if menu_action_row(ui, MENU_WIDTH, "Save", "Ctrl+S", can_save, false).clicked() {
        actions.push(UiAction::SaveImage);
        *close_flag = true;
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Save As...",
        "Ctrl+Shift+S",
        has_image,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::SaveImageAs);
        *close_flag = true;
    }
}

fn build_more_popover(ui: &mut egui::Ui, state: &UiState, actions: &mut Vec<UiAction>) {
    let has_image = state.image_dimensions.is_some();
    let can_delete_now =
        state.can_delete_entry && state.entry_count > 0 && state.file_op_label.is_none();
    let can_rename_now =
        state.can_rename_entry && state.entry_count > 0 && state.file_op_label.is_none();
    let can_reveal = state.active_path.is_some()
        || (state.archive_format.is_some() && state.source_label.is_some());
    let mut close_now = false;

    if menu_action_row(ui, MENU_WIDTH, "Open File...", "Ctrl+O", true, false).clicked() {
        actions.push(UiAction::OpenFileDialog);
        close_now = true;
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Paste from Clipboard",
        "Ctrl+V",
        true,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::PasteImage);
        close_now = true;
    }

    ui.separator();

    build_edit_menu_section(ui, state, actions, &mut close_now);

    ui.separator();

    if menu_action_row(ui, MENU_WIDTH, "Copy Image", "Ctrl+C", has_image, false).clicked() {
        actions.push(UiAction::CopyImage);
        close_now = true;
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Reveal in Explorer",
        "Ctrl+Shift+E",
        can_reveal,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::RevealInExplorer);
        close_now = true;
    }
    if has_image {
        ui.separator();
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new("Set as Wallpaper")
                    .small()
                    .color(TEXT_MUTED),
            );
        });
        ui.add_space(2.0);
        build_wallpaper_strip(ui, MENU_WIDTH, actions, &mut close_now);
    }
    if menu_action_row(ui, MENU_WIDTH, "Rename...", "F2", can_rename_now, false).clicked() {
        actions.push(UiAction::OpenRenameDialog);
        close_now = true;
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Delete to Recycle Bin",
        "Del",
        can_delete_now,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::DeleteImage);
        close_now = true;
    }
    if let Some(undo_name) = &state.undo_delete_name {
        let can_undo = state.file_op_label.is_none();
        let label = format!("Restore {undo_name}");
        if menu_action_row(
            ui,
            MENU_WIDTH,
            &label,
            if state.can_edit_undo { "" } else { "Ctrl+Z" },
            can_undo,
            false,
        )
        .clicked()
        {
            actions.push(UiAction::RestoreLastDeleted);
            close_now = true;
        }
    }

    ui.separator();

    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Smooth scaling",
        "S",
        true,
        state.smooth_scaling,
    )
    .clicked()
    {
        actions.push(UiAction::ToggleSmooth);
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Match Explorer sort on open",
        "",
        true,
        state.match_explorer_sort,
    )
    .clicked()
    {
        actions.push(UiAction::ToggleMatchExplorerSort);
    }

    if state.can_resort {
        ui.separator();
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(egui::RichText::new("Folder Sort").small().color(TEXT_MUTED));
        });
        ui.add_space(2.0);
        build_sort_strip(ui, MENU_WIDTH, state, actions);
    }

    ui.separator();

    if menu_action_row(ui, MENU_WIDTH, "Windows Integration...", "", true, false).clicked() {
        actions.push(UiAction::OpenWindowsIntegration);
        close_now = true;
    }
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(concat!("Quicklime ", env!("QUICKLIME_VERSION")))
                .small()
                .color(TEXT_MUTED),
        );
    });

    if close_now {
        ui.close();
    }
}

fn build_context_menu_overlay(ui: &egui::Ui, state: &mut UiState, actions: &mut Vec<UiAction>) {
    if state.has_modal() {
        state.context_menu_pos = None;
        return;
    }
    let Some(pos) = state.context_menu_pos else {
        return;
    };

    let mut close_menu = false;
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        close_menu = true;
    }

    let has_image = state.image_dimensions.is_some();
    let can_delete_now =
        state.can_delete_entry && state.entry_count > 0 && state.file_op_label.is_none();
    let can_rename_now =
        state.can_rename_entry && state.entry_count > 0 && state.file_op_label.is_none();
    let can_reveal = state.active_path.is_some()
        || (state.archive_format.is_some() && state.source_label.is_some());
    let copy_loc = state.copyable_location();
    let undo_name = state.undo_delete_name.clone();
    let mut copied_path_toast = false;

    let area_resp = egui::Area::new(ui.scope_id().with("viewport_context_menu"))
        .order(egui::Order::Foreground)
        .fade_in(false)
        .fixed_pos(pos)
        .constrain(true)
        .show(ui.ctx(), |ui| {
            Frame::NONE
                .fill(POPUP_BG)
                .stroke(Stroke::new(1.0, BORDER_STRONG))
                .corner_radius(CornerRadius::same(8))
                .shadow(ui.style().visuals.popup_shadow)
                .inner_margin(Margin::same(6))
                .show(ui, |ui| {
                    ui.set_width(MENU_WIDTH);
                    ui.set_max_width(MENU_WIDTH);

                    if menu_action_row(ui, MENU_WIDTH, "Open File...", "Ctrl+O", true, false)
                        .clicked()
                    {
                        actions.push(UiAction::OpenFileDialog);
                        close_menu = true;
                    }
                    if menu_action_row(
                        ui,
                        MENU_WIDTH,
                        "Paste from Clipboard",
                        "Ctrl+V",
                        true,
                        false,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::PasteImage);
                        close_menu = true;
                    }

                    ui.separator();

                    build_edit_menu_section(ui, state, actions, &mut close_menu);

                    ui.separator();

                    if menu_action_row(ui, MENU_WIDTH, "Copy Image", "Ctrl+C", has_image, false)
                        .clicked()
                    {
                        actions.push(UiAction::CopyImage);
                        close_menu = true;
                    }
                    if menu_action_row(ui, MENU_WIDTH, "Copy Path", "", copy_loc.is_some(), false)
                        .clicked()
                        && let Some(path) = copy_loc.clone()
                    {
                        ui.ctx().copy_text(path);
                        copied_path_toast = true;
                        close_menu = true;
                    }
                    if menu_action_row(
                        ui,
                        MENU_WIDTH,
                        "Reveal in Explorer",
                        "Ctrl+Shift+E",
                        can_reveal,
                        false,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::RevealInExplorer);
                        close_menu = true;
                    }
                    if has_image {
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.add_space(8.0);
                            ui.label(
                                egui::RichText::new("Set as Wallpaper")
                                    .small()
                                    .color(TEXT_MUTED),
                            );
                        });
                        ui.add_space(2.0);
                        build_wallpaper_strip(ui, MENU_WIDTH, actions, &mut close_menu);
                    }

                    ui.separator();

                    if menu_action_row(ui, MENU_WIDTH, "Rename...", "F2", can_rename_now, false)
                        .clicked()
                    {
                        actions.push(UiAction::OpenRenameDialog);
                        close_menu = true;
                    }
                    if menu_action_row(
                        ui,
                        MENU_WIDTH,
                        "Delete to Recycle Bin",
                        "Del",
                        can_delete_now,
                        false,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::DeleteImage);
                        close_menu = true;
                    }
                    if let Some(name) = &undo_name {
                        let can_undo = state.file_op_label.is_none();
                        let label = format!("Restore {name}");
                        if menu_action_row(
                            ui,
                            MENU_WIDTH,
                            &label,
                            if state.can_edit_undo { "" } else { "Ctrl+Z" },
                            can_undo,
                            false,
                        )
                        .clicked()
                        {
                            actions.push(UiAction::RestoreLastDeleted);
                            close_menu = true;
                        }
                    }

                    if has_image {
                        ui.separator();
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.add_space(8.0);
                            ui.label(egui::RichText::new("Zoom").small().color(TEXT_MUTED));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    build_zoom_mode_segmented(ui, state, actions);
                                },
                            );
                        });
                        ui.add_space(2.0);
                        if menu_action_row(
                            ui,
                            MENU_WIDTH,
                            "Smooth scaling",
                            "S",
                            true,
                            state.smooth_scaling,
                        )
                        .clicked()
                        {
                            actions.push(UiAction::ToggleSmooth);
                        }
                    }

                    if state.can_resort {
                        ui.separator();
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.add_space(8.0);
                            ui.label(egui::RichText::new("Sort Folder").small().color(TEXT_MUTED));
                        });
                        ui.add_space(2.0);
                        build_sort_strip(ui, MENU_WIDTH, state, actions);
                        ui.add_space(2.0);
                        if menu_action_row(
                            ui,
                            MENU_WIDTH,
                            "Match Explorer sort on open",
                            "",
                            true,
                            state.match_explorer_sort,
                        )
                        .clicked()
                        {
                            actions.push(UiAction::ToggleMatchExplorerSort);
                        }
                    }

                    ui.separator();

                    if menu_action_row(
                        ui,
                        MENU_WIDTH,
                        "Files Sidebar",
                        "B",
                        true,
                        state.files_sidebar_open,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ToggleFilesSidebar);
                        close_menu = true;
                    }
                    if menu_action_row(
                        ui,
                        MENU_WIDTH,
                        "Info Panel",
                        "I",
                        true,
                        state.info_panel_open,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ToggleInfoPanel);
                        close_menu = true;
                    }
                    if menu_action_row(ui, MENU_WIDTH, "Fullscreen", "F", true, state.fullscreen)
                        .clicked()
                    {
                        actions.push(UiAction::ToggleFullscreen);
                        close_menu = true;
                    }
                });
        });

    if copied_path_toast {
        state.show_toast("Copied path to clipboard", Duration::from_secs(2));
    }

    let menu_rect = area_resp.response.rect;
    let clicked_outside = ui.input(|i| {
        let primary_or_middle = i.pointer.button_pressed(egui::PointerButton::Primary)
            || i.pointer.button_pressed(egui::PointerButton::Middle);
        if !primary_or_middle {
            return false;
        }
        i.pointer
            .interact_pos()
            .is_none_or(|p| !menu_rect.contains(p))
    });
    if close_menu || clicked_outside {
        state.context_menu_pos = None;
    }
}

fn menu_action_row(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    shortcut: &str,
    enabled: bool,
    checked: bool,
) -> egui::Response {
    let w = width.max(180.0);
    let h = 26.0;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), sense);

    if ui.is_rect_visible(rect) {
        if enabled && resp.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(5), ELEVATED_HOVER_BG);
        }

        let fg = if !enabled {
            TEXT_MUTED.gamma_multiply(0.55)
        } else if resp.hovered() {
            Color32::WHITE
        } else {
            TEXT_PRIMARY
        };
        let hint_fg = if !enabled {
            TEXT_MUTED.gamma_multiply(0.45)
        } else {
            TEXT_MUTED
        };

        if checked {
            let check_rect = Rect::from_center_size(
                Pos2::new(rect.min.x + 13.0, rect.center().y),
                Vec2::splat(13.0),
            );
            draw_icon(ui, check_rect, Icon::Check, ACCENT);
        }

        let body_font = FontId::new(12.5, FontFamily::Proportional);
        let small_font = FontId::new(11.5, FontFamily::Proportional);

        let mut max_label_right = rect.max.x - 8.0;
        if !shortcut.is_empty() {
            let sc_galley = ui
                .painter()
                .layout_no_wrap(shortcut.to_owned(), small_font, hint_fg);
            let sc_w = sc_galley.size().x;
            ui.painter().galley(
                Pos2::new(
                    rect.max.x - 8.0 - sc_w,
                    rect.center().y - sc_galley.size().y * 0.5,
                ),
                sc_galley,
                hint_fg,
            );
            max_label_right -= sc_w + 14.0;
        }

        let label_left = rect.min.x + 26.0;
        let label_avail = (max_label_right - label_left).max(0.0);
        let shown = middle_truncate_to_width(ui.painter(), label, &body_font, label_avail);
        let label_galley = ui.painter().layout_no_wrap(shown, body_font, fg);
        ui.painter().galley(
            Pos2::new(label_left, rect.center().y - label_galley.size().y * 0.5),
            label_galley,
            fg,
        );
    }

    resp
}

fn build_sort_strip(ui: &mut egui::Ui, width: f32, state: &UiState, actions: &mut Vec<UiAction>) {
    let keys = [
        (SortKey::Name, "Name"),
        (SortKey::DateModified, "Date"),
        (SortKey::Size, "Size"),
        (SortKey::Type, "Type"),
    ];
    let dir_btn_w = 24.0;
    let gap = 4.0;
    let total_w = width.max(160.0);
    let track_w = (total_w - dir_btn_w - gap).max(120.0);
    let seg_w = ((track_w - 4.0) / keys.len() as f32).max(24.0);
    let font = FontId::new(11.5, FontFamily::Proportional);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;

        let (track_rect, _) = ui.allocate_exact_size(Vec2::new(track_w, 24.0), Sense::hover());
        if ui.is_rect_visible(track_rect) {
            ui.painter().rect(
                track_rect,
                CornerRadius::same(6),
                WELL_BG,
                Stroke::new(1.0, BORDER_SUBTLE),
                egui::StrokeKind::Inside,
            );
        }

        let mut cur_x = track_rect.min.x + 2.0;
        for (i, (key, label)) in keys.iter().enumerate() {
            let seg_rect = Rect::from_min_size(
                Pos2::new(cur_x, track_rect.min.y + 2.0),
                Vec2::new(seg_w, 20.0),
            );
            cur_x += seg_w;

            let selected = state.sort_order.key == *key;
            let resp = ui.interact(
                seg_rect,
                ui.scope_id().with(("sort_seg", i)),
                Sense::click(),
            );
            if ui.is_rect_visible(seg_rect) {
                if selected {
                    ui.painter()
                        .rect_filled(seg_rect, CornerRadius::same(4), ACTIVE_PILL_BG);
                } else if resp.hovered() {
                    ui.painter()
                        .rect_filled(seg_rect, CornerRadius::same(4), ELEVATED_BG);
                }
                let text_color = if selected {
                    Color32::WHITE
                } else if resp.hovered() {
                    TEXT_PRIMARY
                } else {
                    TEXT_SECONDARY
                };
                let galley =
                    ui.painter()
                        .layout_no_wrap((*label).to_owned(), font.clone(), text_color);
                ui.painter().galley(
                    Pos2::new(
                        seg_rect.center().x - galley.size().x * 0.5,
                        seg_rect.center().y - galley.size().y * 0.5,
                    ),
                    galley,
                    text_color,
                );
            }

            let tip = format!("Sort by {} (click again to flip order)", key.label());
            if resp.on_hover_text(tip).clicked() {
                if selected {
                    let flipped = match state.sort_order.direction {
                        SortDirection::Ascending => SortDirection::Descending,
                        SortDirection::Descending => SortDirection::Ascending,
                    };
                    actions.push(UiAction::SetSortDirection(flipped));
                } else {
                    actions.push(UiAction::SetSortKey(*key));
                }
            }
        }

        let (dir_icon, flipped_dir) = match state.sort_order.direction {
            SortDirection::Ascending => (Icon::ArrowUp, SortDirection::Descending),
            SortDirection::Descending => (Icon::ArrowDown, SortDirection::Ascending),
        };
        let mut dir_tip = format!(
            "{} — click for {}",
            state.sort_order.direction.label(),
            flipped_dir.label()
        );
        if state.sort_matched_explorer {
            dir_tip.push_str(" (matched Explorer)");
        }
        if icon_button(ui, dir_icon, Vec2::splat(dir_btn_w), false, true, &dir_tip).clicked() {
            actions.push(UiAction::SetSortDirection(flipped_dir));
        }
    });
}

fn build_wallpaper_strip(
    ui: &mut egui::Ui,
    width: f32,
    actions: &mut Vec<UiAction>,
    close_flag: &mut bool,
) {
    let styles = WallpaperStyle::ALL;
    let total_w = width.max(160.0);
    let seg_w = ((total_w - 4.0) / styles.len() as f32).max(28.0);
    let font = FontId::new(11.0, FontFamily::Proportional);

    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, 24.0), Sense::hover());
    if ui.is_rect_visible(track_rect) {
        ui.painter().rect(
            track_rect,
            CornerRadius::same(6),
            WELL_BG,
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
    }

    let mut cur_x = track_rect.min.x + 2.0;
    for (i, style) in styles.iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            Pos2::new(cur_x, track_rect.min.y + 2.0),
            Vec2::new(seg_w, 20.0),
        );
        cur_x += seg_w;

        let resp = ui.interact(
            seg_rect,
            ui.scope_id().with(("wallpaper_seg", i)),
            Sense::click(),
        );
        if ui.is_rect_visible(seg_rect) {
            if resp.hovered() {
                ui.painter()
                    .rect_filled(seg_rect, CornerRadius::same(4), ELEVATED_BG);
            }
            let text_color = if resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            };
            let galley =
                ui.painter()
                    .layout_no_wrap(style.label().to_owned(), font.clone(), text_color);
            ui.painter().galley(
                Pos2::new(
                    seg_rect.center().x - galley.size().x * 0.5,
                    seg_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                text_color,
            );
        }

        if resp
            .on_hover_text(format!("Set desktop wallpaper ({})", style.label()))
            .clicked()
        {
            actions.push(UiAction::SetWallpaper(*style));
            *close_flag = true;
        }
    }
}

fn build_empty_state(ui: &mut egui::Ui, rect: Rect, actions: &mut Vec<UiAction>) {
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        egui::Area::new(ui.scope_id().with("empty_drop_card"))
            .order(egui::Order::Background)
            .fade_in(false)
            .fixed_pos(rect.center())
            .pivot(egui::Align2::CENTER_CENTER)
            .show(ui.ctx(), |ui| {
                Frame::NONE
                    .fill(CHROME_BG)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(28))
                    .show(ui, |ui| {
                        ui.set_max_width(300.0);
                        ui.vertical_centered(|ui| {
                            let (icon_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                            draw_icon(ui, icon_rect, Icon::FolderOpen, TEXT_SECONDARY);
                            ui.add_space(10.0);
                            ui.label(
                                egui::RichText::new("Quicklime")
                                    .size(20.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            ui.add_space(16.0);

                            let open_btn = egui::Button::new(
                                egui::RichText::new("Open File...").color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(44, 62, 86))
                            .stroke(Stroke::new(1.0, ACCENT.gamma_multiply(0.7)))
                            .corner_radius(CornerRadius::same(6))
                            .min_size(Vec2::new(136.0, 32.0));
                            if ui.add(open_btn).clicked() {
                                actions.push(UiAction::OpenFileDialog);
                            }
                        });
                    });
            });
    });
}

fn build_empty_folder_state(
    ui: &mut egui::Ui,
    rect: Rect,
    state: &UiState,
    actions: &mut Vec<UiAction>,
) {
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space((rect.height() * 0.38).max(0.0));
            ui.label(
                egui::RichText::new("No images in folder")
                    .size(18.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            if state.undo_delete_name.is_some() {
                ui.add_space(12.0);
                if ui.button("Restore Deleted File").clicked() {
                    actions.push(UiAction::RestoreLastDeleted);
                }
            }
        });
    });
}

fn build_toast(ui: &mut egui::Ui, rect: Rect, state: &UiState, actions: &mut Vec<UiAction>) {
    let Some(toast) = &state.toast else {
        return;
    };

    let has_undo_btn = toast.show_undo && state.undo_delete_name.is_some();
    let toast_pos = Pos2::new(rect.center().x, rect.bottom() - 22.0);
    egui::Area::new(ui.scope_id().with("viewport_toast"))
        .order(egui::Order::Foreground)
        .fade_in(false)
        .fixed_pos(toast_pos)
        .pivot(egui::Align2::CENTER_BOTTOM)
        .interactable(has_undo_btn)
        .show(ui.ctx(), |ui| {
            Frame::NONE
                .fill(POPUP_BG)
                .stroke(Stroke::new(1.0, BORDER_STRONG))
                .corner_radius(CornerRadius::same(8))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 4],
                    blur: 14,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 120),
                })
                .inner_margin(Margin::symmetric(14, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        ui.label(egui::RichText::new(&toast.message).color(TEXT_PRIMARY));
                        if has_undo_btn {
                            let undo_btn = egui::Button::new(
                                egui::RichText::new("Undo").color(ACCENT).strong(),
                            )
                            .fill(ELEVATED_BG)
                            .stroke(Stroke::new(1.0, BORDER_STRONG))
                            .corner_radius(CornerRadius::same(5));
                            if ui.add(undo_btn).clicked() {
                                actions.push(UiAction::RestoreLastDeleted);
                            }
                        }
                    });
                });
        });
}

fn build_anim_seek_indicator(ui: &mut egui::Ui, rect: Rect, state: &UiState) {
    if !state.anim_seeking {
        return;
    }

    let y_offset = if state.toast.is_some() { 68.0 } else { 22.0 };
    let pos = Pos2::new(rect.center().x, rect.bottom() - y_offset);
    let target_num = state.anim_frame_index + 1;
    let noun = if state.anim_is_multi_page {
        "page"
    } else {
        "frame"
    };
    let frac = state.anim_seek_progress.unwrap_or(0.0).clamp(0.0, 1.0);
    let pct = (frac * 100.0).round() as u32;

    egui::Area::new(ui.scope_id().with("viewport_anim_seek"))
        .order(egui::Order::Foreground)
        .fade_in(false)
        .fixed_pos(pos)
        .pivot(egui::Align2::CENTER_BOTTOM)
        .interactable(false)
        .show(ui.ctx(), |ui| {
            Frame::NONE
                .fill(POPUP_BG)
                .stroke(Stroke::new(1.0, BORDER_STRONG))
                .corner_radius(CornerRadius::same(8))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 4],
                    blur: 14,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 120),
                })
                .inner_margin(Margin::symmetric(14, 8))
                .show(ui, |ui| {
                    let bar_w = 160.0f32;
                    ui.set_width(bar_w);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 5.0;
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!("Seeking {noun} {target_num}..."))
                                    .color(TEXT_PRIMARY),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(format!("{pct}%"))
                                            .small()
                                            .color(TEXT_MUTED),
                                    );
                                },
                            );
                        });
                        let (track_rect, _) =
                            ui.allocate_exact_size(Vec2::new(bar_w, 3.0), Sense::hover());
                        if ui.is_rect_visible(track_rect) {
                            let painter = ui.painter();
                            painter.rect_filled(track_rect, CornerRadius::same(2), WELL_BG);
                            if frac > 0.0 {
                                let fill_rect = Rect::from_min_max(
                                    track_rect.min,
                                    Pos2::new(
                                        track_rect.min.x + track_rect.width() * frac,
                                        track_rect.max.y,
                                    ),
                                );
                                painter.rect_filled(fill_rect, CornerRadius::same(2), ACCENT);
                            }
                        }
                    });
                });
        });
}

fn build_info_panel(ui: &mut egui::Ui, state: &mut UiState, actions: &mut Vec<UiAction>) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Info").strong().color(TEXT_PRIMARY));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(
                ui,
                Icon::Close,
                Vec2::splat(22.0),
                false,
                true,
                "Close Info panel (I)",
            )
            .clicked()
            {
                actions.push(UiAction::ToggleInfoPanel);
            }
        });
    });
    ui.separator();
    ui.add_space(6.0);

    if state.active_path.is_none()
        && state.active_full_label.is_none()
        && state.display_name.is_none()
    {
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("info_panel_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Card 1: File Summary
            Frame::NONE
                .fill(WELL_BG)
                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if let Some(name) = state.active_file_name() {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(name).strong().color(TEXT_PRIMARY),
                            )
                            .wrap(),
                        );
                        ui.add_space(6.0);
                    }

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        if let Some(fmt) = state.format_name {
                            info_badge(ui, fmt);
                        }
                        if let Some(arch) = state.archive_format {
                            info_badge(ui, arch);
                        }
                    });
                    ui.add_space(8.0);

                    egui::Grid::new("info_summary_grid")
                        .num_columns(2)
                        .spacing([14.0, 5.0])
                        .max_col_width((ui.available_width() * 0.62).max(90.0))
                        .show(ui, |ui| {
                            if let Some((w, h)) = state.image_dimensions {
                                ui.label(
                                    egui::RichText::new("Dimensions").small().color(TEXT_MUTED),
                                );
                                ui.label(
                                    egui::RichText::new(format!("{w} × {h}"))
                                        .small()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.end_row();
                            }
                            if let Some(bytes) = state.file_size {
                                ui.label(
                                    egui::RichText::new("File size").small().color(TEXT_MUTED),
                                );
                                ui.label(
                                    egui::RichText::new(format_file_size(bytes))
                                        .small()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.end_row();
                            }
                            if state.anim_frame_count > 1 {
                                ui.label(egui::RichText::new("Frames").small().color(TEXT_MUTED));
                                ui.label(
                                    egui::RichText::new(format!("{}", state.anim_frame_count))
                                        .small()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.end_row();
                            }
                            if let Some(color) = &state.image_metadata.color_info {
                                ui.label(egui::RichText::new("Color").small().color(TEXT_MUTED));
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(color).small().color(TEXT_PRIMARY),
                                    )
                                    .wrap(),
                                );
                                ui.end_row();
                            }
                            if let Some(icc) = &state.image_metadata.icc_profile {
                                ui.label(
                                    egui::RichText::new("ICC Profile").small().color(TEXT_MUTED),
                                );
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(icc).small().color(TEXT_PRIMARY),
                                    )
                                    .wrap(),
                                );
                                ui.end_row();
                            }
                            if state.image_dimensions.is_some() {
                                ui.label(egui::RichText::new("Zoom").small().color(TEXT_MUTED));
                                ui.label(
                                    egui::RichText::new(format!("{:.0}%", state.zoom_percent))
                                        .small()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.end_row();

                                ui.label(egui::RichText::new("Scaling").small().color(TEXT_MUTED));
                                ui.label(
                                    egui::RichText::new(if state.smooth_scaling {
                                        "Smooth"
                                    } else {
                                        "Crisp (Nearest)"
                                    })
                                    .small()
                                    .color(TEXT_PRIMARY),
                                );
                                ui.end_row();
                            }
                        });
                });

            // Card 2: Location + Copy Path
            if let Some(location) = state.copyable_location() {
                ui.add_space(8.0);
                Frame::NONE
                    .fill(WELL_BG)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let heading = if state.archive_format.is_some() {
                                "Archive Entry"
                            } else {
                                "Location"
                            };
                            ui.label(egui::RichText::new(heading).small().color(TEXT_MUTED));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icon_button(
                                        ui,
                                        Icon::Copy,
                                        Vec2::splat(20.0),
                                        false,
                                        true,
                                        "Copy path to clipboard",
                                    )
                                    .clicked()
                                    {
                                        ui.ctx().copy_text(location.clone());
                                        state.show_toast(
                                            "Copied path to clipboard",
                                            Duration::from_secs(2),
                                        );
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        if state.archive_format.is_some() {
                            if let Some(src) = &state.source_label {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(src).monospace().color(TEXT_SECONDARY),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(4.0);
                            }
                            if let Some(full) = &state.active_full_label {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(full).monospace().color(TEXT_PRIMARY),
                                    )
                                    .wrap(),
                                );
                            }
                        } else {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&location)
                                        .monospace()
                                        .color(TEXT_SECONDARY),
                                )
                                .wrap(),
                            );
                        }
                    });
            }

            // Card 3: Filesystem timestamps & attributes
            if let Some(fs) = state.fs_metadata.clone() {
                ui.add_space(8.0);
                Frame::NONE
                    .fill(WELL_BG)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(egui::RichText::new("Filesystem").small().color(TEXT_MUTED));
                        ui.add_space(6.0);
                        egui::Grid::new("info_fs_grid")
                            .num_columns(2)
                            .spacing([14.0, 5.0])
                            .max_col_width((ui.available_width() * 0.62).max(90.0))
                            .show(ui, |ui| {
                                if let Some(created) = &fs.created {
                                    ui.label(
                                        egui::RichText::new("Created").small().color(TEXT_MUTED),
                                    );
                                    ui.label(
                                        egui::RichText::new(created).small().color(TEXT_PRIMARY),
                                    );
                                    ui.end_row();
                                }
                                if let Some(modified) = &fs.modified {
                                    ui.label(
                                        egui::RichText::new("Modified").small().color(TEXT_MUTED),
                                    );
                                    ui.label(
                                        egui::RichText::new(modified).small().color(TEXT_PRIMARY),
                                    );
                                    ui.end_row();
                                }
                                if let Some(accessed) = &fs.accessed {
                                    ui.label(
                                        egui::RichText::new("Accessed").small().color(TEXT_MUTED),
                                    );
                                    ui.label(
                                        egui::RichText::new(accessed).small().color(TEXT_PRIMARY),
                                    );
                                    ui.end_row();
                                }
                                ui.label(
                                    egui::RichText::new("Exact size").small().color(TEXT_MUTED),
                                );
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} bytes",
                                        format_thousands(fs.exact_bytes)
                                    ))
                                    .small()
                                    .color(TEXT_PRIMARY),
                                );
                                ui.end_row();
                                if let Some(target) = &fs.symlink_target {
                                    ui.label(
                                        egui::RichText::new("Target").small().color(TEXT_MUTED),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(target)
                                                .small()
                                                .monospace()
                                                .color(TEXT_SECONDARY),
                                        )
                                        .wrap(),
                                    );
                                    ui.end_row();
                                }
                            });
                        if !fs.attributes.is_empty() {
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                                ui.label(
                                    egui::RichText::new("Attributes").small().color(TEXT_MUTED),
                                );
                                for attr in &fs.attributes {
                                    info_badge(ui, attr);
                                }
                            });
                        }
                    });
            }

            // Card 4: EXIF Metadata
            let exif_entries = state.image_metadata.exif.clone();
            if !exif_entries.is_empty() {
                ui.add_space(8.0);
                Frame::NONE
                    .fill(WELL_BG)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!("EXIF ({})", exif_entries.len()))
                                    .small()
                                    .color(TEXT_MUTED),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icon_button(
                                        ui,
                                        Icon::Copy,
                                        Vec2::splat(20.0),
                                        false,
                                        true,
                                        "Copy all EXIF metadata",
                                    )
                                    .clicked()
                                    {
                                        let dump = exif_entries
                                            .iter()
                                            .map(|e| format!("{}: {}", e.key, e.value))
                                            .collect::<Vec<_>>()
                                            .join("\n");
                                        ui.ctx().copy_text(dump);
                                        state.show_toast(
                                            "Copied EXIF metadata",
                                            Duration::from_secs(2),
                                        );
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        let max_val_w = (ui.available_width() * 0.56).max(90.0);
                        egui::Grid::new("info_exif_grid")
                            .num_columns(2)
                            .spacing([10.0, 4.0])
                            .max_col_width(max_val_w)
                            .show(ui, |ui| {
                                for entry in &exif_entries {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&entry.key)
                                                .small()
                                                .color(TEXT_MUTED),
                                        )
                                        .wrap(),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&entry.value)
                                                .small()
                                                .color(TEXT_PRIMARY),
                                        )
                                        .wrap(),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
            }

            // Card 5: Embedded Text / Comments / XMP
            let text_entries = state.image_metadata.text_and_xmp.clone();
            if !text_entries.is_empty() {
                ui.add_space(8.0);
                Frame::NONE
                    .fill(WELL_BG)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!("Text & XMP ({})", text_entries.len()))
                                    .small()
                                    .color(TEXT_MUTED),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icon_button(
                                        ui,
                                        Icon::Copy,
                                        Vec2::splat(20.0),
                                        false,
                                        true,
                                        "Copy all text & XMP metadata",
                                    )
                                    .clicked()
                                    {
                                        let dump = text_entries
                                            .iter()
                                            .map(|e| format!("{}: {}", e.key, e.value))
                                            .collect::<Vec<_>>()
                                            .join("\n");
                                        ui.ctx().copy_text(dump);
                                        state.show_toast(
                                            "Copied text & XMP metadata",
                                            Duration::from_secs(2),
                                        );
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        let short: Vec<_> = text_entries
                            .iter()
                            .filter(|e| e.value.len() <= 60 && !e.value.contains('\n'))
                            .collect();
                        if !short.is_empty() {
                            let max_val_w = (ui.available_width() * 0.56).max(90.0);
                            egui::Grid::new("info_text_short_grid")
                                .num_columns(2)
                                .spacing([10.0, 4.0])
                                .max_col_width(max_val_w)
                                .show(ui, |ui| {
                                    for entry in &short {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&entry.key)
                                                    .small()
                                                    .color(TEXT_MUTED),
                                            )
                                            .wrap(),
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&entry.value)
                                                    .small()
                                                    .color(TEXT_PRIMARY),
                                            )
                                            .wrap(),
                                        );
                                        ui.end_row();
                                    }
                                });
                        }
                        for (idx, entry) in text_entries.iter().enumerate() {
                            if entry.value.len() <= 60 && !entry.value.contains('\n') {
                                continue;
                            }
                            ui.add_space(6.0);
                            let expand_id = format!("{idx}:{}", entry.key);
                            let is_expanded = state.expanded_metadata_keys.contains(&expand_id);
                            let char_len = entry.value.chars().count();
                            let truncated = char_len > 360;
                            let shown: String = if !truncated || is_expanded {
                                entry.value.clone()
                            } else {
                                let prefix: String = entry.value.chars().take(360).collect();
                                format!("{prefix}...")
                            };
                            Frame::NONE
                                .fill(CHROME_BG)
                                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::same(8))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(&entry.key)
                                                .small()
                                                .strong()
                                                .color(TEXT_SECONDARY),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if icon_button(
                                                    ui,
                                                    Icon::Copy,
                                                    Vec2::splat(18.0),
                                                    false,
                                                    true,
                                                    "Copy value",
                                                )
                                                .clicked()
                                                {
                                                    ui.ctx().copy_text(entry.value.clone());
                                                    state.show_toast(
                                                        format!("Copied {}", entry.key),
                                                        Duration::from_secs(2),
                                                    );
                                                }
                                            },
                                        );
                                    });
                                    ui.add_space(2.0);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(shown)
                                                .small()
                                                .monospace()
                                                .color(TEXT_PRIMARY),
                                        )
                                        .wrap(),
                                    );
                                    if truncated {
                                        let toggle_lbl = if is_expanded {
                                            "Show less".to_owned()
                                        } else {
                                            format!("Show all ({char_len} chars)")
                                        };
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new(toggle_lbl)
                                                        .small()
                                                        .color(ACCENT),
                                                )
                                                .frame(false),
                                            )
                                            .clicked()
                                        {
                                            if is_expanded {
                                                state.expanded_metadata_keys.remove(&expand_id);
                                            } else {
                                                state.expanded_metadata_keys.insert(expand_id);
                                            }
                                        }
                                    }
                                });
                        }
                    });
            }
        });
}

fn format_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && (s.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn info_badge(ui: &mut egui::Ui, label: &str) {
    Frame::NONE
        .fill(ELEVATED_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(label).small().color(TEXT_SECONDARY));
        });
}

fn build_files_sidebar(ui: &mut egui::Ui, state: &mut UiState, actions: &mut Vec<UiAction>) {
    state.ensure_file_tree_ready();
    let header_btn = Vec2::splat(22.0);
    let needle = state.file_filter.trim().to_ascii_lowercase();
    let total_entries = state.entries.len();
    let has_folders = state
        .file_tree
        .iter()
        .any(|n| matches!(n, FileTreeNode::Folder { .. }));

    let header_title = state
        .source_label
        .as_deref()
        .and_then(|s| Path::new(s).file_name().and_then(|n| n.to_str()))
        .filter(|s| !s.is_empty())
        .unwrap_or("Files")
        .to_owned();

    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if icon_button(
                ui,
                Icon::Close,
                header_btn,
                false,
                true,
                "Close Files sidebar (B)",
            )
            .clicked()
            {
                actions.push(UiAction::ToggleFilesSidebar);
            }
            if has_folders && needle.is_empty() {
                if icon_button(
                    ui,
                    Icon::CollapseAll,
                    header_btn,
                    false,
                    true,
                    "Collapse all folders",
                )
                .clicked()
                {
                    state.expanded_folders.clear();
                    state.visible_rows_dirty = true;
                    state.expand_ancestors_of(state.entry_index);
                }
                if icon_button(
                    ui,
                    Icon::ExpandAll,
                    header_btn,
                    false,
                    true,
                    "Expand all folders",
                )
                .clicked()
                {
                    for node in &state.file_tree {
                        if let FileTreeNode::Folder { path, .. } = node {
                            state.expanded_folders.insert(path.clone());
                        }
                    }
                    state.visible_rows_dirty = true;
                }
            }

            if total_entries > 0 || state.source_label.is_some() {
                let count_tag = match state.archive_format {
                    Some(fmt) => format!("{fmt} · {total_entries}"),
                    None => format!("{total_entries}"),
                };
                ui.label(egui::RichText::new(count_tag).small().color(TEXT_MUTED));
            }

            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let title_resp = ui.add(
                    egui::Label::new(
                        egui::RichText::new(header_title)
                            .strong()
                            .color(TEXT_PRIMARY),
                    )
                    .truncate()
                    .selectable(false),
                );
                if let Some(full_src) = &state.source_label {
                    title_resp.on_hover_text(full_src);
                }
            });
        });
    });
    ui.separator();
    ui.add_space(6.0);

    if state.entries.is_empty() && state.source_label.is_none() {
        return;
    }

    Frame::NONE
        .fill(WELL_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (search_rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                draw_icon(ui, search_rect, Icon::Search, TEXT_MUTED);

                let has_filter = !state.file_filter.is_empty();
                let clear_reserve = if has_filter { 22.0 } else { 0.0 };
                let edit_width = (ui.available_width() - clear_reserve).max(60.0);
                ui.add_sized(
                    [edit_width, 18.0],
                    egui::TextEdit::singleline(&mut state.file_filter)
                        .frame(Frame::NONE)
                        .hint_text("Filter files..."),
                );
                if has_filter
                    && icon_button(
                        ui,
                        Icon::Close,
                        Vec2::splat(18.0),
                        false,
                        true,
                        "Clear filter",
                    )
                    .clicked()
                {
                    state.file_filter.clear();
                }
            });
        });

    if state.can_resort {
        ui.add_space(6.0);
        let sort_w = ui.available_width();
        build_sort_strip(ui, sort_w, state, actions);
    }

    ui.add_space(6.0);
    state.ensure_visible_rows();

    if state.visible_rows.is_empty() {
        ui.label(
            egui::RichText::new(if state.entries.is_empty() {
                "No supported images found."
            } else {
                "No matching entries."
            })
            .color(TEXT_MUTED),
        );
        return;
    }

    let mut toggle_folder: Option<String> = None;
    let row_height = 24.0;

    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        egui::ScrollArea::vertical()
            .id_salt("files_tree_scroll")
            .auto_shrink([false, false])
            .show_rows(ui, row_height, state.visible_rows.len(), |ui, row_range| {
                let row_width = ui.available_width();

                for row in row_range {
                    let node_idx = state.visible_rows[row];
                    match &state.file_tree[node_idx] {
                        FileTreeNode::Folder {
                            path,
                            name,
                            depth,
                            image_count,
                            ..
                        } => {
                            let is_expanded =
                                !needle.is_empty() || state.expanded_folders.contains(path);
                            let (rect, resp) = ui.allocate_exact_size(
                                Vec2::new(row_width, row_height),
                                Sense::click(),
                            );
                            if resp.hovered() {
                                ui.painter().rect_filled(rect, 5.0, ELEVATED_BG);
                            }

                            let indent = (*depth as f32) * 14.0;
                            let content_rect = Rect::from_min_max(
                                Pos2::new((rect.min.x + 6.0 + indent).min(rect.max.x), rect.min.y),
                                Pos2::new((rect.max.x - 6.0).max(rect.min.x), rect.max.y),
                            );
                            let count_str = format!("{image_count}");

                            ui.scope_builder(egui::UiBuilder::new().max_rect(content_rect), |ui| {
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        let (chev_rect, _) = ui
                                            .allocate_exact_size(Vec2::splat(11.0), Sense::hover());
                                        draw_icon(
                                            ui,
                                            chev_rect,
                                            if is_expanded {
                                                Icon::TreeExpanded
                                            } else {
                                                Icon::TreeCollapsed
                                            },
                                            TEXT_MUTED,
                                        );

                                        let (folder_rect, _) = ui
                                            .allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                        draw_icon(ui, folder_rect, Icon::Folder, TEXT_SECONDARY);

                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    egui::RichText::new(&count_str)
                                                        .small()
                                                        .color(TEXT_MUTED),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::left_to_right(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.add(
                                                            egui::Label::new(
                                                                egui::RichText::new(name)
                                                                    .strong()
                                                                    .color(TEXT_PRIMARY),
                                                            )
                                                            .truncate()
                                                            .selectable(false),
                                                        );
                                                    },
                                                );
                                            },
                                        );
                                    },
                                );
                            });

                            let resp = resp.on_hover_text(format!("{path} ({image_count} images)"));
                            if resp.clicked() && needle.is_empty() {
                                toggle_folder = Some(path.clone());
                            }
                        }
                        FileTreeNode::File {
                            entry_index,
                            name,
                            depth,
                            ..
                        } => {
                            let entry = &state.entries[*entry_index];
                            let selected = *entry_index == state.entry_index;
                            let (rect, resp) = ui.allocate_exact_size(
                                Vec2::new(row_width, row_height),
                                Sense::click(),
                            );
                            if selected {
                                ui.painter().rect_filled(rect, 5.0, ELEVATED_BG);
                                let bar = Rect::from_min_size(
                                    Pos2::new(rect.min.x + 2.0, rect.min.y + 4.0),
                                    Vec2::new(3.0, rect.height() - 8.0),
                                );
                                ui.painter().rect_filled(bar, 1.5, ACCENT);
                            } else if resp.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    5.0,
                                    ELEVATED_BG.gamma_multiply(0.75),
                                );
                            }

                            let indent = (*depth as f32) * 14.0;
                            let text_rect = Rect::from_min_max(
                                Pos2::new((rect.min.x + 10.0 + indent).min(rect.max.x), rect.min.y),
                                Pos2::new((rect.max.x - 6.0).max(rect.min.x), rect.max.y),
                            );
                            let text_color = if selected {
                                Color32::WHITE
                            } else {
                                TEXT_PRIMARY
                            };
                            ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(name).color(text_color),
                                            )
                                            .truncate()
                                            .selectable(false),
                                        );
                                    },
                                );
                            });

                            let index_pos = *entry_index + 1;
                            let total = state.entries.len();
                            let resp = resp.on_hover_ui(|ui| {
                                ui.label(&entry.display_path);
                                let mut meta = format!("#{index_pos} of {total}");
                                if let Some(size) = entry.byte_size {
                                    meta.push_str("  ·  ");
                                    meta.push_str(&format_file_size(size));
                                }
                                ui.label(egui::RichText::new(meta).small().color(TEXT_SECONDARY));
                            });
                            if resp.clicked() {
                                actions.push(UiAction::SelectEntry(*entry_index));
                            }
                        }
                    }
                }
            });
    });

    if let Some(folder_path) = toggle_folder {
        if !state.expanded_folders.remove(&folder_path) {
            state.expanded_folders.insert(folder_path);
        }
        state.visible_rows_dirty = true;
    }
}

fn middle_truncate_to_width(
    painter: &egui::Painter,
    text: &str,
    font_id: &FontId,
    max_width: f32,
) -> String {
    if max_width <= 0.0 || text.is_empty() {
        return String::new();
    }
    let full_w = painter
        .layout_no_wrap(text.to_owned(), font_id.clone(), Color32::WHITE)
        .size()
        .x;
    if full_w <= max_width {
        return text.to_owned();
    }

    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 2 {
        return "…".to_owned();
    }

    // Preserve up to ~10 trailing chars (typically sequence digits + extension) when fitting.
    let suffix_cap = chars.len().min(10);
    let make_candidate = |kept: usize| -> String {
        let right = (kept * 2 / 5).max(suffix_cap.min(kept.saturating_sub(1)));
        let left = kept.saturating_sub(right);
        let mut s = String::with_capacity(kept + 1);
        for &c in &chars[..left] {
            s.push(c);
        }
        s.push('…');
        if right > 0 {
            for &c in &chars[chars.len() - right..] {
                s.push(c);
            }
        }
        s
    };

    let mut lo = 1usize;
    let mut hi = chars.len() - 1;
    let mut best = String::from("…");
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let cand = make_candidate(mid);
        let w = painter
            .layout_no_wrap(cand.clone(), font_id.clone(), Color32::WHITE)
            .size()
            .x;
        if w <= max_width {
            best = cand;
            lo = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    best
}

fn compute_visible_tree_rows(
    nodes: &[FileTreeNode],
    entry_search_paths: &[String],
    expanded_folders: &HashSet<String>,
    needle: &str,
) -> Vec<usize> {
    if needle.is_empty() {
        let mut visible = Vec::with_capacity(nodes.len().min(256));
        let mut collapsed_depth: Option<usize> = None;

        for (idx, node) in nodes.iter().enumerate() {
            let node_depth = match node {
                FileTreeNode::Folder { depth, .. } | FileTreeNode::File { depth, .. } => *depth,
            };
            if let Some(min_depth) = collapsed_depth {
                if node_depth > min_depth {
                    continue;
                }
                collapsed_depth = None;
            }
            visible.push(idx);
            if let FileTreeNode::Folder { path, depth, .. } = node
                && !expanded_folders.contains(path)
            {
                collapsed_depth = Some(*depth);
            }
        }
        return visible;
    }

    let mut include = vec![false; nodes.len()];
    for (idx, node) in nodes.iter().enumerate() {
        if let FileTreeNode::File { entry_index, .. } = node
            && entry_search_paths
                .get(*entry_index)
                .is_some_and(|p| p.contains(needle))
        {
            include[idx] = true;
            let mut cur_parent = match node {
                FileTreeNode::File { parent, .. } | FileTreeNode::Folder { parent, .. } => *parent,
            };
            while let Some(p) = cur_parent {
                if include[p] {
                    break;
                }
                include[p] = true;
                cur_parent = match &nodes[p] {
                    FileTreeNode::Folder { parent, .. } | FileTreeNode::File { parent, .. } => {
                        *parent
                    }
                };
            }
        }
    }

    include
        .into_iter()
        .enumerate()
        .filter_map(|(idx, keep)| keep.then_some(idx))
        .collect()
}

#[derive(Default)]
struct TempFolderNode {
    path: String,
    name: String,
    files: Vec<(usize, String)>,
    subfolders: Vec<usize>,
    child_lookup: HashMap<String, usize>,
    image_count: usize,
}

fn build_file_tree(entries: &[EntrySummary]) -> Vec<FileTreeNode> {
    let mut arena = vec![TempFolderNode::default()];

    for (entry_idx, entry) in entries.iter().enumerate() {
        let parts: Vec<&str> = entry
            .display_path
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        let Some((&file_name, dir_parts)) = parts.split_last() else {
            continue;
        };

        let mut folder_id = 0usize;
        arena[0].image_count += 1;

        for &dir_seg in dir_parts {
            let next_id = if let Some(&existing) = arena[folder_id].child_lookup.get(dir_seg) {
                existing
            } else {
                let parent_path = &arena[folder_id].path;
                let full_path = if parent_path.is_empty() {
                    dir_seg.to_owned()
                } else {
                    format!("{parent_path}/{dir_seg}")
                };
                let new_id = arena.len();
                arena.push(TempFolderNode {
                    path: full_path,
                    name: dir_seg.to_owned(),
                    ..Default::default()
                });
                arena[folder_id]
                    .child_lookup
                    .insert(dir_seg.to_owned(), new_id);
                arena[folder_id].subfolders.push(new_id);
                new_id
            };
            folder_id = next_id;
            arena[folder_id].image_count += 1;
        }

        arena[folder_id]
            .files
            .push((entry_idx, file_name.to_owned()));
    }

    let mut flat = Vec::with_capacity(entries.len() + arena.len());
    flatten_temp_folder(&arena, 0, 0, None, &mut flat);
    flat
}

fn flatten_temp_folder(
    arena: &[TempFolderNode],
    folder_id: usize,
    depth: usize,
    parent_node: Option<usize>,
    out: &mut Vec<FileTreeNode>,
) {
    let node = &arena[folder_id];
    for &(entry_index, ref file_name) in &node.files {
        out.push(FileTreeNode::File {
            entry_index,
            name: file_name.clone(),
            depth,
            parent: parent_node,
        });
    }
    for &sub_id in &node.subfolders {
        let sub = &arena[sub_id];
        let folder_node_idx = out.len();
        out.push(FileTreeNode::Folder {
            path: sub.path.clone(),
            name: sub.name.clone(),
            depth,
            image_count: sub.image_count,
            parent: parent_node,
        });
        flatten_temp_folder(arena, sub_id, depth + 1, Some(folder_node_idx), out);
    }
}

fn build_password_modal(ui: &egui::Ui, state: &mut UiState, actions: &mut Vec<UiAction>) {
    let Some(prompt) = &mut state.password_prompt else {
        return;
    };

    let screen_rect = ui.ctx().content_rect();
    egui::Area::new(ui.scope_id().with("archive_password_backdrop"))
        .order(egui::Order::Middle)
        .fade_in(false)
        .fixed_pos(screen_rect.min)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            let (rect, _) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 165));
        });

    let mut submit_now = false;
    let mut cancel_now = false;
    let archive_path = prompt.archive_path.clone();
    let resume_entry_index = prompt.resume_entry_index;

    egui::Area::new(ui.scope_id().with("archive_password_modal"))
        .order(egui::Order::Foreground)
        .fade_in(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            Frame::window(ui.style())
                .fill(POPUP_BG)
                .stroke(Stroke::new(1.0, BORDER_STRONG))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(350.0);
                    ui.label(
                        egui::RichText::new("Archive Password")
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.separator();
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(format!("Enter password for {}:", prompt.archive_name))
                            .color(TEXT_SECONDARY),
                    );
                    ui.add_space(8.0);

                    let input_resp = ui.add(
                        egui::TextEdit::singleline(&mut prompt.password)
                            .password(true)
                            .desired_width(f32::INFINITY)
                            .hint_text("Password"),
                    );
                    if prompt.request_focus {
                        input_resp.request_focus();
                        prompt.request_focus = false;
                    }

                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        cancel_now = true;
                    }

                    if let Some(err) = &prompt.error_message {
                        ui.add_space(6.0);
                        ui.colored_label(Color32::from_rgb(235, 118, 118), err);
                    }

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let can_submit = !prompt.password.is_empty();
                            if ui
                                .add_enabled(can_submit, egui::Button::new("Unlock"))
                                .clicked()
                            {
                                submit_now = true;
                            }
                            let cancel_resp = ui.button("Cancel");
                            if cancel_resp.clicked() {
                                cancel_now = true;
                            } else if !cancel_resp.has_focus()
                                && can_submit
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                submit_now = true;
                            }
                        });
                    });
                });
        });

    if cancel_now {
        actions.push(UiAction::CancelArchivePassword);
    } else if submit_now {
        actions.push(UiAction::SubmitArchivePassword {
            path: archive_path,
            password: prompt.password.clone(),
            resume_entry_index,
        });
    }
}

fn build_delete_confirm_modal(ui: &egui::Ui, state: &mut UiState, actions: &mut Vec<UiAction>) {
    let Some(confirm) = &mut state.delete_confirm else {
        return;
    };

    let screen_rect = ui.ctx().content_rect();
    egui::Area::new(ui.scope_id().with("delete_confirm_backdrop"))
        .order(egui::Order::Middle)
        .fade_in(false)
        .fixed_pos(screen_rect.min)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            let (rect, _) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 165));
        });

    let mut confirm_now = false;
    let mut cancel_now = false;

    egui::Area::new(ui.scope_id().with("delete_confirm_modal"))
        .order(egui::Order::Foreground)
        .fade_in(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            Frame::window(ui.style())
                .fill(POPUP_BG)
                .stroke(Stroke::new(1.0, BORDER_STRONG))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(390.0);
                    ui.label(
                        egui::RichText::new("Delete Permanently")
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.separator();
                    ui.add_space(6.0);

                    if let PermanentDeleteReason::RecycleBinUnavailable(reason) = &confirm.reason {
                        ui.colored_label(
                            Color32::from_rgb(235, 185, 95),
                            format!("{reason} File was not deleted."),
                        );
                        ui.add_space(6.0);
                    }

                    ui.label(
                        egui::RichText::new(format!(
                            "Permanently delete \"{}\"? This cannot be undone.",
                            confirm.display_name
                        ))
                        .color(TEXT_PRIMARY),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(confirm.path.display().to_string())
                            .monospace()
                            .small()
                            .color(TEXT_SECONDARY),
                    );
                    if let Some(bytes) = confirm.file_size {
                        ui.label(
                            egui::RichText::new(format!("Size: {}", format_file_size(bytes)))
                                .small()
                                .color(TEXT_MUTED),
                        );
                    }

                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        cancel_now = true;
                    }

                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let danger_btn = egui::Button::new(
                                egui::RichText::new("Delete Permanently").color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(164, 48, 48))
                            .stroke(Stroke::new(1.0, Color32::from_rgb(205, 80, 80)));
                            if ui.add(danger_btn).clicked() {
                                confirm_now = true;
                            }

                            let cancel_resp = ui.button("Cancel");
                            if confirm.request_focus {
                                cancel_resp.request_focus();
                                confirm.request_focus = false;
                            }
                            if cancel_resp.clicked() {
                                cancel_now = true;
                            }
                        });
                    });
                });
        });

    if cancel_now {
        actions.push(UiAction::CancelPermanentDelete);
    } else if confirm_now {
        actions.push(UiAction::ConfirmPermanentDelete);
    }
}

fn build_rename_modal(ui: &egui::Ui, state: &mut UiState, actions: &mut Vec<UiAction>) {
    let Some(rename) = &mut state.rename_prompt else {
        return;
    };

    let screen_rect = ui.ctx().content_rect();
    egui::Area::new(ui.scope_id().with("rename_backdrop"))
        .order(egui::Order::Middle)
        .fade_in(false)
        .fixed_pos(screen_rect.min)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            let (rect, _) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 165));
        });

    let mut submit_now = false;
    let mut cancel_now = false;
    let busy = state.file_op_label.is_some();

    egui::Area::new(ui.scope_id().with("rename_modal"))
        .order(egui::Order::Foreground)
        .fade_in(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            Frame::window(ui.style())
                .fill(POPUP_BG)
                .stroke(Stroke::new(1.0, BORDER_STRONG))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(380.0);
                    ui.label(egui::RichText::new("Rename File").strong().color(TEXT_PRIMARY));
                    ui.separator();
                    ui.add_space(8.0);

                    let mut output = egui::TextEdit::singleline(&mut rename.new_name)
                        .desired_width(f32::INFINITY)
                        .show(ui);
                    if rename.request_focus {
                        output.response.request_focus();
                        let stem_len = filename_stem_char_len(&rename.new_name);
                        output
                            .state
                            .cursor
                            .set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                egui::text::CCursor::new(stem_len),
                            )));
                        output.state.store(ui.ctx(), output.response.id);
                        rename.request_focus = false;
                    }
                    if output.response.changed() {
                        rename.error_message = None;
                    }

                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        cancel_now = true;
                    }

                    let validation = validate_rename_filename(&rename.new_name);
                    if let Err(msg) = &validation {
                        if !rename.new_name.is_empty() {
                            ui.add_space(6.0);
                            ui.colored_label(Color32::from_rgb(235, 118, 118), msg);
                        }
                    } else if let Some(err) = &rename.error_message {
                        ui.add_space(6.0);
                        ui.colored_label(Color32::from_rgb(235, 118, 118), err);
                    } else {
                        let new_ext = Path::new(&rename.new_name)
                            .extension()
                            .and_then(|e| e.to_str());
                        if !new_ext.is_some_and(is_supported_image_extension) {
                            ui.add_space(6.0);
                            ui.colored_label(
                                Color32::from_rgb(235, 185, 95),
                                "Extension is not a supported image type; file will leave the viewer list.",
                            );
                        }
                    }

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let can_submit = !busy && validation.is_ok();
                            if ui
                                .add_enabled(can_submit, egui::Button::new("Rename"))
                                .clicked()
                            {
                                submit_now = true;
                            }
                            let cancel_resp = ui.button("Cancel");
                            if cancel_resp.clicked() {
                                cancel_now = true;
                            } else if !cancel_resp.has_focus()
                                && can_submit
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                submit_now = true;
                            }
                        });
                    });
                });
        });

    if cancel_now {
        actions.push(UiAction::CancelRename);
    } else if submit_now {
        actions.push(UiAction::SubmitRename(rename.new_name.clone()));
    }
}

fn build_crop_bar(
    ui: &mut egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
    has_modal: bool,
) {
    let Some((img_w, img_h)) = state.image_dimensions else {
        return;
    };
    let Some(crop) = &mut state.crop else {
        return;
    };
    if let Some(r) = crop.rect {
        crop.rect = Some(r.clamped(img_w, img_h));
    }

    let bar_frame = Frame::NONE
        .fill(CHROME_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .inner_margin(Margin::symmetric(10, 6));

    egui::Panel::bottom("crop_bar")
        .min_size(38.0)
        .frame(bar_frame)
        .show(ui, |ui| {
            if has_modal {
                ui.disable();
            }

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                let locked = crop.preset.ratio(img_w, img_h, crop.swapped);

                if let Some(ref mut rect) = crop.rect {
                    let mut x = rect.x;
                    let mut y = rect.y;
                    let mut w = rect.width;
                    let mut h = rect.height;

                    ui.label(egui::RichText::new("X").small().color(TEXT_MUTED));
                    let rx = ui.add(
                        egui::DragValue::new(&mut x)
                            .speed(1.0)
                            .range(0..=img_w.saturating_sub(1)),
                    );
                    ui.label(egui::RichText::new("Y").small().color(TEXT_MUTED));
                    let ry = ui.add(
                        egui::DragValue::new(&mut y)
                            .speed(1.0)
                            .range(0..=img_h.saturating_sub(1)),
                    );
                    ui.label(egui::RichText::new("W").small().color(TEXT_MUTED));
                    let rw = ui.add(egui::DragValue::new(&mut w).speed(1.0).range(1..=img_w));
                    ui.label(egui::RichText::new("H").small().color(TEXT_MUTED));
                    let rh = ui.add(egui::DragValue::new(&mut h).speed(1.0).range(1..=img_h));

                    if rx.changed() || ry.changed() {
                        rect.x = x.min(img_w.saturating_sub(1));
                        rect.y = y.min(img_h.saturating_sub(1));
                        *rect = rect.clamped(img_w, img_h);
                    } else if rw.changed() {
                        let max_w = (img_w - rect.x).max(1);
                        let clamped_w = w.clamp(1, max_w);
                        if let Some((ar_w, ar_h)) = locked {
                            let target_h = ((f64::from(clamped_w) * ar_h / ar_w).round() as u32)
                                .clamp(1, (img_h - rect.y).max(1));
                            let adj_w = ((f64::from(target_h) * ar_w / ar_h).round() as u32)
                                .clamp(1, max_w);
                            rect.width = adj_w;
                            rect.height = target_h;
                        } else {
                            rect.width = clamped_w;
                        }
                        *rect = rect.clamped(img_w, img_h);
                    } else if rh.changed() {
                        let max_h = (img_h - rect.y).max(1);
                        let clamped_h = h.clamp(1, max_h);
                        if let Some((ar_w, ar_h)) = locked {
                            let target_w = ((f64::from(clamped_h) * ar_w / ar_h).round() as u32)
                                .clamp(1, (img_w - rect.x).max(1));
                            let adj_h = ((f64::from(target_w) * ar_h / ar_w).round() as u32)
                                .clamp(1, max_h);
                            rect.width = target_w;
                            rect.height = adj_h;
                        } else {
                            rect.height = clamped_h;
                        }
                        *rect = rect.clamped(img_w, img_h);
                    }
                } else {
                    ui.label(
                        egui::RichText::new("Drag on image to select crop area")
                            .small()
                            .color(TEXT_SECONDARY),
                    );
                }

                ui.separator();

                // Aspect ratio presets & orientation swap.
                for preset in CropAspectPreset::ALL_BAR_PRESETS {
                    let selected = crop.preset == preset;
                    if compact_filter_pill(ui, preset.label(), selected)
                        .on_hover_text(match preset {
                            CropAspectPreset::Free => "Freeform aspect ratio",
                            CropAspectPreset::Original => "Lock to original image aspect ratio",
                            CropAspectPreset::Square => "Lock 1:1 square aspect ratio",
                            CropAspectPreset::Ratio4x3 => "Lock 4:3 aspect ratio",
                            CropAspectPreset::Ratio3x2 => "Lock 3:2 aspect ratio",
                            CropAspectPreset::Ratio16x9 => "Lock 16:9 aspect ratio",
                        })
                        .clicked()
                    {
                        crop.preset = preset;
                        if let Some(rect) = crop.rect
                            && let Some((ar_w, ar_h)) = preset.ratio(img_w, img_h, crop.swapped)
                        {
                            crop.rect = Some(fit_crop_to_aspect(rect, img_w, img_h, ar_w, ar_h));
                        }
                    }
                }

                let can_swap = crop
                    .preset
                    .ratio(img_w, img_h, false)
                    .is_some_and(|(aw, ah)| (aw - ah).abs() > 1e-6);
                if icon_button(
                    ui,
                    Icon::Swap,
                    Vec2::splat(24.0),
                    crop.swapped && can_swap,
                    can_swap,
                    "Swap aspect ratio orientation (landscape / portrait)",
                )
                .clicked()
                {
                    crop.swapped = !crop.swapped;
                    if let Some(rect) = crop.rect
                        && let Some((ar_w, ar_h)) = crop.preset.ratio(img_w, img_h, crop.swapped)
                    {
                        crop.rect = Some(fit_crop_to_aspect(rect, img_w, img_h, ar_w, ar_h));
                    }
                }

                if compact_filter_pill(ui, "Grid", crop.show_thirds)
                    .on_hover_text("Toggle rule-of-thirds overlay guides")
                    .clicked()
                {
                    crop.show_thirds = !crop.show_thirds;
                }

                if ui
                    .button("Full")
                    .on_hover_text("Select full image")
                    .clicked()
                {
                    let full = CropRect::full(img_w, img_h);
                    crop.rect = Some(match crop.preset.ratio(img_w, img_h, crop.swapped) {
                        Some((ar_w, ar_h)) => fit_crop_to_aspect(full, img_w, img_h, ar_w, ar_h),
                        None => full,
                    });
                }

                let has_selection = crop.rect.is_some();
                if ui
                    .add_enabled(has_selection, egui::Button::new("Clear"))
                    .on_hover_text("Clear crop selection (Backspace / Delete)")
                    .clicked()
                {
                    crop.rect = None;
                    crop.drag = None;
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    let apply_btn = egui::Button::new(egui::RichText::new("Apply").strong().color(
                        if has_selection {
                            Color32::WHITE
                        } else {
                            TEXT_MUTED
                        },
                    ))
                    .fill(if has_selection {
                        ACTIVE_PILL_BG
                    } else {
                        WELL_BG
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if has_selection { ACCENT } else { BORDER_SUBTLE },
                    ));
                    if ui
                        .add_enabled(has_selection, apply_btn)
                        .on_hover_text("Apply crop in viewer (Enter)")
                        .clicked()
                    {
                        actions.push(UiAction::ApplyCrop);
                    }

                    if ui
                        .button("Cancel")
                        .on_hover_text("Exit Crop Mode (Esc)")
                        .clicked()
                    {
                        actions.push(UiAction::CancelCrop);
                    }

                    if ui
                        .add_enabled(has_selection, egui::Button::new("Save..."))
                        .on_hover_text("Save cropped region directly to a new file")
                        .clicked()
                    {
                        actions.push(UiAction::CropToFile);
                    }

                    if ui
                        .add_enabled(has_selection, egui::Button::new("Copy"))
                        .on_hover_text("Copy cropped region to Clipboard")
                        .clicked()
                    {
                        actions.push(UiAction::CropToClipboard);
                    }
                });
            });
        });
}

fn build_censor_bar(
    ui: &mut egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
    has_modal: bool,
) {
    let Some((img_w, img_h)) = state.image_dimensions else {
        return;
    };
    let can_undo = state.can_edit_undo;
    let Some(censor) = &mut state.censor else {
        return;
    };
    if let Some(r) = censor.rect {
        censor.rect = Some(r.clamped(img_w, img_h));
    }

    let bar_frame = Frame::NONE
        .fill(CHROME_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .inner_margin(Margin::symmetric(10, 6));

    egui::Panel::bottom("censor_bar")
        .min_size(38.0)
        .frame(bar_frame)
        .show(ui, |ui| {
            if has_modal {
                ui.disable();
            }

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);

                for mode in [CensorMode::Pixelate, CensorMode::Blur, CensorMode::Black] {
                    if compact_filter_pill(ui, mode.label(), censor.mode == mode)
                        .on_hover_text(match mode {
                            CensorMode::Pixelate => "Mosaic pixelation censor filter",
                            CensorMode::Blur => "Smooth Gaussian blur censor filter",
                            CensorMode::Black => "Solid opaque black redaction bar",
                        })
                        .clicked()
                    {
                        censor.mode = mode;
                    }
                }

                ui.separator();

                let uses_strength = censor.mode != CensorMode::Black;
                ui.add_enabled_ui(uses_strength, |ui| {
                    ui.label(egui::RichText::new("Strength").small().color(TEXT_MUTED));
                    ui.add(
                        egui::Slider::new(&mut censor.strength, 2..=128)
                            .logarithmic(true)
                            .suffix(" px"),
                    );
                });

                ui.separator();

                let has_selection = censor.rect.is_some();
                if let Some(rect) = censor.rect {
                    ui.label(
                        egui::RichText::new(format!("{} × {} px", rect.width, rect.height))
                            .small()
                            .color(TEXT_PRIMARY),
                    );
                } else {
                    ui.label(
                        egui::RichText::new("Drag on image to select region to censor")
                            .small()
                            .color(TEXT_SECONDARY),
                    );
                }

                if ui
                    .add_enabled(has_selection, egui::Button::new("Clear"))
                    .on_hover_text("Clear selection box (Backspace / Delete)")
                    .clicked()
                {
                    censor.rect = None;
                    censor.drag = None;
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    let apply_btn = egui::Button::new(egui::RichText::new("Apply").strong().color(
                        if has_selection {
                            Color32::WHITE
                        } else {
                            TEXT_MUTED
                        },
                    ))
                    .fill(if has_selection {
                        ACTIVE_PILL_BG
                    } else {
                        WELL_BG
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if has_selection { ACCENT } else { BORDER_SUBTLE },
                    ));
                    if ui
                        .add_enabled(has_selection, apply_btn)
                        .on_hover_text("Apply censor filter to selected box (Enter)")
                        .clicked()
                    {
                        actions.push(UiAction::ApplyCensor);
                    }

                    if ui
                        .button("Done")
                        .on_hover_text("Exit Censor Mode (Esc)")
                        .clicked()
                    {
                        actions.push(UiAction::CancelCensor);
                    }

                    if ui
                        .add_enabled(can_undo, egui::Button::new("Undo"))
                        .on_hover_text("Undo last censor edit (Ctrl+Z)")
                        .clicked()
                    {
                        actions.push(UiAction::EditUndo);
                    }
                });
            });
        });
}

fn compact_filter_pill(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let btn = egui::Button::new(egui::RichText::new(label).small().color(if selected {
        Color32::WHITE
    } else {
        TEXT_SECONDARY
    }))
    .fill(if selected { ACTIVE_PILL_BG } else { WELL_BG })
    .stroke(Stroke::new(
        1.0,
        if selected { ACCENT } else { BORDER_SUBTLE },
    ))
    .corner_radius(CornerRadius::same(5));
    ui.add(btn)
}

fn viewport_image_mapping(
    ui: &egui::Ui,
    viewport_rect: Rect,
    state: &UiState,
    img_w: u32,
    img_h: u32,
) -> Option<ImageScreenMapping> {
    let ppp = ui.ctx().pixels_per_point();
    let (surf_w, surf_h) =
        if state.viewport_surface_size[0] > 0 && state.viewport_surface_size[1] > 0 {
            (
                state.viewport_surface_size[0],
                state.viewport_surface_size[1],
            )
        } else {
            let cr = ui.ctx().content_rect();
            (
                (cr.width() * ppp).round().max(1.0) as u32,
                (cr.height() * ppp).round().max(1.0) as u32,
            )
        };
    let physical_vp =
        crate::render::frame::logical_rect_to_physical(viewport_rect, ppp, surf_w, surf_h);
    let padding_phys = (CROP_VIEWPORT_PADDING_LOGICAL * ppp).round();
    compute_image_screen_mapping(
        physical_vp,
        ppp,
        [img_w, img_h],
        state.zoom_mode,
        state.viewport_pan_offset,
        state.smooth_scaling,
        padding_phys,
    )
}

fn rect_to_screen(mapping: &ImageScreenMapping, r: CropRect) -> Rect {
    let p0 = mapping.image_to_screen(r.x as f32, r.y as f32);
    let p1 = mapping.image_to_screen((r.x + r.width) as f32, (r.y + r.height) as f32);
    Rect::from_min_max(Pos2::new(p0[0], p0[1]), Pos2::new(p1[0], p1[1]))
}

#[allow(clippy::too_many_arguments)]
fn interact_box_selection(
    ui: &egui::Ui,
    viewport_rect: Rect,
    surface_response: &egui::Response,
    mapping: &ImageScreenMapping,
    img_w: u32,
    img_h: u32,
    menu_open: bool,
    has_modal: bool,
    rect_slot: &mut Option<CropRect>,
    drag_slot: &mut Option<CropDragState>,
    ratio_for_drag: impl Fn(bool) -> Option<(f64, f64)>,
) -> (Option<Rect>, bool) {
    let mut screen_rect = rect_slot.map(|r| rect_to_screen(mapping, r));
    let mut double_clicked_inside = false;

    if has_modal || menu_open {
        *drag_slot = None;
        return (screen_rect, false);
    }

    let space_down = ui.input(|i| i.key_down(egui::Key::Space));
    let shift_down = ui.input(|i| i.modifiers.shift);
    let primary_pressed = ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary));
    let primary_down = ui.input(|i| i.pointer.button_down(egui::PointerButton::Primary));
    let press_origin = ui.input(|i| i.pointer.press_origin());
    let pointer_pos = ui
        .ctx()
        .pointer_latest_pos()
        .or_else(|| surface_response.interact_pointer_pos());

    if space_down {
        if surface_response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if !primary_down {
            *drag_slot = None;
        }
        return (screen_rect, false);
    }

    if primary_pressed
        && surface_response.is_pointer_button_down_on()
        && let Some(raw_pos) = press_origin.or(pointer_pos)
        && viewport_rect.contains(raw_pos)
    {
        let start_px = mapping.screen_to_image(raw_pos.x, raw_pos.y);
        let handle = screen_rect
            .and_then(|cs| detect_crop_handle(raw_pos, cs))
            .unwrap_or(CropHandle::NewSelection {
                anchor: [
                    start_px[0].clamp(0.0, img_w as f32),
                    start_px[1].clamp(0.0, img_h as f32),
                ],
            });
        *drag_slot = Some(CropDragState {
            handle,
            press_screen: raw_pos,
            start_px,
            start_rect: *rect_slot,
            moved: false,
        });
    }

    if primary_down
        && let Some(mut drag) = *drag_slot
        && let Some(cur_pos) = pointer_pos
    {
        let is_new = matches!(drag.handle, CropHandle::NewSelection { .. });
        if !drag.moved && (!is_new || (cur_pos - drag.press_screen).length() >= 2.0) {
            drag.moved = true;
        }
        if drag.moved {
            let cur_px = mapping.screen_to_image(cur_pos.x, cur_pos.y);
            let effective_ratio = ratio_for_drag(shift_down);
            let base = drag
                .start_rect
                .unwrap_or_else(|| CropRect::full(img_w, img_h));
            let next_rect = apply_crop_drag(
                base,
                drag.handle,
                drag.start_px,
                cur_px,
                img_w,
                img_h,
                effective_ratio,
            );
            *rect_slot = Some(next_rect);
            screen_rect = Some(rect_to_screen(mapping, next_rect));
        }
        *drag_slot = Some(drag);
    }

    if !primary_down
        && let Some(drag) = drag_slot.take()
        && matches!(drag.handle, CropHandle::NewSelection { .. })
        && !drag.moved
    {
        *rect_slot = None;
        screen_rect = None;
    }

    if surface_response.double_clicked_by(egui::PointerButton::Primary)
        && let Some(pos) = pointer_pos
        && screen_rect.is_some_and(|cs| cs.contains(pos))
    {
        double_clicked_inside = true;
    }

    if let Some(active_drag) = *drag_slot {
        ui.ctx()
            .set_cursor_icon(cursor_for_crop_handle(Some(active_drag.handle)));
    } else if surface_response.hovered()
        && let Some(pos) = pointer_pos
    {
        let hover_handle = screen_rect.and_then(|cs| detect_crop_handle(pos, cs));
        ui.ctx()
            .set_cursor_icon(cursor_for_crop_handle(hover_handle));
    }

    (screen_rect, double_clicked_inside)
}

fn draw_selection_outline_handles_and_badge(
    painter: &egui::Painter,
    viewport_rect: Rect,
    box_screen: Rect,
    show_thirds: bool,
    badge_text: String,
) {
    // Crisp dual-contrast border visible on both bright and dark images.
    painter.rect_stroke(
        box_screen,
        0.0,
        Stroke::new(2.0, Color32::from_rgba_unmultiplied(0, 0, 0, 175)),
        egui::StrokeKind::Outside,
    );
    painter.rect_stroke(
        box_screen,
        0.0,
        Stroke::new(1.25, Color32::from_rgb(246, 248, 252)),
        egui::StrokeKind::Middle,
    );

    if show_thirds && box_screen.width() >= 28.0 && box_screen.height() >= 28.0 {
        let grid_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 78));
        for step in [1.0 / 3.0, 2.0 / 3.0] {
            let x = box_screen.min.x + box_screen.width() * step;
            let y = box_screen.min.y + box_screen.height() * step;
            painter.line_segment(
                [
                    Pos2::new(x, box_screen.min.y),
                    Pos2::new(x, box_screen.max.y),
                ],
                grid_stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(box_screen.min.x, y),
                    Pos2::new(box_screen.max.x, y),
                ],
                grid_stroke,
            );
        }
    }

    let cx = box_screen.center().x;
    let cy = box_screen.center().y;
    let handle_points = [
        Pos2::new(box_screen.min.x, box_screen.min.y),
        Pos2::new(cx, box_screen.min.y),
        Pos2::new(box_screen.max.x, box_screen.min.y),
        Pos2::new(box_screen.max.x, cy),
        Pos2::new(box_screen.max.x, box_screen.max.y),
        Pos2::new(cx, box_screen.max.y),
        Pos2::new(box_screen.min.x, box_screen.max.y),
        Pos2::new(box_screen.min.x, cy),
    ];
    let handle_size = Vec2::splat(7.0);
    let handle_outline = Stroke::new(1.25, Color32::from_rgb(20, 22, 27));
    for center in handle_points {
        let h_rect = Rect::from_center_size(center, handle_size);
        painter.rect(
            h_rect,
            0.0,
            Color32::WHITE,
            handle_outline,
            egui::StrokeKind::Outside,
        );
    }

    let font = FontId::new(11.5, FontFamily::Proportional);
    let galley = painter.layout_no_wrap(badge_text, font, Color32::WHITE);
    let pill_size = galley.size() + Vec2::new(12.0, 6.0);
    let raw_pos = if box_screen.min.y - pill_size.y - 6.0 >= viewport_rect.min.y + 4.0 {
        Pos2::new(box_screen.min.x, box_screen.min.y - pill_size.y - 6.0)
    } else {
        Pos2::new(box_screen.min.x + 8.0, box_screen.min.y + 8.0)
    };
    let clamped_x = raw_pos.x.clamp(
        viewport_rect.min.x + 6.0,
        (viewport_rect.max.x - pill_size.x - 6.0).max(viewport_rect.min.x + 6.0),
    );
    let clamped_y = raw_pos.y.clamp(
        viewport_rect.min.y + 6.0,
        (viewport_rect.max.y - pill_size.y - 6.0).max(viewport_rect.min.y + 6.0),
    );
    let badge_rect = Rect::from_min_size(Pos2::new(clamped_x, clamped_y), pill_size);
    painter.rect(
        badge_rect,
        CornerRadius::same(5),
        Color32::from_rgba_unmultiplied(20, 22, 27, 225),
        Stroke::new(1.0, BORDER_STRONG),
        egui::StrokeKind::Inside,
    );
    painter.galley(badge_rect.min + Vec2::new(6.0, 3.0), galley, Color32::WHITE);
}

fn build_crop_overlay(
    ui: &egui::Ui,
    viewport_rect: Rect,
    surface_response: &egui::Response,
    has_modal: bool,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
) {
    let Some((img_w, img_h)) = state.image_dimensions else {
        return;
    };
    let Some(mapping) = viewport_image_mapping(ui, viewport_rect, state, img_w, img_h) else {
        return;
    };
    let menu_open = state.context_menu_pos.is_some() || egui::Popup::is_any_open(ui.ctx());
    let Some(crop) = &mut state.crop else {
        return;
    };
    if let Some(r) = crop.rect {
        crop.rect = Some(r.clamped(img_w, img_h));
    }

    let preset = crop.preset;
    let swapped = crop.swapped;
    let (crop_screen, double_clicked) = interact_box_selection(
        ui,
        viewport_rect,
        surface_response,
        &mapping,
        img_w,
        img_h,
        menu_open,
        has_modal,
        &mut crop.rect,
        &mut crop.drag,
        |shift_down| {
            if shift_down {
                match preset {
                    CropAspectPreset::Free => Some((1.0, 1.0)),
                    _ => None,
                }
            } else {
                preset.ratio(img_w, img_h, swapped)
            }
        },
    );
    if double_clicked {
        actions.push(UiAction::ApplyCrop);
    }

    let (Some(rect_px), Some(crop_screen)) = (crop.rect, crop_screen) else {
        return;
    };

    // Draw dimmed outer scrim, border, thirds grid, 8 square handles, and live dimensions badge.
    let painter = ui.painter_at(viewport_rect);
    let scrim = Color32::from_rgba_unmultiplied(8, 10, 13, 145);
    let clip = crop_screen.intersect(viewport_rect);

    if clip.is_positive() {
        if clip.min.y > viewport_rect.min.y {
            painter.rect_filled(
                Rect::from_min_max(
                    viewport_rect.min,
                    Pos2::new(viewport_rect.max.x, clip.min.y),
                ),
                0.0,
                scrim,
            );
        }
        if clip.max.y < viewport_rect.max.y {
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(viewport_rect.min.x, clip.max.y),
                    viewport_rect.max,
                ),
                0.0,
                scrim,
            );
        }
        if clip.min.x > viewport_rect.min.x {
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(viewport_rect.min.x, clip.min.y),
                    Pos2::new(clip.min.x, clip.max.y),
                ),
                0.0,
                scrim,
            );
        }
        if clip.max.x < viewport_rect.max.x {
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(clip.max.x, clip.min.y),
                    Pos2::new(viewport_rect.max.x, clip.max.y),
                ),
                0.0,
                scrim,
            );
        }
    } else {
        painter.rect_filled(viewport_rect, 0.0, scrim);
    }

    draw_selection_outline_handles_and_badge(
        &painter,
        viewport_rect,
        crop_screen,
        crop.show_thirds,
        format!("{} × {}", rect_px.width, rect_px.height),
    );
}

fn build_censor_overlay(
    ui: &egui::Ui,
    viewport_rect: Rect,
    surface_response: &egui::Response,
    has_modal: bool,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
) {
    let Some((img_w, img_h)) = state.image_dimensions else {
        return;
    };
    let Some(mapping) = viewport_image_mapping(ui, viewport_rect, state, img_w, img_h) else {
        return;
    };
    let menu_open = state.context_menu_pos.is_some() || egui::Popup::is_any_open(ui.ctx());
    let Some(censor) = &mut state.censor else {
        return;
    };
    if let Some(r) = censor.rect {
        censor.rect = Some(r.clamped(img_w, img_h));
    }

    let (box_screen, double_clicked) = interact_box_selection(
        ui,
        viewport_rect,
        surface_response,
        &mapping,
        img_w,
        img_h,
        menu_open,
        has_modal,
        &mut censor.rect,
        &mut censor.drag,
        |shift_down| shift_down.then_some((1.0, 1.0)),
    );
    if double_clicked {
        actions.push(UiAction::ApplyCensor);
    }

    let (Some(rect_px), Some(box_screen)) = (censor.rect, box_screen) else {
        return;
    };

    let painter = ui.painter_at(viewport_rect);
    let badge = match censor.mode {
        CensorMode::Black => format!("Black  ({} × {})", rect_px.width, rect_px.height),
        CensorMode::Pixelate | CensorMode::Blur => format!(
            "{} · {} px  ({} × {})",
            censor.mode.label(),
            censor.strength,
            rect_px.width,
            rect_px.height
        ),
    };
    draw_selection_outline_handles_and_badge(&painter, viewport_rect, box_screen, false, badge);
}

fn detect_crop_handle(pos: Pos2, crop_rect: Rect) -> Option<CropHandle> {
    let corner_r = 10.0f32;
    let mid_r = 10.0f32;
    let edge_band = 6.0f32;

    let corners = [
        (CropHandle::NW, Pos2::new(crop_rect.min.x, crop_rect.min.y)),
        (CropHandle::NE, Pos2::new(crop_rect.max.x, crop_rect.min.y)),
        (CropHandle::SE, Pos2::new(crop_rect.max.x, crop_rect.max.y)),
        (CropHandle::SW, Pos2::new(crop_rect.min.x, crop_rect.max.y)),
    ];
    let mut best_corner: Option<(CropHandle, f32)> = None;
    for (handle, pt) in corners {
        let dx = pos.x - pt.x;
        let dy = pos.y - pt.y;
        let d2 = dx * dx + dy * dy;
        if dx.abs() <= corner_r
            && dy.abs() <= corner_r
            && best_corner.is_none_or(|(_, best)| d2 < best)
        {
            best_corner = Some((handle, d2));
        }
    }
    if let Some((handle, _)) = best_corner {
        return Some(handle);
    }

    let cx = crop_rect.center().x;
    let cy = crop_rect.center().y;
    let mids = [
        (CropHandle::N, Pos2::new(cx, crop_rect.min.y)),
        (CropHandle::E, Pos2::new(crop_rect.max.x, cy)),
        (CropHandle::S, Pos2::new(cx, crop_rect.max.y)),
        (CropHandle::W, Pos2::new(crop_rect.min.x, cy)),
    ];
    let mut best_mid: Option<(CropHandle, f32)> = None;
    for (handle, pt) in mids {
        let dx = pos.x - pt.x;
        let dy = pos.y - pt.y;
        let d2 = dx * dx + dy * dy;
        if dx.abs() <= mid_r && dy.abs() <= mid_r && best_mid.is_none_or(|(_, best)| d2 < best) {
            best_mid = Some((handle, d2));
        }
    }
    if let Some((handle, _)) = best_mid {
        return Some(handle);
    }

    let in_x_span = pos.x >= crop_rect.min.x && pos.x <= crop_rect.max.x;
    let in_y_span = pos.y >= crop_rect.min.y && pos.y <= crop_rect.max.y;
    let mut best_edge: Option<(CropHandle, f32)> = None;
    if in_x_span {
        let dn = (pos.y - crop_rect.min.y).abs();
        if dn <= edge_band {
            best_edge = Some((CropHandle::N, dn));
        }
        let ds = (pos.y - crop_rect.max.y).abs();
        if ds <= edge_band && best_edge.is_none_or(|(_, b)| ds < b) {
            best_edge = Some((CropHandle::S, ds));
        }
    }
    if in_y_span {
        let dw = (pos.x - crop_rect.min.x).abs();
        if dw <= edge_band && best_edge.is_none_or(|(_, b)| dw < b) {
            best_edge = Some((CropHandle::W, dw));
        }
        let de = (pos.x - crop_rect.max.x).abs();
        if de <= edge_band && best_edge.is_none_or(|(_, b)| de < b) {
            best_edge = Some((CropHandle::E, de));
        }
    }
    if let Some((handle, _)) = best_edge {
        return Some(handle);
    }

    if crop_rect.contains(pos) {
        return Some(CropHandle::Move);
    }
    None
}

fn cursor_for_crop_handle(handle: Option<CropHandle>) -> egui::CursorIcon {
    match handle {
        Some(CropHandle::NW | CropHandle::SE) => egui::CursorIcon::ResizeNwSe,
        Some(CropHandle::NE | CropHandle::SW) => egui::CursorIcon::ResizeNeSw,
        Some(CropHandle::N | CropHandle::S) => egui::CursorIcon::ResizeVertical,
        Some(CropHandle::E | CropHandle::W) => egui::CursorIcon::ResizeHorizontal,
        Some(CropHandle::Move) => egui::CursorIcon::Move,
        Some(CropHandle::NewSelection { .. }) | None => egui::CursorIcon::Crosshair,
    }
}

fn build_resize_modal(ui: &egui::Ui, state: &mut UiState, actions: &mut Vec<UiAction>) {
    let Some(modal) = &mut state.resize_modal else {
        return;
    };

    let screen_rect = ui.ctx().content_rect();
    egui::Area::new(ui.scope_id().with("resize_backdrop"))
        .order(egui::Order::Middle)
        .fade_in(false)
        .fixed_pos(screen_rect.min)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            let (rect, _) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 165));
        });

    let mut apply_now = false;
    let mut cancel_now = ui.input(|i| i.key_pressed(egui::Key::Escape));

    egui::Area::new(ui.scope_id().with("resize_modal"))
        .order(egui::Order::Foreground)
        .fade_in(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            Frame::window(ui.style())
                .fill(POPUP_BG)
                .stroke(Stroke::new(1.0, BORDER_STRONG))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(360.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Resize Image")
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} × {} px",
                                    modal.orig_w, modal.orig_h
                                ))
                                .small()
                                .color(TEXT_MUTED),
                            );
                        });
                    });
                    ui.separator();
                    ui.add_space(8.0);

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if compact_filter_pill(ui, "Pixels", !modal.use_percent).clicked() {
                            modal.use_percent = false;
                        }
                        if compact_filter_pill(ui, "Percent", modal.use_percent).clicked() {
                            modal.use_percent = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.checkbox(&mut modal.lock_aspect, "Lock aspect");
                        });
                    });
                    ui.add_space(8.0);

                    if modal.use_percent {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Width %").color(TEXT_SECONDARY));
                            let pw_resp = ui.add(
                                egui::DragValue::new(&mut modal.percent_w)
                                    .speed(0.5)
                                    .range(1.0..=1000.0)
                                    .suffix("%"),
                            );
                            if modal.request_focus {
                                pw_resp.request_focus();
                                modal.request_focus = false;
                            }
                            ui.add_space(12.0);
                            ui.label(egui::RichText::new("Height %").color(TEXT_SECONDARY));
                            let ph_resp = ui.add(
                                egui::DragValue::new(&mut modal.percent_h)
                                    .speed(0.5)
                                    .range(1.0..=1000.0)
                                    .suffix("%"),
                            );
                            if pw_resp.changed() {
                                if modal.lock_aspect {
                                    modal.percent_h = modal.percent_w;
                                }
                                modal.width =
                                    ((f64::from(modal.orig_w) * f64::from(modal.percent_w) / 100.0)
                                        .round() as u32)
                                        .clamp(1, MAX_EDIT_DIMENSION);
                                modal.height =
                                    ((f64::from(modal.orig_h) * f64::from(modal.percent_h) / 100.0)
                                        .round() as u32)
                                        .clamp(1, MAX_EDIT_DIMENSION);
                            } else if ph_resp.changed() {
                                if modal.lock_aspect {
                                    modal.percent_w = modal.percent_h;
                                }
                                modal.width =
                                    ((f64::from(modal.orig_w) * f64::from(modal.percent_w) / 100.0)
                                        .round() as u32)
                                        .clamp(1, MAX_EDIT_DIMENSION);
                                modal.height =
                                    ((f64::from(modal.orig_h) * f64::from(modal.percent_h) / 100.0)
                                        .round() as u32)
                                        .clamp(1, MAX_EDIT_DIMENSION);
                            }
                        });
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Width").color(TEXT_SECONDARY));
                            let w_resp = ui.add(
                                egui::DragValue::new(&mut modal.width)
                                    .speed(1.0)
                                    .range(1..=MAX_EDIT_DIMENSION)
                                    .suffix(" px"),
                            );
                            if modal.request_focus {
                                w_resp.request_focus();
                                modal.request_focus = false;
                            }
                            ui.add_space(12.0);
                            ui.label(egui::RichText::new("Height").color(TEXT_SECONDARY));
                            let h_resp = ui.add(
                                egui::DragValue::new(&mut modal.height)
                                    .speed(1.0)
                                    .range(1..=MAX_EDIT_DIMENSION)
                                    .suffix(" px"),
                            );
                            if w_resp.changed() {
                                modal.width = modal.width.clamp(1, MAX_EDIT_DIMENSION);
                                if modal.lock_aspect {
                                    modal.height =
                                        ((f64::from(modal.width) * f64::from(modal.orig_h)
                                            / f64::from(modal.orig_w))
                                        .round() as u32)
                                            .clamp(1, MAX_EDIT_DIMENSION);
                                }
                                modal.percent_w = (modal.width as f32 / modal.orig_w as f32
                                    * 100.0)
                                    .clamp(1.0, 1000.0);
                                modal.percent_h = (modal.height as f32 / modal.orig_h as f32
                                    * 100.0)
                                    .clamp(1.0, 1000.0);
                            } else if h_resp.changed() {
                                modal.height = modal.height.clamp(1, MAX_EDIT_DIMENSION);
                                if modal.lock_aspect {
                                    modal.width =
                                        ((f64::from(modal.height) * f64::from(modal.orig_w)
                                            / f64::from(modal.orig_h))
                                        .round() as u32)
                                            .clamp(1, MAX_EDIT_DIMENSION);
                                }
                                modal.percent_w = (modal.width as f32 / modal.orig_w as f32
                                    * 100.0)
                                    .clamp(1.0, 1000.0);
                                modal.percent_h = (modal.height as f32 / modal.orig_h as f32
                                    * 100.0)
                                    .clamp(1.0, 1000.0);
                            }
                        });
                    }

                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Scale").small().color(TEXT_MUTED));
                        for pct in [25u32, 50, 75, 150, 200] {
                            if compact_filter_pill(ui, &format!("{pct}%"), false).clicked() {
                                modal.width = ((f64::from(modal.orig_w) * f64::from(pct) / 100.0)
                                    .round() as u32)
                                    .clamp(1, MAX_EDIT_DIMENSION);
                                modal.height = ((f64::from(modal.orig_h) * f64::from(pct) / 100.0)
                                    .round()
                                    as u32)
                                    .clamp(1, MAX_EDIT_DIMENSION);
                                modal.percent_w = pct as f32;
                                modal.percent_h = pct as f32;
                            }
                        }
                    });

                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Filter").small().color(TEXT_MUTED));
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                            for filter in ResizeFilter::ALL {
                                let short = match filter {
                                    ResizeFilter::Lanczos3 => "Lanczos3",
                                    ResizeFilter::CatmullRom => "Catmull-Rom",
                                    ResizeFilter::Triangle => "Bilinear",
                                    ResizeFilter::Nearest => "Nearest",
                                };
                                if compact_filter_pill(ui, short, modal.filter == filter)
                                    .on_hover_text(filter.label())
                                    .clicked()
                                {
                                    modal.filter = filter;
                                }
                            }
                        });
                    });

                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(format!(
                            "Output: {} × {} px",
                            modal.width, modal.height
                        ))
                        .small()
                        .color(ACCENT),
                    );

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let resize_btn = egui::Button::new(
                                egui::RichText::new("Resize").strong().color(Color32::WHITE),
                            )
                            .fill(ACTIVE_PILL_BG)
                            .stroke(Stroke::new(1.0, ACCENT));
                            if ui.add(resize_btn).clicked() {
                                apply_now = true;
                            }
                            let cancel_resp = ui.button("Cancel");
                            if cancel_resp.clicked() {
                                cancel_now = true;
                            } else if !cancel_resp.has_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                apply_now = true;
                            }
                        });
                    });
                });
        });

    if cancel_now {
        actions.push(UiAction::CancelResize);
    } else if apply_now {
        actions.push(UiAction::ApplyResize {
            width: modal.width,
            height: modal.height,
            filter: modal.filter,
        });
    }
}

fn build_unsaved_modal(ui: &egui::Ui, state: &mut UiState, actions: &mut Vec<UiAction>) {
    let Some(modal) = state.unsaved_modal.clone() else {
        return;
    };

    let screen_rect = ui.ctx().content_rect();
    egui::Area::new(ui.scope_id().with("unsaved_backdrop"))
        .order(egui::Order::Middle)
        .fade_in(false)
        .fixed_pos(screen_rect.min)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            let (rect, _) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 165));
        });

    let mut chosen: Option<UiAction> = None;
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        chosen = Some(UiAction::UnsavedCancel);
    }

    egui::Area::new(ui.scope_id().with("unsaved_modal"))
        .order(egui::Order::Foreground)
        .fade_in(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            Frame::window(ui.style())
                .fill(POPUP_BG)
                .stroke(Stroke::new(1.0, BORDER_STRONG))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(400.0);
                    ui.label(
                        egui::RichText::new("Unsaved Changes")
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.separator();
                    ui.add_space(8.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!(
                                "\"{}\" has unsaved edits. Save before {}?",
                                modal.display_name, modal.action_description
                            ))
                            .color(TEXT_SECONDARY),
                        )
                        .wrap(),
                    );
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if modal.can_save_in_place {
                                let save_btn = egui::Button::new(
                                    egui::RichText::new("Save").strong().color(Color32::WHITE),
                                )
                                .fill(ACTIVE_PILL_BG)
                                .stroke(Stroke::new(1.0, ACCENT));
                                if ui.add(save_btn).clicked() {
                                    chosen = Some(UiAction::UnsavedSave);
                                }
                            }
                            if ui.button("Save As...").clicked() {
                                chosen = Some(UiAction::UnsavedSaveAs);
                            }
                            let discard_btn = egui::Button::new(
                                egui::RichText::new("Discard")
                                    .color(Color32::from_rgb(235, 118, 118)),
                            );
                            if ui.add(discard_btn).clicked() {
                                chosen = Some(UiAction::UnsavedDiscard);
                            }
                            if ui.button("Cancel").clicked() {
                                chosen = Some(UiAction::UnsavedCancel);
                            }
                        });
                    });
                });
        });

    if let Some(action) = chosen {
        actions.push(action);
    }
}

fn build_windows_integration_modal(
    ui: &egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
) {
    let Some(integ) = &state.windows_integration else {
        return;
    };

    let screen_rect = ui.ctx().content_rect();
    egui::Area::new(ui.scope_id().with("windows_integration_backdrop"))
        .order(egui::Order::Middle)
        .fade_in(false)
        .fixed_pos(screen_rect.min)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            let (rect, _) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 165));
        });

    let mut close_now = ui.input(|i| i.key_pressed(egui::Key::Escape));

    egui::Area::new(ui.scope_id().with("windows_integration_modal"))
        .order(egui::Order::Foreground)
        .fade_in(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            Frame::window(ui.style())
                .fill(POPUP_BG)
                .stroke(Stroke::new(1.0, BORDER_STRONG))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(450.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Windows Integration")
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(ui, Icon::Close, Vec2::splat(22.0), false, true, "Close")
                                .clicked()
                            {
                                close_now = true;
                            }
                            ui.label(
                                egui::RichText::new(env!("QUICKLIME_VERSION"))
                                    .small()
                                    .color(TEXT_MUTED),
                            );
                        });
                    });
                    ui.separator();
                    ui.add_space(6.0);

                    if !integ.status.exe_path.is_empty() {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&integ.status.exe_path)
                                    .monospace()
                                    .small()
                                    .color(TEXT_MUTED),
                            )
                            .truncate(),
                        );
                        ui.add_space(8.0);
                    }

                    // 1. Image File Associations
                    integration_card(
                        ui,
                        "Image File Associations",
                        "Registers HKCU Open With & Default Apps entries for supported image formats.",
                        integ.status.images_registered,
                        integ.status.images_path_matches,
                        |ui| {
                            if integ.status.images_registered && !integ.status.images_path_matches {
                                if ui.button("Update Path").clicked() {
                                    actions.push(UiAction::SetImageAssociations(true));
                                }
                                if ui.button("Remove").clicked() {
                                    actions.push(UiAction::SetImageAssociations(false));
                                }
                            } else if integ.status.images_registered {
                                if ui.button("Open Default Apps").clicked() {
                                    actions.push(UiAction::OpenWindowsDefaultApps);
                                }
                                if ui.button("Remove").clicked() {
                                    actions.push(UiAction::SetImageAssociations(false));
                                }
                            } else {
                                if ui.button("Register").clicked() {
                                    actions.push(UiAction::SetImageAssociations(true));
                                }
                            }
                        },
                    );
                    ui.add_space(8.0);

                    // 2. Archive Context Menu (WinRAR-safe)
                    integration_card(
                        ui,
                        "Archive Right-Click Menu",
                        "Adds \"Open with Quicklime\" for .zip, .cbz, .7z, .cb7, .rar, .cbr without altering WinRAR/default handlers.",
                        integ.status.archive_menu_registered,
                        integ.status.archive_menu_path_matches,
                        |ui| {
                            if integ.status.archive_menu_registered
                                && !integ.status.archive_menu_path_matches
                            {
                                if ui.button("Update Path").clicked() {
                                    actions.push(UiAction::SetArchiveContextMenu(true));
                                }
                                if ui.button("Remove").clicked() {
                                    actions.push(UiAction::SetArchiveContextMenu(false));
                                }
                            } else if integ.status.archive_menu_registered {
                                if ui.button("Remove").clicked() {
                                    actions.push(UiAction::SetArchiveContextMenu(false));
                                }
                            } else if ui.button("Enable").clicked() {
                                actions.push(UiAction::SetArchiveContextMenu(true));
                            }
                        },
                    );
                    ui.add_space(8.0);

                    // 3. Folder Context Menu
                    integration_card(
                        ui,
                        "Folder Right-Click Menu",
                        "Adds \"Open in Quicklime\" to folders and folder backgrounds.",
                        integ.status.folder_menu_registered,
                        integ.status.folder_menu_path_matches,
                        |ui| {
                            if integ.status.folder_menu_registered
                                && !integ.status.folder_menu_path_matches
                            {
                                if ui.button("Update Path").clicked() {
                                    actions.push(UiAction::SetFolderContextMenu(true));
                                }
                                if ui.button("Remove").clicked() {
                                    actions.push(UiAction::SetFolderContextMenu(false));
                                }
                            } else if integ.status.folder_menu_registered {
                                if ui.button("Remove").clicked() {
                                    actions.push(UiAction::SetFolderContextMenu(false));
                                }
                            } else if ui.button("Enable").clicked() {
                                actions.push(UiAction::SetFolderContextMenu(true));
                            }
                        },
                    );

                    if let Some(err) = &integ.error_message {
                        ui.add_space(8.0);
                        ui.colored_label(Color32::from_rgb(235, 118, 118), err);
                    } else if let Some(msg) = &integ.status_message {
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new(msg).color(ACCENT));
                    }

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Done").clicked() {
                                close_now = true;
                            }
                        });
                    });
                });
        });

    if close_now {
        actions.push(UiAction::CloseWindowsIntegration);
    }
}

fn integration_card(
    ui: &mut egui::Ui,
    title: &str,
    description: &str,
    registered: bool,
    path_matches: bool,
    add_buttons: impl FnOnce(&mut egui::Ui),
) {
    Frame::NONE
        .fill(WELL_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(title).strong().color(TEXT_PRIMARY));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (badge, color) = if registered && path_matches {
                        ("Active", ACCENT)
                    } else if registered {
                        ("Path Differs", Color32::from_rgb(235, 185, 95))
                    } else {
                        ("Off", TEXT_MUTED)
                    };
                    ui.label(egui::RichText::new(badge).small().color(color));
                });
            });
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(description)
                        .small()
                        .color(TEXT_SECONDARY),
                )
                .wrap(),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                add_buttons(ui);
            });
        });
}

/// Formats a byte count into a compact human-readable size string.
pub fn format_file_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, Rect};

    use super::detect_crop_handle;
    use crate::ops::CropHandle;

    #[test]
    fn crop_handle_hit_test_picks_nearest_corner_and_edge_even_on_small_rects() {
        let large = Rect::from_min_max(Pos2::new(100.0, 100.0), Pos2::new(400.0, 300.0));
        assert_eq!(
            detect_crop_handle(Pos2::new(100.0, 100.0), large),
            Some(CropHandle::NW)
        );
        assert_eq!(
            detect_crop_handle(Pos2::new(250.0, 100.0), large),
            Some(CropHandle::N)
        );
        assert_eq!(
            detect_crop_handle(Pos2::new(400.0, 100.0), large),
            Some(CropHandle::NE)
        );
        assert_eq!(
            detect_crop_handle(Pos2::new(400.0, 200.0), large),
            Some(CropHandle::E)
        );
        assert_eq!(
            detect_crop_handle(Pos2::new(400.0, 300.0), large),
            Some(CropHandle::SE)
        );
        assert_eq!(
            detect_crop_handle(Pos2::new(250.0, 300.0), large),
            Some(CropHandle::S)
        );
        assert_eq!(
            detect_crop_handle(Pos2::new(100.0, 300.0), large),
            Some(CropHandle::SW)
        );
        assert_eq!(
            detect_crop_handle(Pos2::new(100.0, 200.0), large),
            Some(CropHandle::W)
        );
        assert_eq!(
            detect_crop_handle(Pos2::new(250.0, 200.0), large),
            Some(CropHandle::Move)
        );
        assert_eq!(detect_crop_handle(Pos2::new(20.0, 20.0), large), None);

        // On a small 12x12 box where corner radii overlap, clicking SE picks SE rather than NW.
        let small = Rect::from_min_max(Pos2::new(100.0, 100.0), Pos2::new(112.0, 112.0));
        assert_eq!(
            detect_crop_handle(Pos2::new(113.0, 113.0), small),
            Some(CropHandle::SE)
        );
        assert_eq!(
            detect_crop_handle(Pos2::new(99.0, 99.0), small),
            Some(CropHandle::NW)
        );
        assert_eq!(
            detect_crop_handle(Pos2::new(113.0, 99.0), small),
            Some(CropHandle::NE)
        );
        assert_eq!(
            detect_crop_handle(Pos2::new(99.0, 113.0), small),
            Some(CropHandle::SW)
        );
    }
}
