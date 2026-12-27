use egui::{
    Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, Sense, Stroke, Vec2,
};

use super::icons::{Icon, draw_icon, icon_button};
use super::state::{SettingsModalState, SettingsTab, ShortcutCaptureTarget, UiAction, UiState};
use super::theme::{
    ACCENT, ACTIVE_PILL_BG, BORDER_STRONG, BORDER_SUBTLE, CHROME_BG, ELEVATED_BG,
    ELEVATED_HOVER_BG, POPUP_BG, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, WELL_BG,
};
use crate::render::ZoomMode;
use crate::settings::{Settings, ShortcutAction, ShortcutCategory, VIDEO_AUTO_PLAY_MAX_MB_CAP};
use crate::source::{FolderSortOrder, SortDirection, SortKey};

const MAX_BINDINGS_PER_ACTION: usize = 3;

pub(super) fn build_settings_modal(
    ui: &egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
) {
    let Some(modal) = &mut state.settings_modal else {
        return;
    };

    let screen_rect = ui.ctx().content_rect();
    egui::Area::new(ui.scope_id().with("settings_backdrop"))
        .order(egui::Order::Middle)
        .fade_in(false)
        .fixed_pos(screen_rect.min)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            let (rect, _) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 165));
        });

    let mut close_now = false;
    let mut open_windows_integration = false;
    let mut reveal_config = false;
    let mut settings_changed = false;

    if modal.capturing.is_none() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        if modal.conflict_prompt.is_some() {
            modal.conflict_prompt = None;
        } else {
            close_now = true;
        }
    }

    // Lock one fixed modal size across all tabs so switching tabs never resizes or jumps.
    let modal_w = (screen_rect.width() - 40.0).clamp(420.0, 580.0);
    let fixed_body_h = (screen_rect.height() - 196.0).clamp(240.0, 444.0);

    egui::Area::new(ui.scope_id().with("settings_modal"))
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

                    // Header
                    ui.horizontal(|ui| {
                        let (icon_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        draw_icon(ui, icon_rect, Icon::Settings, TEXT_SECONDARY);
                        ui.label(
                            egui::RichText::new("Settings")
                                .size(14.0)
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
                    ui.add_space(10.0);

                    // Segmented tab bar
                    if build_tab_bar(ui, modal_w, &mut modal.tab) {
                        modal.capturing = None;
                        modal.conflict_prompt = None;
                    }
                    ui.add_space(12.0);

                    // Fixed-height body container shared by every tab.
                    ui.allocate_ui_with_layout(
                        Vec2::new(modal_w, fixed_body_h),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            ui.set_min_size(Vec2::new(modal_w, fixed_body_h));
                            ui.set_max_size(Vec2::new(modal_w, fixed_body_h));

                            if let Some(err) = &modal.load_error {
                                Frame::NONE
                                    .fill(Color32::from_rgb(56, 40, 22))
                                    .stroke(Stroke::new(1.0, Color32::from_rgb(168, 120, 48)))
                                    .corner_radius(CornerRadius::same(6))
                                    .inner_margin(Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "Config file could not be loaded ({err}). Changes apply to this session only."
                                            ))
                                            .small()
                                            .color(Color32::from_rgb(240, 200, 120)),
                                        );
                                    });
                                ui.add_space(8.0);
                            }

                            match modal.tab {
                                SettingsTab::General => {
                                    egui::ScrollArea::vertical()
                                        .id_salt("settings_general_scroll")
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            settings_changed |= build_general_tab(
                                                ui,
                                                modal,
                                                &mut reveal_config,
                                                &mut open_windows_integration,
                                            );
                                        });
                                }
                                SettingsTab::Video => {
                                    egui::ScrollArea::vertical()
                                        .id_salt("settings_video_scroll")
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            settings_changed |= build_video_tab(ui, modal);
                                        });
                                }
                                SettingsTab::Shortcuts => {
                                    settings_changed |= build_shortcuts_tab(ui, modal);
                                }
                            }
                        },
                    );

                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(10.0);

                    // Footer
                    ui.horizontal(|ui| {
                        let defaults = Settings::default();
                        match modal.tab {
                            SettingsTab::General => {
                                let modified = modal.draft.single_instance
                                    != defaults.single_instance
                                    || modal.draft.zoom_mode != defaults.zoom_mode
                                    || modal.draft.smooth_scaling != defaults.smooth_scaling
                                    || modal.draft.match_explorer_sort
                                        != defaults.match_explorer_sort
                                    || modal.draft.sort_order != defaults.sort_order;
                                if secondary_button(ui, "Reset General", modified).clicked() {
                                    modal.draft.single_instance = defaults.single_instance;
                                    modal.draft.zoom_mode = defaults.zoom_mode;
                                    modal.draft.smooth_scaling = defaults.smooth_scaling;
                                    modal.draft.match_explorer_sort = defaults.match_explorer_sort;
                                    modal.draft.sort_order = defaults.sort_order;
                                    settings_changed = true;
                                }
                            }
                            SettingsTab::Video => {
                                let modified = (modal.draft.video_volume - defaults.video_volume)
                                    .abs()
                                    > 0.004
                                    || modal.draft.video_muted != defaults.video_muted
                                    || modal.draft.video_loop != defaults.video_loop
                                    || modal.draft.video_auto_play_max_mb
                                        != defaults.video_auto_play_max_mb;
                                if secondary_button(ui, "Reset Video", modified).clicked() {
                                    modal.draft.video_volume = defaults.video_volume;
                                    modal.draft.video_muted = defaults.video_muted;
                                    modal.draft.video_loop = defaults.video_loop;
                                    modal.draft.video_auto_play_max_mb =
                                        defaults.video_auto_play_max_mb;
                                    settings_changed = true;
                                }
                            }
                            SettingsTab::Shortcuts => {
                                let custom_count = modal.draft.keybindings.overrides().len();
                                if secondary_button(
                                    ui,
                                    "Reset All Shortcuts",
                                    custom_count > 0,
                                )
                                .clicked()
                                {
                                    modal.draft.keybindings.reset_all();
                                    modal.capturing = None;
                                    modal.conflict_prompt = None;
                                    settings_changed = true;
                                }
                                if custom_count > 0 {
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new(format!("{custom_count} modified"))
                                            .small()
                                            .color(TEXT_MUTED),
                                    );
                                }
                            }
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let done_btn = egui::Button::new(
                                egui::RichText::new("Done").strong().color(Color32::WHITE),
                            )
                            .fill(ACTIVE_PILL_BG)
                            .stroke(Stroke::new(1.0, ACCENT.gamma_multiply(0.85)))
                            .min_size(Vec2::new(72.0, 26.0));
                            if ui.add(done_btn).clicked() {
                                close_now = true;
                            }
                        });
                    });
                });
        });

    if settings_changed {
        let next = modal.draft.clone();
        actions.push(UiAction::ApplySettings(Box::new(next)));
    }
    if reveal_config {
        actions.push(UiAction::RevealSettingsFile);
    }
    if open_windows_integration {
        actions.push(UiAction::CloseSettings);
        actions.push(UiAction::OpenWindowsIntegration);
    } else if close_now {
        actions.push(UiAction::CloseSettings);
    }
}

