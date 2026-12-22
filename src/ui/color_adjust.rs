use egui::{Color32, CornerRadius, Frame, Margin, Pos2, Rect, Sense, Stroke, Vec2};

use super::icons::{Icon, icon_button};
use super::state::{UiAction, UiState};
use super::theme::{
    ACCENT, ACTIVE_PILL_BG, BORDER_STRONG, BORDER_SUBTLE, CHROME_BG, ELEVATED_BG, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY, WELL_BG,
};
use crate::ops::{ColorAdjustments, SpatialFilter, SpatialFilterKind};

pub(super) const PANEL_WIDTH: f32 = 276.0;
pub(super) const FOOTER_HEIGHT: f32 = 74.0;

#[derive(Clone, Copy)]
pub(super) struct SliderSpec {
    pub(super) min: f32,
    pub(super) max: f32,
    pub(super) default: f32,
    pub(super) step: f32,
    pub(super) decimals: usize,
    pub(super) suffix: &'static str,
    pub(super) logarithmic: bool,
    pub(super) accent: Color32,
    pub(super) dot_color: Option<Color32>,
    pub(super) hue_track: bool,
}

impl SliderSpec {
    fn value_to_norm(self, value: f32) -> f32 {
        let clamped = value.clamp(self.min, self.max);
        if self.logarithmic {
            let min_l = self.min.ln();
            let max_l = self.max.ln();
            ((clamped.ln() - min_l) / (max_l - min_l)).clamp(0.0, 1.0)
        } else {
            ((clamped - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
        }
    }

    fn norm_to_value(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        let raw = if self.logarithmic {
            let min_l = self.min.ln();
            let max_l = self.max.ln();
            (min_l + t * (max_l - min_l)).exp()
        } else {
            self.min + t * (self.max - self.min)
        };
        let snapped = (raw / self.step).round() * self.step;
        let clamped = snapped.clamp(self.min, self.max);
        if (clamped - self.default).abs() < self.step * 0.25 {
            self.default
        } else {
            clamped
        }
    }
}

pub(super) fn build_color_adjust_panel(
    ui: &mut egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
    has_modal: bool,
) {
    let Some(color_state) = &mut state.color_adjust else {
        return;
    };

    let panel_frame = Frame::NONE
        .fill(CHROME_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .inner_margin(Margin::same(10));

    egui::Panel::left("adjust_panel")
        .exact_size(PANEL_WIDTH)
        .resizable(false)
        .frame(panel_frame)
        .show(ui, |ui| {
            if has_modal {
                ui.disable();
            }

            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Adjust").strong().color(TEXT_PRIMARY));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(
                        ui,
                        Icon::Close,
                        Vec2::splat(22.0),
                        false,
                        true,
                        "Cancel (Esc)",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::CancelColorAdjust);
                    }
                });
            });
            ui.separator();

            ui.add_space(6.0);

            let scroll_h = (ui.available_height() - FOOTER_HEIGHT).max(80.0);
            ui.allocate_ui(Vec2::new(ui.available_width(), scroll_h), |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("color_adjust_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        let p = &mut color_state.params;

                        // Levels card (input black/midtone/white + output black/white)
                        let levels_dirty = !p.is_levels_identity();
                        let mut reset_levels = false;
                        let mut auto_levels = false;
                        levels_section_card(
                            ui,
                            p,
                            levels_dirty,
                            &mut auto_levels,
                            &mut reset_levels,
                        );
                        if auto_levels {
                            actions.push(UiAction::AutoFillLevels);
                        }
                        if reset_levels {
                            p.levels_in_black = 0.0;
                            p.levels_midtone = 1.0;
                            p.levels_in_white = 255.0;
                            p.levels_out_black = 0.0;
                            p.levels_out_white = 255.0;
                        }

                        let tone_dirty = p.brightness.abs() > 1e-4
                            || p.contrast.abs() > 1e-4
                            || (p.gamma - 1.0).abs() > 1e-4;
                        let mut reset_tone = false;
                        section_card(ui, "Tone", tone_dirty, &mut reset_tone, |ui| {
                            adjust_slider_row(
                                ui,
                                "Brightness",
                                &mut p.brightness,
                                SliderSpec {
                                    min: -100.0,
                                    max: 100.0,
                                    default: 0.0,
                                    step: 1.0,
                                    decimals: 0,
                                    suffix: "",
                                    logarithmic: false,
                                    accent: ACCENT,
                                    dot_color: None,
                                    hue_track: false,
                                },
                            );
                            adjust_slider_row(
                                ui,
                                "Contrast",
                                &mut p.contrast,
                                SliderSpec {
                                    min: -100.0,
                                    max: 100.0,
                                    default: 0.0,
                                    step: 1.0,
                                    decimals: 0,
                                    suffix: "",
                                    logarithmic: false,
                                    accent: ACCENT,
                                    dot_color: None,
                                    hue_track: false,
                                },
                            );
                            adjust_slider_row(
                                ui,
                                "Gamma",
                                &mut p.gamma,
                                SliderSpec {
                                    min: 0.20,
                                    max: 5.00,
                                    default: 1.00,
                                    step: 0.01,
                                    decimals: 2,
                                    suffix: "",
                                    logarithmic: true,
                                    accent: ACCENT,
                                    dot_color: None,
                                    hue_track: false,
                                },
                            );
                        });
                        if reset_tone {
                            p.brightness = 0.0;
                            p.contrast = 0.0;
                            p.gamma = 1.0;
                        }

                        let color_dirty = p.hue.abs() > 1e-4 || p.saturation.abs() > 1e-4;
                        let mut reset_color = false;
                        section_card(ui, "Color", color_dirty, &mut reset_color, |ui| {
                            adjust_slider_row(
                                ui,
                                "Hue",
                                &mut p.hue,
                                SliderSpec {
                                    min: -180.0,
                                    max: 180.0,
                                    default: 0.0,
                                    step: 1.0,
                                    decimals: 0,
                                    suffix: "°",
                                    logarithmic: false,
                                    accent: ACCENT,
                                    dot_color: None,
                                    hue_track: true,
                                },
                            );
                            adjust_slider_row(
                                ui,
                                "Saturation",
                                &mut p.saturation,
                                SliderSpec {
                                    min: -100.0,
                                    max: 100.0,
                                    default: 0.0,
                                    step: 1.0,
                                    decimals: 0,
                                    suffix: "",
                                    logarithmic: false,
                                    accent: ACCENT,
                                    dot_color: None,
                                    hue_track: false,
                                },
                            );
                        });
                        if reset_color {
                            p.hue = 0.0;
                            p.saturation = 0.0;
                        }

                        let rgb_dirty =
                            p.red.abs() > 1e-4 || p.green.abs() > 1e-4 || p.blue.abs() > 1e-4;
                        let mut reset_rgb = false;
                        section_card(ui, "RGB Channels", rgb_dirty, &mut reset_rgb, |ui| {
                            adjust_slider_row(
                                ui,
                                "Red",
                                &mut p.red,
                                SliderSpec {
                                    min: -100.0,
                                    max: 100.0,
                                    default: 0.0,
                                    step: 1.0,
                                    decimals: 0,
                                    suffix: "",
                                    logarithmic: false,
                                    accent: Color32::from_rgb(228, 102, 102),
                                    dot_color: Some(Color32::from_rgb(228, 102, 102)),
                                    hue_track: false,
                                },
                            );
                            adjust_slider_row(
                                ui,
                                "Green",
                                &mut p.green,
                                SliderSpec {
                                    min: -100.0,
                                    max: 100.0,
                                    default: 0.0,
                                    step: 1.0,
                                    decimals: 0,
                                    suffix: "",
                                    logarithmic: false,
                                    accent: Color32::from_rgb(104, 204, 132),
                                    dot_color: Some(Color32::from_rgb(104, 204, 132)),
                                    hue_track: false,
                                },
                            );
                            adjust_slider_row(
                                ui,
                                "Blue",
                                &mut p.blue,
                                SliderSpec {
                                    min: -100.0,
                                    max: 100.0,
                                    default: 0.0,
                                    step: 1.0,
                                    decimals: 0,
                                    suffix: "",
                                    logarithmic: false,
                                    accent: Color32::from_rgb(106, 162, 238),
                                    dot_color: Some(Color32::from_rgb(106, 162, 238)),
                                    hue_track: false,
                                },
                            );
                        });
                        if reset_rgb {
                            p.red = 0.0;
                            p.green = 0.0;
                            p.blue = 0.0;
                        }

                        // Effects card (Blur, Sharpen, Edge, Emboss)
                        let effect_modified =
                            color_state.spatial_filter.is_some_and(|f| !f.is_identity());
                        let mut reset_effect = false;
                        section_card(ui, "Effects", effect_modified, &mut reset_effect, |ui| {
                            build_filter_kind_strip(ui, &mut color_state.spatial_filter);

                            if let Some(active) = &mut color_state.spatial_filter {
                                ui.add_space(4.0);
                                build_spatial_filter_controls(ui, active);
                            }
                        });
                        if reset_effect {
                            color_state.spatial_filter = None;
                            if color_state.params.is_identity() {
                                color_state.compare_original = false;
                            }
                        }
                    });
            });

            // Pinned bottom action bar
            let is_identity = color_state.is_identity();
            let mut reset_all = false;
            build_preview_panel_footer(
                ui,
                is_identity,
                &mut color_state.compare_original,
                &mut reset_all,
                actions,
                UiAction::ApplyColorAdjust,
                UiAction::CancelColorAdjust,
            );
            if reset_all {
                color_state.params = ColorAdjustments::IDENTITY;
                color_state.spatial_filter = None;
                color_state.compare_original = false;
            }
        });
}

