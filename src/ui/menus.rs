use std::time::Duration;

use egui::{
    Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, Sense, Stroke, Vec2,
};

use super::bottom_bar::build_zoom_mode_segmented;
use super::files_sidebar::middle_truncate_to_width;
use super::icons::{Icon, draw_icon, icon_button};
use super::state::{UiAction, UiState};
use super::theme::{
    ACCENT, ACTIVE_PILL_BG, BORDER_STRONG, BORDER_SUBTLE, ELEVATED_BG, ELEVATED_HOVER_BG,
    MENU_WIDTH, POPUP_BG, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, WELL_BG,
};
use crate::ops::QuickFilter;
use crate::settings::ShortcutAction;
use crate::source::{SortDirection, SortKey};

fn build_edit_menu_section(
    ui: &mut egui::Ui,
    state: &UiState,
    actions: &mut Vec<UiAction>,
    close_flag: &mut bool,
    with_section_dividers: bool,
) {
    let has_image = state.image_dimensions.is_some() && !state.is_video();

    if menu_tool_row(
        ui,
        MENU_WIDTH,
        Icon::Crop,
        if state.crop.is_some() {
            "Exit Crop & Transform"
        } else {
            "Crop & Transform..."
        },
        &state.shortcut_label(ShortcutAction::CropMode),
        has_image,
        state.crop.is_some(),
    )
    .clicked()
    {
        actions.push(UiAction::ToggleCropMode);
        *close_flag = true;
    }
    if menu_tool_row(
        ui,
        MENU_WIDTH,
        Icon::Censor,
        if state.censor.is_some() {
            "Exit Censor Mode"
        } else {
            "Censor (Blur / Pixelate)..."
        },
        &state.shortcut_label(ShortcutAction::CensorMode),
        has_image,
        state.censor.is_some(),
    )
    .clicked()
    {
        actions.push(UiAction::ToggleCensorMode);
        *close_flag = true;
    }
    if menu_tool_row(
        ui,
        MENU_WIDTH,
        Icon::Sliders,
        if state.color_adjust.is_some() {
            "Exit Adjust"
        } else {
            "Adjust..."
        },
        &state.shortcut_label(ShortcutAction::AdjustMode),
        has_image,
        state.color_adjust.is_some(),
    )
    .clicked()
    {
        actions.push(UiAction::ToggleColorAdjustMode);
        *close_flag = true;
    }

    if with_section_dividers {
        ui.separator();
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
            &state.shortcut_tip("Rotate 90° Left", ShortcutAction::RotateCcw),
        )
        .clicked()
        {
            actions.push(UiAction::RotateCcw);
        }
        if icon_button(
            ui,
            Icon::RotateRight,
            btn,
            false,
            has_image,
            &state.shortcut_tip("Rotate 90° Right", ShortcutAction::RotateCw),
        )
        .clicked()
        {
            actions.push(UiAction::RotateCw);
        }
        if icon_button(
            ui,
            Icon::FlipHorizontal,
            btn,
            false,
            has_image,
            &state.shortcut_tip("Flip Horizontal", ShortcutAction::FlipHorizontal),
        )
        .clicked()
        {
            actions.push(UiAction::FlipHorizontal);
        }
        if icon_button(
            ui,
            Icon::FlipVertical,
            btn,
            false,
            has_image,
            &state.shortcut_tip("Flip Vertical", ShortcutAction::FlipVertical),
        )
        .clicked()
        {
            actions.push(UiAction::FlipVertical);
        }
        if icon_button(
            ui,
            Icon::Resize,
            btn,
            false,
            has_image,
            &state.shortcut_tip("Resize Image...", ShortcutAction::Resize),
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
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Resize...",
        &state.shortcut_label(ShortcutAction::Resize),
        has_image,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::OpenResizeDialog);
        *close_flag = true;
    }

    if with_section_dividers {
        ui.separator();
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new("Quick Presets")
                    .small()
                    .color(TEXT_MUTED),
            );
        });
    }

    // Compact quick-preset filter chips
    ui.add_space(3.0);
    let inner_w = (MENU_WIDTH - 16.0).max(160.0);
    let half_chip = ((inner_w - 4.0) * 0.5).floor();
    let third_chip = ((inner_w - 8.0) / 3.0).floor();
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.x = 4.0;
        if menu_chip(
            ui,
            half_chip,
            "Auto Contrast",
            &state.shortcut_tip("Auto Contrast", ShortcutAction::QuickAutoContrast),
            has_image,
        )
        .clicked()
        {
            actions.push(UiAction::ApplyQuickFilter(QuickFilter::AutoContrast));
        }
        if menu_chip(
            ui,
            half_chip,
            "Auto Levels",
            &state.shortcut_tip("Auto Levels", ShortcutAction::QuickAutoLevels),
            has_image,
        )
        .clicked()
        {
            actions.push(UiAction::ApplyQuickFilter(QuickFilter::AutoLevels));
        }
    });
    ui.add_space(3.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.x = 4.0;
        if menu_chip(
            ui,
            third_chip,
            "Negative",
            &state.shortcut_tip("Negative", ShortcutAction::QuickNegative),
            has_image,
        )
        .clicked()
        {
            actions.push(UiAction::ApplyQuickFilter(QuickFilter::Negative));
        }
        if menu_chip(ui, third_chip, "Sepia", "Sepia", has_image).clicked() {
            actions.push(UiAction::ApplyQuickFilter(QuickFilter::Sepia));
        }
        if menu_chip(
            ui,
            third_chip,
            "Mono",
            &state.shortcut_tip("Monochrome", ShortcutAction::Monochrome),
            has_image,
        )
        .clicked()
        {
            actions.push(UiAction::ApplyMonochrome);
        }
    });
    ui.add_space(3.0);

    if with_section_dividers && (state.can_edit_undo || state.can_edit_redo) {
        ui.separator();
    }
    if state.can_edit_undo
        && menu_action_row(
            ui,
            MENU_WIDTH,
            "Undo Edit",
            &state.shortcut_label(ShortcutAction::Undo),
            true,
            false,
        )
        .clicked()
    {
        actions.push(UiAction::EditUndo);
    }
    if state.can_edit_redo
        && menu_action_row(
            ui,
            MENU_WIDTH,
            "Redo Edit",
            &state.shortcut_label(ShortcutAction::Redo),
            true,
            false,
        )
        .clicked()
    {
        actions.push(UiAction::EditRedo);
    }
}

