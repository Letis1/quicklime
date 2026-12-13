use std::time::Duration;

use egui::{
    Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, Sense, Stroke, Vec2,
};

use super::icons::{Icon, draw_icon, icon_button};
use super::state::{QrReaderUiState, UiAction, UiState};
use super::theme::{
    ACCENT, ACTIVE_PILL_BG, BORDER_STRONG, BORDER_SUBTLE, CHROME_BG, ELEVATED_BG,
    ELEVATED_HOVER_BG, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, WELL_BG,
};
use crate::ops::{QrCodeDetection, QrPayload};
use crate::render::viewport::ImageScreenMapping;
use crate::render::{compute_image_screen_mapping, frame::logical_rect_to_physical};

const PANEL_WIDTH: f32 = 296.0;
const FOOTER_HEIGHT: f32 = 38.0;

pub(super) fn build_qr_panel(
    ui: &mut egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
    has_modal: bool,
) {
    if state.qr_reader.is_none() {
        return;
    }

    let panel_frame = Frame::NONE
        .fill(CHROME_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .inner_margin(Margin::same(10));

    let mut toast_message: Option<String> = None;

    egui::Panel::right("qr_reader_panel")
        .exact_size(PANEL_WIDTH)
        .resizable(false)
        .frame(panel_frame)
        .show(ui, |ui| {
            if has_modal {
                ui.disable();
            }

            let Some(qr_state) = &mut state.qr_reader else {
                return;
            };

            qr_state.hovered_index = None;

            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("QR Codes").strong().color(TEXT_PRIMARY));
                if !qr_state.scanning && !qr_state.detections.is_empty() {
                    let count_text = qr_state.detections.len().to_string();
                    Frame::NONE
                        .fill(ELEVATED_BG)
                        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(6, 1))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(count_text)
                                    .small()
                                    .color(TEXT_SECONDARY),
                            );
                        });
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if icon_button(
                        ui,
                        Icon::Close,
                        Vec2::splat(22.0),
                        false,
                        true,
                        "Close QR reader (Esc / Q)",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::CloseQrReader);
                    }
                    if icon_button(
                        ui,
                        Icon::Refresh,
                        Vec2::splat(22.0),
                        false,
                        !qr_state.scanning,
                        "Rescan current image",
                    )
                    .clicked()
                    {
                        actions.push(UiAction::RescanQrReader);
                    }
                });
            });
            ui.separator();
            ui.add_space(6.0);

            if qr_state.scanning {
                ui.vertical_centered(|ui| {
                    ui.add_space(48.0);
                    ui.label(egui::RichText::new("Scanning image...").color(TEXT_SECONDARY));
                });
                return;
            }

            if qr_state.detections.is_empty() {
                build_empty_qr_state(ui, actions);
                return;
            }

            let show_copy_all = qr_state.detections.len() > 1;
            let scroll_h = if show_copy_all {
                (ui.available_height() - FOOTER_HEIGHT).max(80.0)
            } else {
                ui.available_height().max(80.0)
            };

            ui.allocate_ui(Vec2::new(ui.available_width(), scroll_h), |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("qr_reader_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        let count = qr_state.detections.len();
                        for idx in 0..count {
                            let is_selected = qr_state.selected_index == Some(idx);
                            let det = &qr_state.detections[idx];
                            let card_rect = build_qr_card(
                                ui,
                                idx,
                                det,
                                is_selected,
                                actions,
                                &mut toast_message,
                            );
                            if ui.rect_contains_pointer(card_rect) {
                                qr_state.hovered_index = Some(idx);
                                if ui.input(|i| i.pointer.primary_pressed()) {
                                    qr_state.selected_index = Some(idx);
                                }
                            }
                        }
                    });
            });

            if show_copy_all {
                ui.separator();
                ui.add_space(4.0);
                let all_text = qr_state
                    .detections
                    .iter()
                    .map(|d| d.payload.copy_text())
                    .collect::<Vec<_>>()
                    .join("\n");
                let copy_all_btn = egui::Button::new(
                    egui::RichText::new("Copy All Payloads")
                        .small()
                        .color(TEXT_PRIMARY),
                )
                .fill(ELEVATED_BG)
                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                .min_size(Vec2::new(ui.available_width(), 26.0));
                if ui
                    .allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), 26.0),
                        egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                        |ui| ui.add(copy_all_btn),
                    )
                    .inner
                    .clicked()
                {
                    ui.ctx().copy_text(all_text);
                    toast_message = Some(format!(
                        "Copied {} QR payloads to clipboard",
                        qr_state.detections.len()
                    ));
                }
            }
        });

    if let Some(msg) = toast_message {
        state.show_toast(msg, Duration::from_secs(2));
    }
}

