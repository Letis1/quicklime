mod bottom_bar;
mod color_adjust;
mod crop_censor;
mod files_sidebar;
pub mod icons;
mod info_panel;
mod menus;
mod modals;
mod print_modal;
mod qr_panel;
mod save_panel;
mod settings_modal;
mod state;
mod theme;
mod top_bar;
mod video_bar;

#[allow(unused_imports)]
pub use info_panel::format_file_size;
#[allow(unused_imports)]
pub use state::{
    CensorUiState, ColorAdjustUiState, CropDragState, CropUiState, DeleteConfirmState,
    FileTreeNode, PasswordPromptState, PermanentDeleteReason, PrintModalState, QrReaderUiState,
    RenameState, ResizeModalState, SavePanelState, SettingsModalState, SettingsTab,
    ShortcutCaptureTarget, ShortcutConflictPrompt, Toast, UiAction, UiFrameOutput, UiState,
    UnsavedModalState, VideoGateState, VideoUiState, WallpaperModalState, WindowsIntegrationState,
    build_wallpaper_preview_image,
};
#[allow(unused_imports)]
pub use theme::{
    LoadedFallbackFonts, apply_theme, apply_theme_fast, configure_fonts, install_fallback_fonts,
    load_fallback_fonts,
};

use egui::{Color32, CornerRadius, Frame, Margin, Pos2, Rect, Sense, Stroke, Vec2};

use self::icons::{Icon, draw_icon};
use self::theme::{
    ACCENT, BORDER_STRONG, BORDER_SUBTLE, CHROME_BG, ELEVATED_BG, POPUP_BG, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY, WELL_BG,
};
use crate::settings::{
    FILES_SIDEBAR_MAX_WIDTH, FILES_SIDEBAR_MIN_WIDTH, INFO_PANEL_MAX_WIDTH, INFO_PANEL_MIN_WIDTH,
};

