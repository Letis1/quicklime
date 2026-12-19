use std::sync::Arc;

use egui::{
    Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, Sense, Stroke, Vec2,
};

use super::crop_censor::compact_filter_pill;
use super::icons::{Icon, draw_icon, icon_button};
use super::state::{PrintModalState, UiAction, UiState};
use super::theme::{
    ACCENT, ACTIVE_PILL_BG, BORDER_STRONG, BORDER_SUBTLE, ELEVATED_BG, POPUP_BG, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY, WELL_BG,
};
use crate::ops::{
    HorizontalAlign, MAX_CUSTOM_SCALE_PCT, MAX_MARGIN_MM, MAX_PRINT_COPIES, MIN_CUSTOM_SCALE_PCT,
    PaperSize, PrintAlignment, PrintLayout, PrintMarginsMm, PrintOrientation, PrintScaleMode,
    PrintUnit, VerticalAlign, compute_print_layout,
};

pub(super) fn build_print_modal(ui: &egui::Ui, state: &mut UiState, actions: &mut Vec<UiAction>) {
    let Some(modal) = &mut state.print_modal else {
        return;
    };

    let screen_rect = ui.ctx().content_rect();
    egui::Area::new(ui.scope_id().with("print_backdrop"))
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
    let mut cancel_now = ui.input(|i| i.key_pressed(egui::Key::Escape));
    let mut open_properties = false;

    let inner_w = (screen_rect.width() - 48.0).clamp(600.0, 760.0);
    let col_gap = 18.0;
    let controls_w = 320.0f32.min((inner_w - col_gap) * 0.48);
    let preview_w = (inner_w - col_gap - controls_w).max(220.0);
    let stage_h = (screen_rect.height() - 185.0).clamp(240.0, 400.0);

    let has_printers = !modal.printers.is_empty() && !modal.settings.printer_name.is_empty();
    let page_mm = modal
        .settings
        .paper_size
        .size_mm(modal.settings.orientation);
    let layout = compute_print_layout(
        modal.image_size,
        page_mm,
        modal.settings.margins_mm,
        modal.settings.scale_mode,
        modal.settings.custom_scale_pct,
        modal.settings.source_dpi,
        modal.settings.alignment,
    );

    egui::Area::new(ui.scope_id().with("print_modal"))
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

                    // Header
                    ui.horizontal(|ui| {
                        let (icon_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        draw_icon(ui, icon_rect, Icon::Printer, ACCENT);
                        ui.label(egui::RichText::new("Print").strong().color(TEXT_PRIMARY));
                        if !modal.document_name.is_empty() {
                            ui.label(egui::RichText::new("·").color(TEXT_MUTED));
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&modal.document_name).color(TEXT_SECONDARY),
                                )
                                .truncate(),
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(ui, Icon::Close, Vec2::splat(22.0), false, true, "Close")
                                .clicked()
                            {
                                cancel_now = true;
                            }
                        });
                    });
                    ui.separator();
                    ui.add_space(10.0);

                    // Two-column main content
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = col_gap;

                        // Left column: live paper preview + physical metrics
                        ui.vertical(|ui| {
                            ui.set_width(preview_w);
                            draw_page_preview(ui, modal, &layout, preview_w, stage_h);
                            ui.add_space(6.0);
                            draw_preview_metrics_row(ui, modal, &layout);
                        });

                        // Right column: printer, paper, scaling, margins & alignment
                        ui.vertical(|ui| {
                            ui.set_width(controls_w);
                            ui.spacing_mut().item_spacing.y = 8.0;

                            // 1. Printer selector + Properties button
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Printer").small().color(TEXT_MUTED));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let props_btn = egui::Button::new(
                                            egui::RichText::new("Properties...").small().color(
                                                if has_printers {
                                                    TEXT_PRIMARY
                                                } else {
                                                    TEXT_MUTED
                                                },
                                            ),
                                        )
                                        .min_size(Vec2::new(0.0, 20.0));
                                        if ui.add_enabled(has_printers, props_btn).clicked() {
                                            open_properties = true;
                                        }
                                    },
                                );
                            });
                            ui.add_space(-4.0);
                            let selected_label = if has_printers {
                                modal.settings.printer_name.clone()
                            } else {
                                "No printers installed".to_owned()
                            };
                            ui.add_enabled_ui(has_printers, |ui| {
                                egui::ComboBox::from_id_salt("print_printer_combo")
                                    .width(controls_w)
                                    .selected_text(&selected_label)
                                    .show_ui(ui, |ui| {
                                        for printer in &modal.printers {
                                            let display = if printer.is_default {
                                                format!("{} (Default)", printer.name)
                                            } else {
                                                printer.name.clone()
                                            };
                                            let is_selected =
                                                modal.settings.printer_name == printer.name;
                                            if ui.selectable_label(is_selected, display).clicked()
                                                && !is_selected
                                            {
                                                modal.settings.printer_name = printer.name.clone();
                                                modal.custom_devmode = None;
                                                modal.error_message = None;
                                            }
                                        }
                                    });
                            });

                            ui.separator();

                            // 2. Page Setup: Paper size, Orientation, Copies
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Paper").small().color(TEXT_MUTED));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        egui::ComboBox::from_id_salt("print_paper_combo")
                                            .width(controls_w - 58.0)
                                            .selected_text(modal.settings.paper_size.label())
                                            .show_ui(ui, |ui| {
                                                for paper in PaperSize::ALL {
                                                    let selected =
                                                        modal.settings.paper_size == paper;
                                                    if ui
                                                        .selectable_label(selected, paper.label())
                                                        .clicked()
                                                    {
                                                        modal.settings.paper_size = paper;
                                                    }
                                                }
                                            });
                                    },
                                );
                            });

                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new("Orientation").small().color(TEXT_MUTED),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let seg_w = (controls_w - 76.0).max(140.0);
                                        if let Some(chosen) = segmented_track(
                                            ui,
                                            "print_orient_seg",
                                            seg_w,
                                            &PrintOrientation::ALL,
                                            modal.settings.orientation,
                                            PrintOrientation::label,
                                        ) {
                                            modal.settings.orientation = chosen;
                                        }
                                    },
                                );
                            });

                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Copies").small().color(TEXT_MUTED));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        if icon_button(
                                            ui,
                                            Icon::Plus,
                                            Vec2::splat(22.0),
                                            false,
                                            modal.settings.copies < MAX_PRINT_COPIES,
                                            "Increase copies",
                                        )
                                        .clicked()
                                        {
                                            modal.settings.copies =
                                                (modal.settings.copies + 1).min(MAX_PRINT_COPIES);
                                        }
                                        ui.add(
                                            egui::DragValue::new(&mut modal.settings.copies)
                                                .range(1..=MAX_PRINT_COPIES)
                                                .speed(0.2),
                                        );
                                        if icon_button(
                                            ui,
                                            Icon::Minus,
                                            Vec2::splat(22.0),
                                            false,
                                            modal.settings.copies > 1,
                                            "Decrease copies",
                                        )
                                        .clicked()
                                        {
                                            modal.settings.copies =
                                                modal.settings.copies.saturating_sub(1).max(1);
                                        }
                                    },
                                );
                            });

                            ui.separator();

                            // 3. Scaling mode + conditional slider/DPI row
                            ui.label(egui::RichText::new("Scaling").small().color(TEXT_MUTED));
                            ui.add_space(-4.0);
                            if let Some(mode) = segmented_track(
                                ui,
                                "print_scale_seg",
                                controls_w,
                                &PrintScaleMode::ALL,
                                modal.settings.scale_mode,
                                PrintScaleMode::label,
                            ) {
                                modal.settings.scale_mode = mode;
                            }

                            match modal.settings.scale_mode {
                                PrintScaleMode::CustomScale => {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().slider_width =
                                            (controls_w - 64.0).max(110.0);
                                        ui.add(
                                            egui::Slider::new(
                                                &mut modal.settings.custom_scale_pct,
                                                MIN_CUSTOM_SCALE_PCT..=MAX_CUSTOM_SCALE_PCT,
                                            )
                                            .fixed_decimals(0)
                                            .suffix("%"),
                                        );
                                    });
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        for pct in [25.0f32, 50.0, 75.0, 100.0, 150.0, 200.0] {
                                            let active =
                                                (modal.settings.custom_scale_pct - pct).abs() < 0.5;
                                            if compact_filter_pill(
                                                ui,
                                                &format!("{}%", pct as u32),
                                                active,
                                            )
                                            .clicked()
                                            {
                                                modal.settings.custom_scale_pct = pct;
                                            }
                                        }
                                    });
                                }
                                PrintScaleMode::ActualSize => {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        ui.label(
                                            egui::RichText::new("DPI").small().color(TEXT_MUTED),
                                        );
                                        ui.add(
                                            egui::DragValue::new(&mut modal.settings.source_dpi)
                                                .range(10.0..=2400.0)
                                                .speed(1.0)
                                                .fixed_decimals(0),
                                        );
                                        ui.add_space(4.0);
                                        for dpi in [72.0f32, 96.0, 150.0, 300.0] {
                                            let active =
                                                (modal.settings.source_dpi - dpi).abs() < 0.5;
                                            if compact_filter_pill(
                                                ui,
                                                &format!("{}", dpi as u32),
                                                active,
                                            )
                                            .clicked()
                                            {
                                                modal.settings.source_dpi = dpi;
                                            }
                                        }
                                    });
                                }
                                PrintScaleMode::Fit | PrintScaleMode::Fill => {}
                            }

                            ui.separator();

                            // 4. Margins & Alignment
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Margins").small().color(TEXT_MUTED));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 3.0;
                                        if compact_filter_pill(
                                            ui,
                                            "in",
                                            modal.settings.unit == PrintUnit::Inches,
                                        )
                                        .clicked()
                                        {
                                            modal.settings.unit = PrintUnit::Inches;
                                        }
                                        if compact_filter_pill(
                                            ui,
                                            "mm",
                                            modal.settings.unit == PrintUnit::Millimeters,
                                        )
                                        .clicked()
                                        {
                                            modal.settings.unit = PrintUnit::Millimeters;
                                        }
                                    },
                                );
                            });
                            ui.add_space(-2.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                for (label, mm) in [
                                    ("None", 0.0f32),
                                    ("Narrow", 6.35),
                                    ("Normal", 12.7),
                                    ("Wide", 25.4),
                                ] {
                                    let active = modal.settings.margins_mm.is_approx_uniform(mm);
                                    if compact_filter_pill(ui, label, active).clicked() {
                                        modal.settings.margins_mm = PrintMarginsMm::uniform(mm);
                                    }
                                }
                            });

                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 12.0;

                                // Left: 2x2 margin editors
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 5.0;
                                    let unit = modal.settings.unit;
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        margin_drag_value(
                                            ui,
                                            "T",
                                            &mut modal.settings.margins_mm.top,
                                            unit,
                                        );
                                        margin_drag_value(
                                            ui,
                                            "B",
                                            &mut modal.settings.margins_mm.bottom,
                                            unit,
                                        );
                                    });
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        margin_drag_value(
                                            ui,
                                            "L",
                                            &mut modal.settings.margins_mm.left,
                                            unit,
                                        );
                                        margin_drag_value(
                                            ui,
                                            "R",
                                            &mut modal.settings.margins_mm.right,
                                            unit,
                                        );
                                    });
                                });

                                // Right: 3x3 visual alignment grid
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Min),
                                    |ui| {
                                        draw_alignment_grid(ui, &mut modal.settings.alignment);
                                    },
                                );
                            });

                            if let Some(err) = &modal.error_message {
                                ui.add_space(2.0);
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(err)
                                            .small()
                                            .color(Color32::from_rgb(235, 118, 118)),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                    });

                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(8.0);

                    // Footer
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{} × {} px",
                                modal.image_size.0, modal.image_size.1
                            ))
                            .small()
                            .color(TEXT_MUTED),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let print_btn =
                                egui::Button::new(egui::RichText::new("Print").strong().color(
                                    if has_printers {
                                        Color32::WHITE
                                    } else {
                                        TEXT_MUTED
                                    },
                                ))
                                .fill(if has_printers {
                                    ACTIVE_PILL_BG
                                } else {
                                    ELEVATED_BG
                                })
                                .stroke(Stroke::new(
                                    1.0,
                                    if has_printers { ACCENT } else { BORDER_SUBTLE },
                                ))
                                .min_size(Vec2::new(78.0, 28.0));

                            if ui.add_enabled(has_printers, print_btn).clicked() {
                                submit_now = true;
                            }
                            let cancel_resp =
                                ui.add(egui::Button::new("Cancel").min_size(Vec2::new(68.0, 28.0)));
                            if cancel_resp.clicked() {
                                cancel_now = true;
                            } else if has_printers
                                && !cancel_resp.has_focus()
                                && !ui.ctx().egui_wants_keyboard_input()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                submit_now = true;
                            }
                        });
                    });
                });
        });

    if cancel_now {
        actions.push(UiAction::CancelPrintDialog);
    } else if open_properties {
        actions.push(UiAction::OpenPrinterProperties);
    } else if submit_now {
        actions.push(UiAction::SubmitPrint);
    }
}

