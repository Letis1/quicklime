use std::time::{Duration, Instant};

use winit::event::{MouseScrollDelta, TouchPhase};

use crate::render::ViewportRect;

const MIN_PINCH_DISTANCE_PX: f32 = 12.0;
const MIN_PINCH_FACTOR: f32 = 0.25;
const MAX_PINCH_FACTOR: f32 = 4.0;
const TOUCH_DRAG_SLOP_LOGICAL: f32 = 8.0;
const TOUCH_SWIPE_THRESHOLD_LOGICAL: f32 = 48.0;
const TOUCH_SWIPE_AXIS_RATIO: f32 = 1.35;
const DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(350);
const DOUBLE_TAP_MAX_DIST_LOGICAL: f32 = 24.0;

pub(super) const HORIZONTAL_SCROLL_NAV_THRESHOLD: f32 = 0.85;
pub(super) const HORIZONTAL_SCROLL_AXIS_RATIO: f32 = 1.2;
pub(super) const HORIZONTAL_SCROLL_LINE_PAN_LOGICAL: f32 = 48.0;
pub(super) const HORIZONTAL_SCROLL_PIXEL_PER_LINE_LOGICAL: f32 = 40.0;
pub(super) const SWIPE_NAV_COOLDOWN: Duration = Duration::from_millis(300);
pub(super) const SWIPE_STREAM_GAP: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum GestureAction {
    None,
    PinchZoom {
        factor: f32,
        anchor: Option<[f32; 2]>,
        pan_delta: [f32; 2],
    },
    Pan([f32; 2]),
    Navigate(isize),
    DoubleTap,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ScrollAxis {
    Horizontal { dx_lines: f32, pan_px: [f32; 2] },
    Vertical { dy_lines: f32 },
    None,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct TouchContext {
    pub(super) viewport_rect: ViewportRect,
    pub(super) scale_factor: f32,
    pub(super) has_active_image: bool,
    pub(super) is_zoomed_in: bool,
    pub(super) allow_navigation: bool,
    pub(super) box_tool_active: bool,
    pub(super) box_tool_dragging: bool,
    pub(super) overlay_blocked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct TouchEventOutcome {
    pub(super) action: GestureAction,
    pub(super) consumed_for_egui: bool,
    pub(super) cancel_egui_pointer: bool,
}

#[derive(Debug, Clone, Copy)]
struct ActiveTouch {
    id: u64,
    start: [f32; 2],
    current: [f32; 2],
    started_in_viewport: bool,
    sent_to_egui: bool,
}

#[derive(Debug, Default)]
pub(super) struct GestureState {
    touches: Vec<ActiveTouch>,
    had_multi_touch: bool,
    single_drag_moved: bool,
    touch_swipe_triggered: bool,
    prev_pinch: Option<([f32; 2], f32)>,
    last_tap: Option<([f32; 2], Instant)>,
    hswipe_accum: f32,
    hswipe_last_event_at: Option<Instant>,
    hswipe_locked_dir: Option<i8>,
    swipe_cooldown_until: Option<Instant>,
}

impl GestureState {
    pub(super) fn reset_all(&mut self) {
        self.touches.clear();
        self.had_multi_touch = false;
        self.single_drag_moved = false;
        self.touch_swipe_triggered = false;
        self.prev_pinch = None;
        self.last_tap = None;
        self.reset_horizontal_scroll();
        self.swipe_cooldown_until = None;
    }

    pub(super) fn reset_horizontal_scroll(&mut self) {
        self.hswipe_accum = 0.0;
        self.hswipe_last_event_at = None;
        self.hswipe_locked_dir = None;
    }

    pub(super) fn on_pinch_gesture(
        &mut self,
        delta: f64,
        cursor_pos: Option<[f32; 2]>,
    ) -> GestureAction {
        if !delta.is_finite() || delta == 0.0 {
            return GestureAction::None;
        }
        let factor = (delta as f32)
            .exp()
            .clamp(MIN_PINCH_FACTOR, MAX_PINCH_FACTOR);
        if (factor - 1.0).abs() <= 1e-6 {
            return GestureAction::None;
        }
        GestureAction::PinchZoom {
            factor,
            anchor: cursor_pos,
            pan_delta: [0.0, 0.0],
        }
    }

    pub(super) fn on_touchpad_pinch_lines(
        &mut self,
        delta_lines: f32,
        cursor_pos: Option<[f32; 2]>,
        zoom_step_factor: f32,
    ) -> GestureAction {
        if !delta_lines.is_finite() || delta_lines == 0.0 {
            return GestureAction::None;
        }
        let factor = zoom_step_factor
            .powf(delta_lines.clamp(-8.0, 8.0))
            .clamp(MIN_PINCH_FACTOR, MAX_PINCH_FACTOR);
        if (factor - 1.0).abs() <= 1e-6 {
            return GestureAction::None;
        }
        GestureAction::PinchZoom {
            factor,
            anchor: cursor_pos,
            pan_delta: [0.0, 0.0],
        }
    }

    pub(super) fn on_pan_gesture(
        &mut self,
        delta_px: [f32; 2],
        phase: TouchPhase,
        scale_factor: f32,
        is_zoomed_in: bool,
        allow_navigation: bool,
        now: Instant,
    ) -> GestureAction {
        if !delta_px[0].is_finite() || !delta_px[1].is_finite() {
            return GestureAction::None;
        }
        if is_zoomed_in {
            self.reset_horizontal_scroll();
            if delta_px[0].abs() > f32::EPSILON || delta_px[1].abs() > f32::EPSILON {
                return GestureAction::Pan(delta_px);
            }
            return GestureAction::None;
        }
        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.hswipe_accum = 0.0;
            self.hswipe_locked_dir = None;
            return GestureAction::None;
        }
        if delta_px[0].abs() <= f32::EPSILON
            || (delta_px[1].abs() > f32::EPSILON
                && delta_px[0].abs() < delta_px[1].abs() * HORIZONTAL_SCROLL_AXIS_RATIO)
        {
            return GestureAction::None;
        }
        let scale = normalize_scale_factor(scale_factor);
        let dx_lines = delta_px[0] / (HORIZONTAL_SCROLL_PIXEL_PER_LINE_LOGICAL * scale);
        self.on_horizontal_scroll(dx_lines, delta_px, phase, false, allow_navigation, now)
    }

    pub(super) fn on_horizontal_scroll(
        &mut self,
        dx_lines: f32,
        pan_px: [f32; 2],
        phase: TouchPhase,
        is_zoomed_in: bool,
        allow_navigation: bool,
        now: Instant,
    ) -> GestureAction {
        if !dx_lines.is_finite() || !pan_px[0].is_finite() || !pan_px[1].is_finite() {
            return GestureAction::None;
        }

        if is_zoomed_in {
            self.reset_horizontal_scroll();
            if pan_px[0].abs() > f32::EPSILON || pan_px[1].abs() > f32::EPSILON {
                return GestureAction::Pan(pan_px);
            }
            return GestureAction::None;
        }

        if !allow_navigation {
            self.reset_horizontal_scroll();
            return GestureAction::None;
        }

        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.hswipe_accum = 0.0;
            self.hswipe_locked_dir = None;
            return GestureAction::None;
        }

        let stream_expired = self
            .hswipe_last_event_at
            .is_some_and(|prev| now.saturating_duration_since(prev) > SWIPE_STREAM_GAP);
        if matches!(phase, TouchPhase::Started) || stream_expired {
            self.hswipe_accum = 0.0;
            self.hswipe_locked_dir = None;
        }
        self.hswipe_last_event_at = Some(now);

        if dx_lines.abs() <= f32::EPSILON {
            return GestureAction::None;
        }

        // Negative horizontal delta moves content left (next image); positive moves right (previous).
        let dir: i8 = if dx_lines < 0.0 { 1 } else { -1 };

        if self.hswipe_locked_dir == Some(dir) {
            return GestureAction::None;
        }
        if self.hswipe_locked_dir.is_some_and(|locked| locked != dir) {
            self.hswipe_locked_dir = None;
            self.hswipe_accum = 0.0;
        }

        if (self.hswipe_accum > 0.0 && dx_lines < 0.0)
            || (self.hswipe_accum < 0.0 && dx_lines > 0.0)
        {
            self.hswipe_accum = 0.0;
        }

        if self.swipe_cooldown_until.is_some_and(|until| now < until) {
            return GestureAction::None;
        }

        self.hswipe_accum += dx_lines;
        if self.hswipe_accum.abs() >= HORIZONTAL_SCROLL_NAV_THRESHOLD {
            let step = if self.hswipe_accum < 0.0 { 1 } else { -1 };
            self.hswipe_accum = 0.0;
            self.hswipe_locked_dir = Some(dir);
            self.swipe_cooldown_until = Some(now + SWIPE_NAV_COOLDOWN);
            return GestureAction::Navigate(step);
        }

        GestureAction::None
    }

    pub(super) fn on_touch(
        &mut self,
        id: u64,
        phase: TouchPhase,
        pos: [f32; 2],
        ctx: TouchContext,
        now: Instant,
    ) -> TouchEventOutcome {
        if !pos[0].is_finite() || !pos[1].is_finite() {
            return TouchEventOutcome {
                action: GestureAction::None,
                consumed_for_egui: false,
                cancel_egui_pointer: false,
            };
        }
        let scale = normalize_scale_factor(ctx.scale_factor);
        let in_viewport = point_in_viewport(pos, ctx.viewport_rect);

        match phase {
            TouchPhase::Started => {
                self.touches.retain(|t| t.id != id);
                if self.touches.is_empty() {
                    self.had_multi_touch = false;
                    self.single_drag_moved = false;
                    self.touch_swipe_triggered = false;
                    self.prev_pinch = None;

                    let eligible_viewport =
                        in_viewport && !ctx.overlay_blocked && ctx.has_active_image;
                    let sent_to_egui = !eligible_viewport || ctx.box_tool_active;
                    self.touches.push(ActiveTouch {
                        id,
                        start: pos,
                        current: pos,
                        started_in_viewport: eligible_viewport,
                        sent_to_egui,
                    });
                    TouchEventOutcome {
                        action: GestureAction::None,
                        consumed_for_egui: !sent_to_egui,
                        cancel_egui_pointer: false,
                    }
                } else {
                    let can_pinch = !ctx.overlay_blocked
                        && ctx.has_active_image
                        && !ctx.box_tool_dragging
                        && in_viewport
                        && self.touches[0].started_in_viewport;

                    if can_pinch {
                        let cancel_egui_pointer = self.touches.iter().any(|t| t.sent_to_egui);
                        for t in &mut self.touches {
                            t.sent_to_egui = false;
                        }
                        self.had_multi_touch = true;
                        self.last_tap = None;
                        self.touches.push(ActiveTouch {
                            id,
                            start: pos,
                            current: pos,
                            started_in_viewport: true,
                            sent_to_egui: false,
                        });
                        self.prev_pinch =
                            compute_pinch(self.touches[0].current, self.touches[1].current);
                        TouchEventOutcome {
                            action: GestureAction::None,
                            consumed_for_egui: true,
                            cancel_egui_pointer,
                        }
                    } else {
                        self.touches.push(ActiveTouch {
                            id,
                            start: pos,
                            current: pos,
                            started_in_viewport: false,
                            sent_to_egui: true,
                        });
                        TouchEventOutcome {
                            action: GestureAction::None,
                            consumed_for_egui: false,
                            cancel_egui_pointer: false,
                        }
                    }
                }
            }
            TouchPhase::Moved => {
                let Some(idx) = self.touches.iter().position(|t| t.id == id) else {
                    return TouchEventOutcome {
                        action: GestureAction::None,
                        consumed_for_egui: false,
                        cancel_egui_pointer: false,
                    };
                };
                let prev_pos = self.touches[idx].current;
                self.touches[idx].current = pos;

                if self.touches[idx].sent_to_egui {
                    return TouchEventOutcome {
                        action: GestureAction::None,
                        consumed_for_egui: false,
                        cancel_egui_pointer: false,
                    };
                }

                if self.touches.len() >= 2 {
                    let new_pinch = compute_pinch(self.touches[0].current, self.touches[1].current);
                    if let (Some((prev_mid, prev_dist)), Some((new_mid, new_dist))) =
                        (self.prev_pinch, new_pinch)
                    {
                        self.prev_pinch = Some((new_mid, new_dist));
                        let factor =
                            (new_dist / prev_dist).clamp(MIN_PINCH_FACTOR, MAX_PINCH_FACTOR);
                        let pan_delta = [new_mid[0] - prev_mid[0], new_mid[1] - prev_mid[1]];
                        return TouchEventOutcome {
                            action: GestureAction::PinchZoom {
                                factor,
                                anchor: Some(prev_mid),
                                pan_delta,
                            },
                            consumed_for_egui: true,
                            cancel_egui_pointer: false,
                        };
                    }
                    if new_pinch.is_some() {
                        self.prev_pinch = new_pinch;
                    }
                    return TouchEventOutcome {
                        action: GestureAction::None,
                        consumed_for_egui: true,
                        cancel_egui_pointer: false,
                    };
                }

                let start = self.touches[0].start;
                let total_dx = pos[0] - start[0];
                let total_dy = pos[1] - start[1];
                let slop_px = TOUCH_DRAG_SLOP_LOGICAL * scale;
                if !self.single_drag_moved && total_dx.hypot(total_dy) >= slop_px {
                    self.single_drag_moved = true;
                }

                let action = if ctx.is_zoomed_in {
                    if self.single_drag_moved || self.had_multi_touch {
                        let dx = pos[0] - prev_pos[0];
                        let dy = pos[1] - prev_pos[1];
                        if dx.abs() > f32::EPSILON || dy.abs() > f32::EPSILON {
                            GestureAction::Pan([dx, dy])
                        } else {
                            GestureAction::None
                        }
                    } else {
                        GestureAction::None
                    }
                } else if ctx.allow_navigation
                    && !self.had_multi_touch
                    && !self.touch_swipe_triggered
                {
                    let threshold_px = TOUCH_SWIPE_THRESHOLD_LOGICAL * scale;
                    if total_dx.abs() >= threshold_px
                        && total_dx.abs() > total_dy.abs() * TOUCH_SWIPE_AXIS_RATIO
                        && self.swipe_cooldown_until.is_none_or(|until| now >= until)
                    {
                        self.touch_swipe_triggered = true;
                        self.swipe_cooldown_until = Some(now + SWIPE_NAV_COOLDOWN);
                        let step = if total_dx < 0.0 { 1 } else { -1 };
                        GestureAction::Navigate(step)
                    } else {
                        GestureAction::None
                    }
                } else {
                    GestureAction::None
                };

                TouchEventOutcome {
                    action,
                    consumed_for_egui: true,
                    cancel_egui_pointer: false,
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                let Some(idx) = self.touches.iter().position(|t| t.id == id) else {
                    return TouchEventOutcome {
                        action: GestureAction::None,
                        consumed_for_egui: false,
                        cancel_egui_pointer: false,
                    };
                };
                let removed = self.touches.remove(idx);

                if removed.sent_to_egui {
                    if self.touches.is_empty() {
                        self.reset_touch_session();
                    }
                    return TouchEventOutcome {
                        action: GestureAction::None,
                        consumed_for_egui: false,
                        cancel_egui_pointer: false,
                    };
                }

                if self.touches.len() >= 2 {
                    self.prev_pinch =
                        compute_pinch(self.touches[0].current, self.touches[1].current);
                    return TouchEventOutcome {
                        action: GestureAction::None,
                        consumed_for_egui: true,
                        cancel_egui_pointer: false,
                    };
                }

                if self.touches.len() == 1 {
                    self.prev_pinch = None;
                    let remaining = &mut self.touches[0];
                    remaining.start = remaining.current;
                    return TouchEventOutcome {
                        action: GestureAction::None,
                        consumed_for_egui: true,
                        cancel_egui_pointer: false,
                    };
                }

                let action = if matches!(phase, TouchPhase::Ended)
                    && !self.had_multi_touch
                    && !self.single_drag_moved
                    && !self.touch_swipe_triggered
                    && !ctx.box_tool_active
                    && !ctx.overlay_blocked
                    && ctx.has_active_image
                {
                    let max_dist = DOUBLE_TAP_MAX_DIST_LOGICAL * scale;
                    if let Some((prev_pos, prev_at)) = self.last_tap
                        && now.saturating_duration_since(prev_at) <= DOUBLE_TAP_WINDOW
                        && (pos[0] - prev_pos[0]).hypot(pos[1] - prev_pos[1]) <= max_dist
                    {
                        self.last_tap = None;
                        GestureAction::DoubleTap
                    } else {
                        self.last_tap = Some((pos, now));
                        GestureAction::None
                    }
                } else {
                    self.last_tap = None;
                    GestureAction::None
                };

                self.reset_touch_session();
                TouchEventOutcome {
                    action,
                    consumed_for_egui: true,
                    cancel_egui_pointer: false,
                }
            }
        }
    }

    fn reset_touch_session(&mut self) {
        self.had_multi_touch = false;
        self.single_drag_moved = false;
        self.touch_swipe_triggered = false;
        self.prev_pinch = None;
    }
}

pub(super) fn classify_mouse_wheel(delta: MouseScrollDelta, scale_factor: f32) -> ScrollAxis {
    let scale = normalize_scale_factor(scale_factor);
    let (dx_lines, dy_lines, pan_px) = match delta {
        MouseScrollDelta::LineDelta(x, y) => {
            if !x.is_finite() || !y.is_finite() {
                return ScrollAxis::None;
            }
            (
                x,
                y,
                [
                    x * HORIZONTAL_SCROLL_LINE_PAN_LOGICAL * scale,
                    y * HORIZONTAL_SCROLL_LINE_PAN_LOGICAL * scale,
                ],
            )
        }
        MouseScrollDelta::PixelDelta(pos) => {
            let x = pos.x as f32;
            let y = pos.y as f32;
            if !x.is_finite() || !y.is_finite() {
                return ScrollAxis::None;
            }
            let px_per_line = HORIZONTAL_SCROLL_PIXEL_PER_LINE_LOGICAL * scale;
            (x / px_per_line, y / px_per_line, [x, y])
        }
    };

    if dx_lines.abs() > f32::EPSILON
        && (dy_lines.abs() <= f32::EPSILON
            || dx_lines.abs() >= dy_lines.abs() * HORIZONTAL_SCROLL_AXIS_RATIO)
    {
        ScrollAxis::Horizontal { dx_lines, pan_px }
    } else if dy_lines.abs() > f32::EPSILON {
        ScrollAxis::Vertical { dy_lines }
    } else {
        ScrollAxis::None
    }
}

pub(super) fn is_image_zoomed_in(
    image_size: [u32; 2],
    viewport_size: [u32; 2],
    effective_zoom: f32,
    padding_phys: f32,
) -> bool {
    if image_size[0] == 0
        || image_size[1] == 0
        || viewport_size[0] == 0
        || viewport_size[1] == 0
        || !effective_zoom.is_finite()
        || effective_zoom <= 0.0
    {
        return false;
    }
    let pad = padding_phys.max(0.0) * 2.0;
    let scaled_w = image_size[0] as f32 * effective_zoom + pad;
    let scaled_h = image_size[1] as f32 * effective_zoom + pad;
    scaled_w > viewport_size[0] as f32 + 1.0 || scaled_h > viewport_size[1] as f32 + 1.0
}

fn normalize_scale_factor(scale_factor: f32) -> f32 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    }
}