fn secondary_button(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
    let text_color = if enabled { TEXT_PRIMARY } else { TEXT_MUTED };
    let fill = if enabled { ELEVATED_BG } else { WELL_BG };
    let stroke = if enabled {
        Stroke::new(1.0, BORDER_STRONG)
    } else {
        Stroke::new(1.0, BORDER_SUBTLE)
    };
    let btn = egui::Button::new(egui::RichText::new(label).color(text_color))
        .fill(fill)
        .stroke(stroke)
        .min_size(Vec2::new(0.0, 26.0));
    ui.add_enabled(enabled, btn)
}

fn build_tab_bar(ui: &mut egui::Ui, total_w: f32, active: &mut SettingsTab) -> bool {
    let seg_w = ((total_w - 4.0) / SettingsTab::ALL.len() as f32).max(64.0);
    let font = FontId::new(12.5, FontFamily::Proportional);
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, 30.0), Sense::hover());

    if ui.is_rect_visible(track_rect) {
        ui.painter().rect(
            track_rect,
            CornerRadius::same(7),
            WELL_BG,
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
    }

    let mut changed = false;
    let mut cur_x = track_rect.min.x + 2.0;
    for (idx, tab) in SettingsTab::ALL.into_iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            Pos2::new(cur_x, track_rect.min.y + 2.0),
            Vec2::new(seg_w, 26.0),
        );
        cur_x += seg_w;
        let selected = *active == tab;
        let resp = ui.interact(
            seg_rect,
            ui.scope_id().with(("settings_tab", idx)),
            Sense::click(),
        );
        if ui.is_rect_visible(seg_rect) {
            if selected {
                ui.painter()
                    .rect_filled(seg_rect, CornerRadius::same(5), ACTIVE_PILL_BG);
            } else if resp.hovered() {
                ui.painter()
                    .rect_filled(seg_rect, CornerRadius::same(5), ELEVATED_BG);
            }
            let text_color = if selected || resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            };
            let galley =
                ui.painter()
                    .layout_no_wrap(tab.label().to_owned(), font.clone(), text_color);
            ui.painter().galley(
                Pos2::new(
                    seg_rect.center().x - galley.size().x * 0.5,
                    seg_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                text_color,
            );
        }
        if resp.clicked() && !selected {
            *active = tab;
            changed = true;
        }
    }
    changed
}