fn build_spatial_filter_controls(ui: &mut egui::Ui, active: &mut SpatialFilter) {
    match active {
        SpatialFilter::GaussianBlur { radius } => {
            adjust_slider_row(
                ui,
                "Radius",
                radius,
                SliderSpec {
                    min: 0.0,
                    max: 20.0,
                    default: 2.0,
                    step: 0.25,
                    decimals: 2,
                    suffix: " px",
                    logarithmic: false,
                    accent: ACCENT,
                    dot_color: None,
                    hue_track: false,
                },
            );
        }
        SpatialFilter::UnsharpMask {
            amount,
            radius,
            threshold,
        } => {
            adjust_slider_row(
                ui,
                "Amount",
                amount,
                SliderSpec {
                    min: 0.0,
                    max: 300.0,
                    default: 100.0,
                    step: 5.0,
                    decimals: 0,
                    suffix: "%",
                    logarithmic: false,
                    accent: ACCENT,
                    dot_color: None,
                    hue_track: false,
                },
            );
            adjust_slider_row(
                ui,
                "Radius",
                radius,
                SliderSpec {
                    min: 0.5,
                    max: 10.0,
                    default: 1.5,
                    step: 0.25,
                    decimals: 2,
                    suffix: " px",
                    logarithmic: false,
                    accent: ACCENT,
                    dot_color: None,
                    hue_track: false,
                },
            );
            let mut thresh_f = f32::from(*threshold);
            adjust_slider_row(
                ui,
                "Threshold",
                &mut thresh_f,
                SliderSpec {
                    min: 0.0,
                    max: 64.0,
                    default: 0.0,
                    step: 1.0,
                    decimals: 0,
                    suffix: "",
                    logarithmic: false,
                    accent: ACCENT,
                    dot_color: None,
                    hue_track: false,
                },
            );
            *threshold = thresh_f.round().clamp(0.0, 64.0) as u8;
        }
        SpatialFilter::EdgeDetect {
            strength,
            blend,
            color,
        } => {
            adjust_slider_row(
                ui,
                "Strength",
                strength,
                SliderSpec {
                    min: 0.2,
                    max: 4.0,
                    default: 1.0,
                    step: 0.05,
                    decimals: 2,
                    suffix: "",
                    logarithmic: false,
                    accent: ACCENT,
                    dot_color: None,
                    hue_track: false,
                },
            );
            adjust_slider_row(
                ui,
                "Blend",
                blend,
                SliderSpec {
                    min: 0.0,
                    max: 100.0,
                    default: 100.0,
                    step: 1.0,
                    decimals: 0,
                    suffix: "%",
                    logarithmic: false,
                    accent: ACCENT,
                    dot_color: None,
                    hue_track: false,
                },
            );
            ui.add_space(2.0);
            ui.checkbox(color, "Color edges");
        }
        SpatialFilter::Emboss {
            strength,
            angle_deg,
            blend,
        } => {
            adjust_slider_row(
                ui,
                "Strength",
                strength,
                SliderSpec {
                    min: 0.2,
                    max: 4.0,
                    default: 1.0,
                    step: 0.05,
                    decimals: 2,
                    suffix: "",
                    logarithmic: false,
                    accent: ACCENT,
                    dot_color: None,
                    hue_track: false,
                },
            );
            adjust_slider_row(
                ui,
                "Angle",
                angle_deg,
                SliderSpec {
                    min: -180.0,
                    max: 180.0,
                    default: 135.0,
                    step: 5.0,
                    decimals: 0,
                    suffix: "°",
                    logarithmic: false,
                    accent: ACCENT,
                    dot_color: None,
                    hue_track: false,
                },
            );
            adjust_slider_row(
                ui,
                "Blend",
                blend,
                SliderSpec {
                    min: 0.0,
                    max: 100.0,
                    default: 100.0,
                    step: 1.0,
                    decimals: 0,
                    suffix: "%",
                    logarithmic: false,
                    accent: ACCENT,
                    dot_color: None,
                    hue_track: false,
                },
            );
        }
    }
}