/// Builds the non-occluding chrome and returns the unobstructed central viewport rect.
pub fn build_ui(ui: &mut egui::Ui, state: &mut UiState) -> UiFrameOutput {
    let mut actions = Vec::new();
    let has_modal = state.has_modal();

    if !state.fullscreen {
        top_bar::build_top_bar(ui, state, &mut actions, has_modal);
        bottom_bar::build_bottom_bar(ui, state, &mut actions, has_modal);
        if state.video.is_some() {
            video_bar::build_video_bar(ui, state, &mut actions, has_modal);
        }

        if state.crop.is_some() {
            crop_censor::build_crop_panel(ui, state, &mut actions, has_modal);
        } else if state.censor.is_some() {
            crop_censor::build_censor_panel(ui, state, &mut actions, has_modal);
        } else if state.color_adjust.is_some() {
            color_adjust::build_color_adjust_panel(ui, state, &mut actions, has_modal);
        } else if state.files_sidebar_open {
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
                    files_sidebar::build_files_sidebar(ui, state, &mut actions);
                });
            let measured = panel_resp.response.rect.width();
            if measured.is_finite() && measured > 0.0 {
                state.files_sidebar_width =
                    measured.clamp(FILES_SIDEBAR_MIN_WIDTH, FILES_SIDEBAR_MAX_WIDTH);
            }
        }

        if state.qr_reader.is_some() {
            qr_panel::build_qr_panel(ui, state, &mut actions, has_modal);
        } else if state.info_panel_open {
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
                    info_panel::build_info_panel(ui, state, &mut actions);
                });
            let measured = panel_resp.response.rect.width();
            if measured.is_finite() && measured > 0.0 {
                state.info_panel_width = measured.clamp(INFO_PANEL_MIN_WIDTH, INFO_PANEL_MAX_WIDTH);
            }
        }
    } else if state.crop.is_some() {
        crop_censor::build_crop_panel(ui, state, &mut actions, has_modal);
    } else if state.censor.is_some() {
        crop_censor::build_censor_panel(ui, state, &mut actions, has_modal);
    } else if state.color_adjust.is_some() {
        color_adjust::build_color_adjust_panel(ui, state, &mut actions, has_modal);
    } else if state.qr_reader.is_some() {
        qr_panel::build_qr_panel(ui, state, &mut actions, has_modal);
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
            } else if let Some(gate) = &state.video_gate {
                build_video_gate_state(ui, rect, gate, has_modal, &mut actions);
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
                crop_censor::build_crop_overlay(
                    ui,
                    rect,
                    &response,
                    has_modal,
                    state,
                    &mut actions,
                );
            } else if state.censor.is_some() {
                crop_censor::build_censor_overlay(
                    ui,
                    rect,
                    &response,
                    has_modal,
                    state,
                    &mut actions,
                );
            } else if state.qr_reader.is_some() {
                qr_panel::build_qr_overlay(ui, rect, &response, has_modal, state);
            }

            build_toast(ui, rect, state);
            build_anim_seek_indicator(ui, rect, state);
            rect
        })
        .inner;

    menus::build_context_menu_overlay(ui, state, &mut actions);
    modals::build_password_modal(ui, state, &mut actions);
    modals::build_delete_confirm_modal(ui, state, &mut actions);
    modals::build_rename_modal(ui, state, &mut actions);
    modals::build_resize_modal(ui, state, &mut actions);
    save_panel::build_save_modal(ui, state, &mut actions);
    modals::build_unsaved_modal(ui, state, &mut actions);
    modals::build_wallpaper_modal(ui, state, &mut actions);
    print_modal::build_print_modal(ui, state, &mut actions);
    modals::build_windows_integration_modal(ui, state, &mut actions);
    settings_modal::build_settings_modal(ui, state, &mut actions);

    UiFrameOutput {
        central_rect,
        actions,
        canvas_double_clicked,
        canvas_drag_delta,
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

fn build_video_gate_state(
    ui: &mut egui::Ui,
    rect: Rect,
    gate: &VideoGateState,
    has_modal: bool,
    actions: &mut Vec<UiAction>,
) {
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        egui::Area::new(ui.scope_id().with("video_gate_card"))
            .order(egui::Order::Background)
            .fade_in(false)
            .fixed_pos(rect.center())
            .pivot(egui::Align2::CENTER_CENTER)
            .show(ui.ctx(), |ui| {
                if has_modal {
                    ui.disable();
                }
                Frame::NONE
                    .fill(CHROME_BG)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(28))
                    .show(ui, |ui| {
                        ui.set_max_width(420.0);
                        ui.vertical_centered(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&gate.display_name)
                                        .size(16.0)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                )
                                .wrap(),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} · {}",
                                    gate.format_name,
                                    format_file_size(gate.byte_size)
                                ))
                                .color(TEXT_SECONDARY),
                            );
                            ui.add_space(10.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(format!(
                                        "Exceeds the {} MB auto-play limit. Inline playback is intended for shorter clips.",
                                        gate.threshold_mb
                                    ))
                                    .color(TEXT_SECONDARY),
                                )
                                .wrap(),
                            );
                            ui.add_space(16.0);

                            let primary_btn = |label: &str| {
                                egui::Button::new(egui::RichText::new(label).color(Color32::WHITE))
                                    .fill(Color32::from_rgb(44, 62, 86))
                                    .stroke(Stroke::new(1.0, ACCENT.gamma_multiply(0.7)))
                                    .corner_radius(CornerRadius::same(6))
                                    .min_size(Vec2::new(144.0, 32.0))
                            };
                            let secondary_btn = |label: &str| {
                                egui::Button::new(egui::RichText::new(label).color(TEXT_PRIMARY))
                                    .fill(ELEVATED_BG)
                                    .stroke(Stroke::new(1.0, BORDER_STRONG))
                                    .corner_radius(CornerRadius::same(6))
                                    .min_size(Vec2::new(136.0, 32.0))
                            };

                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                let est_row_w = if gate.can_open_external { 294.0 } else { 144.0 };
                                let lead_pad = ((ui.available_width() - est_row_w) * 0.5).max(0.0);
                                ui.add_space(lead_pad);
                                if gate.can_open_external {
                                    if ui.add(primary_btn("Open in Default Player")).clicked() {
                                        actions.push(UiAction::OpenActiveInDefaultApp);
                                    }
                                    if ui.add(secondary_btn("Play Inline Anyway")).clicked() {
                                        actions.push(UiAction::VideoPlayGated);
                                    }
                                } else if ui.add(primary_btn("Play Inline Anyway")).clicked() {
                                    actions.push(UiAction::VideoPlayGated);
                                }
                            });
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

fn build_toast(ui: &mut egui::Ui, rect: Rect, state: &UiState) {
    let Some(toast) = &state.toast else {
        return;
    };

    let toast_pos = Pos2::new(rect.center().x, rect.bottom() - 22.0);
    egui::Area::new(ui.scope_id().with("viewport_toast"))
        .order(egui::Order::Foreground)
        .fade_in(false)
        .fixed_pos(toast_pos)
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
                    ui.label(egui::RichText::new(&toast.message).color(TEXT_PRIMARY));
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