fn section_card(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    Frame::NONE
        .fill(WELL_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                egui::RichText::new(title)
                    .size(12.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            body(ui);
        });
}

fn segmented_control<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id_salt: &str,
    items: &[(T, &str)],
    current: &mut T,
    track_bg: Color32,
) -> bool {
    let font = FontId::new(11.5, FontFamily::Proportional);
    let mut seg_widths = Vec::with_capacity(items.len());
    for (_, label) in items {
        let text_w = ui
            .painter()
            .layout_no_wrap((*label).to_owned(), font.clone(), TEXT_PRIMARY)
            .size()
            .x;
        seg_widths.push((text_w + 16.0).ceil());
    }
    let total_w = seg_widths.iter().sum::<f32>() + 4.0;
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, 24.0), Sense::hover());

    if ui.is_rect_visible(track_rect) {
        ui.painter().rect(
            track_rect,
            CornerRadius::same(6),
            track_bg,
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
    }

    let mut changed = false;
    let mut cur_x = track_rect.min.x + 2.0;
    for (idx, ((val, label), seg_w)) in items.iter().zip(seg_widths).enumerate() {
        let seg_rect = Rect::from_min_size(
            Pos2::new(cur_x, track_rect.min.y + 2.0),
            Vec2::new(seg_w, 20.0),
        );
        cur_x += seg_w;
        let selected = *current == *val;
        let resp = ui.interact(seg_rect, ui.scope_id().with((id_salt, idx)), Sense::click());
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
        if resp.clicked() && !selected {
            *current = *val;
            changed = true;
        }
    }
    changed
}

fn segmented_control_fill<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id_salt: &str,
    total_w: f32,
    items: &[(T, &str)],
    current: &mut T,
    track_bg: Color32,
) -> bool {
    let seg_w = ((total_w - 4.0) / items.len().max(1) as f32).max(28.0);
    let font = FontId::new(11.5, FontFamily::Proportional);
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, 26.0), Sense::hover());

    if ui.is_rect_visible(track_rect) {
        ui.painter().rect(
            track_rect,
            CornerRadius::same(6),
            track_bg,
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
    }

    let mut changed = false;
    let mut cur_x = track_rect.min.x + 2.0;
    for (idx, (val, label)) in items.iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            Pos2::new(cur_x, track_rect.min.y + 2.0),
            Vec2::new(seg_w, 22.0),
        );
        cur_x += seg_w;
        let selected = *current == *val;
        let resp = ui.interact(seg_rect, ui.scope_id().with((id_salt, idx)), Sense::click());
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
        if resp.clicked() && !selected {
            *current = *val;
            changed = true;
        }
    }
    changed
}

