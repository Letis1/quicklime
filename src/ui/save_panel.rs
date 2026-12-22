use egui::{
    Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, Sense, Stroke, Vec2,
};

use super::icons::{Icon, draw_icon, icon_button};
use super::info_panel::format_file_size;
use super::state::{SavePanelState, UiAction, UiState};
use super::theme::{
    ACCENT, ACTIVE_PILL_BG, BORDER_STRONG, BORDER_SUBTLE, CHROME_BG, ELEVATED_BG, POPUP_BG,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, WELL_BG,
};
use crate::codec::{PngCompressionLevel, SaveFormat, TiffCompression};

pub(super) fn build_save_modal(ui: &egui::Ui, state: &mut UiState, actions: &mut Vec<UiAction>) {
    let Some(panel) = &mut state.save_panel else {
        return;
    };

    let screen_rect = ui.ctx().content_rect();
    egui::Area::new(ui.scope_id().with("save_modal_backdrop"))
        .order(egui::Order::Middle)
        .fade_in(false)
        .fixed_pos(screen_rect.min)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            let (rect, _) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 165));
        });

    let mut changed = false;
    let mut confirm_now = false;
    let mut cancel_now = ui.input(|i| i.key_pressed(egui::Key::Escape));
    let can_save = panel.estimate_error.is_none();
    if can_save
        && !ui.ctx().egui_wants_keyboard_input()
        && ui.input(|i| i.key_pressed(egui::Key::Enter))
    {
        confirm_now = true;
    }

    let modal_w = (screen_rect.width() - 48.0).clamp(320.0, 390.0);
    let use_scroll = screen_rect.height() < 640.0;
    let max_body_h = (screen_rect.height() - 180.0).max(160.0);

    egui::Area::new(ui.scope_id().with("save_options_modal"))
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
                    ui.set_width(modal_w);

                    ui.horizontal(|ui| {
                        let (icon_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        draw_icon(ui, icon_rect, Icon::Save, ACCENT);
                        ui.label(
                            egui::RichText::new(panel.title)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(
                                ui,
                                Icon::Close,
                                Vec2::splat(22.0),
                                false,
                                true,
                                "Close (Esc)",
                            )
                            .clicked()
                            {
                                cancel_now = true;
                            }
                        });
                    });
                    ui.separator();
                    ui.add_space(8.0);

                    let mut render_cards = |ui: &mut egui::Ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;

                        build_size_preview_card(ui, panel);
                        if build_format_card(ui, panel) {
                            changed = true;
                        }
                        if build_format_options_card(ui, panel) {
                            changed = true;
                        }
                    };
                    if use_scroll {
                        egui::ScrollArea::vertical()
                            .id_salt("save_options_scroll")
                            .max_height(max_body_h)
                            .auto_shrink([false, true])
                            .show(ui, |ui| render_cards(ui));
                    } else {
                        render_cards(ui);
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let save_btn = egui::Button::new(
                                egui::RichText::new("Save As...")
                                    .strong()
                                    .color(if can_save { Color32::WHITE } else { TEXT_MUTED }),
                            )
                            .fill(if can_save { ACTIVE_PILL_BG } else { WELL_BG })
                            .stroke(Stroke::new(
                                1.0,
                                if can_save { ACCENT } else { BORDER_SUBTLE },
                            ));
                            if ui
                                .add_enabled(can_save, save_btn)
                                .on_hover_text("Save As... (Enter)")
                                .clicked()
                            {
                                confirm_now = true;
                            }

                            if ui.button("Cancel").on_hover_text("Cancel (Esc)").clicked() {
                                cancel_now = true;
                            }
                        });
                    });
                });
        });

    if changed {
        actions.push(UiAction::SavePanelOptionsChanged);
    }
    if cancel_now {
        actions.push(UiAction::CancelSavePanel);
    } else if confirm_now {
        actions.push(UiAction::ConfirmSavePanel);
    }
}

