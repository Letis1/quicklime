pub mod icons;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Frame, Margin, Stroke, Vec2,
};

use self::icons::{Icon, drag_icon_button, draw_icon, icon_button};
use crate::render::ZoomMode;
use crate::settings::{
    FILES_SIDEBAR_DEFAULT_WIDTH, FILES_SIDEBAR_MAX_WIDTH, FILES_SIDEBAR_MIN_WIDTH,
    INFO_PANEL_DEFAULT_WIDTH, INFO_PANEL_MAX_WIDTH, INFO_PANEL_MIN_WIDTH,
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
    CopyImage,
    StartDragOut,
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
    pub opening_label: Option<String>,
    pub loading: bool,
    pub error_title: Option<String>,
    pub error_message: Option<String>,
    pub anim_frame_index: usize,
    pub anim_frame_count: usize,
    pub anim_playing: bool,
    pub anim_is_multi_page: bool,
    pub can_delete_entry: bool,
    pub can_resort: bool,
    pub sort_order: FolderSortOrder,
    pub match_explorer_sort: bool,
    pub sort_matched_explorer: bool,
    pub undo_delete_name: Option<String>,
    pub file_op_label: Option<&'static str>,
    pub toast: Option<Toast>,
    pub password_prompt: Option<PasswordPromptState>,
    pub delete_confirm: Option<DeleteConfirmState>,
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
            opening_label: None,
            loading: false,
            error_title: None,
            error_message: None,
            anim_frame_index: 0,
            anim_frame_count: 0,
            anim_playing: false,
            anim_is_multi_page: false,
            can_delete_entry: false,
            can_resort: false,
            sort_order: FolderSortOrder::default(),
            match_explorer_sort: true,
            sort_matched_explorer: false,
            undo_delete_name: None,
            file_op_label: None,
            toast: None,
            password_prompt: None,
            delete_confirm: None,
        }
    }
}

impl UiState {
    /// Returns true when a modal overlay is currently open.
    pub fn has_modal(&self) -> bool {
        self.password_prompt.is_some() || self.delete_confirm.is_some()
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
    pub canvas_drag_delta: egui::Vec2,
}

/// Configures Quicklime's dark, low-glare desktop theme on `ctx`.
pub fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Color32::from_rgb(28, 30, 35);
    visuals.window_fill = Color32::from_rgb(32, 34, 40);
    visuals.extreme_bg_color = Color32::from_rgb(20, 21, 25);
    visuals.faint_bg_color = Color32::from_rgb(36, 39, 46);

    let border = Stroke::new(1.0, Color32::from_rgb(48, 52, 61));
    visuals.widgets.noninteractive.bg_stroke = border;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(205, 210, 220));
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(38, 41, 48);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(34, 37, 44);
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.inactive.corner_radius = CornerRadius::same(4);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(52, 57, 68);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(88, 102, 130));
    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);
    visuals.widgets.active.bg_fill = Color32::from_rgb(66, 86, 122);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, Color32::from_rgb(122, 152, 206));
    visuals.widgets.active.corner_radius = CornerRadius::same(4);
    visuals.selection.bg_fill = Color32::from_rgb(56, 84, 132);
    visuals.selection.stroke = Stroke::new(1.0, Color32::from_rgb(140, 174, 232));

    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.visuals = visuals;
        style.spacing.item_spacing = Vec2::new(6.0, 4.0);
        style.spacing.button_padding = Vec2::new(8.0, 4.0);
    });
    configure_fonts(ctx);
}

/// Loads native operating-system UI, symbol, monospace, and CJK fallback fonts into `ctx`.
pub fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::empty();

    let (prop_candidates, sym_candidates, mono_candidates, cjk_candidates) =
        system_font_candidates();

    let prop_key = load_first_font(&mut fonts, "ui_proportional", &prop_candidates);
    let sym_key = load_first_font(&mut fonts, "ui_symbols", &sym_candidates);
    let mono_key = load_first_font(&mut fonts, "ui_monospace", &mono_candidates);
    let cjk_key = load_first_font(&mut fonts, "ui_cjk", &cjk_candidates);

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