fn build_filter_kind_strip(ui: &mut egui::Ui, active: &mut Option<SpatialFilter>) {
    let kinds = [
        SpatialFilterKind::GaussianBlur,
        SpatialFilterKind::UnsharpMask,
        SpatialFilterKind::EdgeDetect,
        SpatialFilterKind::Emboss,
    ];
    let avail_w = ui.available_width();
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, 26.0), Sense::hover());
    if ui.is_rect_visible(track_rect) {
        ui.painter().rect(
            track_rect,
            CornerRadius::same(6),
            CHROME_BG,
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
    }

    let inner_w = (track_rect.width() - 4.0).max(40.0);
    let seg_w = inner_w / kinds.len() as f32;
    let font = egui::FontId::new(11.5, egui::FontFamily::Proportional);
    let current_kind = active.map(SpatialFilter::kind);

    for (i, &kind) in kinds.iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            Pos2::new(
                track_rect.min.x + 2.0 + seg_w * i as f32,
                track_rect.min.y + 2.0,
            ),
            Vec2::new(seg_w, 22.0),
        );
        let selected = current_kind == Some(kind);
        let resp = ui.interact(
            seg_rect,
            ui.scope_id().with(("filter_kind", i)),
            Sense::click(),
        );
        if ui.is_rect_visible(seg_rect) {
            if selected {
                ui.painter()
                    .rect_filled(seg_rect, CornerRadius::same(4), ACTIVE_PILL_BG);
                ui.painter().rect_stroke(
                    seg_rect,
                    CornerRadius::same(4),
                    Stroke::new(1.0, BORDER_STRONG),
                    egui::StrokeKind::Inside,
                );
            } else if resp.hovered() {
                ui.painter()
                    .rect_filled(seg_rect, CornerRadius::same(4), ELEVATED_BG);
            }
            let color = if selected {
                Color32::WHITE
            } else if resp.hovered() {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            };
            let galley = ui
                .painter()
                .layout_no_wrap(kind.label().to_owned(), font.clone(), color);
            ui.painter().galley(
                Pos2::new(
                    seg_rect.center().x - galley.size().x * 0.5,
                    seg_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                color,
            );
        }
        if resp.clicked() {
            if selected {
                *active = None;
            } else {
                *active = Some(kind.default_filter());
            }
        }
    }
}