fn build_general_tab(
    ui: &mut egui::Ui,
    modal: &mut SettingsModalState,
    reveal_config: &mut bool,
    open_windows_integration: &mut bool,
) -> bool {
    let mut changed = false;

    section_card(ui, "Window", |ui| {
        if ui
            .checkbox(&mut modal.draft.single_instance, "Single-instance window")
            .changed()
        {
            changed = true;
        }
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new(
                "Reuse the existing Quicklime window when opening files from Explorer.",
            )
            .small()
            .color(TEXT_MUTED),
        );
    });
    ui.add_space(8.0);

    section_card(ui, "Viewing", |ui| {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Default zoom mode").color(TEXT_SECONDARY));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let modes = [
                    (ZoomMode::ShrinkToFit, "Shrink"),
                    (ZoomMode::FitToWindow, "Fit"),
                    (ZoomMode::ActualSize, "1:1"),
                ];
                if segmented_control(
                    ui,
                    "settings_zoom_seg",
                    &modes,
                    &mut modal.draft.zoom_mode,
                    CHROME_BG,
                ) {
                    changed = true;
                }
            });
        });
        ui.add_space(6.0);
        if ui
            .checkbox(&mut modal.draft.smooth_scaling, "Smooth scaling")
            .changed()
        {
            changed = true;
        }
    });
    ui.add_space(8.0);

    section_card(ui, "Folder Sorting", |ui| {
        if ui
            .checkbox(
                &mut modal.draft.match_explorer_sort,
                "Match Windows Explorer sort on open",
            )
            .changed()
        {
            changed = true;
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Default sort").color(TEXT_SECONDARY));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let dir = modal.draft.sort_order.direction;
                let (dir_icon, dir_tip) = match dir {
                    SortDirection::Ascending => (Icon::ArrowUp, "Ascending"),
                    SortDirection::Descending => (Icon::ArrowDown, "Descending"),
                };
                if framed_icon_button(ui, dir_icon, Vec2::splat(24.0), dir_tip).clicked() {
                    let next_dir = match dir {
                        SortDirection::Ascending => SortDirection::Descending,
                        SortDirection::Descending => SortDirection::Ascending,
                    };
                    modal.draft.sort_order = FolderSortOrder {
                        key: modal.draft.sort_order.key,
                        direction: next_dir,
                    };
                    changed = true;
                }
                let keys = [
                    (SortKey::Name, "Name"),
                    (SortKey::DateModified, "Date"),
                    (SortKey::Size, "Size"),
                    (SortKey::Type, "Type"),
                ];
                if segmented_control(
                    ui,
                    "settings_sort_seg",
                    &keys,
                    &mut modal.draft.sort_order.key,
                    CHROME_BG,
                ) {
                    changed = true;
                }
            });
        });
    });
    ui.add_space(8.0);

    section_card(ui, "Configuration & System", |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let mode_label = if modal.is_portable {
                "Portable"
            } else {
                "AppData"
            };
            status_badge(ui, mode_label, ACCENT);
            if let Some(path) = &modal.settings_path {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(path.display().to_string())
                            .small()
                            .color(TEXT_MUTED),
                    )
                    .truncate(),
                );
            }
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if secondary_button(ui, "Reveal Config File", modal.settings_path.is_some()).clicked() {
                *reveal_config = true;
            }
            if secondary_button(ui, "Windows Integration...", true).clicked() {
                *open_windows_integration = true;
            }
        });
    });

    changed
}

fn build_video_tab(ui: &mut egui::Ui, modal: &mut SettingsModalState) -> bool {
    let mut changed = false;

    section_card(ui, "Playback Defaults", |ui| {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Default volume").color(TEXT_SECONDARY));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let pct_text = format!(
                    "{:.0}%",
                    (modal.draft.video_volume.clamp(0.0, 1.0) * 100.0).round()
                );
                let pct_font = FontId::new(12.0, FontFamily::Proportional);
                let pct_w = ui
                    .painter()
                    .layout_no_wrap("100%".to_owned(), pct_font.clone(), TEXT_PRIMARY)
                    .size()
                    .x
                    .ceil();
                let (pct_rect, _) = ui.allocate_exact_size(Vec2::new(pct_w, 20.0), Sense::hover());
                if ui.is_rect_visible(pct_rect) {
                    let color = if modal.draft.video_muted {
                        TEXT_MUTED
                    } else {
                        TEXT_PRIMARY
                    };
                    let galley = ui.painter().layout_no_wrap(pct_text, pct_font, color);
                    ui.painter().galley(
                        Pos2::new(
                            pct_rect.max.x - galley.size().x,
                            pct_rect.center().y - galley.size().y * 0.5,
                        ),
                        galley,
                        color,
                    );
                }

                if custom_volume_slider(
                    ui,
                    210.0,
                    &mut modal.draft.video_volume,
                    modal.draft.video_muted,
                ) {
                    changed = true;
                }
            });
        });
        ui.add_space(8.0);
        if ui
            .checkbox(&mut modal.draft.video_muted, "Start videos muted")
            .changed()
        {
            changed = true;
        }
        ui.add_space(4.0);
        if ui
            .checkbox(&mut modal.draft.video_loop, "Loop video playback")
            .changed()
        {
            changed = true;
        }
    });
    ui.add_space(8.0);

    section_card(ui, "Large-File Auto-Play Gate", |ui| {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Auto-play limit").color(TEXT_SECONDARY));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let drag = egui::DragValue::new(&mut modal.draft.video_auto_play_max_mb)
                    .range(0..=VIDEO_AUTO_PLAY_MAX_MB_CAP)
                    .speed(10.0)
                    .suffix(" MB");
                if ui.add_sized(Vec2::new(82.0, 22.0), drag).changed() {
                    changed = true;
                }
            });
        });
        ui.add_space(8.0);
        let presets = [
            (0u64, "No limit"),
            (100, "100 MB"),
            (250, "250 MB"),
            (500, "500 MB"),
            (1000, "1000 MB"),
        ];
        let avail_w = ui.available_width();
        if segmented_control_fill(
            ui,
            "settings_video_gate_presets",
            avail_w,
            &presets,
            &mut modal.draft.video_auto_play_max_mb,
            CHROME_BG,
        ) {
            changed = true;
        }
        ui.add_space(6.0);
        let desc = if modal.draft.video_auto_play_max_mb == 0 {
            "All video files auto-play inline.".to_owned()
        } else {
            format!(
                "Videos over {} MB pause behind the inline player card.",
                modal.draft.video_auto_play_max_mb
            )
        };
        ui.label(egui::RichText::new(desc).small().color(TEXT_MUTED));
    });

    changed
}