fn build_size_preview_card(ui: &mut egui::Ui, panel: &SavePanelState) {
    Frame::NONE
        .fill(WELL_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Estimated Output")
                        .small()
                        .strong()
                        .color(TEXT_SECONDARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if panel.estimating {
                        ui.label(egui::RichText::new("Estimating...").small().color(ACCENT));
                    } else if panel.used_lossless_jpeg {
                        status_pill(ui, "Lossless DCT", ACTIVE_PILL_BG, ACCENT, Color32::WHITE);
                    } else if panel.used_animated {
                        status_pill(
                            ui,
                            &format!("{} frames", panel.anim_frame_count),
                            ELEVATED_BG,
                            BORDER_SUBTLE,
                            TEXT_SECONDARY,
                        );
                    }
                });
            });

            ui.add_space(4.0);

            ui.horizontal(|ui| {
                let headline = panel
                    .estimated_bytes
                    .map(format_file_size)
                    .unwrap_or_else(|| "—".to_owned());
                let headline_color = if panel.estimating {
                    TEXT_SECONDARY
                } else {
                    TEXT_PRIMARY
                };
                ui.label(
                    egui::RichText::new(headline)
                        .size(22.0)
                        .strong()
                        .color(headline_color),
                );

                if let (Some(est), Some(orig)) = (panel.estimated_bytes, panel.original_file_size)
                    && let Some((delta_str, sign)) = format_size_delta(est, orig)
                {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (fill, stroke, fg) = if sign < 0 {
                            (
                                Color32::from_rgb(24, 52, 36),
                                Color32::from_rgb(56, 118, 78),
                                Color32::from_rgb(122, 224, 152),
                            )
                        } else if sign > 0 {
                            (
                                Color32::from_rgb(56, 44, 24),
                                Color32::from_rgb(126, 98, 48),
                                Color32::from_rgb(240, 194, 108),
                            )
                        } else {
                            (ELEVATED_BG, BORDER_SUBTLE, TEXT_MUTED)
                        };
                        status_pill(ui, &delta_str, fill, stroke, fg);
                    });
                }
            });

            ui.add_space(2.0);
            ui.horizontal(|ui| {
                if let Some(est) = panel.estimated_bytes {
                    ui.label(
                        egui::RichText::new(format_exact_bytes(est))
                            .small()
                            .color(TEXT_MUTED),
                    );
                }
                if let Some(orig) = panel.original_file_size {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!("Current: {}", format_file_size(orig)))
                                .small()
                                .color(TEXT_MUTED),
                        );
                    });
                }
            });

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);

            let (w, h) = panel.image_dimensions;
            let meta_line = if panel.effective_animated() {
                format!(
                    "{w} × {h} · {} frames · {}",
                    panel.anim_frame_count,
                    panel.format.display_name()
                )
            } else {
                format!("{w} × {h} · {}", panel.format.display_name())
            };
            ui.label(egui::RichText::new(meta_line).small().color(TEXT_SECONDARY));

            ui.add(
                egui::Label::new(
                    egui::RichText::new(panel.output_filename())
                        .monospace()
                        .small()
                        .color(TEXT_MUTED),
                )
                .truncate(),
            );

            if let Some(err) = &panel.estimate_error {
                ui.add_space(4.0);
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
}