fn levels_section_card(
    ui: &mut egui::Ui,
    p: &mut ColorAdjustments,
    modified: bool,
    auto_clicked: &mut bool,
    reset_clicked: &mut bool,
) {
    Frame::NONE
        .fill(WELL_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Levels")
                        .small()
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if modified {
                        let resp = ui.add(
                            egui::Label::new(egui::RichText::new("Reset").small().color(ACCENT))
                                .sense(Sense::click())
                                .selectable(false),
                        );
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            *reset_clicked = true;
                        }
                    }
                    let auto_resp = ui
                        .add(
                            egui::Label::new(
                                egui::RichText::new("Auto").small().color(TEXT_SECONDARY),
                            )
                            .sense(Sense::click())
                            .selectable(false),
                        )
                        .on_hover_text("Auto levels");
                    if auto_resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if auto_resp.clicked() {
                        *auto_clicked = true;
                    }
                });
            });

            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.y = 5.0;

            ui.label(egui::RichText::new("Input").small().color(TEXT_SECONDARY));
            input_levels_bar(
                ui,
                &mut p.levels_in_black,
                &mut p.levels_midtone,
                &mut p.levels_in_white,
            );

            ui.horizontal(|ui| {
                let col_w = ((ui.available_width() - 8.0) / 3.0).max(56.0);
                ui.spacing_mut().item_spacing.x = 4.0;
                let max_black = (p.levels_in_white - 1.0).clamp(0.0, 254.0);
                let min_white = (p.levels_in_black + 1.0).clamp(1.0, 255.0);

                ui.scope(|ui| {
                    if p.levels_in_black > 0.4 {
                        ui.visuals_mut().override_text_color = Some(ACCENT);
                    }
                    let resp = ui
                        .add_sized(
                            [col_w, 18.0],
                            egui::DragValue::new(&mut p.levels_in_black)
                                .range(0.0..=max_black)
                                .speed(1.0)
                                .fixed_decimals(0),
                        )
                        .on_hover_text("Input black point");
                    if resp.double_clicked() {
                        p.levels_in_black = 0.0;
                    }
                });

                ui.scope(|ui| {
                    if (p.levels_midtone - 1.0).abs() > 0.005 {
                        ui.visuals_mut().override_text_color = Some(ACCENT);
                    }
                    let resp = ui
                        .add_sized(
                            [col_w, 18.0],
                            egui::DragValue::new(&mut p.levels_midtone)
                                .range(0.20..=5.00)
                                .speed(0.01)
                                .fixed_decimals(2),
                        )
                        .on_hover_text("Midtone gamma");
                    if resp.double_clicked() {
                        p.levels_midtone = 1.0;
                    }
                });

                ui.scope(|ui| {
                    if p.levels_in_white < 254.6 {
                        ui.visuals_mut().override_text_color = Some(ACCENT);
                    }
                    let resp = ui
                        .add_sized(
                            [col_w, 18.0],
                            egui::DragValue::new(&mut p.levels_in_white)
                                .range(min_white..=255.0)
                                .speed(1.0)
                                .fixed_decimals(0),
                        )
                        .on_hover_text("Input white point");
                    if resp.double_clicked() {
                        p.levels_in_white = 255.0;
                    }
                });
            });

            ui.add_space(2.0);
            ui.label(egui::RichText::new("Output").small().color(TEXT_SECONDARY));
            output_levels_bar(ui, &mut p.levels_out_black, &mut p.levels_out_white);

            ui.horizontal(|ui| {
                ui.scope(|ui| {
                    if p.levels_out_black > 0.4 {
                        ui.visuals_mut().override_text_color = Some(ACCENT);
                    }
                    let resp = ui
                        .add_sized(
                            [60.0, 18.0],
                            egui::DragValue::new(&mut p.levels_out_black)
                                .range(0.0..=255.0)
                                .speed(1.0)
                                .fixed_decimals(0),
                        )
                        .on_hover_text("Output black point");
                    if resp.double_clicked() {
                        p.levels_out_black = 0.0;
                    }
                });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.scope(|ui| {
                        if p.levels_out_white < 254.6 {
                            ui.visuals_mut().override_text_color = Some(ACCENT);
                        }
                        let resp = ui
                            .add_sized(
                                [60.0, 18.0],
                                egui::DragValue::new(&mut p.levels_out_white)
                                    .range(0.0..=255.0)
                                    .speed(1.0)
                                    .fixed_decimals(0),
                            )
                            .on_hover_text("Output white point");
                        if resp.double_clicked() {
                            p.levels_out_white = 255.0;
                        }
                    });
                });
            });
        });
}

