use std::path::Path;

use egui::{Color32, CornerRadius, Frame, Margin, Sense, Stroke, Vec2};

use super::crop_censor::compact_filter_pill;
use super::icons::{Icon, icon_button};
use super::state::{PermanentDeleteReason, UiAction, UiState};
use super::theme::{
    ACCENT, ACTIVE_PILL_BG, BORDER_STRONG, BORDER_SUBTLE, POPUP_BG, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_SECONDARY, WELL_BG,
};
use crate::ops::{
    MAX_EDIT_DIMENSION, ResizeFilter, filename_stem_char_len, validate_rename_filename,
};
use crate::source::is_supported_image_extension;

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