fn build_format_card(ui: &mut egui::Ui, panel: &mut SavePanelState) -> bool {
    let mut changed = false;
    Frame::NONE
        .fill(WELL_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                egui::RichText::new("Format")
                    .small()
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(6.0);

            let cols = 5usize;
            let gap = 4.0;
            let avail_w = ui.available_width();
            let cell_w = ((avail_w - gap * (cols - 1) as f32) / cols as f32).max(36.0);
            let font = FontId::new(11.5, FontFamily::Proportional);

            for (row_idx, row) in SaveFormat::ALL.chunks(cols).enumerate() {
                if row_idx > 0 {
                    ui.add_space(4.0);
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for &fmt in row {
                        let selected = panel.format == fmt;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(cell_w, 24.0), Sense::click());
                        if ui.is_rect_visible(rect) {
                            let (bg, border, fg) = if selected {
                                (ACTIVE_PILL_BG, Stroke::new(1.0, ACCENT), Color32::WHITE)
                            } else if resp.hovered() {
                                (ELEVATED_BG, Stroke::new(1.0, BORDER_STRONG), TEXT_PRIMARY)
                            } else {
                                (CHROME_BG, Stroke::new(1.0, BORDER_SUBTLE), TEXT_SECONDARY)
                            };
                            ui.painter().rect(
                                rect,
                                CornerRadius::same(5),
                                bg,
                                border,
                                egui::StrokeKind::Inside,
                            );
                            let galley = ui.painter().layout_no_wrap(
                                fmt.short_label().to_owned(),
                                font.clone(),
                                fg,
                            );
                            ui.painter().galley(
                                Pos2::new(
                                    rect.center().x - galley.size().x * 0.5,
                                    rect.center().y - galley.size().y * 0.5,
                                ),
                                galley,
                                fg,
                            );
                        }
                        if resp.on_hover_text(fmt.display_name()).clicked() && !selected {
                            panel.format = fmt;
                            changed = true;
                        }
                    }
                });
            }

            if panel.is_anim_format_selected() {
                ui.add_space(6.0);
                let anim_label = format!("Animated ({})", panel.anim_frame_count);
                let labels = [anim_label.as_str(), "Current Frame"];
                let active_idx = if panel.save_animated { 0 } else { 1 };
                if let Some(next_idx) = segmented_row(ui, "save_anim_mode", &labels, active_idx) {
                    panel.save_animated = next_idx == 0;
                    changed = true;
                }
            }
        });
    changed
}