fn build_empty_qr_state(ui: &mut egui::Ui, actions: &mut Vec<UiAction>) {
    Frame::NONE
        .fill(WELL_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                draw_icon(ui, icon_rect, Icon::QrCode, TEXT_MUTED);
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("No QR codes detected")
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.add_space(10.0);
                if card_action_button(
                    ui,
                    Icon::Refresh,
                    "Rescan",
                    26.0,
                    false,
                    "Scan current image again",
                )
                .clicked()
                {
                    actions.push(UiAction::RescanQrReader);
                }
            });
        });
}

fn build_qr_card(
    ui: &mut egui::Ui,
    idx: usize,
    det: &QrCodeDetection,
    is_selected: bool,
    actions: &mut Vec<UiAction>,
    toast_message: &mut Option<String>,
) -> Rect {
    let border = if is_selected {
        Stroke::new(1.5, ACCENT)
    } else {
        Stroke::new(1.0, BORDER_SUBTLE)
    };

    let resp = Frame::NONE
        .fill(WELL_BG)
        .stroke(border)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                badge_pill(
                    ui,
                    &format!("#{}", idx + 1),
                    if is_selected {
                        ACTIVE_PILL_BG
                    } else {
                        ELEVATED_BG
                    },
                    if is_selected {
                        Stroke::new(1.0, ACCENT)
                    } else {
                        Stroke::new(1.0, BORDER_SUBTLE)
                    },
                    if is_selected {
                        Color32::WHITE
                    } else {
                        TEXT_PRIMARY
                    },
                );
                badge_pill(
                    ui,
                    det.payload.kind_label(),
                    ELEVATED_BG,
                    Stroke::new(1.0, BORDER_SUBTLE),
                    TEXT_SECONDARY,
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let meta_label = match (det.version, det.ecc) {
                        (Some(v), Some(ecc)) => Some(format!("V{v} · {}", ecc.label())),
                        (Some(v), None) => Some(format!("V{v}")),
                        (None, Some(ecc)) => Some(format!("ECC {}", ecc.label())),
                        (None, None) => None,
                    };
                    if let Some(meta) = meta_label {
                        ui.label(egui::RichText::new(meta).small().color(TEXT_MUTED));
                    }
                });
            });

            ui.add_space(6.0);
            render_payload_details(ui, idx, &det.payload);
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                if let Some(url) = det.payload.openable_url() {
                    let label = match &det.payload {
                        QrPayload::Email { .. } => "Open Mail",
                        _ => "Open Link",
                    };
                    if card_action_button(ui, Icon::ExternalLink, label, 24.0, true, url).clicked()
                    {
                        actions.push(UiAction::OpenQrUrl(url.to_owned()));
                    }
                } else if let QrPayload::Wifi(wifi) = &det.payload
                    && let Some(pw) = &wifi.password
                    && card_action_button(
                        ui,
                        Icon::Copy,
                        "Copy Password",
                        24.0,
                        true,
                        "Copy Wi-Fi password",
                    )
                    .clicked()
                {
                    ui.ctx().copy_text(pw.clone());
                    *toast_message = Some("Copied Wi-Fi password".to_owned());
                }

                if card_action_button(
                    ui,
                    Icon::Copy,
                    "Copy",
                    24.0,
                    false,
                    "Copy payload to clipboard",
                )
                .clicked()
                {
                    ui.ctx().copy_text(det.payload.copy_text());
                    *toast_message =
                        Some(format!("Copied {} to clipboard", det.payload.kind_label()));
                }
            });
        })
        .response;

    resp.rect
}