fn paint_gray_ramp(painter: &egui::Painter, rect: Rect) {
    let segs = 24usize;
    let w = rect.width();
    for i in 0..segs {
        let f0 = i as f32 / segs as f32;
        let f1 = (i + 1) as f32 / segs as f32;
        let v = (((f0 + f1) * 0.5) * 230.0 + 15.0) as u8;
        let seg = Rect::from_min_max(
            Pos2::new(rect.min.x + w * f0, rect.min.y),
            Pos2::new(rect.min.x + w * f1, rect.max.y),
        );
        let cr = if i == 0 {
            CornerRadius {
                nw: 2,
                sw: 2,
                ne: 0,
                se: 0,
            }
        } else if i + 1 == segs {
            CornerRadius {
                nw: 0,
                sw: 0,
                ne: 2,
                se: 2,
            }
        } else {
            CornerRadius::ZERO
        };
        painter.rect_filled(seg, cr, Color32::from_gray(v));
    }
    painter.rect_stroke(
        rect,
        CornerRadius::same(2),
        Stroke::new(1.0, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );
}

fn input_levels_bar(ui: &mut egui::Ui, in_black: &mut f32, midtone: &mut f32, in_white: &mut f32) {
    let avail_w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, 22.0), Sense::click_and_drag());
    let thumb_r = 5.5f32;
    let track_min_x = rect.min.x + thumb_r;
    let track_max_x = (rect.max.x - thumb_r).max(track_min_x + 1.0);
    let track_w = track_max_x - track_min_x;

    let b_t = (*in_black / 255.0).clamp(0.0, 254.0 / 255.0);
    let w_t = (*in_white / 255.0).clamp(b_t + 1.0 / 255.0, 1.0);
    let mid_rel = 0.5f32.powf(midtone.clamp(0.20, 5.00)).clamp(0.02, 0.98);
    let m_t = b_t + (w_t - b_t) * mid_rel;

    let drag_id = resp.id.with("levels_in_handle");
    if resp.double_clicked() {
        *in_black = 0.0;
        *midtone = 1.0;
        *in_white = 255.0;
        ui.ctx().data_mut(|d| d.remove::<u8>(drag_id));
    } else if (resp.drag_started_by(egui::PointerButton::Primary) || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let t = ((pos.x - track_min_x) / track_w).clamp(0.0, 1.0);
        let d_b = (t - b_t).abs();
        let d_m = (t - m_t).abs();
        let d_w = (t - w_t).abs();
        let handle = if d_b <= d_m && d_b <= d_w {
            0u8
        } else if d_w <= d_m {
            2u8
        } else {
            1u8
        };
        ui.ctx().data_mut(|d| d.insert_temp(drag_id, handle));
    }

    if (resp.dragged_by(egui::PointerButton::Primary) || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some(handle) = ui.ctx().data(|d| d.get_temp::<u8>(drag_id))
    {
        let t = ((pos.x - track_min_x) / track_w).clamp(0.0, 1.0);
        match handle {
            0 => {
                *in_black = (t * 255.0).round().clamp(0.0, (*in_white - 1.0).max(0.0));
            }
            2 => {
                *in_white = (t * 255.0)
                    .round()
                    .clamp((*in_black + 1.0).min(255.0), 255.0);
            }
            _ => {
                let span = (w_t - b_t).max(1.0 / 255.0);
                let rel = ((t - b_t) / span).clamp(0.031_25, 0.870_55);
                let gamma = (rel.ln() / 0.5f32.ln()).clamp(0.20, 5.00);
                let snapped = (gamma * 100.0).round() / 100.0;
                *midtone = if (snapped - 1.0).abs() < 0.02 {
                    1.0
                } else {
                    snapped
                };
            }
        }
    }
    if !resp.dragged() {
        ui.ctx().data_mut(|d| d.remove::<u8>(drag_id));
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let track_rect = Rect::from_min_max(
            Pos2::new(track_min_x, rect.min.y + 3.0),
            Pos2::new(track_max_x, rect.min.y + 11.0),
        );
        paint_gray_ramp(painter, track_rect);

        let b_t = (*in_black / 255.0).clamp(0.0, 254.0 / 255.0);
        let w_t = (*in_white / 255.0).clamp(b_t + 1.0 / 255.0, 1.0);
        let mid_rel = 0.5f32.powf(midtone.clamp(0.20, 5.00)).clamp(0.02, 0.98);
        let m_t = b_t + (w_t - b_t) * mid_rel;

        let cy = rect.min.y + 15.0;
        let bx = track_min_x + track_w * b_t;
        let mx = track_min_x + track_w * m_t;
        let wx = track_min_x + track_w * w_t;

        // Active tonal span highlight bar
        let span_rect = Rect::from_min_max(
            Pos2::new(bx, track_rect.max.y - 2.0),
            Pos2::new(wx, track_rect.max.y),
        );
        painter.rect_filled(span_rect, CornerRadius::ZERO, ACCENT);

        let b_stroke = if *in_black > 0.4 {
            ACCENT
        } else {
            TEXT_SECONDARY
        };
        let m_stroke = if (*midtone - 1.0).abs() > 0.005 {
            ACCENT
        } else {
            TEXT_PRIMARY
        };
        let w_stroke = if *in_white < 254.6 {
            ACCENT
        } else {
            BORDER_STRONG
        };

        painter.circle(
            Pos2::new(bx, cy),
            4.8,
            Color32::from_gray(28),
            Stroke::new(1.5, b_stroke),
        );
        painter.circle(
            Pos2::new(mx, cy),
            4.5,
            Color32::from_gray(132),
            Stroke::new(1.5, m_stroke),
        );
        painter.circle(
            Pos2::new(wx, cy),
            4.8,
            Color32::from_gray(236),
            Stroke::new(1.5, w_stroke),
        );
    }
}