fn draw_page_preview(
    ui: &mut egui::Ui,
    modal: &mut PrintModalState,
    layout: &PrintLayout,
    stage_w: f32,
    stage_h: f32,
) {
    let (stage_rect, _) = ui.allocate_exact_size(Vec2::new(stage_w, stage_h), Sense::hover());
    if !ui.is_rect_visible(stage_rect) {
        return;
    }

    let painter = ui.painter();
    painter.rect(
        stage_rect,
        CornerRadius::same(8),
        WELL_BG,
        Stroke::new(1.0, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let pad = 18.0f32;
    let avail_w = (stage_rect.width() - pad * 2.0).max(40.0);
    let avail_h = (stage_rect.height() - pad * 2.0).max(40.0);
    let page_w_mm = layout.page_size_mm.0.max(1.0) as f32;
    let page_h_mm = layout.page_size_mm.1.max(1.0) as f32;
    let aspect = (page_w_mm / page_h_mm).clamp(0.25, 4.0);

    let (paper_w, paper_h) = if avail_w / avail_h > aspect {
        (avail_h * aspect, avail_h)
    } else {
        (avail_w, avail_w / aspect)
    };
    let paper_rect = Rect::from_center_size(stage_rect.center(), Vec2::new(paper_w, paper_h));

    // Drop shadow behind sheet
    let shadow_rect = paper_rect.translate(Vec2::new(2.0, 3.0));
    painter.rect_filled(
        shadow_rect,
        CornerRadius::same(2),
        Color32::from_rgba_unmultiplied(0, 0, 0, 115),
    );

    // Physical paper sheet
    painter.rect_filled(paper_rect, 0.0, Color32::from_rgb(246, 247, 249));

    let mm_to_rect = |r: crate::ops::RectMm| -> Rect {
        let sx = paper_rect.width() / page_w_mm;
        let sy = paper_rect.height() / page_h_mm;
        Rect::from_min_max(
            Pos2::new(
                paper_rect.min.x + r.x as f32 * sx,
                paper_rect.min.y + r.y as f32 * sy,
            ),
            Pos2::new(
                paper_rect.min.x + r.max_x() as f32 * sx,
                paper_rect.min.y + r.max_y() as f32 * sy,
            ),
        )
    };

    let printable_screen = mm_to_rect(layout.printable_rect_mm);
    let visible_screen = mm_to_rect(layout.visible_rect_mm);

    if visible_screen.width() > 0.5 && visible_screen.height() > 0.5 {
        if let Some(img) = &modal.preview_image {
            let tex = modal.preview_tex.get_or_insert_with(|| {
                ui.ctx().load_texture(
                    "ql_print_preview",
                    egui::ImageData::Color(Arc::clone(img)),
                    egui::TextureOptions::LINEAR,
                )
            });
            let uv = Rect::from_min_max(
                Pos2::new(layout.src_uv.u0 as f32, layout.src_uv.v0 as f32),
                Pos2::new(layout.src_uv.u1 as f32, layout.src_uv.v1 as f32),
            );
            painter
                .with_clip_rect(printable_screen.intersect(paper_rect))
                .image(tex.id(), visible_screen, uv, Color32::WHITE);
        } else {
            painter.rect_filled(visible_screen, 0.0, Color32::from_rgb(210, 214, 222));
        }
    }

    // Margin guide lines when any margin is non-zero
    let m = modal.settings.margins_mm;
    let has_margin = m.top > 0.05 || m.right > 0.05 || m.bottom > 0.05 || m.left > 0.05;
    if has_margin {
        let guide_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(88, 134, 192, 140));
        draw_dashed_rect(painter, printable_screen, guide_stroke, 4.0, 3.0);
    }

    // Crisp sheet border
    painter.rect_stroke(
        paper_rect,
        0.0,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(180, 188, 200, 180)),
        egui::StrokeKind::Inside,
    );
}