fn custom_volume_slider(ui: &mut egui::Ui, width: f32, value: &mut f32, muted: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 20.0), Sense::click_and_drag());
    let thumb_r = 5.5f32;
    let track_min_x = rect.min.x + thumb_r;
    let track_max_x = (rect.max.x - thumb_r).max(track_min_x + 1.0);
    let track_w = track_max_x - track_min_x;

    let mut changed = false;
    if resp.double_clicked() {
        *value = 1.0;
        changed = true;
    } else if (resp.dragged_by(egui::PointerButton::Primary) || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let t = ((pos.x - track_min_x) / track_w).clamp(0.0, 1.0);
        let snapped = (t * 100.0).round() / 100.0;
        if (snapped - *value).abs() > f32::EPSILON {
            *value = snapped;
            changed = true;
        }
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let cy = rect.center().y;
        let track_rect = Rect::from_min_max(
            Pos2::new(track_min_x, cy - 2.0),
            Pos2::new(track_max_x, cy + 2.0),
        );
        painter.rect(
            track_rect,
            CornerRadius::same(2),
            CHROME_BG,
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );

        let cur_t = value.clamp(0.0, 1.0);
        let fill_color = if muted { TEXT_MUTED } else { ACCENT };
        if cur_t > 0.0 {
            let fill_rect = Rect::from_min_max(
                track_rect.min,
                Pos2::new(track_min_x + track_w * cur_t, track_rect.max.y),
            );
            painter.rect_filled(fill_rect, CornerRadius::same(2), fill_color);
        }

        let thumb_x = track_min_x + track_w * cur_t;
        let active = resp.hovered() || resp.is_pointer_button_down_on();
        let r = if active { thumb_r + 0.7 } else { thumb_r };
        let thumb_fill = if active {
            Color32::WHITE
        } else if muted {
            TEXT_SECONDARY
        } else {
            TEXT_PRIMARY
        };
        painter.circle(
            Pos2::new(thumb_x, cy),
            r,
            thumb_fill,
            Stroke::new(1.5, WELL_BG),
        );
    }

    changed
}