fn point_in_viewport(pos: [f32; 2], vp: ViewportRect) -> bool {
    if !vp.is_valid() {
        return false;
    }
    pos[0] >= vp.x as f32
        && pos[0] < (vp.x + vp.width) as f32
        && pos[1] >= vp.y as f32
        && pos[1] < (vp.y + vp.height) as f32
}

fn compute_pinch(p0: [f32; 2], p1: [f32; 2]) -> Option<([f32; 2], f32)> {
    let dist = (p1[0] - p0[0]).hypot(p1[1] - p0[1]);
    if !dist.is_finite() || dist < MIN_PINCH_DISTANCE_PX {
        return None;
    }
    let mid = [(p0[0] + p1[0]) * 0.5, (p0[1] + p1[1]) * 0.5];
    Some((mid, dist))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use winit::dpi::PhysicalPosition;
    use winit::event::{MouseScrollDelta, TouchPhase};

    use super::{
        GestureAction, GestureState, SWIPE_NAV_COOLDOWN, SWIPE_STREAM_GAP, ScrollAxis,
        TouchContext, classify_mouse_wheel, is_image_zoomed_in,
    };
    use crate::render::{ViewportRect, zoom_around_cursor};

    fn default_touch_ctx() -> TouchContext {
        TouchContext {
            viewport_rect: ViewportRect {
                x: 0,
                y: 40,
                width: 1000,
                height: 700,
            },
            scale_factor: 1.0,
            has_active_image: true,
            is_zoomed_in: false,
            allow_navigation: true,
            box_tool_active: false,
            box_tool_dragging: false,
            overlay_blocked: false,
        }
    }

    #[test]
    fn trackpad_pinch_and_windows_touchpad_pinch_anchor_at_cursor() {
        let mut gs = GestureState::default();
        let cursor = Some([420.0, 310.0]);

        assert_eq!(gs.on_pinch_gesture(f64::NAN, cursor), GestureAction::None);
        assert_eq!(gs.on_pinch_gesture(0.0, cursor), GestureAction::None);

        match gs.on_pinch_gesture(0.25, cursor) {
            GestureAction::PinchZoom {
                factor,
                anchor,
                pan_delta,
            } => {
                assert!((factor - 0.25_f32.exp()).abs() < 1e-5);
                assert_eq!(anchor, cursor);
                assert_eq!(pan_delta, [0.0, 0.0]);
            }
            other => panic!("expected PinchZoom, got {other:?}"),
        }

        match gs.on_touchpad_pinch_lines(-0.5, cursor, 1.18) {
            GestureAction::PinchZoom {
                factor,
                anchor,
                pan_delta,
            } => {
                assert!((factor - 1.18_f32.powf(-0.5)).abs() < 1e-5);
                assert_eq!(anchor, cursor);
                assert_eq!(pan_delta, [0.0, 0.0]);
            }
            other => panic!("expected PinchZoom, got {other:?}"),
        }
    }

    #[test]
    fn multitouch_pinch_computes_ratio_focal_point_and_keeps_fingers_pinned() {
        let mut gs = GestureState::default();
        let ctx = default_touch_ctx();
        let t0 = Instant::now();

        let o1 = gs.on_touch(1, TouchPhase::Started, [300.0, 340.0], ctx, t0);
        assert!(o1.consumed_for_egui);
        assert_eq!(o1.action, GestureAction::None);

        let o2 = gs.on_touch(2, TouchPhase::Started, [500.0, 340.0], ctx, t0);
        assert!(o2.consumed_for_egui);
        assert_eq!(o2.action, GestureAction::None);

        // Spread fingers from distance 200 -> 400 (2x) while shifting midpoint (+30, -20).
        // Finger 1 moves (300,340) -> (230,320); Finger 2 moves (500,340) -> (630,320).
        // First move finger 1, then finger 2.
        let m1 = gs.on_touch(1, TouchPhase::Moved, [230.0, 320.0], ctx, t0);
        let m2 = gs.on_touch(2, TouchPhase::Moved, [630.0, 320.0], ctx, t0);

        let vp = [ctx.viewport_rect.width, ctx.viewport_rect.height];
        let mut zoom = 1.0f32;
        let mut pan = [0.0f32, 0.0];
        for action in [m1.action, m2.action] {
            if let GestureAction::PinchZoom {
                factor,
                anchor: Some([ax, ay]),
                pan_delta,
            } = action
            {
                let new_zoom = zoom * factor;
                let local = [
                    ax - ctx.viewport_rect.x as f32,
                    ay - ctx.viewport_rect.y as f32,
                ];
                pan = zoom_around_cursor(zoom, new_zoom, pan, local, vp);
                pan[0] += pan_delta[0];
                pan[1] += pan_delta[1];
                zoom = new_zoom;
            } else {
                panic!("expected PinchZoom on multi-touch move, got {action:?}");
            }
        }

        assert!((zoom - 2.0).abs() < 1e-4, "expected 2x zoom, got {zoom}");

        // Original midpoint was (400, 340) in window -> (400, 300) in viewport (offset -100, -50 from center (500,350)).
        // Image pixel at original midpoint must land at new midpoint (430, 320) -> viewport (430, 280).
        let img_pt = [400.0 - 500.0, 300.0 - 350.0];
        let projected_x = 500.0 + pan[0] + img_pt[0] * zoom;
        let projected_y = 350.0 + pan[1] + img_pt[1] * zoom;
        assert!(
            (projected_x - 430.0).abs() < 1e-3,
            "projected_x={projected_x}"
        );
        assert!(
            (projected_y - 280.0).abs() < 1e-3,
            "projected_y={projected_y}"
        );

        // Lifting one finger after a pinch must NOT trigger a swipe when the remaining finger shifts.
        let end2 = gs.on_touch(2, TouchPhase::Ended, [630.0, 320.0], ctx, t0);
        assert_eq!(end2.action, GestureAction::None);
        let drift = gs.on_touch(1, TouchPhase::Moved, [100.0, 320.0], ctx, t0);
        assert_eq!(drift.action, GestureAction::None);
    }

    #[test]
    fn horizontal_scroll_swipe_enforces_threshold_direction_cooldown_and_momentum() {
        let mut gs = GestureState::default();
        let t0 = Instant::now();

        // Micro-jitter below threshold does not navigate.
        assert_eq!(
            gs.on_horizontal_scroll(-0.3, [-14.0, 0.0], TouchPhase::Moved, false, true, t0),
            GestureAction::None
        );
        assert_eq!(
            gs.on_horizontal_scroll(-0.3, [-14.0, 0.0], TouchPhase::Moved, false, true, t0),
            GestureAction::None
        );

        // Crossing threshold triggers exactly one Next (+1) navigation.
        assert_eq!(
            gs.on_horizontal_scroll(
                -0.35,
                [-16.0, 0.0],
                TouchPhase::Moved,
                false,
                true,
                t0 + Duration::from_millis(16),
            ),
            GestureAction::Navigate(1)
        );

        // Trailing momentum events in the same direction during and after cooldown (no gap) are suppressed.
        for step in 1..=10 {
            let ts = t0 + Duration::from_millis(16 + step * 50);
            assert_eq!(
                gs.on_horizontal_scroll(-0.6, [-28.0, 0.0], TouchPhase::Moved, false, true, ts),
                GestureAction::None
            );
        }

        // After a stream gap (> SWIPE_STREAM_GAP) and past cooldown, a new swipe right triggers Prev (-1).
        let t_next = t0 + Duration::from_millis(600) + SWIPE_STREAM_GAP + Duration::from_millis(20);
        assert_eq!(
            gs.on_horizontal_scroll(1.0, [48.0, 0.0], TouchPhase::Moved, false, true, t_next),
            GestureAction::Navigate(-1)
        );

        // Immediate opposite-direction bounce during cooldown is ignored.
        assert_eq!(
            gs.on_horizontal_scroll(
                -1.2,
                [-56.0, 0.0],
                TouchPhase::Moved,
                false,
                true,
                t_next + Duration::from_millis(50),
            ),
            GestureAction::None
        );

        // After full cooldown, opposite-direction swipe triggers immediately.
        assert_eq!(
            gs.on_horizontal_scroll(
                -1.0,
                [-48.0, 0.0],
                TouchPhase::Moved,
                false,
                true,
                t_next + SWIPE_NAV_COOLDOWN + Duration::from_millis(10),
            ),
            GestureAction::Navigate(1)
        );
    }

    #[test]
    fn zoomed_in_pans_while_fit_mode_swipes_for_touch_and_trackpad() {
        assert!(!is_image_zoomed_in([1000, 700], [1000, 700], 1.0, 0.0));
        assert!(is_image_zoomed_in([1000, 700], [1000, 700], 1.5, 0.0));
        assert!(!is_image_zoomed_in([2000, 1400], [1000, 700], 0.5, 0.0));

        let mut gs = GestureState::default();
        let t0 = Instant::now();

        // Zoomed-in trackpad horizontal scroll pans smoothly instead of navigating.
        assert_eq!(
            gs.on_horizontal_scroll(-1.2, [-57.6, 0.0], TouchPhase::Moved, true, true, t0),
            GestureAction::Pan([-57.6, 0.0])
        );

        // Zoomed-in single-finger touch drags pan instead of navigating.
        let mut zoomed_ctx = default_touch_ctx();
        zoomed_ctx.is_zoomed_in = true;
        gs.on_touch(1, TouchPhase::Started, [400.0, 300.0], zoomed_ctx, t0);
        let pan = gs.on_touch(1, TouchPhase::Moved, [320.0, 290.0], zoomed_ctx, t0);
        assert_eq!(pan.action, GestureAction::Pan([-80.0, -10.0]));
        gs.on_touch(1, TouchPhase::Ended, [320.0, 290.0], zoomed_ctx, t0);

        // Fit-mode single-finger horizontal swipe navigates once and ignores extra travel before lift.
        let fit_ctx = default_touch_ctx();
        let t1 = t0 + SWIPE_NAV_COOLDOWN + Duration::from_millis(50);
        gs.on_touch(2, TouchPhase::Started, [400.0, 300.0], fit_ctx, t1);
        let swipe = gs.on_touch(2, TouchPhase::Moved, [330.0, 305.0], fit_ctx, t1);
        assert_eq!(swipe.action, GestureAction::Navigate(1));
        let extra = gs.on_touch(2, TouchPhase::Moved, [220.0, 305.0], fit_ctx, t1);
        assert_eq!(extra.action, GestureAction::None);
        gs.on_touch(2, TouchPhase::Ended, [220.0, 305.0], fit_ctx, t1);
    }

    #[test]
    fn gestures_do_not_interfere_with_egui_panels_or_crop_censor_dragging() {
        let mut gs = GestureState::default();
        let t0 = Instant::now();

        // Touch starting in top bar (outside viewport y >= 40) goes straight to egui.
        let ctx = default_touch_ctx();
        let top_bar = gs.on_touch(1, TouchPhase::Started, [200.0, 18.0], ctx, t0);
        assert!(!top_bar.consumed_for_egui);
        let top_bar_end = gs.on_touch(1, TouchPhase::Ended, [200.0, 18.0], ctx, t0);
        assert!(!top_bar_end.consumed_for_egui);

        // Crop/Censor mode: single-finger touch passes through to egui for box drawing.
        let mut crop_ctx = default_touch_ctx();
        crop_ctx.box_tool_active = true;
        crop_ctx.allow_navigation = false;
        let f1 = gs.on_touch(10, TouchPhase::Started, [300.0, 300.0], crop_ctx, t0);
        assert!(!f1.consumed_for_egui);

        // Second finger while NOT mid-drag cancels egui pointer and enters pinch zoom.
        let f2 = gs.on_touch(11, TouchPhase::Started, [450.0, 300.0], crop_ctx, t0);
        assert!(f2.consumed_for_egui);
        assert!(f2.cancel_egui_pointer);
        gs.on_touch(10, TouchPhase::Ended, [300.0, 300.0], crop_ctx, t0);
        gs.on_touch(11, TouchPhase::Ended, [450.0, 300.0], crop_ctx, t0);

        // Second finger while actively dragging a crop/censor handle does NOT hijack the drag.
        crop_ctx.box_tool_dragging = true;
        gs.on_touch(20, TouchPhase::Started, [300.0, 300.0], crop_ctx, t0);
        let blocked = gs.on_touch(21, TouchPhase::Started, [450.0, 300.0], crop_ctx, t0);
        assert!(!blocked.consumed_for_egui);
        assert!(!blocked.cancel_egui_pointer);
    }

    #[test]
    fn mouse_wheel_axis_classification_distinguishes_horizontal_and_vertical() {
        assert!(matches!(
            classify_mouse_wheel(MouseScrollDelta::LineDelta(-1.0, 0.0), 1.0),
            ScrollAxis::Horizontal { dx_lines, .. } if (dx_lines - (-1.0)).abs() < 1e-5
        ));
        assert!(matches!(
            classify_mouse_wheel(MouseScrollDelta::LineDelta(0.0, 1.0), 1.0),
            ScrollAxis::Vertical { dy_lines } if (dy_lines - 1.0).abs() < 1e-5
        ));
        assert!(matches!(
            classify_mouse_wheel(
                MouseScrollDelta::PixelDelta(PhysicalPosition::new(-80.0, 10.0)),
                2.0,
            ),
            ScrollAxis::Horizontal { dx_lines, pan_px }
                if (dx_lines - (-1.0)).abs() < 1e-5 && (pan_px[0] - (-80.0)).abs() < 1e-5
        ));
    }
}