fn draw_preview_metrics_row(ui: &mut egui::Ui, modal: &PrintModalState, layout: &PrintLayout) {
    let unit = modal.settings.unit;
    let printed_w = unit.mm_to_display(layout.visible_rect_mm.w);
    let printed_h = unit.mm_to_display(layout.visible_rect_mm.h);
    let dims_str = match unit {
        PrintUnit::Millimeters => format!("{printed_w:.1} × {printed_h:.1} mm"),
        PrintUnit::Inches => format!("{printed_w:.2} × {printed_h:.2} in"),
    };
    let dpi_rounded = layout.effective_dpi.round().clamp(1.0, 99999.0) as u32;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            egui::RichText::new(format!("{dims_str} · {dpi_rounded} DPI"))
                .small()
                .color(TEXT_SECONDARY),
        );
        if layout.clipped {
            ui.label(
                egui::RichText::new("Cropped")
                    .small()
                    .color(Color32::from_rgb(235, 185, 95)),
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new(format!(
                    "{} · {}",
                    modal.settings.paper_size.short_label(),
                    modal.settings.orientation.label()
                ))
                .small()
                .color(TEXT_MUTED),
            );
        });
    });
}

fn margin_drag_value(ui: &mut egui::Ui, label: &str, mm: &mut f32, unit: PrintUnit) {
    ui.add_sized(
        Vec2::new(11.0, 20.0),
        egui::Label::new(egui::RichText::new(label).small().color(TEXT_MUTED)),
    );
    let mut display_val = unit.mm_to_display(f64::from(*mm)) as f32;
    let max_display = unit.mm_to_display(f64::from(MAX_MARGIN_MM)) as f32;
    let (speed, decimals) = match unit {
        PrintUnit::Millimeters => (0.25, 1),
        PrintUnit::Inches => (0.02, 2),
    };
    let resp = ui.add_sized(
        Vec2::new(66.0, 20.0),
        egui::DragValue::new(&mut display_val)
            .range(0.0..=max_display)
            .speed(speed)
            .fixed_decimals(decimals)
            .suffix(unit.suffix()),
    );
    if resp.changed() {
        *mm = (unit.display_to_mm(f64::from(display_val)) as f32).clamp(0.0, MAX_MARGIN_MM);
    }
}