fn render_payload_details(ui: &mut egui::Ui, idx: usize, payload: &QrPayload) {
    match payload {
        QrPayload::Url(url) => {
            ui.add(
                egui::Label::new(egui::RichText::new(url).small().color(ACCENT))
                    .wrap()
                    .selectable(true),
            );
        }
        QrPayload::Wifi(wifi) => {
            egui::Grid::new(("qr_wifi_grid", idx))
                .num_columns(2)
                .spacing([10.0, 4.0])
                .max_col_width((ui.available_width() * 0.68).max(90.0))
                .show(ui, |ui| {
                    kv_row(ui, "Network", &wifi.ssid);
                    kv_row(ui, "Security", &wifi.security);
                    if let Some(pw) = &wifi.password {
                        kv_row(ui, "Password", pw);
                    }
                    if wifi.hidden {
                        kv_row(ui, "Hidden", "Yes");
                    }
                });
        }
        QrPayload::Email {
            address,
            subject,
            body,
            ..
        } => {
            egui::Grid::new(("qr_email_grid", idx))
                .num_columns(2)
                .spacing([10.0, 4.0])
                .max_col_width((ui.available_width() * 0.68).max(90.0))
                .show(ui, |ui| {
                    kv_row(ui, "To", address);
                    if let Some(sub) = subject {
                        kv_row(ui, "Subject", sub);
                    }
                    if let Some(b) = body {
                        kv_row(ui, "Body", b);
                    }
                });
        }
        QrPayload::Phone(num) => {
            ui.add(
                egui::Label::new(egui::RichText::new(num).color(TEXT_PRIMARY))
                    .wrap()
                    .selectable(true),
            );
        }
        QrPayload::Sms { recipient, body } => {
            egui::Grid::new(("qr_sms_grid", idx))
                .num_columns(2)
                .spacing([10.0, 4.0])
                .max_col_width((ui.available_width() * 0.68).max(90.0))
                .show(ui, |ui| {
                    kv_row(ui, "To", recipient);
                    if let Some(msg) = body {
                        kv_row(ui, "Message", msg);
                    }
                });
        }
        QrPayload::Geo {
            latitude,
            longitude,
            query,
        } => {
            egui::Grid::new(("qr_geo_grid", idx))
                .num_columns(2)
                .spacing([10.0, 4.0])
                .max_col_width((ui.available_width() * 0.68).max(90.0))
                .show(ui, |ui| {
                    kv_row(ui, "Coords", &format!("{latitude}, {longitude}"));
                    if let Some(q) = query {
                        kv_row(ui, "Place", q);
                    }
                });
        }
        QrPayload::Contact(contact) => {
            let has_structured = contact.name.is_some()
                || contact.org.is_some()
                || contact.phone.is_some()
                || contact.email.is_some();
            if has_structured {
                egui::Grid::new(("qr_contact_grid", idx))
                    .num_columns(2)
                    .spacing([10.0, 4.0])
                    .max_col_width((ui.available_width() * 0.68).max(90.0))
                    .show(ui, |ui| {
                        if let Some(v) = &contact.name {
                            kv_row(ui, "Name", v);
                        }
                        if let Some(v) = &contact.org {
                            kv_row(ui, "Org", v);
                        }
                        if let Some(v) = &contact.phone {
                            kv_row(ui, "Phone", v);
                        }
                        if let Some(v) = &contact.email {
                            kv_row(ui, "Email", v);
                        }
                    });
            } else {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&contact.raw)
                            .small()
                            .color(TEXT_PRIMARY),
                    )
                    .wrap()
                    .selectable(true),
                );
            }
        }
        QrPayload::OtpAuth {
            kind,
            label,
            issuer,
            ..
        } => {
            egui::Grid::new(("qr_otp_grid", idx))
                .num_columns(2)
                .spacing([10.0, 4.0])
                .max_col_width((ui.available_width() * 0.68).max(90.0))
                .show(ui, |ui| {
                    kv_row(ui, "Type", kind);
                    if !label.is_empty() {
                        kv_row(ui, "Account", label);
                    }
                    if let Some(iss) = issuer {
                        kv_row(ui, "Issuer", iss);
                    }
                });
        }
        QrPayload::Text(text) => {
            ui.add(
                egui::Label::new(egui::RichText::new(text).small().color(TEXT_PRIMARY))
                    .wrap()
                    .selectable(true),
            );
        }
        QrPayload::Binary(bytes) => {
            ui.label(
                egui::RichText::new(format!("{} bytes", bytes.len()))
                    .small()
                    .color(TEXT_SECONDARY),
            );
            let preview_len = bytes.len().min(48);
            let mut hex = String::new();
            for (i, b) in bytes[..preview_len].iter().enumerate() {
                if i > 0 {
                    hex.push(' ');
                }
                use std::fmt::Write;
                let _ = write!(&mut hex, "{b:02X}");
            }
            if bytes.len() > preview_len {
                hex.push_str(" ...");
            }
            ui.add(
                egui::Label::new(
                    egui::RichText::new(hex)
                        .monospace()
                        .small()
                        .color(TEXT_MUTED),
                )
                .wrap()
                .selectable(true),
            );
        }
    }
}