fn output_levels_bar(ui: &mut egui::Ui, out_black: &mut f32, out_white: &mut f32) {
    let avail_w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, 22.0), Sense::click_and_drag());
    let thumb_r = 5.5f32;
    let track_min_x = rect.min.x + thumb_r;
    let track_max_x = (rect.max.x - thumb_r).max(track_min_x + 1.0);
    let track_w = track_max_x - track_min_x;

    let b_t = (*out_black / 255.0).clamp(0.0, 1.0);
    let w_t = (*out_white / 255.0).clamp(0.0, 1.0);

    let drag_id = resp.id.with("levels_out_handle");
    if resp.double_clicked() {
        *out_black = 0.0;
        *out_white = 255.0;
        ui.ctx().data_mut(|d| d.remove::<u8>(drag_id));
    } else if (resp.drag_started_by(egui::PointerButton::Primary) || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let t = ((pos.x - track_min_x) / track_w).clamp(0.0, 1.0);
        let handle = if (t - b_t).abs() <= (t - w_t).abs() {
            0u8
        } else {
            1u8
        };
        ui.ctx().data_mut(|d| d.insert_temp(drag_id, handle));
    }

    if (resp.dragged_by(egui::PointerButton::Primary) || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some(handle) = ui.ctx().data(|d| d.get_temp::<u8>(drag_id))
    {
        let t = ((pos.x - track_min_x) / track_w).clamp(0.0, 1.0);
        let v = (t * 255.0).round().clamp(0.0, 255.0);
        if handle == 0 {
            *out_black = v;
        } else {
            *out_white = v;
        }
    }
    if !resp.dragged() {
        ui.ctx().data_mut(|d| d.remove::<u8>(drag_id));
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let track_rect = Rect::from_min_max(
            Pos2::new(track_min_x, rect.min.y + 3.0),
            Pos2::new(track_max_x, rect.min.y + 11.0),
        );
        paint_gray_ramp(painter, track_rect);

        let b_t = (*out_black / 255.0).clamp(0.0, 1.0);
        let w_t = (*out_white / 255.0).clamp(0.0, 1.0);
        let cy = rect.min.y + 15.0;
        let bx = track_min_x + track_w * b_t;
        let wx = track_min_x + track_w * w_t;

        let span_rect = Rect::from_min_max(
            Pos2::new(bx.min(wx), track_rect.max.y - 2.0),
            Pos2::new(bx.max(wx), track_rect.max.y),
        );
        painter.rect_filled(span_rect, CornerRadius::ZERO, ACCENT);

        let b_stroke = if *out_black > 0.4 {
            ACCENT
        } else {
            TEXT_SECONDARY
        };
        let w_stroke = if *out_white < 254.6 {
            ACCENT
        } else {
            BORDER_STRONG
        };

        painter.circle(
            Pos2::new(bx, cy),
            4.8,
            Color32::from_gray(28),
            Stroke::new(1.5, b_stroke),
        );
        painter.circle(
            Pos2::new(wx, cy),
            4.8,
            Color32::from_gray(236),
            Stroke::new(1.5, w_stroke),
        );
    }
}

