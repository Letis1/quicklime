use std::time::{Duration, Instant};

use egui::{
    Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, Sense, Stroke, Vec2,
};

use super::icons::{Icon, icon_button};
use super::state::{UiAction, UiState};
use super::theme::{
    ACCENT, BORDER_STRONG, BORDER_SUBTLE, CHROME_BG, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
    WELL_BG,
};
use crate::settings::ShortcutAction;

const VIDEO_BAR_HEIGHT: f32 = 36.0;
const SCRUB_SEEK_THROTTLE: Duration = Duration::from_millis(60);

/// Formats a media timestamp in seconds as `M:SS` (or `H:MM:SS` for >= 1 hour).
pub(crate) fn format_video_time(secs: f64) -> String {
    let total = if secs.is_finite() && secs > 0.0 {
        secs.floor() as u64
    } else {
        0
    };
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    let rem_secs = total % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{rem_secs:02}")
    } else {
        format!("{mins}:{rem_secs:02}")
    }
}

pub(super) fn build_video_bar(
    ui: &mut egui::Ui,
    state: &mut UiState,
    actions: &mut Vec<UiAction>,
    has_modal: bool,
) {
    if state.video.is_none() {
        return;
    }

    let bar_frame = Frame::NONE
        .fill(CHROME_BG)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .inner_margin(Margin::symmetric(10, 0));

    egui::Panel::bottom("video_bar")
        .exact_size(VIDEO_BAR_HEIGHT)
        .frame(bar_frame)
        .show(ui, |ui| {
            if has_modal {
                ui.disable();
            }

            let play_key = state.shortcut_label(ShortcutAction::PlayPause);
            let prev_frame_tip =
                state.shortcut_tip("Previous frame", ShortcutAction::StepFramePrev);
            let next_frame_tip = state.shortcut_tip("Next frame", ShortcutAction::StepFrameNext);
            let mute_tip_on = state.shortcut_tip("Mute audio", ShortcutAction::VideoMute);
            let mute_tip_off = state.shortcut_tip("Unmute audio", ShortcutAction::VideoMute);
            let Some(video) = state.video.as_mut() else {
                return;
            };
            let bar_rect = ui.max_rect();

            // Left cluster: play/pause, frame step, and time readout.
            let shown_time = video.scrub_preview.unwrap_or(video.current_time);
            let time_text = format!(
                "{} / {}",
                format_video_time(shown_time),
                format_video_time(video.duration)
            );
            let time_font = FontId::new(11.5, FontFamily::Proportional);
            let min_time_template = if video.duration >= 3600.0 {
                "0:00:00 / 0:00:00"
            } else {
                "00:00 / 00:00"
            };
            let time_w = ui
                .painter()
                .layout_no_wrap(
                    min_time_template.to_owned(),
                    time_font.clone(),
                    TEXT_SECONDARY,
                )
                .size()
                .x
                .max(
                    ui.painter()
                        .layout_no_wrap(time_text.clone(), time_font.clone(), TEXT_SECONDARY)
                        .size()
                        .x,
                )
                .ceil();

            let left_rect = ui
                .scope_builder(egui::UiBuilder::new().max_rect(bar_rect), |ui| {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let (play_icon, play_tip) = if video.playing {
                            let label = if play_key.is_empty() {
                                "Pause video (Space)".to_owned()
                            } else {
                                format!("Pause video (Space / {play_key})")
                            };
                            (Icon::Pause, label)
                        } else {
                            let label = if play_key.is_empty() {
                                "Play video (Space)".to_owned()
                            } else {
                                format!("Play video (Space / {play_key})")
                            };
                            (Icon::Play, label)
                        };
                        if icon_button(ui, play_icon, Vec2::splat(24.0), false, true, &play_tip)
                            .clicked()
                        {
                            actions.push(UiAction::VideoTogglePlay);
                        }
                        if icon_button(
                            ui,
                            Icon::StepBack,
                            Vec2::splat(22.0),
                            false,
                            true,
                            &prev_frame_tip,
                        )
                        .clicked()
                        {
                            actions.push(UiAction::VideoStepPrev);
                        }
                        if icon_button(
                            ui,
                            Icon::StepForward,
                            Vec2::splat(22.0),
                            false,
                            true,
                            &next_frame_tip,
                        )
                        .clicked()
                        {
                            actions.push(UiAction::VideoStepNext);
                        }
                        ui.add_space(4.0);
                        let (t_rect, _) =
                            ui.allocate_exact_size(Vec2::new(time_w, 20.0), Sense::hover());
                        if ui.is_rect_visible(t_rect) {
                            let galley =
                                ui.painter()
                                    .layout_no_wrap(time_text, time_font, TEXT_SECONDARY);
                            ui.painter().galley(
                                Pos2::new(t_rect.min.x, t_rect.center().y - galley.size().y * 0.5),
                                galley,
                                TEXT_SECONDARY,
                            );
                        }
                    })
                    .response
                    .rect
                })
                .inner;

            // Right cluster: loop toggle, mute toggle, and compact volume slider.
            let right_bounds = Rect::from_min_max(
                Pos2::new((left_rect.max.x + 8.0).min(bar_rect.max.x), bar_rect.min.y),
                bar_rect.max,
            );
            let right_rect = ui
                .scope_builder(egui::UiBuilder::new().max_rect(right_bounds), |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        if let Some(next_vol) =
                            build_volume_slider(ui, video.volume, video.muted, video.has_audio)
                        {
                            video.volume = next_vol;
                            if next_vol > 0.0 {
                                video.muted = false;
                            }
                            actions.push(UiAction::VideoSetVolume(next_vol));
                        }

                        let is_muted = video.muted || video.volume <= 0.001;
                        let (mute_icon, mute_tip) = if is_muted {
                            (Icon::VolumeMuted, mute_tip_off.as_str())
                        } else {
                            (Icon::Volume, mute_tip_on.as_str())
                        };
                        if icon_button(ui, mute_icon, Vec2::splat(24.0), is_muted, true, mute_tip)
                            .clicked()
                        {
                            actions.push(UiAction::VideoToggleMute);
                        }

                        let loop_tip = if video.looping {
                            "Loop video: On"
                        } else {
                            "Loop video: Off"
                        };
                        if icon_button(
                            ui,
                            Icon::Repeat,
                            Vec2::splat(24.0),
                            video.looping,
                            true,
                            loop_tip,
                        )
                        .clicked()
                        {
                            actions.push(UiAction::VideoToggleLoop);
                        }
                    })
                    .response
                    .rect
                })
                .inner;

            // Center timeline scrubber.
            let scrub_min_x = left_rect.max.x + 12.0;
            let scrub_max_x = right_rect.min.x - 12.0;
            if scrub_max_x - scrub_min_x >= 36.0 {
                let scrub_rect = Rect::from_min_max(
                    Pos2::new(scrub_min_x, bar_rect.min.y + 4.0),
                    Pos2::new(scrub_max_x, bar_rect.max.y - 4.0),
                );
                let has_duration = video.duration.is_finite() && video.duration > 0.0;
                let sense = if has_duration {
                    Sense::click_and_drag()
                } else {
                    Sense::hover()
                };
                let resp = ui.interact(scrub_rect, ui.scope_id().with("video_scrubber"), sense);

                if has_duration && !has_modal {
                    let pointer_frac = |pos: Pos2| -> f64 {
                        let w = scrub_rect.width().max(1.0);
                        f64::from(((pos.x - scrub_rect.min.x) / w).clamp(0.0, 1.0))
                    };
                    if resp.dragged_by(egui::PointerButton::Primary)
                        && let Some(pos) = resp.interact_pointer_pos()
                    {
                        let target = pointer_frac(pos) * video.duration;
                        video.scrub_preview = Some(target);
                        let now = Instant::now();
                        let should_seek = video
                            .last_scrub_seek_at
                            .is_none_or(|last| now.duration_since(last) >= SCRUB_SEEK_THROTTLE);
                        if should_seek {
                            video.last_scrub_seek_at = Some(now);
                            actions.push(UiAction::VideoSeek(target));
                        }
                    } else if resp.drag_stopped() {
                        let target = resp
                            .interact_pointer_pos()
                            .map(|pos| pointer_frac(pos) * video.duration)
                            .or(video.scrub_preview)
                            .unwrap_or(video.current_time);
                        video.scrub_preview = None;
                        video.last_scrub_seek_at = None;
                        actions.push(UiAction::VideoSeek(target));
                    } else if resp.clicked()
                        && let Some(pos) = resp.interact_pointer_pos()
                    {
                        let target = pointer_frac(pos) * video.duration;
                        video.scrub_preview = None;
                        video.last_scrub_seek_at = None;
                        actions.push(UiAction::VideoSeek(target));
                    }
                }

                if ui.is_rect_visible(scrub_rect) {
                    let painter = ui.painter();
                    let active = resp.hovered() || resp.dragged();
                    let track_h = if active { 5.0 } else { 4.0 };
                    let track_rect = Rect::from_center_size(
                        scrub_rect.center(),
                        Vec2::new(scrub_rect.width(), track_h),
                    );
                    painter.rect(
                        track_rect,
                        CornerRadius::same(3),
                        WELL_BG,
                        Stroke::new(1.0, BORDER_SUBTLE),
                        egui::StrokeKind::Inside,
                    );

                    let frac = if has_duration {
                        let shown = video.scrub_preview.unwrap_or(video.current_time);
                        (shown / video.duration).clamp(0.0, 1.0) as f32
                    } else {
                        0.0
                    };
                    if frac > 0.0 {
                        let fill_rect = Rect::from_min_max(
                            track_rect.min,
                            Pos2::new(
                                track_rect.min.x + track_rect.width() * frac,
                                track_rect.max.y,
                            ),
                        );
                        painter.rect_filled(fill_rect, CornerRadius::same(3), ACCENT);
                    }

                    if has_duration {
                        let knob_x = track_rect.min.x + track_rect.width() * frac;
                        let knob_center = Pos2::new(knob_x, track_rect.center().y);
                        let knob_r = if resp.dragged() {
                            6.0
                        } else if resp.hovered() {
                            5.0
                        } else {
                            3.5
                        };
                        let knob_color = if active { Color32::WHITE } else { ACCENT };
                        painter.circle_filled(knob_center, knob_r, knob_color);
                        if active {
                            painter.circle_stroke(
                                knob_center,
                                knob_r,
                                Stroke::new(1.0, BORDER_STRONG),
                            );
                        }
                    }
                }

                if has_duration && let Some(hover_pos) = resp.hover_pos() {
                    let w = scrub_rect.width().max(1.0);
                    let hover_t = f64::from(((hover_pos.x - scrub_rect.min.x) / w).clamp(0.0, 1.0))
                        * video.duration;
                    resp.on_hover_text(format!(
                        "Seek to {} (Shift+Left / Shift+Right ±5s)",
                        format_video_time(hover_t)
                    ));
                }
            }
        });
}