fn kv_row(ui: &mut egui::Ui, key: &str, value: &str) {
    ui.label(egui::RichText::new(key).small().color(TEXT_MUTED));
    ui.add(
        egui::Label::new(egui::RichText::new(value).small().color(TEXT_PRIMARY))
            .wrap()
            .selectable(true),
    );
    ui.end_row();
}

fn badge_pill(ui: &mut egui::Ui, text: &str, fill: Color32, stroke: Stroke, fg: Color32) {
    Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).small().color(fg));
        });
}

fn card_action_button(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    height: f32,
    primary: bool,
    tooltip: &str,
) -> egui::Response {
    let font_id = egui::TextStyle::Small.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font_id, TEXT_PRIMARY);
    let icon_side = 13.0;
    let pad_x = 8.0;
    let gap = 5.0;
    let width = (pad_x * 2.0 + icon_side + gap + galley.size().x).ceil();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());

    if ui.is_rect_visible(rect) {
        let (bg, border, fg) = if primary {
            let bg = if resp.hovered() {
                Color32::from_rgb(58, 72, 92)
            } else {
                ACTIVE_PILL_BG
            };
            (
                bg,
                Stroke::new(1.0, ACCENT.gamma_multiply(0.8)),
                Color32::WHITE,
            )
        } else if resp.is_pointer_button_down_on() {
            (
                ACTIVE_PILL_BG,
                Stroke::new(1.0, BORDER_STRONG),
                Color32::WHITE,
            )
        } else if resp.hovered() {
            (
                ELEVATED_HOVER_BG,
                Stroke::new(1.0, BORDER_STRONG),
                TEXT_PRIMARY,
            )
        } else {
            (ELEVATED_BG, Stroke::new(1.0, BORDER_SUBTLE), TEXT_PRIMARY)
        };

        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(5),
            bg,
            border,
            egui::StrokeKind::Inside,
        );
        let icon_center = Pos2::new(rect.min.x + pad_x + icon_side * 0.5, rect.center().y);
        draw_icon(
            ui,
            Rect::from_center_size(icon_center, Vec2::splat(icon_side)),
            icon,
            fg,
        );
        let text_pos = Pos2::new(
            rect.min.x + pad_x + icon_side + gap,
            rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(text_pos, galley, fg);
    }

    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

