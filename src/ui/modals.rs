use std::path::Path;
use std::sync::Arc;

use egui::{
    Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, Sense, Stroke, Vec2,
};

use super::crop_censor::compact_filter_pill;
use super::icons::{Icon, icon_button};
use super::state::{PermanentDeleteReason, UiAction, UiState};
use super::theme::{
    ACCENT, ACTIVE_PILL_BG, BORDER_STRONG, BORDER_SUBTLE, ELEVATED_BG, POPUP_BG, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY, WELL_BG,
};
use crate::ops::{
    MAX_EDIT_DIMENSION, ResizeFilter, filename_stem_char_len, validate_rename_filename,
};
use crate::platform::WallpaperStyle;
use crate::source::is_supported_media_extension;

pub(super) fn build_password_modal(
    ui: &egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
) {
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
                    ui.label(egui::RichText::new(&prompt.archive_name).color(TEXT_SECONDARY));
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

pub(super) fn build_delete_confirm_modal(
    ui: &egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
) {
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
                            egui::RichText::new(format!(
                                "Size: {}",
                                super::info_panel::format_file_size(bytes)
                            ))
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

pub(super) fn build_rename_modal(ui: &egui::Ui, state: &mut UiState, actions: &mut Vec<UiAction>) {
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
                        if !new_ext.is_some_and(is_supported_media_extension) {
                            ui.add_space(6.0);
                            ui.colored_label(
                                Color32::from_rgb(235, 185, 95),
                                "Extension is not a supported media type; file will leave the viewer list.",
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

pub(super) fn build_resize_modal(ui: &egui::Ui, state: &mut UiState, actions: &mut Vec<UiAction>) {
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

pub(super) fn build_unsaved_modal(ui: &egui::Ui, state: &mut UiState, actions: &mut Vec<UiAction>) {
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

pub(super) fn build_windows_integration_modal(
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

                    // 1. File Associations
                    integration_card(
                        ui,
                        "File Associations",
                        "Registers HKCU Open With & Default Apps for images, plus Open With for supported videos.",
                        integ.status.images_registered,
                        integ.status.images_path_matches,
                        integ.status.images_needs_refresh,
                        |ui| {
                            if integ.status.images_registered && !integ.status.images_path_matches {
                                if ui.button("Update Path").clicked() {
                                    actions.push(UiAction::SetImageAssociations(true));
                                }
                                if ui.button("Remove").clicked() {
                                    actions.push(UiAction::SetImageAssociations(false));
                                }
                            } else if integ.status.images_registered {
                                if integ.status.images_needs_refresh
                                    && ui.button("Update").clicked()
                                {
                                    actions.push(UiAction::SetImageAssociations(true));
                                }
                                if ui.button("Open Default Apps").clicked() {
                                    actions.push(UiAction::OpenWindowsDefaultApps);
                                }
                                if ui.button("Remove").clicked() {
                                    actions.push(UiAction::SetImageAssociations(false));
                                }
                            } else if ui.button("Register").clicked() {
                                actions.push(UiAction::SetImageAssociations(true));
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
                        false,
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
                        false,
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
    needs_refresh: bool,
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
                    let (badge, color) = if registered && path_matches && !needs_refresh {
                        ("Active", ACCENT)
                    } else if registered && path_matches {
                        ("Update Available", Color32::from_rgb(235, 185, 95))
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct WallpaperPreviewQuad {
    pub(super) dest_rect: Rect,
    pub(super) uv: Rect,
    pub(super) repeat: bool,
}

pub(super) fn compute_wallpaper_preview_layout(
    screen_rect: Rect,
    image_size: (u32, u32),
    monitor_size: (u32, u32),
    style: WallpaperStyle,
) -> WallpaperPreviewQuad {
    let sw = screen_rect.width().max(1.0);
    let sh = screen_rect.height().max(1.0);
    let iw = image_size.0.max(1) as f32;
    let ih = image_size.1.max(1) as f32;
    let mw = monitor_size.0.max(1) as f32;
    let mh = monitor_size.1.max(1) as f32;

    match style {
        WallpaperStyle::Fill => {
            let scale = (mw / iw).max(mh / ih);
            let u_span = (mw / (iw * scale)).clamp(0.0, 1.0);
            let v_span = (mh / (ih * scale)).clamp(0.0, 1.0);
            let u0 = (1.0 - u_span) * 0.5;
            let v0 = (1.0 - v_span) * 0.5;
            WallpaperPreviewQuad {
                dest_rect: screen_rect,
                uv: Rect::from_min_max(Pos2::new(u0, v0), Pos2::new(u0 + u_span, v0 + v_span)),
                repeat: false,
            }
        }
        WallpaperStyle::Fit => {
            let scale = (mw / iw).min(mh / ih);
            let frac_w = ((iw * scale) / mw).clamp(0.0, 1.0);
            let frac_h = ((ih * scale) / mh).clamp(0.0, 1.0);
            WallpaperPreviewQuad {
                dest_rect: Rect::from_center_size(
                    screen_rect.center(),
                    Vec2::new(sw * frac_w, sh * frac_h),
                ),
                uv: Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                repeat: false,
            }
        }
        WallpaperStyle::Stretch => WallpaperPreviewQuad {
            dest_rect: screen_rect,
            uv: Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            repeat: false,
        },
        WallpaperStyle::Tile => WallpaperPreviewQuad {
            dest_rect: screen_rect,
            uv: Rect::from_min_max(Pos2::ZERO, Pos2::new(mw / iw, mh / ih)),
            repeat: true,
        },
        WallpaperStyle::Center => {
            let img_w_in_preview = sw * (iw / mw);
            let img_h_in_preview = sh * (ih / mh);
            let img_rect = Rect::from_center_size(
                screen_rect.center(),
                Vec2::new(img_w_in_preview, img_h_in_preview),
            );
            let dest_rect = img_rect.intersect(screen_rect);
            let u0 =
                ((dest_rect.min.x - img_rect.min.x) / img_rect.width().max(1e-6)).clamp(0.0, 1.0);
            let v0 =
                ((dest_rect.min.y - img_rect.min.y) / img_rect.height().max(1e-6)).clamp(0.0, 1.0);
            let u1 =
                ((dest_rect.max.x - img_rect.min.x) / img_rect.width().max(1e-6)).clamp(0.0, 1.0);
            let v1 =
                ((dest_rect.max.y - img_rect.min.y) / img_rect.height().max(1e-6)).clamp(0.0, 1.0);
            WallpaperPreviewQuad {
                dest_rect,
                uv: Rect::from_min_max(Pos2::new(u0, v0), Pos2::new(u1, v1)),
                repeat: false,
            }
        }
    }
}

pub(super) fn build_wallpaper_modal(
    ui: &egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
) {
    let Some(modal) = &mut state.wallpaper_modal else {
        return;
    };

    let screen_rect = ui.ctx().content_rect();
    egui::Area::new(ui.scope_id().with("wallpaper_backdrop"))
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

    let styles = WallpaperStyle::ALL;
    if ui.input(|i| i.key_pressed(egui::Key::ArrowLeft))
        && let Some(idx) = styles.iter().position(|&s| s == modal.style)
    {
        let prev = (idx + styles.len() - 1) % styles.len();
        modal.style = styles[prev];
    }
    if ui.input(|i| i.key_pressed(egui::Key::ArrowRight))
        && let Some(idx) = styles.iter().position(|&s| s == modal.style)
    {
        let next = (idx + 1) % styles.len();
        modal.style = styles[next];
    }

    let inner_w = (screen_rect.width() - 48.0).clamp(320.0, 480.0);
    let max_preview_h = (screen_rect.height() * 0.42).clamp(110.0, 260.0);

    egui::Area::new(ui.scope_id().with("wallpaper_modal"))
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
                    ui.set_width(inner_w);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Set as Wallpaper")
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(ui, Icon::Close, Vec2::splat(22.0), false, true, "Close")
                                .clicked()
                            {
                                cancel_now = true;
                            }
                        });
                    });
                    ui.separator();
                    ui.add_space(8.0);

                    let stage_w = (inner_w - 4.0).max(200.0);
                    let mon_w = modal.monitor_size.0.max(1) as f32;
                    let mon_h = modal.monitor_size.1.max(1) as f32;
                    let aspect = (mon_w / mon_h).clamp(0.35, 4.0);
                    let bezel_pad = 5.0;
                    let avail_scr_w = (stage_w - 24.0 - bezel_pad * 2.0).max(80.0);
                    let avail_scr_h = (max_preview_h - 18.0 - bezel_pad * 2.0).max(60.0);
                    let (scr_w, scr_h) = if avail_scr_w / avail_scr_h > aspect {
                        (avail_scr_h * aspect, avail_scr_h)
                    } else {
                        (avail_scr_w, avail_scr_w / aspect)
                    };
                    let stage_h = scr_h + bezel_pad * 2.0 + 18.0;

                    let (stage_rect, _) =
                        ui.allocate_exact_size(Vec2::new(stage_w, stage_h), Sense::hover());
                    if ui.is_rect_visible(stage_rect) {
                        let painter = ui.painter();
                        painter.rect(
                            stage_rect,
                            CornerRadius::same(8),
                            WELL_BG,
                            Stroke::new(1.0, BORDER_SUBTLE),
                            egui::StrokeKind::Inside,
                        );

                        let bezel_rect = Rect::from_center_size(
                            stage_rect.center(),
                            Vec2::new(scr_w + bezel_pad * 2.0, scr_h + bezel_pad * 2.0),
                        );
                        painter.rect(
                            bezel_rect,
                            CornerRadius::same(6),
                            Color32::from_rgb(14, 16, 20),
                            Stroke::new(1.5, BORDER_STRONG),
                            egui::StrokeKind::Inside,
                        );

                        let mon_screen_rect =
                            Rect::from_center_size(bezel_rect.center(), Vec2::new(scr_w, scr_h));
                        let bg = modal.desktop_bg_color;
                        painter.rect_filled(
                            mon_screen_rect,
                            0.0,
                            Color32::from_rgb(bg[0], bg[1], bg[2]),
                        );

                        let quad = compute_wallpaper_preview_layout(
                            mon_screen_rect,
                            modal.image_size,
                            modal.monitor_size,
                            modal.style,
                        );

                        if let Some(img) = &modal.preview_image {
                            let tex_id = if quad.repeat {
                                let tex = modal.preview_tex_repeat.get_or_insert_with(|| {
                                    ui.ctx().load_texture(
                                        "ql_wallpaper_preview_repeat",
                                        egui::ImageData::Color(Arc::clone(img)),
                                        egui::TextureOptions {
                                            wrap_mode: egui::TextureWrapMode::Repeat,
                                            ..egui::TextureOptions::LINEAR
                                        },
                                    )
                                });
                                tex.id()
                            } else {
                                let tex = modal.preview_tex_clamp.get_or_insert_with(|| {
                                    ui.ctx().load_texture(
                                        "ql_wallpaper_preview_clamp",
                                        egui::ImageData::Color(Arc::clone(img)),
                                        egui::TextureOptions::LINEAR,
                                    )
                                });
                                tex.id()
                            };
                            painter.with_clip_rect(mon_screen_rect).image(
                                tex_id,
                                quad.dest_rect,
                                quad.uv,
                                Color32::WHITE,
                            );
                        } else {
                            painter.text(
                                mon_screen_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                "Preview unavailable",
                                FontId::new(11.5, FontFamily::Proportional),
                                TEXT_MUTED,
                            );
                        }

                        // Subtle translucent Windows taskbar silhouette at bottom of monitor screen.
                        let bar_h = (mon_screen_rect.height() * 0.065).clamp(8.0, 14.0);
                        let bar_rect = Rect::from_min_max(
                            Pos2::new(mon_screen_rect.min.x, mon_screen_rect.max.y - bar_h),
                            mon_screen_rect.max,
                        );
                        painter.rect_filled(
                            bar_rect,
                            0.0,
                            Color32::from_rgba_unmultiplied(18, 20, 26, 175),
                        );
                        painter.line_segment(
                            [bar_rect.left_top(), bar_rect.right_top()],
                            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 22)),
                        );

                        let pill_h = (bar_h * 0.45).clamp(3.0, 6.0);
                        let pill_w = pill_h * 1.15;
                        let pill_gap = (pill_w * 0.7).max(2.5);
                        let count = 4usize;
                        let group_w = count as f32 * pill_w + (count - 1) as f32 * pill_gap;
                        let start_x = bar_rect.center().x - group_w * 0.5;
                        let pill_color = Color32::from_rgba_unmultiplied(210, 218, 232, 115);
                        for idx in 0..count {
                            let px = start_x + idx as f32 * (pill_w + pill_gap);
                            let pill = Rect::from_center_size(
                                Pos2::new(px + pill_w * 0.5, bar_rect.center().y),
                                Vec2::new(pill_w, pill_h),
                            );
                            painter.rect_filled(pill, CornerRadius::same(1), pill_color);
                        }
                        let clock_w = (pill_w * 3.0).min(bar_rect.width() * 0.14);
                        let clock_rect = Rect::from_center_size(
                            Pos2::new(bar_rect.max.x - clock_w * 0.5 - 6.0, bar_rect.center().y),
                            Vec2::new(clock_w, (pill_h * 0.7).max(2.0)),
                        );
                        painter.rect_filled(
                            clock_rect,
                            CornerRadius::same(1),
                            Color32::from_rgba_unmultiplied(200, 208, 220, 85),
                        );

                        painter.rect_stroke(
                            mon_screen_rect,
                            0.0,
                            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 20)),
                            egui::StrokeKind::Inside,
                        );
                    }

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "Image: {} × {}",
                                modal.image_size.0, modal.image_size.1
                            ))
                            .small()
                            .color(TEXT_MUTED),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Display: {} × {}",
                                    modal.monitor_size.0, modal.monitor_size.1
                                ))
                                .small()
                                .color(TEXT_MUTED),
                            );
                        });
                    });

                    ui.add_space(10.0);
                    let seg_total_w = ui.available_width().max(160.0);
                    let seg_w = ((seg_total_w - 4.0) / styles.len() as f32).max(28.0);
                    let seg_font = FontId::new(12.0, FontFamily::Proportional);
                    let (track_rect, _) =
                        ui.allocate_exact_size(Vec2::new(seg_total_w, 28.0), Sense::hover());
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
                            Vec2::new(seg_w, 24.0),
                        );
                        cur_x += seg_w;
                        let selected = modal.style == *style;
                        let resp = ui.interact(
                            seg_rect,
                            ui.scope_id().with(("wallpaper_modal_seg", i)),
                            Sense::click(),
                        );
                        if ui.is_rect_visible(seg_rect) {
                            if selected {
                                ui.painter().rect_filled(
                                    seg_rect,
                                    CornerRadius::same(4),
                                    ACTIVE_PILL_BG,
                                );
                            } else if resp.hovered() {
                                ui.painter().rect_filled(
                                    seg_rect,
                                    CornerRadius::same(4),
                                    ELEVATED_BG,
                                );
                            }
                            let text_color = if selected || resp.hovered() {
                                Color32::WHITE
                            } else {
                                TEXT_SECONDARY
                            };
                            let galley = ui.painter().layout_no_wrap(
                                style.label().to_owned(),
                                seg_font.clone(),
                                text_color,
                            );
                            ui.painter().galley(
                                Pos2::new(
                                    seg_rect.center().x - galley.size().x * 0.5,
                                    seg_rect.center().y - galley.size().y * 0.5,
                                ),
                                galley,
                                text_color,
                            );
                        }
                        if resp.clicked() {
                            modal.style = *style;
                        }
                    }

                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let apply_btn = egui::Button::new(
                                egui::RichText::new("Set Wallpaper")
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(ACTIVE_PILL_BG)
                            .stroke(Stroke::new(1.0, ACCENT));
                            if ui.add(apply_btn).clicked() {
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
        actions.push(UiAction::CancelWallpaperDialog);
    } else if apply_now {
        actions.push(UiAction::SetWallpaper(modal.style));
    }
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, Rect, Vec2};

    use super::compute_wallpaper_preview_layout;
    use crate::platform::WallpaperStyle;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn wallpaper_preview_layout_computes_fill_fit_stretch_tile_center() {
        let scr = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(192.0, 108.0));
        let mon = (1920, 1080);

        // Smaller 480x320 (3:2) image on 1920x1080 (16:9) display:
        // Fill crops vertically: scale = 1920/480 = 4.0, scaled height = 1280, v_span = 1080/1280 = 0.84375.
        let fill = compute_wallpaper_preview_layout(scr, (480, 320), mon, WallpaperStyle::Fill);
        assert_eq!(fill.dest_rect, scr);
        assert!(!fill.repeat);
        assert!(approx(fill.uv.min.x, 0.0) && approx(fill.uv.max.x, 1.0));
        assert!(approx(fill.uv.height(), 1080.0 / 1280.0));
        assert!(approx(fill.uv.center().y, 0.5));

        // Fit pillarboxes horizontally: scale = 1080/320 = 3.375, scaled width = 1620, frac_w = 1620/1920 = 0.84375.
        let fit = compute_wallpaper_preview_layout(scr, (480, 320), mon, WallpaperStyle::Fit);
        assert!(!fit.repeat);
        assert!(approx(fit.dest_rect.height(), scr.height()));
        assert!(approx(
            fit.dest_rect.width(),
            scr.width() * (1620.0 / 1920.0)
        ));
        assert!(approx(fit.dest_rect.center().x, scr.center().x));

        // Stretch covers entire screen with full UV.
        let stretch =
            compute_wallpaper_preview_layout(scr, (480, 320), mon, WallpaperStyle::Stretch);
        assert_eq!(stretch.dest_rect, scr);
        assert!(!stretch.repeat);
        assert_eq!(
            stretch.uv,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))
        );

        // Tile repeats at actual pixel ratio.
        let tile = compute_wallpaper_preview_layout(scr, (480, 320), mon, WallpaperStyle::Tile);
        assert_eq!(tile.dest_rect, scr);
        assert!(tile.repeat);
        assert!(approx(tile.uv.max.x, 1920.0 / 480.0));
        assert!(approx(tile.uv.max.y, 1080.0 / 320.0));

        // Center with smaller image sits centered at 1:1 pixel ratio.
        let center_small =
            compute_wallpaper_preview_layout(scr, (480, 320), mon, WallpaperStyle::Center);
        assert!(!center_small.repeat);
        assert!(approx(center_small.dest_rect.width(), scr.width() * 0.25));
        assert!(approx(
            center_small.dest_rect.height(),
            scr.height() * (320.0 / 1080.0)
        ));
        assert_eq!(
            center_small.uv,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))
        );

        // Center with larger 3840x2160 image clips to screen_rect with central 50% UV.
        let center_large =
            compute_wallpaper_preview_layout(scr, (3840, 2160), mon, WallpaperStyle::Center);
        assert_eq!(center_large.dest_rect, scr);
        assert!(approx(center_large.uv.min.x, 0.25) && approx(center_large.uv.max.x, 0.75));
        assert!(approx(center_large.uv.min.y, 0.25) && approx(center_large.uv.max.y, 0.75));
    }
}
