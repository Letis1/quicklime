use egui::{Color32, CornerRadius, Frame, Margin, Pos2, Rect, Sense, Stroke, Vec2};

use super::color_adjust::{
    FOOTER_HEIGHT, PANEL_WIDTH, SliderSpec, adjust_slider_row, build_preview_panel_footer,
    section_card,
};
use super::icons::{Icon, icon_button};
use super::state::{UiAction, UiState};
use super::theme::{
    ACCENT, ACTIVE_PILL_BG, BORDER_STRONG, BORDER_SUBTLE, CHROME_BG, ELEVATED_BG, TEXT_PRIMARY,
    TEXT_SECONDARY,
};
use crate::ops::{QuickFilter, SpatialFilter, SpatialFilterKind};

pub(super) fn build_filter_panel(
    ui: &mut egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
    has_modal: bool,
) {
    let Some(filter_state) = &mut state.filter_panel else {
        return;
    };

    let panel_frame = Frame::NONE
        .fill(CHROME_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .inner_margin(Margin::same(10));

    egui::Panel::right("filter_panel")
        .exact_size(PANEL_WIDTH)
        .resizable(false)
        .frame(panel_frame)
        .show(ui, |ui| {
            if has_modal {
                ui.disable();
            }

            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Filters").strong().color(TEXT_PRIMARY));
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
                        actions.push(UiAction::CancelFilterPanel);
                    }
                });
            });
            ui.separator();

            ui.add_space(6.0);

            let scroll_h = (ui.available_height() - FOOTER_HEIGHT).max(80.0);
            ui.allocate_ui(Vec2::new(ui.available_width(), scroll_h), |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("filter_panel_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;

                        let mut unused_reset = false;
                        section_card(ui, "Quick Presets", false, &mut unused_reset, |ui| {
                            let half_w = ((ui.available_width() - 6.0) * 0.5).max(80.0);
                            ui.spacing_mut().item_spacing.y = 6.0;

                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if preset_chip_button(
                                    ui,
                                    "Auto Contrast",
                                    "Auto Contrast (Ctrl+Shift+A)",
                                    half_w,
                                )
                                .clicked()
                                {
                                    actions.push(UiAction::ApplyQuickFilter(
                                        QuickFilter::AutoContrast,
                                    ));
                                }
                                if preset_chip_button(
                                    ui,
                                    "Auto Levels",
                                    "Auto Levels (Ctrl+Shift+L)",
                                    half_w,
                                )
                                .clicked()
                                {
                                    actions
                                        .push(UiAction::ApplyQuickFilter(QuickFilter::AutoLevels));
                                }
                            });

                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if preset_chip_button(ui, "Negative", "Negative (Ctrl+I)", half_w)
                                    .clicked()
                                {
                                    actions.push(UiAction::ApplyQuickFilter(QuickFilter::Negative));
                                }
                                if preset_chip_button(ui, "Sepia", "Sepia", half_w).clicked() {
                                    actions.push(UiAction::ApplyQuickFilter(QuickFilter::Sepia));
                                }
                            });

                            if ui
                                .horizontal(|ui| {
                                    preset_chip_button(
                                        ui,
                                        "Monochrome",
                                        "Monochrome (G)",
                                        ui.available_width(),
                                    )
                                })
                                .inner
                                .clicked()
                            {
                                actions.push(UiAction::ApplyMonochrome);
                            }
                        });

                        let effect_modified = filter_state.active.is_some_and(|f| !f.is_identity());
                        let mut reset_effect = false;
                        section_card(
                            ui,
                            "Blur, Sharpen & Edge",
                            effect_modified,
                            &mut reset_effect,
                            |ui| {
                                build_filter_kind_strip(ui, &mut filter_state.active);

                                if let Some(active) = &mut filter_state.active {
                                    ui.add_space(4.0);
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
                            },
                        );
                        if reset_effect {
                            filter_state.active = None;
                            filter_state.compare_original = false;
                        }
                    });
            });

            let is_identity = filter_state.active.is_none_or(SpatialFilter::is_identity);
            let mut reset_all = false;
            build_preview_panel_footer(
                ui,
                is_identity,
                &mut filter_state.compare_original,
                &mut reset_all,
                actions,
                UiAction::ApplySpatialFilter,
                UiAction::CancelFilterPanel,
            );
            if reset_all {
                filter_state.active = None;
                filter_state.compare_original = false;
            }
        });
}

fn preset_chip_button(ui: &mut egui::Ui, label: &str, tooltip: &str, width: f32) -> egui::Response {
    let btn = egui::Button::new(egui::RichText::new(label).small().color(TEXT_PRIMARY))
        .fill(CHROME_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(5))
        .min_size(Vec2::new(width, 25.0));
    let resp = ui.add(btn);
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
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