fn build_volume_slider(ui: &mut egui::Ui, value: f32, muted: bool, has_audio: bool) -> Option<f32> {
    let slider_w = 72.0;
    let slider_h = 22.0;
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(slider_w, slider_h), Sense::click_and_drag());

    let mut changed = None;
    if (resp.clicked() || resp.dragged_by(egui::PointerButton::Primary))
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let pad = 6.0;
        let track_w = (rect.width() - pad * 2.0).max(1.0);
        let frac = ((pos.x - (rect.min.x + pad)) / track_w).clamp(0.0, 1.0);
        changed = Some(frac);
    }

    let effective_muted = muted && changed.is_none_or(|v| v <= 0.0);
    let v = changed.unwrap_or(value).clamp(0.0, 1.0);

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let pad = 6.0;
        let track_rect = Rect::from_min_max(
            Pos2::new(rect.min.x + pad, rect.center().y - 2.0),
            Pos2::new(rect.max.x - pad, rect.center().y + 2.0),
        );
        painter.rect(
            track_rect,
            CornerRadius::same(2),
            WELL_BG,
            Stroke::new(1.0, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );

        let fill_color = if has_audio && !effective_muted {
            ACCENT
        } else {
            TEXT_MUTED
        };
        if v > 0.0 {
            let fill_rect = Rect::from_min_max(
                track_rect.min,
                Pos2::new(track_rect.min.x + track_rect.width() * v, track_rect.max.y),
            );
            painter.rect_filled(fill_rect, CornerRadius::same(2), fill_color);
        }

        let active = resp.hovered() || resp.dragged();
        let knob_x = track_rect.min.x + track_rect.width() * v;
        let knob_r = if active { 5.0 } else { 3.5 };
        let knob_color = if active { TEXT_PRIMARY } else { fill_color };
        painter.circle_filled(Pos2::new(knob_x, track_rect.center().y), knob_r, knob_color);
    }

    let pct = (v * 100.0).round() as u32;
    let tip = if !has_audio {
        format!("Volume: {pct}% (no audio track detected)")
    } else if effective_muted {
        format!("Volume: {pct}% (Muted — Up / Down)")
    } else {
        format!("Volume: {pct}% (Up / Down)")
    };
    resp.on_hover_text(tip);
    changed
}

#[cfg(test)]
mod tests {
    use super::format_video_time;

    #[test]
    fn video_time_formatting_handles_minutes_hours_and_invalid_values() {
        assert_eq!(format_video_time(0.0), "0:00");
        assert_eq!(format_video_time(-5.0), "0:00");
        assert_eq!(format_video_time(f64::NAN), "0:00");
        assert_eq!(format_video_time(f64::INFINITY), "0:00");
        assert_eq!(format_video_time(5.9), "0:05");
        assert_eq!(format_video_time(65.2), "1:05");
        assert_eq!(format_video_time(3723.0), "1:02:03");
    }
}
