use egui::{
    Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, Sense, Stroke, Vec2,
};

use super::icons::{Icon, icon_button};
use super::info_panel::format_file_size;
use super::state::{UiAction, UiState};
use super::theme::{
    ACCENT, ACTIVE_PILL_BG, BORDER_STRONG, BORDER_SUBTLE, CHROME_BG, ELEVATED_BG,
    ELEVATED_HOVER_BG, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, WELL_BG,
};
use crate::render::ZoomMode;
use crate::settings::ShortcutAction;

pub(super) fn build_bottom_bar(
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
                                state.shortcut_tip("Previous page", ShortcutAction::StepFramePrev)
                            } else {
                                state.shortcut_tip("Previous frame", ShortcutAction::StepFramePrev)
                            };
                            if icon_button(ui, Icon::StepBack, media_btn, false, true, &prev_tip)
                                .clicked()
                            {
                                actions.push(UiAction::AnimStepPrev);
                            }
                            if !state.anim_is_multi_page {
                                let (play_icon, play_tip) = if state.anim_playing {
                                    (
                                        Icon::Pause,
                                        state.shortcut_tip(
                                            "Pause animation",
                                            ShortcutAction::PlayPause,
                                        ),
                                    )
                                } else {
                                    (
                                        Icon::Play,
                                        state.shortcut_tip(
                                            "Play animation",
                                            ShortcutAction::PlayPause,
                                        ),
                                    )
                                };
                                if icon_button(ui, play_icon, media_btn, false, true, &play_tip)
                                    .clicked()
                                {
                                    actions.push(UiAction::AnimTogglePlay);
                                }
                            }
                            let next_tip = if state.anim_is_multi_page {
                                state.shortcut_tip("Next page", ShortcutAction::StepFrameNext)
                            } else {
                                state.shortcut_tip("Next frame", ShortcutAction::StepFrameNext)
                            };
                            if icon_button(ui, Icon::StepForward, media_btn, false, true, &next_tip)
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

pub(super) fn build_zoom_mode_segmented(
    ui: &mut egui::Ui,
    state: &UiState,
    actions: &mut Vec<UiAction>,
) {
    let modes = [
        (
            ZoomMode::ShrinkToFit,
            "Shrink",
            state.shortcut_tip(
                "Shrink large images to fit window",
                ShortcutAction::ZoomShrinkToFit,
            ),
            UiAction::ZoomShrinkToFit,
        ),
        (
            ZoomMode::FitToWindow,
            "Fit",
            state.shortcut_tip(
                "Scale any image to fill window",
                ShortcutAction::ZoomFitWindow,
            ),
            UiAction::ZoomFitWindow,
        ),
        (
            ZoomMode::ActualSize,
            "1:1",
            state.shortcut_tip("Actual pixel size 100%", ShortcutAction::ZoomActual),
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
        if resp.on_hover_text(tip.as_str()).clicked() {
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
                &state.shortcut_tip("Zoom out", ShortcutAction::ZoomOut),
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
            if pct_resp.on_hover_text("100% / Shrink to fit").clicked() {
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
                &state.shortcut_tip("Zoom in", ShortcutAction::ZoomIn),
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
        state.shortcut_tip("Smooth scaling: On", ShortcutAction::ToggleSmooth)
    } else {
        state.shortcut_tip("Smooth scaling: Off", ShortcutAction::ToggleSmooth)
    };
    if resp.on_hover_text(tip).clicked() {
        actions.push(UiAction::ToggleSmooth);
    }
}