pub(super) fn build_preview_panel_footer(
    ui: &mut egui::Ui,
    is_identity: bool,
    compare_original: &mut bool,
    reset_clicked: &mut bool,
    actions: &mut Vec<UiAction>,
    apply_action: UiAction,
    cancel_action: UiAction,
) {
    ui.separator();
    ui.add_space(4.0);

    let compare_text = if *compare_original {
        "Original"
    } else {
        "Compare (Space)"
    };
    let compare_btn = egui::Button::new(egui::RichText::new(compare_text).small().color(
        if is_identity {
            TEXT_MUTED
        } else if *compare_original {
            Color32::WHITE
        } else {
            TEXT_SECONDARY
        },
    ))
    .fill(if *compare_original {
        ACTIVE_PILL_BG
    } else {
        WELL_BG
    })
    .stroke(Stroke::new(
        1.0,
        if *compare_original {
            ACCENT
        } else {
            BORDER_SUBTLE
        },
    ))
    .min_size(Vec2::new(ui.available_width(), 24.0))
    .sense(Sense::click_and_drag());
    let compare_resp = ui
        .allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 24.0),
            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
            |ui| ui.add_enabled(!is_identity, compare_btn),
        )
        .inner;
    let key_compare = !ui.ctx().egui_wants_keyboard_input()
        && ui.input(|i| i.key_down(egui::Key::Space) || i.key_down(egui::Key::Backslash));
    *compare_original = !is_identity && (compare_resp.is_pointer_button_down_on() || key_compare);

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if ui
            .add_enabled(!is_identity, egui::Button::new("Reset"))
            .on_hover_text("Reset")
            .clicked()
        {
            *reset_clicked = true;
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let apply_btn = egui::Button::new(egui::RichText::new("Apply").strong().color(
                if !is_identity {
                    Color32::WHITE
                } else {
                    TEXT_MUTED
                },
            ))
            .fill(if !is_identity {
                ACTIVE_PILL_BG
            } else {
                WELL_BG
            })
            .stroke(Stroke::new(
                1.0,
                if !is_identity { ACCENT } else { BORDER_SUBTLE },
            ));
            if ui
                .add_enabled(!is_identity, apply_btn)
                .on_hover_text("Apply (Enter)")
                .clicked()
            {
                actions.push(apply_action);
            }

            if ui.button("Cancel").on_hover_text("Cancel (Esc)").clicked() {
                actions.push(cancel_action);
            }
        });
    });
}

pub(super) fn section_card(
    ui: &mut egui::Ui,
    title: &str,
    modified: bool,
    reset_clicked: &mut bool,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    Frame::NONE
        .fill(WELL_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(title)
                        .small()
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                if modified {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let resp = ui.add(
                            egui::Label::new(egui::RichText::new("Reset").small().color(ACCENT))
                                .sense(Sense::click())
                                .selectable(false),
                        );
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            *reset_clicked = true;
                        }
                    });
                }
            });
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            add_contents(ui);
        });
}