fn build_format_options_card(ui: &mut egui::Ui, panel: &mut SavePanelState) -> bool {
    let mut changed = false;
    let title = match panel.format {
        SaveFormat::Jpeg => "JPEG Options",
        SaveFormat::Png => "PNG Options",
        SaveFormat::WebP => "WebP Options",
        SaveFormat::Avif => "AVIF Options",
        SaveFormat::Jxl => "JPEG XL Options",
        SaveFormat::Gif => "GIF Options",
        SaveFormat::Tiff => "TIFF Options",
        SaveFormat::Bmp | SaveFormat::Tga | SaveFormat::Qoi => "Format Details",
    };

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
                let badge = match panel.format {
                    SaveFormat::Png | SaveFormat::Jxl | SaveFormat::Tiff | SaveFormat::Qoi => {
                        Some("Lossless")
                    }
                    SaveFormat::Bmp | SaveFormat::Tga => Some("Uncompressed"),
                    SaveFormat::WebP if panel.options.webp_lossless => Some("Lossless"),
                    SaveFormat::Gif if panel.effective_animated() => Some("Lossless"),
                    _ => None,
                };
                if let Some(badge) = badge {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(egui::RichText::new(badge).small().color(TEXT_MUTED));
                    });
                }
            });
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.y = 6.0;

            match panel.format {
                SaveFormat::Jpeg => {
                    if panel.jpeg_lossless_eligible && !panel.effective_animated() {
                        let active = if panel.options.jpeg_lossless { 0 } else { 1 };
                        if let Some(next) = segmented_row(
                            ui,
                            "save_jpeg_mode",
                            &["Lossless DCT", "Re-encode"],
                            active,
                        ) {
                            panel.options.jpeg_lossless = next == 0;
                            changed = true;
                        }
                    }

                    if !panel.effective_jpeg_lossless() {
                        if u8_slider_row(
                            ui,
                            "Quality",
                            &mut panel.options.jpeg_quality,
                            1,
                            100,
                            "%",
                        ) {
                            changed = true;
                        }
                        if preset_u8_row(
                            ui,
                            "save_jpeg_presets",
                            &[60, 80, 92, 100],
                            &mut panel.options.jpeg_quality,
                        ) {
                            changed = true;
                        }
                    } else {
                        ui.label(
                            egui::RichText::new("Original DCT coefficients preserved")
                                .small()
                                .color(TEXT_SECONDARY),
                        );
                    }

                    if panel.has_alpha {
                        ui.label(
                            egui::RichText::new("Transparency composited on white")
                                .small()
                                .color(TEXT_MUTED),
                        );
                    }
                }
                SaveFormat::Png => {
                    ui.label(
                        egui::RichText::new("Compression")
                            .small()
                            .color(TEXT_SECONDARY),
                    );
                    let labels: Vec<&str> =
                        PngCompressionLevel::ALL.iter().map(|c| c.label()).collect();
                    let active = PngCompressionLevel::ALL
                        .iter()
                        .position(|&c| c == panel.options.png_compression)
                        .unwrap_or(1);
                    if let Some(next) = segmented_row(ui, "save_png_comp", &labels, active) {
                        panel.options.png_compression = PngCompressionLevel::ALL[next];
                        changed = true;
                    }
                }
                SaveFormat::WebP => {
                    let active = if panel.options.webp_lossless { 1 } else { 0 };
                    if let Some(next) =
                        segmented_row(ui, "save_webp_mode", &["Lossy", "Lossless"], active)
                    {
                        panel.options.webp_lossless = next == 1;
                        changed = true;
                    }
                    if !panel.options.webp_lossless {
                        if u8_slider_row(
                            ui,
                            "Quality",
                            &mut panel.options.webp_quality,
                            1,
                            100,
                            "%",
                        ) {
                            changed = true;
                        }
                        if preset_u8_row(
                            ui,
                            "save_webp_presets",
                            &[60, 75, 85, 95],
                            &mut panel.options.webp_quality,
                        ) {
                            changed = true;
                        }
                    } else if u8_slider_row(
                        ui,
                        "Compression Effort",
                        &mut panel.options.webp_effort,
                        0,
                        9,
                        "",
                    ) {
                        changed = true;
                    }
                }
                SaveFormat::Avif => {
                    if u8_slider_row(ui, "Quality", &mut panel.options.avif_quality, 1, 100, "%") {
                        changed = true;
                    }
                    if preset_u8_row(
                        ui,
                        "save_avif_presets",
                        &[50, 70, 80, 90],
                        &mut panel.options.avif_quality,
                    ) {
                        changed = true;
                    }
                    if u8_slider_row(ui, "Encode Speed", &mut panel.options.avif_speed, 1, 10, "") {
                        changed = true;
                    }
                }
                SaveFormat::Jxl => {
                    if u8_slider_row(
                        ui,
                        "Compression Effort",
                        &mut panel.options.jxl_effort,
                        1,
                        9,
                        "",
                    ) {
                        changed = true;
                    }
                }
                SaveFormat::Gif => {
                    if panel.effective_animated() {
                        ui.label(
                            egui::RichText::new("Indexed animation frames preserved")
                                .small()
                                .color(TEXT_SECONDARY),
                        );
                    } else if u8_slider_row(
                        ui,
                        "Quantize Speed",
                        &mut panel.options.gif_speed,
                        1,
                        30,
                        "",
                    ) {
                        changed = true;
                    }
                }
                SaveFormat::Tiff => {
                    ui.label(
                        egui::RichText::new("Compression")
                            .small()
                            .color(TEXT_SECONDARY),
                    );
                    let labels: Vec<&str> =
                        TiffCompression::ALL.iter().map(|c| c.label()).collect();
                    let active = TiffCompression::ALL
                        .iter()
                        .position(|&c| c == panel.options.tiff_compression)
                        .unwrap_or(0);
                    if let Some(next) = segmented_row(ui, "save_tiff_comp", &labels, active) {
                        panel.options.tiff_compression = TiffCompression::ALL[next];
                        changed = true;
                    }
                }
                SaveFormat::Bmp => {
                    let bpp = if panel.has_alpha {
                        "32-bit RGBA"
                    } else {
                        "24-bit RGB"
                    };
                    ui.label(
                        egui::RichText::new(format!("Windows Bitmap ({bpp})"))
                            .small()
                            .color(TEXT_SECONDARY),
                    );
                }
                SaveFormat::Tga => {
                    let bpp = if panel.has_alpha {
                        "32-bit RGBA"
                    } else {
                        "24-bit RGB"
                    };
                    ui.label(
                        egui::RichText::new(format!("Truevision TGA ({bpp})"))
                            .small()
                            .color(TEXT_SECONDARY),
                    );
                }
                SaveFormat::Qoi => {
                    ui.label(
                        egui::RichText::new("Quite OK Image (RGBA8)")
                            .small()
                            .color(TEXT_SECONDARY),
                    );
                }
            }
        });
    changed
}