pub(super) fn build_qr_overlay(
    ui: &egui::Ui,
    viewport_rect: Rect,
    surface_response: &egui::Response,
    has_modal: bool,
    state: &mut UiState,
) {
    let Some((img_w, img_h)) = state.image_dimensions else {
        return;
    };
    let Some(mapping) = viewport_image_mapping_unpadded(ui, viewport_rect, state, img_w, img_h)
    else {
        return;
    };
    let Some(qr_state) = &mut state.qr_reader else {
        return;
    };
    if qr_state.scanning || qr_state.detections.is_empty() {
        return;
    }

    let menu_open = state.context_menu_pos.is_some() || egui::Popup::is_any_open(ui.ctx());
    let quads: Vec<[Pos2; 4]> = qr_state
        .detections
        .iter()
        .map(|det| project_quad(&mapping, det.corners))
        .collect();

    if !has_modal && !menu_open {
        let pointer_pos = ui
            .ctx()
            .pointer_latest_pos()
            .filter(|p| viewport_rect.contains(*p));
        if let Some(pos) = pointer_pos
            && let Some(hit_idx) = quads
                .iter()
                .enumerate()
                .rev()
                .find(|(_, q)| point_in_convex_quad(pos, q))
                .map(|(i, _)| i)
        {
            qr_state.hovered_index = Some(hit_idx);
        }

        if surface_response.clicked_by(egui::PointerButton::Primary)
            && let Some(click_pos) = surface_response.interact_pointer_pos()
            && viewport_rect.contains(click_pos)
            && let Some(hit_idx) = quads
                .iter()
                .enumerate()
                .rev()
                .find(|(_, q)| point_in_convex_quad(click_pos, q))
                .map(|(i, _)| i)
        {
            qr_state.selected_index = Some(hit_idx);
        }
    }

    let painter = ui.painter_at(viewport_rect);
    draw_qr_quads(&painter, viewport_rect, qr_state, &quads);
}

fn draw_qr_quads(
    painter: &egui::Painter,
    viewport_rect: Rect,
    qr_state: &QrReaderUiState,
    quads: &[[Pos2; 4]],
) {
    let selected = qr_state.selected_index;
    let hovered = qr_state.hovered_index;

    let mut order: Vec<usize> = (0..quads.len()).collect();
    order.sort_by_key(|&idx| {
        let is_sel = selected == Some(idx);
        let is_hov = hovered == Some(idx);
        (is_sel, is_hov, idx)
    });

    let halo_color = Color32::from_rgba_unmultiplied(12, 14, 18, 210);
    let badge_font = FontId::new(11.5, FontFamily::Proportional);

    for idx in order {
        let pts = quads[idx];
        if !quad_visible_in_viewport(&pts, viewport_rect) {
            continue;
        }
        let is_sel = selected == Some(idx);
        let is_hov = hovered == Some(idx);
        let active = is_sel || is_hov;

        let fill = if is_sel {
            ACCENT.gamma_multiply(0.16)
        } else if is_hov {
            ACCENT.gamma_multiply(0.12)
        } else {
            ACCENT.gamma_multiply(0.06)
        };
        let stroke_color = if is_sel {
            Color32::from_rgb(152, 202, 255)
        } else if is_hov {
            ACCENT
        } else {
            ACCENT.gamma_multiply(0.85)
        };
        let stroke_w = if active { 2.2 } else { 1.6 };
        let halo_w = if active { 4.2 } else { 3.2 };

        if quad_area_twice(&pts).abs() > 1.0 {
            painter.add(egui::epaint::Shape::convex_polygon(
                pts.to_vec(),
                fill,
                Stroke::NONE,
            ));
        }
        painter.add(egui::epaint::Shape::closed_line(
            pts.to_vec(),
            Stroke::new(halo_w, halo_color),
        ));
        painter.add(egui::epaint::Shape::closed_line(
            pts.to_vec(),
            Stroke::new(stroke_w, stroke_color),
        ));

        let dot_r = if active { 3.8 } else { 2.8 };
        for pt in pts {
            painter.circle_filled(pt, dot_r + 1.0, halo_color);
            painter.circle_filled(pt, dot_r, stroke_color);
        }

        let badge_text = format!("#{}", idx + 1);
        let galley = painter.layout_no_wrap(badge_text, badge_font.clone(), Color32::WHITE);
        let pill_size = galley.size() + Vec2::new(10.0, 4.0);
        let anchor = pts[0];
        let raw_pos = if anchor.y - pill_size.y - 6.0 >= viewport_rect.min.y + 4.0 {
            Pos2::new(anchor.x, anchor.y - pill_size.y - 6.0)
        } else {
            Pos2::new(anchor.x + 6.0, anchor.y + 6.0)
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
            if is_sel {
                ACTIVE_PILL_BG
            } else {
                Color32::from_rgba_unmultiplied(20, 22, 27, 230)
            },
            Stroke::new(1.0, if active { stroke_color } else { BORDER_STRONG }),
            egui::StrokeKind::Inside,
        );
        painter.galley(badge_rect.min + Vec2::new(5.0, 2.0), galley, Color32::WHITE);
    }
}