fn build_shortcuts_tab(ui: &mut egui::Ui, modal: &mut SettingsModalState) -> bool {
    let mut changed = false;

    // Search input matching Quicklime's Files sidebar search bar
    Frame::NONE
        .fill(WELL_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                const SEARCH_GAP: f32 = 6.0;
                const CLEAR_BTN_SIZE: f32 = 18.0;

                ui.spacing_mut().item_spacing.x = SEARCH_GAP;
                let (search_rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                draw_icon(ui, search_rect, Icon::Search, TEXT_MUTED);

                let has_filter = !modal.shortcut_filter.is_empty();
                let clear_reserve = if has_filter {
                    CLEAR_BTN_SIZE + SEARCH_GAP
                } else {
                    0.0
                };
                let edit_w = (ui.available_width() - clear_reserve).max(0.0);
                let search_resp = ui.add_sized(
                    [edit_w, CLEAR_BTN_SIZE],
                    egui::TextEdit::singleline(&mut modal.shortcut_filter)
                        .desired_width(f32::INFINITY)
                        .frame(Frame::NONE)
                        .hint_text("Filter actions or keys..."),
                );
                if search_resp.gained_focus() {
                    modal.capturing = None;
                }
                if has_filter
                    && icon_button(
                        ui,
                        Icon::Close,
                        Vec2::splat(CLEAR_BTN_SIZE),
                        false,
                        true,
                        "Clear filter",
                    )
                    .clicked()
                {
                    modal.shortcut_filter.clear();
                }
            });
        });
    ui.add_space(6.0);

    // Full-width category segmented control
    let categories = [
        (None, "All"),
        (Some(ShortcutCategory::Navigation), "Navigation"),
        (Some(ShortcutCategory::View), "View"),
        (Some(ShortcutCategory::File), "File"),
        (Some(ShortcutCategory::Edit), "Edit"),
        (Some(ShortcutCategory::Playback), "Playback"),
    ];
    let cat_w = ui.available_width();
    segmented_control_fill(
        ui,
        "settings_shortcut_cat",
        cat_w,
        &categories,
        &mut modal.shortcut_category,
        WELL_BG,
    );
    ui.add_space(6.0);

    // Conflict resolution prompt
    if let Some(conflict) = modal.conflict_prompt.clone() {
        let names: Vec<&'static str> = conflict.conflicts.iter().map(|a| a.label()).collect();
        Frame::NONE
            .fill(Color32::from_rgb(56, 40, 22))
            .stroke(Stroke::new(1.0, Color32::from_rgb(176, 126, 52)))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    egui::RichText::new(format!(
                        "{} is already assigned to {}.",
                        conflict.binding,
                        names.join(", ")
                    ))
                    .small()
                    .color(Color32::from_rgb(245, 208, 130)),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if secondary_button(ui, "Move Here", true).clicked() {
                        for &other in &conflict.conflicts {
                            modal
                                .draft
                                .keybindings
                                .remove_binding(other, conflict.binding);
                        }
                        modal.draft.keybindings.assign_binding(
                            conflict.target.action,
                            conflict.target.slot_index,
                            conflict.binding,
                        );
                        modal.conflict_prompt = None;
                        changed = true;
                    }
                    if secondary_button(ui, "Keep Both", true).clicked() {
                        modal.draft.keybindings.assign_binding(
                            conflict.target.action,
                            conflict.target.slot_index,
                            conflict.binding,
                        );
                        modal.conflict_prompt = None;
                        changed = true;
                    }
                    if secondary_button(ui, "Cancel", true).clicked() {
                        modal.conflict_prompt = None;
                    }
                });
            });
        ui.add_space(6.0);
    }

    let needle = modal.shortcut_filter.trim().to_ascii_lowercase();
    let list_outer_h = ui.available_height().max(120.0);
    let list_inner_h = (list_outer_h - 14.0).max(100.0);

    Frame::NONE
        .fill(WELL_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical()
                .id_salt("settings_shortcuts_scroll")
                .min_scrolled_height(list_inner_h)
                .max_height(list_inner_h)
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add_space(2.0);
                    let mut last_category: Option<ShortcutCategory> = None;
                    let mut visible_count = 0usize;

                    for &action in ShortcutAction::ALL {
                        if let Some(cat) = modal.shortcut_category
                            && action.category() != cat
                        {
                            continue;
                        }
                        let bindings = modal.draft.keybindings.bindings_for(action);
                        if !needle.is_empty() {
                            let label_match = action.label().to_ascii_lowercase().contains(&needle);
                            let cat_match = action
                                .category()
                                .label()
                                .to_ascii_lowercase()
                                .contains(&needle);
                            let key_match = bindings
                                .iter()
                                .any(|b| b.to_string().to_ascii_lowercase().contains(&needle));
                            if !label_match && !cat_match && !key_match {
                                continue;
                            }
                        }
                        visible_count += 1;

                        if modal.shortcut_category.is_none()
                            && last_category != Some(action.category())
                        {
                            if last_category.is_some() {
                                ui.add_space(8.0);
                            }
                            last_category = Some(action.category());
                            ui.horizontal(|ui| {
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new(action.category().label())
                                        .small()
                                        .strong()
                                        .color(TEXT_MUTED),
                                );
                            });
                            ui.add_space(2.0);
                        }

                        if build_shortcut_row(ui, modal, action, &bindings) {
                            changed = true;
                        }
                    }

                    if visible_count == 0 {
                        ui.add_space(24.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new("No matching shortcuts")
                                    .small()
                                    .color(TEXT_MUTED),
                            );
                        });
                    }
                    ui.add_space(4.0);
                });
        });

    changed
}

