use std::time::Duration;

use egui::{CornerRadius, Frame, Margin, Stroke, Vec2};

use super::icons::{Icon, icon_button};
use super::state::{UiAction, UiState};
use super::theme::{
    ACCENT, BORDER_SUBTLE, CHROME_BG, ELEVATED_BG, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
    WELL_BG,
};
use super::video_bar::format_video_time;

pub(super) fn build_info_panel(
    ui: &mut egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Info").strong().color(TEXT_PRIMARY));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(
                ui,
                Icon::Close,
                Vec2::splat(22.0),
                false,
                true,
                "Close Info panel (I)",
            )
            .clicked()
            {
                actions.push(UiAction::ToggleInfoPanel);
            }
        });
    });
    ui.separator();
    ui.add_space(6.0);

    if state.active_path.is_none()
        && state.active_full_label.is_none()
        && state.display_name.is_none()
    {
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("info_panel_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Card 1: File Summary
            Frame::NONE
                .fill(WELL_BG)
                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if let Some(name) = state.active_file_name() {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(name).strong().color(TEXT_PRIMARY),
                            )
                            .wrap(),
                        );
                        ui.add_space(6.0);
                    }

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        if let Some(fmt) = state.format_name {
                            info_badge(ui, fmt);
                        }
                        if let Some(arch) = state.archive_format {
                            info_badge(ui, arch);
                        }
                    });
                    ui.add_space(8.0);

                    egui::Grid::new("info_summary_grid")
                        .num_columns(2)
                        .spacing([14.0, 5.0])
                        .max_col_width((ui.available_width() * 0.62).max(90.0))
                        .show(ui, |ui| {
                            if let Some((w, h)) = state.image_dimensions {
                                ui.label(
                                    egui::RichText::new("Dimensions").small().color(TEXT_MUTED),
                                );
                                ui.label(
                                    egui::RichText::new(format!("{w} × {h}"))
                                        .small()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.end_row();
                            }
                            if let Some(bytes) = state.file_size {
                                ui.label(
                                    egui::RichText::new("File size").small().color(TEXT_MUTED),
                                );
                                ui.label(
                                    egui::RichText::new(format_file_size(bytes))
                                        .small()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.end_row();
                            }
                            if state.anim_frame_count > 1 {
                                ui.label(egui::RichText::new("Frames").small().color(TEXT_MUTED));
                                ui.label(
                                    egui::RichText::new(format!("{}", state.anim_frame_count))
                                        .small()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.end_row();
                            }
                            if let Some(video) = &state.video {
                                ui.label(egui::RichText::new("Duration").small().color(TEXT_MUTED));
                                ui.label(
                                    egui::RichText::new(format_video_time(video.duration))
                                        .small()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.end_row();

                                ui.label(egui::RichText::new("Audio").small().color(TEXT_MUTED));
                                ui.label(
                                    egui::RichText::new(if video.has_audio {
                                        "Yes"
                                    } else {
                                        "None"
                                    })
                                    .small()
                                    .color(TEXT_PRIMARY),
                                );
                                ui.end_row();
                            }
                            if let Some(color) = &state.image_metadata.color_info {
                                ui.label(egui::RichText::new("Color").small().color(TEXT_MUTED));
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(color).small().color(TEXT_PRIMARY),
                                    )
                                    .wrap(),
                                );
                                ui.end_row();
                            }
                            if let Some(icc) = &state.image_metadata.icc_profile {
                                ui.label(
                                    egui::RichText::new("ICC Profile").small().color(TEXT_MUTED),
                                );
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(icc).small().color(TEXT_PRIMARY),
                                    )
                                    .wrap(),
                                );
                                ui.end_row();
                            }
                            if state.image_dimensions.is_some() {
                                ui.label(egui::RichText::new("Zoom").small().color(TEXT_MUTED));
                                ui.label(
                                    egui::RichText::new(format!("{:.0}%", state.zoom_percent))
                                        .small()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.end_row();

                                ui.label(egui::RichText::new("Scaling").small().color(TEXT_MUTED));
                                ui.label(
                                    egui::RichText::new(if state.smooth_scaling {
                                        "Smooth"
                                    } else {
                                        "Crisp (Nearest)"
                                    })
                                    .small()
                                    .color(TEXT_PRIMARY),
                                );
                                ui.end_row();
                            }
                        });
                });

            // Card 2: Location + Copy Path
            if let Some(location) = state.copyable_location() {
                ui.add_space(8.0);
                Frame::NONE
                    .fill(WELL_BG)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let heading = if state.archive_format.is_some() {
                                "Archive Entry"
                            } else {
                                "Location"
                            };
                            ui.label(egui::RichText::new(heading).small().color(TEXT_MUTED));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icon_button(
                                        ui,
                                        Icon::Copy,
                                        Vec2::splat(20.0),
                                        false,
                                        true,
                                        "Copy path to clipboard",
                                    )
                                    .clicked()
                                    {
                                        ui.ctx().copy_text(location.clone());
                                        state.show_toast(
                                            "Copied path to clipboard",
                                            Duration::from_secs(2),
                                        );
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        if state.archive_format.is_some() {
                            if let Some(src) = &state.source_label {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(src).monospace().color(TEXT_SECONDARY),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(4.0);
                            }
                            if let Some(full) = &state.active_full_label {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(full).monospace().color(TEXT_PRIMARY),
                                    )
                                    .wrap(),
                                );
                            }
                        } else {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&location)
                                        .monospace()
                                        .color(TEXT_SECONDARY),
                                )
                                .wrap(),
                            );
                        }
                    });
            }

            // Card 3: Filesystem timestamps & attributes
            if let Some(fs) = state.fs_metadata.clone() {
                ui.add_space(8.0);
                Frame::NONE
                    .fill(WELL_BG)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(egui::RichText::new("Filesystem").small().color(TEXT_MUTED));
                        ui.add_space(6.0);
                        egui::Grid::new("info_fs_grid")
                            .num_columns(2)
                            .spacing([14.0, 5.0])
                            .max_col_width((ui.available_width() * 0.62).max(90.0))
                            .show(ui, |ui| {
                                if let Some(created) = &fs.created {
                                    ui.label(
                                        egui::RichText::new("Created").small().color(TEXT_MUTED),
                                    );
                                    ui.label(
                                        egui::RichText::new(created).small().color(TEXT_PRIMARY),
                                    );
                                    ui.end_row();
                                }
                                if let Some(modified) = &fs.modified {
                                    ui.label(
                                        egui::RichText::new("Modified").small().color(TEXT_MUTED),
                                    );
                                    ui.label(
                                        egui::RichText::new(modified).small().color(TEXT_PRIMARY),
                                    );
                                    ui.end_row();
                                }
                                if let Some(accessed) = &fs.accessed {
                                    ui.label(
                                        egui::RichText::new("Accessed").small().color(TEXT_MUTED),
                                    );
                                    ui.label(
                                        egui::RichText::new(accessed).small().color(TEXT_PRIMARY),
                                    );
                                    ui.end_row();
                                }
                                ui.label(
                                    egui::RichText::new("Exact size").small().color(TEXT_MUTED),
                                );
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} bytes",
                                        format_thousands(fs.exact_bytes)
                                    ))
                                    .small()
                                    .color(TEXT_PRIMARY),
                                );
                                ui.end_row();
                                if let Some(target) = &fs.symlink_target {
                                    ui.label(
                                        egui::RichText::new("Target").small().color(TEXT_MUTED),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(target)
                                                .small()
                                                .monospace()
                                                .color(TEXT_SECONDARY),
                                        )
                                        .wrap(),
                                    );
                                    ui.end_row();
                                }
                            });
                        if !fs.attributes.is_empty() {
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                                ui.label(
                                    egui::RichText::new("Attributes").small().color(TEXT_MUTED),
                                );
                                for attr in &fs.attributes {
                                    info_badge(ui, attr);
                                }
                            });
                        }
                    });
            }

            // Card 4: EXIF Metadata
            let exif_entries = state.image_metadata.exif.clone();
            if !exif_entries.is_empty() {
                ui.add_space(8.0);
                Frame::NONE
                    .fill(WELL_BG)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!("EXIF ({})", exif_entries.len()))
                                    .small()
                                    .color(TEXT_MUTED),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icon_button(
                                        ui,
                                        Icon::Copy,
                                        Vec2::splat(20.0),
                                        false,
                                        true,
                                        "Copy all EXIF metadata",
                                    )
                                    .clicked()
                                    {
                                        let dump = exif_entries
                                            .iter()
                                            .map(|e| format!("{}: {}", e.key, e.value))
                                            .collect::<Vec<_>>()
                                            .join("\n");
                                        ui.ctx().copy_text(dump);
                                        state.show_toast(
                                            "Copied EXIF metadata",
                                            Duration::from_secs(2),
                                        );
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        let max_val_w = (ui.available_width() * 0.56).max(90.0);
                        egui::Grid::new("info_exif_grid")
                            .num_columns(2)
                            .spacing([10.0, 4.0])
                            .max_col_width(max_val_w)
                            .show(ui, |ui| {
                                for entry in &exif_entries {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&entry.key)
                                                .small()
                                                .color(TEXT_MUTED),
                                        )
                                        .wrap(),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&entry.value)
                                                .small()
                                                .color(TEXT_PRIMARY),
                                        )
                                        .wrap(),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
            }

            // Card 5: Embedded Text / Comments / XMP
            let text_entries = state.image_metadata.text_and_xmp.clone();
            if !text_entries.is_empty() {
                ui.add_space(8.0);
                Frame::NONE
                    .fill(WELL_BG)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!("Text & XMP ({})", text_entries.len()))
                                    .small()
                                    .color(TEXT_MUTED),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icon_button(
                                        ui,
                                        Icon::Copy,
                                        Vec2::splat(20.0),
                                        false,
                                        true,
                                        "Copy all text & XMP metadata",
                                    )
                                    .clicked()
                                    {
                                        let dump = text_entries
                                            .iter()
                                            .map(|e| format!("{}: {}", e.key, e.value))
                                            .collect::<Vec<_>>()
                                            .join("\n");
                                        ui.ctx().copy_text(dump);
                                        state.show_toast(
                                            "Copied text & XMP metadata",
                                            Duration::from_secs(2),
                                        );
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        let short: Vec<_> = text_entries
                            .iter()
                            .filter(|e| e.value.len() <= 60 && !e.value.contains('\n'))
                            .collect();
                        if !short.is_empty() {
                            let max_val_w = (ui.available_width() * 0.56).max(90.0);
                            egui::Grid::new("info_text_short_grid")
                                .num_columns(2)
                                .spacing([10.0, 4.0])
                                .max_col_width(max_val_w)
                                .show(ui, |ui| {
                                    for entry in &short {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&entry.key)
                                                    .small()
                                                    .color(TEXT_MUTED),
                                            )
                                            .wrap(),
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&entry.value)
                                                    .small()
                                                    .color(TEXT_PRIMARY),
                                            )
                                            .wrap(),
                                        );
                                        ui.end_row();
                                    }
                                });
                        }
                        for (idx, entry) in text_entries.iter().enumerate() {
                            if entry.value.len() <= 60 && !entry.value.contains('\n') {
                                continue;
                            }
                            ui.add_space(6.0);
                            let expand_id = format!("{idx}:{}", entry.key);
                            let is_expanded = state.expanded_metadata_keys.contains(&expand_id);
                            let char_len = entry.value.chars().count();
                            let truncated = char_len > 360;
                            let shown: String = if !truncated || is_expanded {
                                entry.value.clone()
                            } else {
                                let prefix: String = entry.value.chars().take(360).collect();
                                format!("{prefix}...")
                            };
                            Frame::NONE
                                .fill(CHROME_BG)
                                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::same(8))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(&entry.key)
                                                .small()
                                                .strong()
                                                .color(TEXT_SECONDARY),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if icon_button(
                                                    ui,
                                                    Icon::Copy,
                                                    Vec2::splat(18.0),
                                                    false,
                                                    true,
                                                    "Copy value",
                                                )
                                                .clicked()
                                                {
                                                    ui.ctx().copy_text(entry.value.clone());
                                                    state.show_toast(
                                                        format!("Copied {}", entry.key),
                                                        Duration::from_secs(2),
                                                    );
                                                }
                                            },
                                        );
                                    });
                                    ui.add_space(2.0);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(shown)
                                                .small()
                                                .monospace()
                                                .color(TEXT_PRIMARY),
                                        )
                                        .wrap(),
                                    );
                                    if truncated {
                                        let toggle_lbl = if is_expanded {
                                            "Show less".to_owned()
                                        } else {
                                            format!("Show all ({char_len} chars)")
                                        };
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new(toggle_lbl)
                                                        .small()
                                                        .color(ACCENT),
                                                )
                                                .frame(false),
                                            )
                                            .clicked()
                                        {
                                            if is_expanded {
                                                state.expanded_metadata_keys.remove(&expand_id);
                                            } else {
                                                state.expanded_metadata_keys.insert(expand_id);
                                            }
                                        }
                                    }
                                });
                        }
                    });
            }
        });
}

fn format_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && (s.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn info_badge(ui: &mut egui::Ui, label: &str) {
    Frame::NONE
        .fill(ELEVATED_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(label).small().color(TEXT_SECONDARY));
        });
}

/// Formats a byte count into a compact human-readable size string.
pub fn format_file_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}