fn build_save_menu_rows(
    ui: &mut egui::Ui,
    state: &UiState,
    actions: &mut Vec<UiAction>,
    close_flag: &mut bool,
) {
    let has_image = state.image_dimensions.is_some() && !state.is_video();
    let can_save = has_image && state.can_save_in_place;
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Save",
        &state.shortcut_label(ShortcutAction::Save),
        can_save,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::SaveImage);
        *close_flag = true;
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Save As...",
        &state.shortcut_label(ShortcutAction::SaveAs),
        has_image,
        state.save_panel.is_some(),
    )
    .clicked()
    {
        actions.push(UiAction::SaveImageAs);
        *close_flag = true;
    }
}

pub(super) fn build_edit_popover(ui: &mut egui::Ui, state: &UiState, actions: &mut Vec<UiAction>) {
    ui.spacing_mut().item_spacing.y = 1.5;
    let mut close_now = false;
    build_edit_menu_section(ui, state, actions, &mut close_now, true);
    if close_now {
        ui.close();
    }
}

pub(super) fn build_more_popover(ui: &mut egui::Ui, state: &UiState, actions: &mut Vec<UiAction>) {
    ui.spacing_mut().item_spacing.y = 1.5;
    let has_image = state.image_dimensions.is_some();
    let is_video = state.is_video();
    let copy_label = if is_video { "Copy Frame" } else { "Copy Image" };
    let can_delete_now =
        state.can_delete_entry && state.entry_count > 0 && state.file_op_label.is_none();
    let can_rename_now =
        state.can_rename_entry && state.entry_count > 0 && state.file_op_label.is_none();
    let can_reveal = state.active_path.is_some()
        || (state.archive_format.is_some() && state.source_label.is_some());
    let mut close_now = false;

    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Open File...",
        &state.shortcut_label(ShortcutAction::OpenFile),
        true,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::OpenFileDialog);
        close_now = true;
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Paste from Clipboard",
        &state.shortcut_label(ShortcutAction::PasteImage),
        true,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::PasteImage);
        close_now = true;
    }
    build_save_menu_rows(ui, state, actions, &mut close_now);

    ui.separator();

    if menu_action_row(
        ui,
        MENU_WIDTH,
        copy_label,
        &state.shortcut_label(ShortcutAction::CopyImage),
        has_image,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::CopyImage);
        close_now = true;
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        if state.qr_reader.is_some() {
            "Close QR Reader"
        } else {
            "Scan QR Codes..."
        },
        &state.shortcut_label(ShortcutAction::ToggleQrReader),
        has_image && !is_video,
        state.qr_reader.is_some(),
    )
    .clicked()
    {
        actions.push(UiAction::ToggleQrReader);
        close_now = true;
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Reveal in Explorer",
        &state.shortcut_label(ShortcutAction::RevealInExplorer),
        can_reveal,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::RevealInExplorer);
        close_now = true;
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Set as Wallpaper...",
        "",
        has_image && !is_video,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::OpenWallpaperDialog);
        close_now = true;
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Print...",
        &state.shortcut_label(ShortcutAction::Print),
        has_image && !is_video,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::OpenPrintDialog);
        close_now = true;
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Rename...",
        &state.shortcut_label(ShortcutAction::Rename),
        can_rename_now,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::OpenRenameDialog);
        close_now = true;
    }
    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Delete to Recycle Bin",
        &state.shortcut_label(ShortcutAction::DeleteToRecycleBin),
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
        let undo_sc = if state.can_edit_undo {
            String::new()
        } else {
            state.shortcut_label(ShortcutAction::Undo)
        };
        if menu_action_row(ui, MENU_WIDTH, &label, &undo_sc, can_undo, false).clicked() {
            actions.push(UiAction::RestoreLastDeleted);
            close_now = true;
        }
    }

    ui.separator();

    if menu_action_row(
        ui,
        MENU_WIDTH,
        "Smooth scaling",
        &state.shortcut_label(ShortcutAction::ToggleSmooth),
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

    if menu_tool_row(
        ui,
        MENU_WIDTH,
        Icon::Settings,
        "Settings...",
        &state.shortcut_label(ShortcutAction::OpenSettings),
        true,
        state.settings_modal.is_some(),
    )
    .clicked()
    {
        actions.push(UiAction::OpenSettings);
        close_now = true;
    }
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

pub(super) fn build_context_menu_overlay(
    ui: &egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
) {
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
    let is_video = state.is_video();
    let copy_label = if is_video { "Copy Frame" } else { "Copy Image" };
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
                    ui.spacing_mut().item_spacing.y = 1.5;

                    if menu_action_row(
                        ui,
                        MENU_WIDTH,
                        "Open File...",
                        &state.shortcut_label(ShortcutAction::OpenFile),
                        true,
                        false,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::OpenFileDialog);
                        close_menu = true;
                    }
                    if menu_action_row(
                        ui,
                        MENU_WIDTH,
                        "Paste from Clipboard",
                        &state.shortcut_label(ShortcutAction::PasteImage),
                        true,
                        false,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::PasteImage);
                        close_menu = true;
                    }

                    ui.separator();

                    build_edit_menu_section(ui, state, actions, &mut close_menu, false);
                    build_save_menu_rows(ui, state, actions, &mut close_menu);

                    ui.separator();

                    if menu_action_row(
                        ui,
                        MENU_WIDTH,
                        copy_label,
                        &state.shortcut_label(ShortcutAction::CopyImage),
                        has_image,
                        false,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::CopyImage);
                        close_menu = true;
                    }
                    if menu_action_row(
                        ui,
                        MENU_WIDTH,
                        if state.qr_reader.is_some() {
                            "Close QR Reader"
                        } else {
                            "Scan QR Codes..."
                        },
                        &state.shortcut_label(ShortcutAction::ToggleQrReader),
                        has_image && !is_video,
                        state.qr_reader.is_some(),
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ToggleQrReader);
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
                        &state.shortcut_label(ShortcutAction::RevealInExplorer),
                        can_reveal,
                        false,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::RevealInExplorer);
                        close_menu = true;
                    }
                    if menu_action_row(
                        ui,
                        MENU_WIDTH,
                        "Set as Wallpaper...",
                        "",
                        has_image && !is_video,
                        false,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::OpenWallpaperDialog);
                        close_menu = true;
                    }
                    if menu_action_row(
                        ui,
                        MENU_WIDTH,
                        "Print...",
                        &state.shortcut_label(ShortcutAction::Print),
                        has_image && !is_video,
                        false,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::OpenPrintDialog);
                        close_menu = true;
                    }

                    ui.separator();

                    if menu_action_row(
                        ui,
                        MENU_WIDTH,
                        "Rename...",
                        &state.shortcut_label(ShortcutAction::Rename),
                        can_rename_now,
                        false,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::OpenRenameDialog);
                        close_menu = true;
                    }
                    if menu_action_row(
                        ui,
                        MENU_WIDTH,
                        "Delete to Recycle Bin",
                        &state.shortcut_label(ShortcutAction::DeleteToRecycleBin),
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
                        let undo_sc = if state.can_edit_undo {
                            String::new()
                        } else {
                            state.shortcut_label(ShortcutAction::Undo)
                        };
                        if menu_action_row(ui, MENU_WIDTH, &label, &undo_sc, can_undo, false)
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
                            &state.shortcut_label(ShortcutAction::ToggleSmooth),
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
                        &state.shortcut_label(ShortcutAction::ToggleFilesSidebar),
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
                        &state.shortcut_label(ShortcutAction::ToggleInfoPanel),
                        true,
                        state.info_panel_open,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ToggleInfoPanel);
                        close_menu = true;
                    }
                    if menu_action_row(
                        ui,
                        MENU_WIDTH,
                        "Fullscreen",
                        &state.shortcut_label(ShortcutAction::ToggleFullscreen),
                        true,
                        state.fullscreen,
                    )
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
    menu_row(
        ui,
        width,
        checked.then_some(Icon::Check),
        label,
        shortcut,
        enabled,
        checked,
    )
}

