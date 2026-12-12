use egui::{Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, Stroke, Vec2};

use super::icons::{Icon, icon_button};
use super::state::{CropDragState, UiAction, UiState};
use super::theme::{
    ACCENT, ACTIVE_PILL_BG, BORDER_STRONG, BORDER_SUBTLE, CHROME_BG, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_SECONDARY, WELL_BG,
};
use crate::ops::{
    CensorMode, CropAspectPreset, CropHandle, CropRect, apply_crop_drag, fit_crop_to_aspect,
};
use crate::render::viewport::ImageScreenMapping;
use crate::render::{CROP_VIEWPORT_PADDING_LOGICAL, compute_image_screen_mapping};

pub(super) fn build_crop_bar(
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

pub(super) fn build_censor_bar(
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

pub(super) fn compact_filter_pill(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
) -> egui::Response {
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

pub(super) fn build_crop_overlay(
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

pub(super) fn build_censor_overlay(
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