fn build_shortcut_row(
    ui: &mut egui::Ui,
    modal: &mut SettingsModalState,
    action: ShortcutAction,
    bindings: &[crate::settings::KeyBinding],
) -> bool {
    let mut changed = false;
    let customized = modal.draft.keybindings.is_customized(action);
    let capturing_this = modal.capturing.filter(|t| t.action == action);

    let row_frame = Frame::NONE
        .fill(if capturing_this.is_some() {
            Color32::from_rgb(30, 38, 52)
        } else {
            Color32::TRANSPARENT
        })
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(6, 3));

    row_frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;

            let label_color = if customized { ACCENT } else { TEXT_PRIMARY };
            ui.label(egui::RichText::new(action.label()).color(label_color));

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                // Reserve space from the right scrollbar
                ui.add_space(6.0);

                // Fixed-width Reset column so keycaps stay aligned across customized and default rows.
                if customized {
                    if icon_button(
                        ui,
                        Icon::Refresh,
                        Vec2::splat(20.0),
                        false,
                        true,
                        "Reset to default",
                    )
                    .clicked()
                    {
                        modal.draft.keybindings.reset_action(action);
                        if modal.capturing.is_some_and(|t| t.action == action) {
                            modal.capturing = None;
                        }
                        modal.conflict_prompt = None;
                        changed = true;
                    }
                } else {
                    ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                }

                // Fixed-width Add (+) column so all rows end on one clean vertical line.
                let adding_slot = capturing_this.is_some_and(|t| t.slot_index.is_none());
                if adding_slot {
                    if keycap_listening_pill(ui).clicked() {
                        modal.capturing = None;
                    }
                } else if bindings.len() < MAX_BINDINGS_PER_ACTION {
                    if icon_button(
                        ui,
                        Icon::Plus,
                        Vec2::splat(20.0),
                        false,
                        true,
                        "Add shortcut",
                    )
                    .clicked()
                    {
                        modal.conflict_prompt = None;
                        modal.capturing = Some(ShortcutCaptureTarget {
                            action,
                            slot_index: None,
                        });
                    }
                } else {
                    ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                }

                if bindings.is_empty() && !adding_slot {
                    if keycap_unbound_pill(ui).clicked() {
                        modal.conflict_prompt = None;
                        modal.capturing = Some(ShortcutCaptureTarget {
                            action,
                            slot_index: None,
                        });
                    }
                } else {
                    for (idx, &binding) in bindings.iter().enumerate().rev() {
                        let is_listening =
                            capturing_this.is_some_and(|t| t.slot_index == Some(idx));
                        if is_listening {
                            if keycap_listening_pill(ui).clicked() {
                                modal.capturing = None;
                            }
                        } else {
                            let has_conflict = !modal
                                .draft
                                .keybindings
                                .conflicts_for(action, binding)
                                .is_empty();
                            match keycap_binding_pill(
                                ui,
                                &binding.to_string(),
                                has_conflict,
                                (action, idx),
                            ) {
                                KeycapEvent::Rebind => {
                                    modal.conflict_prompt = None;
                                    modal.capturing = Some(ShortcutCaptureTarget {
                                        action,
                                        slot_index: Some(idx),
                                    });
                                }
                                KeycapEvent::Remove => {
                                    modal.draft.keybindings.remove_binding(action, binding);
                                    if modal.capturing.is_some_and(|t| t.action == action) {
                                        modal.capturing = None;
                                    }
                                    modal.conflict_prompt = None;
                                    changed = true;
                                }
                                KeycapEvent::None => {}
                            }
                        }
                    }
                }
            });
        });
    });

    changed
}

enum KeycapEvent {
    None,
    Rebind,
    Remove,
}