fn status_pill(ui: &mut egui::Ui, text: &str, fill: Color32, border: Color32, fg: Color32) {
    Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).small().strong().color(fg));
        });
}

fn segmented_row(
    ui: &mut egui::Ui,
    id_salt: &str,
    labels: &[&str],
    active: usize,
) -> Option<usize> {
    let total_w = ui.available_width().max(120.0);
    let seg_w = ((total_w - 4.0) / labels.len().max(1) as f32).max(24.0);
    let font = FontId::new(11.5, FontFamily::Proportional);
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, 24.0), Sense::hover());
    if ui.is_rect_visible(track_rect) {
        ui.painter().rect(
            track_rect,
            CornerRadius::same(6),
            CHROME_BG,
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
    }

    let mut clicked = None;
    let mut cur_x = track_rect.min.x + 2.0;
    for (i, &label) in labels.iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            Pos2::new(cur_x, track_rect.min.y + 2.0),
            Vec2::new(seg_w, 20.0),
        );
        cur_x += seg_w;
        let selected = i == active;
        let resp = ui.interact(seg_rect, ui.scope_id().with((id_salt, i)), Sense::click());
        if ui.is_rect_visible(seg_rect) {
            if selected {
                ui.painter()
                    .rect_filled(seg_rect, CornerRadius::same(4), ACTIVE_PILL_BG);
            } else if resp.hovered() {
                ui.painter()
                    .rect_filled(seg_rect, CornerRadius::same(4), ELEVATED_BG);
            }
            let fg = if selected {
                Color32::WHITE
            } else if resp.hovered() {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            };
            let galley = ui
                .painter()
                .layout_no_wrap(label.to_owned(), font.clone(), fg);
            ui.painter().galley(
                Pos2::new(
                    seg_rect.center().x - galley.size().x * 0.5,
                    seg_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                fg,
            );
        }
        if resp.clicked() && !selected {
            clicked = Some(i);
        }
    }
    clicked
}

fn preset_u8_row(ui: &mut egui::Ui, id_salt: &str, presets: &[u8], value: &mut u8) -> bool {
    let mut changed = false;
    let gap = 4.0;
    let total_w = ui.available_width().max(120.0);
    let cell_w = ((total_w - gap * (presets.len().saturating_sub(1)) as f32)
        / presets.len().max(1) as f32)
        .max(24.0);
    let font = FontId::new(11.0, FontFamily::Proportional);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (i, &preset) in presets.iter().enumerate() {
            let selected = *value == preset;
            let (rect, _) = ui.allocate_exact_size(Vec2::new(cell_w, 20.0), Sense::hover());
            let resp = ui.interact(rect, ui.scope_id().with((id_salt, i)), Sense::click());
            if ui.is_rect_visible(rect) {
                let (bg, border, fg) = if selected {
                    (ACTIVE_PILL_BG, Stroke::new(1.0, ACCENT), Color32::WHITE)
                } else if resp.hovered() {
                    (ELEVATED_BG, Stroke::new(1.0, BORDER_STRONG), TEXT_PRIMARY)
                } else {
                    (CHROME_BG, Stroke::new(1.0, BORDER_SUBTLE), TEXT_MUTED)
                };
                ui.painter().rect(
                    rect,
                    CornerRadius::same(4),
                    bg,
                    border,
                    egui::StrokeKind::Inside,
                );
                let galley = ui
                    .painter()
                    .layout_no_wrap(format!("{preset}"), font.clone(), fg);
                ui.painter().galley(
                    Pos2::new(
                        rect.center().x - galley.size().x * 0.5,
                        rect.center().y - galley.size().y * 0.5,
                    ),
                    galley,
                    fg,
                );
            }
            if resp.clicked() && !selected {
                *value = preset;
                changed = true;
            }
        }
    });
    changed
}

