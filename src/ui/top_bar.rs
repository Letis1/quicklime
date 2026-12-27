use egui::{CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, Sense, Stroke, Vec2};

use super::files_sidebar::middle_truncate_to_width;
use super::icons::{Icon, draw_icon, icon_button, pill_dropdown_button, pill_toggle_button};
use super::state::{UiAction, UiState};
use super::theme::{
    ACCENT, ACTIVE_PILL_BG, BORDER_STRONG, BORDER_SUBTLE, CHROME_BG, ELEVATED_BG, MENU_WIDTH,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, WELL_BG,
};
use crate::settings::ShortcutAction;

pub(super) fn build_top_bar(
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
            let wide_labels = bar_rect.width() >= 860.0;
            let btn_h = 28.0;
            let icon_btn = Vec2::splat(btn_h);

            let has_image_top = state.image_dimensions.is_some();
            let edit_tool_active =
                state.crop.is_some() || state.censor.is_some() || state.color_adjust.is_some();
            let can_edit_image = has_image_top && !state.is_video();

            // Left zone: Files drawer + Open + Edit + Save (when dirty)
            let left_content_rect = ui
                .scope_builder(egui::UiBuilder::new().max_rect(bar_rect), |ui| {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if pill_toggle_button(
                            ui,
                            Icon::SidebarLeft,
                            wide_labels.then_some("Files"),
                            btn_h,
                            state.files_sidebar_open && !edit_tool_active,
                            true,
                            &state.shortcut_tip(
                                "Files & archive tree",
                                ShortcutAction::ToggleFilesSidebar,
                            ),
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
                            &state.shortcut_tip(
                                "Open image, archive, or folder",
                                ShortcutAction::OpenFile,
                            ),
                        )
                        .clicked()
                        {
                            actions.push(UiAction::OpenFileDialog);
                        }

                        let edit_popup_id = egui::Id::unique("top_bar_edit_popover");
                        let edit_open = egui::Popup::is_id_open(ui.ctx(), edit_popup_id);
                        let edit_resp = pill_dropdown_button(
                            ui,
                            Icon::Edit,
                            wide_labels.then_some("Edit"),
                            btn_h,
                            edit_tool_active || edit_open,
                            can_edit_image,
                            "Edit image",
                        );
                        if edit_resp.clicked() {
                            state.context_menu_pos = None;
                        }
                        if !has_modal && can_edit_image {
                            egui::Popup::menu(&edit_resp)
                                .id(edit_popup_id)
                                .align(egui::RectAlign::BOTTOM_START)
                                .gap(8.0)
                                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                                .show(|ui| {
                                    ui.set_width(MENU_WIDTH);
                                    ui.set_max_width(MENU_WIDTH);
                                    super::menus::build_edit_popover(ui, state, actions);
                                });
                        }

                        if state.edit_dirty {
                            let save_tip = if state.can_save_in_place {
                                state.shortcut_tip("Save edited image", ShortcutAction::Save)
                            } else {
                                state
                                    .shortcut_tip("Save edited image as...", ShortcutAction::SaveAs)
                            };
                            if pill_toggle_button(
                                ui,
                                Icon::Save,
                                wide_labels.then_some("Save"),
                                btn_h,
                                false,
                                has_image_top,
                                &save_tip,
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

            // Right zone: QR + Info + Fullscreen + Options (⋯)
            let right_bounds = Rect::from_min_max(
                Pos2::new((left_end_x + 8.0).min(bar_rect.max.x), bar_rect.min.y),
                bar_rect.max,
            );
            let right_content_rect = ui
                .scope_builder(egui::UiBuilder::new().max_rect(right_bounds), |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;

                        let more_popup_id = egui::Id::unique("top_bar_more_popover");
                        let more_open = egui::Popup::is_id_open(ui.ctx(), more_popup_id);
                        let more_resp = icon_button(
                            ui,
                            Icon::MoreHorizontal,
                            icon_btn,
                            more_open,
                            true,
                            "Actions & options",
                        );
                        if more_resp.clicked() {
                            state.context_menu_pos = None;
                        }
                        if !has_modal {
                            egui::Popup::menu(&more_resp)
                                .id(more_popup_id)
                                .align(egui::RectAlign::BOTTOM_END)
                                .gap(8.0)
                                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                                .show(|ui| {
                                    ui.set_width(MENU_WIDTH);
                                    ui.set_max_width(MENU_WIDTH);
                                    super::menus::build_more_popover(ui, state, actions);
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
                            &state.shortcut_tip(
                                "Toggle fullscreen",
                                ShortcutAction::ToggleFullscreen,
                            ),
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
                            state.info_panel_open && state.qr_reader.is_none(),
                            true,
                            &state.shortcut_tip("Image info", ShortcutAction::ToggleInfoPanel),
                        )
                        .clicked()
                        {
                            actions.push(UiAction::ToggleInfoPanel);
                        }

                        if pill_toggle_button(
                            ui,
                            Icon::QrCode,
                            wide_labels.then_some("QR"),
                            btn_h,
                            state.qr_reader.is_some(),
                            can_edit_image,
                            &state.shortcut_tip("Scan QR codes", ShortcutAction::ToggleQrReader),
                        )
                        .clicked()
                        {
                            actions.push(UiAction::ToggleQrReader);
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
                                &state.shortcut_tip("Previous image", ShortcutAction::PrevImage),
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
                                &state.shortcut_tip("Next image", ShortcutAction::NextImage),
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
        match state.copyable_location() {
            Some(path) => format!("{name}\n{path}"),
            None => name.to_owned(),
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