fn load_first_font(
    fonts: &mut FontDefinitions,
    key: &str,
    candidates: &[PathBuf],
) -> Option<String> {
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert(key.to_owned(), Arc::new(FontData::from_owned(bytes)));
            return Some(key.to_owned());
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
    let can_navigate = state.entry_count > 1;
    let has_image = state.image_dimensions.is_some();
    let has_modal = state.has_modal();

    if !state.fullscreen {
        let toolbar_frame = Frame::NONE
            .fill(Color32::from_rgb(28, 30, 35))
            .inner_margin(Margin::symmetric(8, 4));
        let tool_btn_size = Vec2::splat(26.0);

        egui::Panel::top("top_toolbar")
            .exact_size(36.0)
            .frame(toolbar_frame)
            .show(ui, |ui| {
                if has_modal {
                    ui.disable();
                }
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;

                    if icon_button(
                        ui,
                        Icon::SidebarLeft,
                        tool_btn_size,
                        state.files_sidebar_open,
                        true,
                        "Files & archive tree (B)",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ToggleFilesSidebar);
                    }

                    ui.separator();

                    if icon_button(
                        ui,
                        Icon::FolderOpen,
                        tool_btn_size,
                        false,
                        true,
                        "Open image, archive, or folder (Ctrl+O)",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::OpenFileDialog);
                    }

                    ui.separator();

                    if icon_button(
                        ui,
                        Icon::ChevronLeft,
                        tool_btn_size,
                        false,
                        can_navigate,
                        "Previous image (Left / Wheel Up)",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::PrevImage);
                    }
                    if icon_button(
                        ui,
                        Icon::ChevronRight,
                        tool_btn_size,
                        false,
                        can_navigate,
                        "Next image (Right / Wheel Down)",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::NextImage);
                    }

                    ui.separator();

                    if icon_button(
                        ui,
                        Icon::ZoomOut,
                        tool_btn_size,
                        false,
                        has_image,
                        "Zoom out (-)",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ZoomOut);
                    }
                    if icon_button(
                        ui,
                        Icon::ZoomShrinkToFit,
                        tool_btn_size,
                        has_image && state.zoom_mode == ZoomMode::ShrinkToFit,
                        has_image,
                        "Shrink to fit (0 / /)",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ZoomShrinkToFit);
                    }
                    if icon_button(
                        ui,
                        Icon::ZoomFitWindow,
                        tool_btn_size,
                        has_image && state.zoom_mode == ZoomMode::FitToWindow,
                        has_image,
                        "Fit to window — scale up & down (Shift+0)",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ZoomFitWindow);
                    }
                    if icon_button(
                        ui,
                        Icon::ZoomActual,
                        tool_btn_size,
                        has_image && state.zoom_mode == ZoomMode::ActualSize,
                        has_image,
                        "Actual size 100% (1 / *)",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ZoomActual);
                    }
                    if icon_button(
                        ui,
                        Icon::ZoomIn,
                        tool_btn_size,
                        false,
                        has_image,
                        "Zoom in (+)",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ZoomIn);
                    }
                    if icon_button(
                        ui,
                        Icon::Smooth,
                        tool_btn_size,
                        state.smooth_scaling,
                        true,
                        "Smooth scaling (S) — off for crisp pixels",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ToggleSmooth);
                    }

                    ui.separator();

                    if icon_button(
                        ui,
                        Icon::Copy,
                        tool_btn_size,
                        false,
                        has_image,
                        "Copy image to clipboard (Ctrl+C)",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::CopyImage);
                    }
                    if drag_icon_button(
                        ui,
                        Icon::DragOut,
                        tool_btn_size,
                        has_image,
                        "Drag file out to another app (or Alt+Drag image)",
                    )
                    .drag_started_by(egui::PointerButton::Primary)
                    {
                        actions.push(UiAction::StartDragOut);
                    }

                    ui.separator();

                    let can_delete_now = state.can_delete_entry
                        && state.entry_count > 0
                        && state.file_op_label.is_none();
                    let delete_tip = if state.archive_format.is_some() {
                        "Delete is disabled inside archives"
                    } else if state.entry_count > 0 && !state.can_delete_entry {
                        "Delete is only available for files on disk"
                    } else {
                        "Move to Recycle Bin (Delete; Shift+Delete for permanent)"
                    };
                    if icon_button(
                        ui,
                        Icon::Trash,
                        tool_btn_size,
                        false,
                        can_delete_now,
                        delete_tip,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::DeleteImage);
                    }

                    let can_undo_now =
                        state.undo_delete_name.is_some() && state.file_op_label.is_none();
                    let undo_tip = match &state.undo_delete_name {
                        Some(name) => format!("Restore {name} from Recycle Bin (Ctrl+Z)"),
                        None => "Restore last deleted image (Ctrl+Z)".to_owned(),
                    };
                    if icon_button(
                        ui,
                        Icon::Undo,
                        tool_btn_size,
                        false,
                        can_undo_now,
                        &undo_tip,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::RestoreLastDeleted);
                    }

                    ui.separator();

                    let sort_tip = if state.can_resort {
                        if state.sort_matched_explorer {
                            format!(
                                "Sort: {} ({}) — matched Explorer",
                                state.sort_order.key.label(),
                                state.sort_order.direction.short_label()
                            )
                        } else {
                            format!(
                                "Sort: {} ({})",
                                state.sort_order.key.label(),
                                state.sort_order.direction.short_label()
                            )
                        }
                    } else {
                        "Sort order is available for folders".to_owned()
                    };
                    let sort_resp = icon_button(
                        ui,
                        Icon::Sort,
                        tool_btn_size,
                        false,
                        state.can_resort,
                        &sort_tip,
                    );
                    if state.can_resort && !has_modal {
                        egui::Popup::menu(&sort_resp).show(|ui| {
                            ui.set_min_width(190.0);
                            for key in [
                                SortKey::Name,
                                SortKey::DateModified,
                                SortKey::Size,
                                SortKey::Type,
                            ] {
                                if ui
                                    .selectable_label(state.sort_order.key == key, key.label())
                                    .clicked()
                                {
                                    actions.push(UiAction::SetSortKey(key));
                                }
                            }
                            ui.separator();
                            for dir in [SortDirection::Ascending, SortDirection::Descending] {
                                if ui
                                    .selectable_label(
                                        state.sort_order.direction == dir,
                                        dir.label(),
                                    )
                                    .clicked()
                                {
                                    actions.push(UiAction::SetSortDirection(dir));
                                }
                            }
                            ui.separator();
                            let mut match_exp = state.match_explorer_sort;
                            if ui
                                .checkbox(&mut match_exp, "Match Explorer sort on open")
                                .clicked()
                            {
                                actions.push(UiAction::ToggleMatchExplorerSort);
                            }
                        });
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if icon_button(
                            ui,
                            Icon::Fullscreen,
                            tool_btn_size,
                            false,
                            true,
                            "Toggle fullscreen (F / F11)",
                        )
                        .clicked()
                        {
                            actions.push(UiAction::ToggleFullscreen);
                        }

                        if icon_button(
                            ui,
                            Icon::Info,
                            tool_btn_size,
                            state.info_panel_open,
                            true,
                            "Image info (I)",
                        )
                        .clicked()
                        {
                            actions.push(UiAction::ToggleInfoPanel);
                        }
                    });
                });
            });

        let status_frame = Frame::NONE
            .fill(Color32::from_rgb(26, 28, 33))
            .inner_margin(Margin::symmetric(10, 3));

        egui::Panel::bottom("status_bar")
            .exact_size(30.0)
            .frame(status_frame)
            .show(ui, |ui| {
                if has_modal {
                    ui.disable();
                }
                ui.horizontal_centered(|ui| {
                    let file_label = state
                        .display_name
                        .as_deref()
                        .or_else(|| {
                            state
                                .active_path
                                .as_deref()
                                .and_then(|p| p.file_name())
                                .and_then(|n| n.to_str())
                        })
                        .unwrap_or("No image open");

                    if state.entry_count > 0 {
                        ui.label(format!(
                            "{file_label} ({}/{})",
                            state.entry_index + 1,
                            state.entry_count
                        ));
                    } else {
                        ui.label(file_label);
                    }

                    if let Some(arch_fmt) = state.archive_format {
                        ui.weak(format!("[{arch_fmt}]"));
                    }

                    if let Some((w, h)) = state.image_dimensions {
                        ui.separator();
                        ui.label(format!("{w} x {h}"));
                    }

                    if let Some(size) = state.file_size {
                        ui.separator();
                        ui.label(format_file_size(size));
                    }

                    if let Some(fmt) = state.format_name {
                        ui.separator();
                        ui.label(fmt);
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(format!("{:.0}%", state.zoom_percent));
                        ui.separator();

                        let status_text = if let Some(file_op) = state.file_op_label {
                            file_op
                        } else if let Some(opening) = &state.opening_label {
                            opening.as_str()
                        } else if state.loading {
                            "Loading..."
                        } else if state.error_message.is_some() {
                            "Error"
                        } else {
                            "Ready"
                        };
                        ui.label(status_text);

                        if state.anim_frame_count > 1 {
                            ui.separator();
                            let media_btn_size = Vec2::splat(22.0);
                            let next_tip = if state.anim_is_multi_page {
                                "Next page (.)"
                            } else {
                                "Next animation frame (.)"
                            };
                            if icon_button(
                                ui,
                                Icon::StepForward,
                                media_btn_size,
                                false,
                                true,
                                next_tip,
                            )
                            .clicked()
                            {
                                actions.push(UiAction::AnimStepNext);
                            }
                            if !state.anim_is_multi_page {
                                let (play_icon, play_tip) = if state.anim_playing {
                                    (Icon::Pause, "Pause animation (P)")
                                } else {
                                    (Icon::Play, "Play animation (P)")
                                };
                                if icon_button(ui, play_icon, media_btn_size, false, true, play_tip)
                                    .clicked()
                                {
                                    actions.push(UiAction::AnimTogglePlay);
                                }
                            }
                            let prev_tip = if state.anim_is_multi_page {
                                "Previous page (,)"
                            } else {
                                "Previous animation frame (,)"
                            };
                            if icon_button(
                                ui,
                                Icon::StepBack,
                                media_btn_size,
                                false,
                                true,
                                prev_tip,
                            )
                            .clicked()
                            {
                                actions.push(UiAction::AnimStepPrev);
                            }
                            ui.label(format!(
                                "{}/{}",
                                state.anim_frame_index + 1,
                                state.anim_frame_count
                            ));
                        }
                    });
                });
            });

        if state.files_sidebar_open {
            let sidebar_frame = Frame::NONE
                .fill(Color32::from_rgb(28, 30, 35))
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
                .fill(Color32::from_rgb(28, 30, 35))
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
                egui::Sense::click_and_drag(),
            );
            if !has_modal {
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

            if state.active_path.is_none()
                && state.source_label.is_none()
                && state.entry_count == 0
                && !state.loading
                && state.error_message.is_none()
            {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space((rect.height() * 0.4).max(0.0));
                        ui.heading("Quicklime");
                        ui.add_space(6.0);
                        ui.weak("Drop an image, archive, or folder here, or press Ctrl+O to choose a file.");
                    });
                });
            } else if let Some(err) = &state.error_message {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space((rect.height() * 0.4).max(0.0));
                        ui.colored_label(
                            Color32::from_rgb(235, 110, 110),
                            state
                                .error_title
                                .as_deref()
                                .unwrap_or("Unable to decode image"),
                        );
                        ui.add_space(4.0);
                        ui.weak(err);
                    });
                });
            } else if let Some(opening) = &state.opening_label {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space((rect.height() * 0.45).max(0.0));
                        ui.weak(opening);
                    });
                });
            } else if state.loading && state.image_dimensions.is_none() {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space((rect.height() * 0.45).max(0.0));
                        ui.weak("Decoding...");
                    });
                });
            } else if state.source_label.is_some()
                && state.entry_count == 0
                && !state.loading
                && state.error_message.is_none()
                && state.opening_label.is_none()
            {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space((rect.height() * 0.4).max(0.0));
                        ui.heading("No images in folder");
                        ui.add_space(6.0);
                        let hint = if state.undo_delete_name.is_some() {
                            "All images were deleted. Press Ctrl+Z to restore."
                        } else {
                            "Drop an image, archive, or folder here, or press Ctrl+O to choose a file."
                        };
                        ui.weak(hint);
                    });
                });
            }

            if let Some(toast) = &state.toast {
                let toast_pos = egui::pos2(rect.center().x, rect.bottom() - 28.0);
                egui::Area::new(ui.scope_id().with("viewport_toast"))
                    .fixed_pos(toast_pos)
                    .pivot(egui::Align2::CENTER_BOTTOM)
                    .interactable(false)
                    .show(ui.ctx(), |ui| {
                        Frame::NONE
                            .fill(Color32::from_rgba_unmultiplied(18, 20, 24, 230))
                            .stroke(Stroke::new(1.0, Color32::from_rgb(70, 76, 90)))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(12, 6))
                            .show(ui, |ui| {
                                ui.label(&toast.message);
                            });
                    });
            }

            rect
        })
        .inner;

    build_password_modal(ui, state, &mut actions);
    build_delete_confirm_modal(ui, state, &mut actions);

    UiFrameOutput {
        central_rect,
        actions,
        canvas_double_clicked,
        canvas_drag_delta,
    }
}