fn menu_tool_row(
    ui: &mut egui::Ui,
    width: f32,
    icon: Icon,
    label: &str,
    shortcut: &str,
    enabled: bool,
    active: bool,
) -> egui::Response {
    menu_row(ui, width, Some(icon), label, shortcut, enabled, active)
}

fn menu_row(
    ui: &mut egui::Ui,
    width: f32,
    icon: Option<Icon>,
    label: &str,
    shortcut: &str,
    enabled: bool,
    highlighted: bool,
) -> egui::Response {
    let w = width.max(180.0);
    let h = 23.0;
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
        } else if enabled && highlighted && icon != Some(Icon::Check) {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(5), ACTIVE_PILL_BG);
        }

        let fg = if !enabled {
            TEXT_MUTED.gamma_multiply(0.55)
        } else if resp.hovered() || (highlighted && icon != Some(Icon::Check)) {
            Color32::WHITE
        } else {
            TEXT_PRIMARY
        };
        let hint_fg = if !enabled {
            TEXT_MUTED.gamma_multiply(0.45)
        } else {
            TEXT_MUTED
        };

        if let Some(icon) = icon {
            let icon_color = if !enabled {
                TEXT_MUTED.gamma_multiply(0.55)
            } else if highlighted {
                ACCENT
            } else if resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            };
            let icon_rect = Rect::from_center_size(
                Pos2::new(rect.min.x + 13.0, rect.center().y),
                Vec2::splat(13.5),
            );
            draw_icon(ui, icon_rect, icon, icon_color);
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