fn u8_slider_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut u8,
    min: u8,
    max: u8,
    suffix: &str,
) -> bool {
    let prev = *value;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(label).small().color(TEXT_SECONDARY));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let dv = egui::DragValue::new(value)
                    .range(min..=max)
                    .speed(0.5)
                    .suffix(suffix);
                ui.add_sized([54.0, 18.0], dv);
            });
        });

        let avail_w = ui.available_width();
        let (slider_rect, resp) =
            ui.allocate_exact_size(Vec2::new(avail_w, 18.0), Sense::click_and_drag());
        let thumb_r = 5.5f32;
        let track_min_x = slider_rect.min.x + thumb_r;
        let track_max_x = (slider_rect.max.x - thumb_r).max(track_min_x + 1.0);
        let track_w = track_max_x - track_min_x;

        if (resp.dragged_by(egui::PointerButton::Primary) || resp.clicked())
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let t = ((pos.x - track_min_x) / track_w).clamp(0.0, 1.0);
            let mapped = f32::from(min) + t * f32::from(max.saturating_sub(min));
            *value = (mapped.round() as u8).clamp(min, max);
        }

        if ui.is_rect_visible(slider_rect) {
            let painter = ui.painter();
            let cy = slider_rect.center().y;
            let track_rect = Rect::from_min_max(
                Pos2::new(track_min_x, cy - 2.0),
                Pos2::new(track_max_x, cy + 2.0),
            );
            let span = f32::from(max.saturating_sub(min)).max(1.0);
            let cur_t = (f32::from((*value).clamp(min, max) - min) / span).clamp(0.0, 1.0);

            painter.rect(
                track_rect,
                CornerRadius::same(2),
                CHROME_BG,
                Stroke::new(1.0, BORDER_SUBTLE),
                egui::StrokeKind::Inside,
            );
            let fill_x1 = track_min_x + track_w * cur_t;
            if fill_x1 - track_min_x > 0.5 {
                let fill_rect = Rect::from_min_max(
                    Pos2::new(track_min_x, track_rect.min.y),
                    Pos2::new(fill_x1, track_rect.max.y),
                );
                painter.rect_filled(fill_rect, CornerRadius::same(2), ACCENT.gamma_multiply(0.8));
            }

            let thumb_x = track_min_x + track_w * cur_t;
            let active_r = if resp.hovered() || resp.is_pointer_button_down_on() {
                thumb_r + 0.8
            } else {
                thumb_r
            };
            let thumb_fill = if resp.hovered() || resp.is_pointer_button_down_on() {
                Color32::WHITE
            } else {
                ACCENT
            };
            painter.circle(
                Pos2::new(thumb_x, cy),
                active_r,
                thumb_fill,
                Stroke::new(1.5, WELL_BG),
            );
        }
    });
    *value != prev
}

/// Formats a signed percentage delta between `estimated` and `original` byte counts.
pub(crate) fn format_size_delta(estimated: u64, original: u64) -> Option<(String, i8)> {
    if original == 0 {
        return None;
    }
    if estimated == original {
        return Some(("0%".to_owned(), 0));
    }
    let pct = ((estimated as f64 - original as f64) / original as f64) * 100.0;
    if pct.abs() < 0.05 {
        Some(("0%".to_owned(), 0))
    } else if pct < 0.0 {
        Some((format!("{pct:.1}%"), -1))
    } else {
        Some((format!("+{pct:.1}%"), 1))
    }
}

/// Formats an exact byte count with ASCII comma thousands separators.
pub(crate) fn format_exact_bytes(bytes: u64) -> String {
    let digits = bytes.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3 + 2);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out.push_str(" B");
    out
}

#[cfg(test)]
mod tests {
    use super::{format_exact_bytes, format_size_delta};

    #[test]
    fn size_delta_formats_smaller_larger_equal_and_zero_original() {
        assert_eq!(format_size_delta(500, 0), None);
        assert_eq!(format_size_delta(1000, 1000), Some(("0%".to_owned(), 0)));
        assert_eq!(
            format_size_delta(250, 1000),
            Some(("-75.0%".to_owned(), -1))
        );
        assert_eq!(
            format_size_delta(1250, 1000),
            Some(("+25.0%".to_owned(), 1))
        );
    }

    #[test]
    fn exact_bytes_formats_thousands_separators() {
        assert_eq!(format_exact_bytes(0), "0 B");
        assert_eq!(format_exact_bytes(999), "999 B");
        assert_eq!(format_exact_bytes(1_000), "1,000 B");
        assert_eq!(format_exact_bytes(1_234_567), "1,234,567 B");
    }
}