fn build_info_panel(ui: &mut egui::Ui, state: &UiState, actions: &mut Vec<UiAction>) {
    ui.horizontal(|ui| {
        ui.strong("Info");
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
    ui.add_space(4.0);

    if state.active_path.is_some() || state.active_full_label.is_some() {
        egui::Grid::new("info_grid")
            .num_columns(2)
            .spacing([12.0, 5.0])
            .show(ui, |ui| {
                if let Some(arch_fmt) = state.archive_format {
                    ui.weak("Container");
                    ui.label(arch_fmt);
                    ui.end_row();
                }
                if let Some(fmt) = state.format_name {
                    ui.weak("Format");
                    ui.label(fmt);
                    ui.end_row();
                }
                if let Some((w, h)) = state.image_dimensions {
                    ui.weak("Dimensions");
                    ui.label(format!("{w} x {h}"));
                    ui.end_row();
                }
                if let Some(bytes) = state.file_size {
                    ui.weak("File size");
                    ui.label(format_file_size(bytes));
                    ui.end_row();
                }
                if state.anim_frame_count > 1 {
                    ui.weak("Frames");
                    ui.label(format!("{}", state.anim_frame_count));
                    ui.end_row();
                }
            });
        ui.add_space(8.0);
        if state.archive_format.is_some() {
            if let Some(src) = &state.source_label {
                ui.weak("Archive");
                ui.label(src);
                ui.add_space(4.0);
            }
            if let Some(full) = &state.active_full_label {
                ui.weak("Entry");
                ui.label(full);
            }
        } else if let Some(path) = &state.active_path {
            ui.weak("Path");
            ui.label(path.display().to_string());
        }
    } else {
        ui.weak("Open an image or archive to inspect metadata.");
    }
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

    ui.horizontal(|ui| {
        ui.strong("Files");
        if total_entries > 0 || state.source_label.is_some() {
            let tag = state.archive_format.unwrap_or(state.source_kind);
            ui.weak(format!("{tag} · {total_entries}"));
        }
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
        });
    });
    ui.separator();
    ui.add_space(4.0);

    if state.entries.is_empty() && state.source_label.is_none() {
        ui.weak("Open an image, folder, or archive to browse entries.");
        return;
    }

    Frame::NONE
        .fill(Color32::from_rgb(20, 21, 25))
        .stroke(Stroke::new(1.0, Color32::from_rgb(48, 52, 61)))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let (search_rect, _) =
                    ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                draw_icon(
                    ui.painter(),
                    search_rect,
                    Icon::Search,
                    ui.visuals().weak_text_color(),
                );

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
    ui.add_space(6.0);

    state.ensure_visible_rows();

    if state.visible_rows.is_empty() {
        ui.weak(if state.entries.is_empty() {
            "No supported images found."
        } else {
            "No matching entries."
        });
        return;
    }

    let mut toggle_folder: Option<String> = None;

    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        egui::ScrollArea::vertical()
            .id_salt("files_tree_scroll")
            .auto_shrink([false, false])
            .show_rows(ui, 20.0, state.visible_rows.len(), |ui, row_range| {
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
                                Vec2::new(row_width, 20.0),
                                egui::Sense::click(),
                            );
                            if resp.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    4.0,
                                    ui.visuals().widgets.hovered.bg_fill,
                                );
                            }

                            let indent = (*depth as f32) * 14.0;
                            let content_rect = egui::Rect::from_min_max(
                                egui::pos2((rect.min.x + 4.0 + indent).min(rect.max.x), rect.min.y),
                                egui::pos2((rect.max.x - 4.0).max(rect.min.x), rect.max.y),
                            );
                            let count_str = format!("({image_count})");

                            ui.scope_builder(egui::UiBuilder::new().max_rect(content_rect), |ui| {
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        let (chev_rect, _) = ui.allocate_exact_size(
                                            Vec2::splat(10.0),
                                            egui::Sense::hover(),
                                        );
                                        draw_icon(
                                            ui.painter(),
                                            chev_rect,
                                            if is_expanded {
                                                Icon::TreeExpanded
                                            } else {
                                                Icon::TreeCollapsed
                                            },
                                            ui.visuals().weak_text_color(),
                                        );

                                        let (folder_rect, _) = ui.allocate_exact_size(
                                            Vec2::splat(13.0),
                                            egui::Sense::hover(),
                                        );
                                        draw_icon(
                                            ui.painter(),
                                            folder_rect,
                                            Icon::Folder,
                                            Color32::from_rgb(168, 182, 204),
                                        );

                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.weak(&count_str);
                                                ui.with_layout(
                                                    egui::Layout::left_to_right(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.add(
                                                            egui::Label::new(
                                                                egui::RichText::new(name).strong(),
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
                                Vec2::new(row_width, 20.0),
                                egui::Sense::click(),
                            );
                            if selected {
                                ui.painter()
                                    .rect_filled(rect, 4.0, ui.visuals().selection.bg_fill);
                            } else if resp.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    4.0,
                                    ui.visuals().widgets.hovered.bg_fill,
                                );
                            }

                            let indent = (*depth as f32) * 14.0;
                            let text_rect = egui::Rect::from_min_max(
                                egui::pos2((rect.min.x + 6.0 + indent).min(rect.max.x), rect.min.y),
                                egui::pos2((rect.max.x - 4.0).max(rect.min.x), rect.max.y),
                            );
                            let text_color = if selected {
                                Color32::WHITE
                            } else {
                                ui.visuals().text_color()
                            };
                            let label = format!("{}. {name}", *entry_index + 1);
                            ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(label).color(text_color),
                                            )
                                            .truncate()
                                            .selectable(false),
                                        );
                                    },
                                );
                            });

                            let resp = resp.on_hover_ui(|ui| {
                                ui.label(&entry.display_path);
                                if let Some(size) = entry.byte_size {
                                    ui.weak(format_file_size(size));
                                }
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
            let (rect, _) = ui.allocate_exact_size(screen_rect.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 150));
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
                .inner_margin(Margin::same(16))
                .show(ui, |ui| {
                    ui.set_width(340.0);
                    ui.strong("Archive Password");
                    ui.separator();
                    ui.add_space(4.0);
                    ui.label(format!("Enter password for {}:", prompt.archive_name));
                    ui.add_space(6.0);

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
                        ui.colored_label(Color32::from_rgb(235, 110, 110), err);
                    }

                    ui.add_space(10.0);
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
            let (rect, _) = ui.allocate_exact_size(screen_rect.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 150));
        });

    let mut confirm_now = false;
    let mut cancel_now = false;

    egui::Area::new(ui.scope_id().with("delete_confirm_modal"))
        .order(egui::Order::Foreground)
        .fade_in(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            Frame::window(ui.style())
                .inner_margin(Margin::same(16))
                .show(ui, |ui| {
                    ui.set_width(380.0);
                    ui.strong("Delete Permanently");
                    ui.separator();
                    ui.add_space(4.0);

                    if let PermanentDeleteReason::RecycleBinUnavailable(reason) = &confirm.reason {
                        ui.colored_label(
                            Color32::from_rgb(235, 185, 95),
                            format!("{reason} File was not deleted."),
                        );
                        ui.add_space(6.0);
                    }

                    ui.label(format!(
                        "Permanently delete \"{}\"? This cannot be undone.",
                        confirm.display_name
                    ));
                    ui.add_space(4.0);
                    ui.weak(confirm.path.display().to_string());
                    if let Some(bytes) = confirm.file_size {
                        ui.weak(format!("Size: {}", format_file_size(bytes)));
                    }

                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        cancel_now = true;
                    }

                    ui.add_space(12.0);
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