fn draw_alignment_grid(ui: &mut egui::Ui, alignment: &mut PrintAlignment) {
    let cell = 15.0f32;
    let gap = 2.0f32;
    let pad = 3.0f32;
    let total = pad * 2.0 + cell * 3.0 + gap * 2.0;

    let (grid_rect, _) = ui.allocate_exact_size(Vec2::splat(total), Sense::hover());
    if ui.is_rect_visible(grid_rect) {
        ui.painter().rect(
            grid_rect,
            CornerRadius::same(6),
            WELL_BG,
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
    }

    let h_vals = [
        HorizontalAlign::Left,
        HorizontalAlign::Center,
        HorizontalAlign::Right,
    ];
    let v_vals = [
        VerticalAlign::Top,
        VerticalAlign::Center,
        VerticalAlign::Bottom,
    ];

    for (row, &v) in v_vals.iter().enumerate() {
        for (col, &h) in h_vals.iter().enumerate() {
            let cell_rect = Rect::from_min_size(
                Pos2::new(
                    grid_rect.min.x + pad + col as f32 * (cell + gap),
                    grid_rect.min.y + pad + row as f32 * (cell + gap),
                ),
                Vec2::splat(cell),
            );
            let target = PrintAlignment::new(h, v);
            let selected = *alignment == target;
            let resp = ui.interact(
                cell_rect,
                ui.scope_id().with(("print_align_cell", row, col)),
                Sense::click(),
            );
            if ui.is_rect_visible(cell_rect) {
                let bg = if selected {
                    ACTIVE_PILL_BG
                } else if resp.hovered() {
                    ELEVATED_BG
                } else {
                    Color32::TRANSPARENT
                };
                if bg != Color32::TRANSPARENT {
                    ui.painter()
                        .rect_filled(cell_rect, CornerRadius::same(3), bg);
                }
                let dot_r = if selected { 2.8 } else { 1.6 };
                let dot_color = if selected {
                    ACCENT
                } else if resp.hovered() {
                    TEXT_PRIMARY
                } else {
                    TEXT_MUTED
                };
                ui.painter()
                    .circle_filled(cell_rect.center(), dot_r, dot_color);
            }
            if resp.clicked() {
                *alignment = target;
            }
        }
    }
}

fn segmented_track<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id_salt: &str,
    width: f32,
    items: &[T],
    current: T,
    label_fn: fn(T) -> &'static str,
) -> Option<T> {
    let total_w = width.max(80.0);
    let seg_w = ((total_w - 4.0) / items.len().max(1) as f32).max(24.0);
    let font = FontId::new(11.5, FontFamily::Proportional);
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, 26.0), Sense::hover());
    if ui.is_rect_visible(track_rect) {
        ui.painter().rect(
            track_rect,
            CornerRadius::same(6),
            WELL_BG,
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
    }

    let mut chosen = None;
    let mut cur_x = track_rect.min.x + 2.0;
    for (idx, &item) in items.iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            Pos2::new(cur_x, track_rect.min.y + 2.0),
            Vec2::new(seg_w, 22.0),
        );
        cur_x += seg_w;
        let selected = item == current;
        let resp = ui.interact(seg_rect, ui.scope_id().with((id_salt, idx)), Sense::click());
        if ui.is_rect_visible(seg_rect) {
            if selected {
                ui.painter()
                    .rect_filled(seg_rect, CornerRadius::same(4), ACTIVE_PILL_BG);
            } else if resp.hovered() {
                ui.painter()
                    .rect_filled(seg_rect, CornerRadius::same(4), ELEVATED_BG);
            }
            let text_color = if selected || resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            };
            let galley =
                ui.painter()
                    .layout_no_wrap(label_fn(item).to_owned(), font.clone(), text_color);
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
            chosen = Some(item);
        }
    }
    chosen
}

fn draw_dashed_rect(painter: &egui::Painter, rect: Rect, stroke: Stroke, dash: f32, gap: f32) {
    draw_dashed_line(
        painter,
        rect.left_top(),
        rect.right_top(),
        stroke,
        dash,
        gap,
    );
    draw_dashed_line(
        painter,
        rect.right_top(),
        rect.right_bottom(),
        stroke,
        dash,
        gap,
    );
    draw_dashed_line(
        painter,
        rect.right_bottom(),
        rect.left_bottom(),
        stroke,
        dash,
        gap,
    );
    draw_dashed_line(
        painter,
        rect.left_bottom(),
        rect.left_top(),
        stroke,
        dash,
        gap,
    );
}

fn draw_dashed_line(
    painter: &egui::Painter,
    a: Pos2,
    b: Pos2,
    stroke: Stroke,
    dash: f32,
    gap: f32,
) {
    let delta = b - a;
    let len = delta.length();
    if len <= 0.5 {
        return;
    }
    let dir = delta / len;
    let step = (dash + gap).max(1.0);
    let mut dist = 0.0f32;
    while dist < len {
        let seg_end = (dist + dash).min(len);
        painter.line_segment([a + dir * dist, a + dir * seg_end], stroke);
        dist += step;
    }
}