fn menu_chip(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    tooltip: &str,
    enabled: bool,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 22.0), sense);
    if ui.is_rect_visible(rect) {
        let bg = if !enabled {
            WELL_BG.gamma_multiply(0.7)
        } else if resp.hovered() {
            ELEVATED_HOVER_BG
        } else {
            WELL_BG
        };
        let fg = if !enabled {
            TEXT_MUTED.gamma_multiply(0.55)
        } else if resp.hovered() {
            Color32::WHITE
        } else {
            TEXT_SECONDARY
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(4),
            bg,
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
        let font = FontId::new(11.5, FontFamily::Proportional);
        let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
        ui.painter().galley(
            Pos2::new(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            fg,
        );
    }
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

pub(super) fn build_sort_strip(
    ui: &mut egui::Ui,
    width: f32,
    state: &UiState,
    actions: &mut Vec<UiAction>,
) {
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

            let tip = format!("Sort by {}", key.label());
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
        let mut dir_tip = state.sort_order.direction.label().to_owned();
        if state.sort_matched_explorer {
            dir_tip.push_str(" (matched Explorer)");
        }
        if icon_button(ui, dir_icon, Vec2::splat(dir_btn_w), false, true, &dir_tip).clicked() {
            actions.push(UiAction::SetSortDirection(flipped_dir));
        }
    });
}