fn keycap_binding_pill(
    ui: &mut egui::Ui,
    text: &str,
    has_conflict: bool,
    id_salt: (ShortcutAction, usize),
) -> KeycapEvent {
    let font = FontId::new(11.5, FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, TEXT_PRIMARY);
    let pad_l = 8.0;
    let pad_mid = 6.0;
    let remove_w = 18.0;
    let total_w = (pad_l + galley.size().x + pad_mid + remove_w)
        .ceil()
        .max(42.0);
    let h = 22.0;

    let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w, h), Sense::hover());
    let remove_rect = Rect::from_min_max(Pos2::new(rect.max.x - remove_w, rect.min.y), rect.max);
    let main_rect = Rect::from_min_max(rect.min, Pos2::new(remove_rect.min.x, rect.max.y));

    let main_resp = ui.interact(
        main_rect,
        ui.scope_id().with(("kb_pill_main", id_salt)),
        Sense::click(),
    );
    let remove_resp = ui.interact(
        remove_rect,
        ui.scope_id().with(("kb_pill_rm", id_salt)),
        Sense::click(),
    );

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let hovered = main_resp.hovered() || remove_resp.hovered();
        let bg = if hovered {
            ELEVATED_HOVER_BG
        } else {
            ELEVATED_BG
        };
        let border = if has_conflict {
            Stroke::new(1.0, Color32::from_rgb(225, 168, 64))
        } else if hovered {
            Stroke::new(1.0, ACCENT.gamma_multiply(0.8))
        } else {
            Stroke::new(1.0, BORDER_STRONG)
        };
        painter.rect(
            rect,
            CornerRadius::same(5),
            bg,
            border,
            egui::StrokeKind::Inside,
        );

        let text_color = if has_conflict {
            Color32::from_rgb(245, 205, 118)
        } else if main_resp.hovered() {
            Color32::WHITE
        } else {
            TEXT_PRIMARY
        };
        let text_x = main_rect.center().x - galley.size().x * 0.5;
        let text_y = rect.center().y - galley.size().y * 0.5;
        painter.galley(Pos2::new(text_x, text_y), galley, text_color);

        // Subtle divider + crisp vector × centered in the remove zone.
        let div_x = remove_rect.min.x;
        painter.line_segment(
            [
                Pos2::new(div_x, rect.min.y + 4.0),
                Pos2::new(div_x, rect.max.y - 4.0),
            ],
            Stroke::new(1.0, BORDER_SUBTLE),
        );
        let c = remove_rect.center();
        let r = 2.8;
        let x_color = if remove_resp.hovered() {
            Color32::from_rgb(238, 122, 122)
        } else {
            TEXT_MUTED
        };
        painter.line_segment(
            [Pos2::new(c.x - r, c.y - r), Pos2::new(c.x + r, c.y + r)],
            Stroke::new(1.3, x_color),
        );
        painter.line_segment(
            [Pos2::new(c.x + r, c.y - r), Pos2::new(c.x - r, c.y + r)],
            Stroke::new(1.3, x_color),
        );
    }

    if remove_resp.on_hover_text("Unbind").clicked() {
        KeycapEvent::Remove
    } else if main_resp.clicked() {
        KeycapEvent::Rebind
    } else {
        KeycapEvent::None
    }
}

fn keycap_listening_pill(ui: &mut egui::Ui) -> egui::Response {
    let font = FontId::new(11.5, FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap("Listening...".to_owned(), font, Color32::WHITE);
    let w = (galley.size().x + 16.0).ceil();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        ui.painter().rect(
            rect,
            CornerRadius::same(5),
            ACTIVE_PILL_BG,
            Stroke::new(1.2, ACCENT),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(
            Pos2::new(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            Color32::WHITE,
        );
    }
    resp
}

fn keycap_unbound_pill(ui: &mut egui::Ui) -> egui::Response {
    let font = FontId::new(11.5, FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap("Unbound".to_owned(), font, TEXT_MUTED);
    let w = (galley.size().x + 16.0).ceil();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let bg = if resp.hovered() {
            ELEVATED_BG
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(5),
            bg,
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(
            Pos2::new(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            if resp.hovered() {
                TEXT_PRIMARY
            } else {
                TEXT_MUTED
            },
        );
    }
    resp
}

fn framed_icon_button(ui: &mut egui::Ui, icon: Icon, size: Vec2, tooltip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let (bg, border, fg) = if resp.hovered() {
            (
                ELEVATED_HOVER_BG,
                Stroke::new(1.0, BORDER_STRONG),
                Color32::WHITE,
            )
        } else {
            (CHROME_BG, Stroke::new(1.0, BORDER_SUBTLE), TEXT_SECONDARY)
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(6),
            bg,
            border,
            egui::StrokeKind::Inside,
        );
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(13.0));
        draw_icon(ui, icon_rect, icon, fg);
    }
    resp.on_hover_text(tooltip)
}

fn status_badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    let font = FontId::new(11.0, FontFamily::Proportional);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let w = (galley.size().x + 12.0).ceil();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect(
            rect,
            CornerRadius::same(4),
            ELEVATED_BG,
            Stroke::new(1.0, color.gamma_multiply(0.55)),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(
            Pos2::new(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            color,
        );
    }
}