fn viewport_image_mapping_unpadded(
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
    let physical_vp = logical_rect_to_physical(viewport_rect, ppp, surf_w, surf_h);
    compute_image_screen_mapping(
        physical_vp,
        ppp,
        [img_w, img_h],
        state.zoom_mode,
        state.viewport_pan_offset,
        state.smooth_scaling,
        0.0,
    )
}

fn project_quad(mapping: &ImageScreenMapping, corners: [[f32; 2]; 4]) -> [Pos2; 4] {
    corners.map(|[ix, iy]| {
        let [sx, sy] = mapping.image_to_screen(ix, iy);
        Pos2::new(sx, sy)
    })
}

fn quad_area_twice(pts: &[Pos2; 4]) -> f32 {
    let mut sum = 0.0f32;
    for i in 0..4 {
        let a = pts[i];
        let b = pts[(i + 1) % 4];
        sum += a.x * b.y - b.x * a.y;
    }
    sum
}

fn point_in_convex_quad(p: Pos2, q: &[Pos2; 4]) -> bool {
    let mut has_pos = false;
    let mut has_neg = false;
    for i in 0..4 {
        let a = q[i];
        let b = q[(i + 1) % 4];
        let cross = (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
        if cross > 0.0 {
            has_pos = true;
        } else if cross < 0.0 {
            has_neg = true;
        }
        if has_pos && has_neg {
            return false;
        }
    }
    true
}

fn quad_visible_in_viewport(pts: &[Pos2; 4], viewport_rect: Rect) -> bool {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for pt in pts {
        min_x = min_x.min(pt.x);
        max_x = max_x.max(pt.x);
        min_y = min_y.min(pt.y);
        max_y = max_y.max(pt.y);
    }
    let bounds = Rect::from_min_max(Pos2::new(min_x, min_y), Pos2::new(max_x, max_y));
    bounds.intersects(viewport_rect)
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, Rect};

    use super::quad_visible_in_viewport;

    #[test]
    fn quad_visible_in_viewport_culls_only_fully_offscreen_quads() {
        let vp = Rect::from_min_max(Pos2::new(100.0, 50.0), Pos2::new(900.0, 750.0));
        let off_left = [
            Pos2::new(10.0, 100.0),
            Pos2::new(90.0, 100.0),
            Pos2::new(90.0, 200.0),
            Pos2::new(10.0, 200.0),
        ];
        let off_below = [
            Pos2::new(200.0, 760.0),
            Pos2::new(300.0, 760.0),
            Pos2::new(300.0, 860.0),
            Pos2::new(200.0, 860.0),
        ];
        let partial_edge = [
            Pos2::new(850.0, 100.0),
            Pos2::new(960.0, 100.0),
            Pos2::new(960.0, 200.0),
            Pos2::new(850.0, 200.0),
        ];
        let enclosing = [
            Pos2::new(0.0, 0.0),
            Pos2::new(1200.0, 0.0),
            Pos2::new(1200.0, 1000.0),
            Pos2::new(0.0, 1000.0),
        ];

        assert!(!quad_visible_in_viewport(&off_left, vp));
        assert!(!quad_visible_in_viewport(&off_below, vp));
        assert!(quad_visible_in_viewport(&partial_edge, vp));
        assert!(quad_visible_in_viewport(&enclosing, vp));
    }
}