pub(super) fn adjust_slider_row(ui: &mut egui::Ui, label: &str, value: &mut f32, spec: SliderSpec) {
    let modified = (*value - spec.default).abs() > spec.step * 0.4;

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            if let Some(dot) = spec.dot_color {
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                if ui.is_rect_visible(dot_rect) {
                    ui.painter().circle_filled(dot_rect.center(), 3.5, dot);
                }
            }
            let lbl_resp = ui.add(
                egui::Label::new(egui::RichText::new(label).small().color(if modified {
                    TEXT_PRIMARY
                } else {
                    TEXT_SECONDARY
                }))
                .sense(Sense::click())
                .selectable(false),
            );
            if lbl_resp.double_clicked() {
                *value = spec.default;
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.scope(|ui| {
                    if modified {
                        ui.visuals_mut().override_text_color = Some(spec.accent);
                    }
                    let dv = egui::DragValue::new(value)
                        .range(spec.min..=spec.max)
                        .speed(spec.step * 0.5)
                        .fixed_decimals(spec.decimals)
                        .suffix(spec.suffix);
                    let dv_resp = ui.add_sized([54.0, 18.0], dv);
                    if dv_resp.double_clicked() {
                        *value = spec.default;
                    }
                });
            });
        });

        let avail_w = ui.available_width();
        let (slider_rect, resp) =
            ui.allocate_exact_size(Vec2::new(avail_w, 18.0), Sense::click_and_drag());
        let thumb_r = 5.5f32;
        let track_min_x = slider_rect.min.x + thumb_r;
        let track_max_x = (slider_rect.max.x - thumb_r).max(track_min_x + 1.0);
        let track_w = track_max_x - track_min_x;

        if resp.double_clicked() {
            *value = spec.default;
        } else if (resp.dragged_by(egui::PointerButton::Primary) || resp.clicked())
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let t = ((pos.x - track_min_x) / track_w).clamp(0.0, 1.0);
            *value = spec.norm_to_value(t);
        }

        if ui.is_rect_visible(slider_rect) {
            let painter = ui.painter();
            let cy = slider_rect.center().y;
            let track_rect = Rect::from_min_max(
                Pos2::new(track_min_x, cy - 2.0),
                Pos2::new(track_max_x, cy + 2.0),
            );
            let default_t = spec.value_to_norm(spec.default);
            let cur_t = spec.value_to_norm(*value);
            let modified_now = (*value - spec.default).abs() > spec.step * 0.4;

            if spec.hue_track {
                let segs = 12usize;
                for i in 0..segs {
                    let f0 = i as f32 / segs as f32;
                    let f1 = (i + 1) as f32 / segs as f32;
                    let hue_deg = ((f0 + f1) * 0.5 - 0.5) * 360.0;
                    let hue_rgb = hsl_to_srgb_muted(hue_deg);
                    let seg_rect = Rect::from_min_max(
                        Pos2::new(track_min_x + track_w * f0, track_rect.min.y),
                        Pos2::new(track_min_x + track_w * f1, track_rect.max.y),
                    );
                    let cr = if i == 0 {
                        CornerRadius {
                            nw: 2,
                            sw: 2,
                            ne: 0,
                            se: 0,
                        }
                    } else if i + 1 == segs {
                        CornerRadius {
                            nw: 0,
                            sw: 0,
                            ne: 2,
                            se: 2,
                        }
                    } else {
                        CornerRadius::ZERO
                    };
                    painter.rect_filled(seg_rect, cr, hue_rgb);
                }
                painter.rect_stroke(
                    track_rect,
                    CornerRadius::same(2),
                    Stroke::new(1.0, BORDER_SUBTLE),
                    egui::StrokeKind::Inside,
                );
            } else {
                painter.rect(
                    track_rect,
                    CornerRadius::same(2),
                    CHROME_BG,
                    Stroke::new(1.0, BORDER_SUBTLE),
                    egui::StrokeKind::Inside,
                );
                let fill_x0 = track_min_x + track_w * default_t.min(cur_t);
                let fill_x1 = track_min_x + track_w * default_t.max(cur_t);
                if fill_x1 - fill_x0 > 0.5 {
                    let fill_rect = Rect::from_min_max(
                        Pos2::new(fill_x0, track_rect.min.y),
                        Pos2::new(fill_x1, track_rect.max.y),
                    );
                    painter.rect_filled(
                        fill_rect,
                        CornerRadius::same(2),
                        spec.accent.gamma_multiply(0.75),
                    );
                }
            }

            // Subtle neutral center tick mark
            let tick_x = track_min_x + track_w * default_t;
            painter.line_segment(
                [Pos2::new(tick_x, cy - 4.0), Pos2::new(tick_x, cy + 4.0)],
                Stroke::new(1.0, BORDER_STRONG),
            );

            let thumb_x = track_min_x + track_w * cur_t;
            let active_r = if resp.hovered() || resp.is_pointer_button_down_on() {
                thumb_r + 0.8
            } else {
                thumb_r
            };
            let thumb_fill = if modified_now {
                spec.accent
            } else if resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_PRIMARY
            };
            painter.circle(
                Pos2::new(thumb_x, cy),
                active_r,
                thumb_fill,
                Stroke::new(1.5, WELL_BG),
            );
        }
    });
}

fn hsl_to_srgb_muted(hue_deg: f32) -> Color32 {
    let h = (hue_deg / 360.0).rem_euclid(1.0) * 6.0;
    let c = 0.34f32;
    let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
    let m = 0.24f32;
    let (r, g, b) = if h < 1.0 {
        (c, x, 0.0)
    } else if h < 2.0 {
        (x, c, 0.0)
    } else if h < 3.0 {
        (0.0, c, x)
    } else if h < 4.0 {
        (0.0, x, c)
    } else if h < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    Color32::from_rgb(
        ((r + m) * 255.0) as u8,
        ((g + m) * 255.0) as u8,
        ((b + m) * 255.0) as u8,
    )
}
