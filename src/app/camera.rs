use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use winit::keyboard::ModifiersState;

use crate::ops::ColorAdjustments;
use crate::render::{
    CROP_VIEWPORT_PADDING_LOGICAL, MAX_ZOOM, MIN_ZOOM, ViewportRect, ViewportTransform, ZoomMode,
    clamp_pan_padded, compute_effective_zoom_padded, zoom_around_cursor,
};

use super::QuicklimeApp;
use super::gesture::{GestureAction, GestureState, is_image_zoomed_in};

pub(super) struct CameraState {
    pub(super) base_zoom_mode: ZoomMode,
    pub(super) zoom_mode: ZoomMode,
    pub(super) smooth_scaling: bool,
    pub(super) pan_offset: [f32; 2],
    pub(super) transform: ViewportTransform,
    pub(super) last_viewport_rect: ViewportRect,
    pub(super) last_cursor_pos: Option<[f32; 2]>,
    pub(super) wheel_nav_accum: f32,
    pub(super) modifiers: ModifiersState,
    pub(super) ctrl_key_pressed: Arc<AtomicBool>,
    pub(super) gestures: GestureState,
}

impl CameraState {
    pub(super) fn new(zoom_mode: ZoomMode, smooth_scaling: bool) -> Self {
        Self {
            base_zoom_mode: zoom_mode,
            zoom_mode,
            smooth_scaling,
            pan_offset: [0.0, 0.0],
            transform: ViewportTransform::default(),
            last_viewport_rect: ViewportRect::default(),
            last_cursor_pos: None,
            wheel_nav_accum: 0.0,
            modifiers: ModifiersState::empty(),
            ctrl_key_pressed: Arc::new(AtomicBool::new(false)),
            gestures: GestureState::default(),
        }
    }
}

impl QuicklimeApp {
    pub(super) fn active_viewport_padding_phys(&self) -> f32 {
        if self.ui_state.crop.is_none() && self.ui_state.censor.is_none() {
            return 0.0;
        }
        let scale = self
            .window
            .as_ref()
            .map_or(1.0, |w| w.scale_factor() as f32);
        (CROP_VIEWPORT_PADDING_LOGICAL * scale).round()
    }

    pub(super) fn sync_camera_transform(&mut self) {
        self.ui_state.smooth_scaling = self.camera.smooth_scaling;
        let monochrome = self.edit.active_anim_monochrome();
        let color_adjust = self
            .ui_state
            .color_adjust
            .as_ref()
            .filter(|c| !c.compare_original)
            .map_or(ColorAdjustments::IDENTITY, |c| c.params.clamped());
        let spatial_filter = self
            .ui_state
            .filter_panel
            .as_ref()
            .filter(|f| !f.compare_original)
            .and_then(|f| f.active)
            .map(|f| f.clamped())
            .filter(|f| !f.is_identity());
        let Some(img) = &self.media.active_image else {
            self.camera.transform = ViewportTransform {
                zoom: 1.0,
                pan_offset: [0.0, 0.0],
                smooth: self.camera.smooth_scaling,
                monochrome,
                color_adjust,
                spatial_filter,
            };
            self.ui_state.zoom_mode = self.camera.zoom_mode;
            self.ui_state.zoom_percent = 100.0;
            return;
        };

        let (iw, ih) = self
            .media
            .active_displayed_frame
            .as_ref()
            .map(|f| (f.width, f.height))
            .or_else(|| {
                img.frames
                    .get(self.media.anim.frame_index)
                    .or_else(|| img.frames.first())
                    .map(|f| (f.width, f.height))
            })
            .unwrap_or_else(|| img.dimensions());
        let vp = [
            self.camera.last_viewport_rect.width,
            self.camera.last_viewport_rect.height,
        ];
        let padding_phys = self.active_viewport_padding_phys();
        let zoom = compute_effective_zoom_padded(self.camera.zoom_mode, [iw, ih], vp, padding_phys);
        self.camera.pan_offset =
            clamp_pan_padded(self.camera.pan_offset, [iw, ih], vp, zoom, padding_phys);
        self.camera.transform = ViewportTransform {
            zoom,
            pan_offset: self.camera.pan_offset,
            smooth: self.camera.smooth_scaling,
            monochrome,
            color_adjust,
            spatial_filter,
        };
        self.ui_state.zoom_mode = self.camera.zoom_mode;
        self.ui_state.zoom_percent = zoom * 100.0;
    }

    pub(super) fn set_zoom_mode(&mut self, mode: ZoomMode) {
        if !matches!(mode, ZoomMode::Manual(_)) {
            self.camera.base_zoom_mode = mode;
        }
        self.camera.zoom_mode = mode;
        if matches!(mode, ZoomMode::ShrinkToFit | ZoomMode::FitToWindow) {
            self.camera.pan_offset = [0.0, 0.0];
        }
        self.sync_camera_transform();
        self.sync_settings_from_runtime();
        self.request_redraw();
    }

    pub(super) fn toggle_smooth(&mut self) {
        self.camera.smooth_scaling = !self.camera.smooth_scaling;
        self.sync_camera_transform();
        self.sync_settings_from_runtime();
        self.ui_state.show_toast(
            if self.camera.smooth_scaling {
                "Smooth scaling enabled"
            } else {
                "Crisp pixel scaling (nearest)"
            },
            Duration::from_secs(2),
        );
        self.request_redraw();
    }

    pub(super) fn zoom_by(&mut self, factor: f32, cursor_in_window: Option<[f32; 2]>) {
        self.pinch_zoom_by(factor, cursor_in_window, [0.0, 0.0]);
    }

    pub(super) fn pinch_zoom_by(
        &mut self,
        factor: f32,
        anchor_in_window: Option<[f32; 2]>,
        pan_delta: [f32; 2],
    ) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let Some((iw, ih)) = self.active_image_dimensions() else {
            return;
        };
        let vp = [
            self.camera.last_viewport_rect.width,
            self.camera.last_viewport_rect.height,
        ];
        let padding_phys = self.active_viewport_padding_phys();
        let old_zoom =
            compute_effective_zoom_padded(self.camera.zoom_mode, [iw, ih], vp, padding_phys);
        let new_zoom = (old_zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);

        if let Some([wx, wy]) = anchor_in_window {
            let local = [
                wx - self.camera.last_viewport_rect.x as f32,
                wy - self.camera.last_viewport_rect.y as f32,
            ];
            self.camera.pan_offset =
                zoom_around_cursor(old_zoom, new_zoom, self.camera.pan_offset, local, vp);
        }
        if pan_delta[0].is_finite() && pan_delta[1].is_finite() {
            self.camera.pan_offset[0] += pan_delta[0];
            self.camera.pan_offset[1] += pan_delta[1];
        }

        self.camera.zoom_mode = ZoomMode::Manual(new_zoom);
        self.sync_camera_transform();
        self.request_redraw();
    }

    pub(super) fn pan_by(&mut self, delta_phys: [f32; 2]) {
        if self.media.active_image.is_none()
            || !delta_phys[0].is_finite()
            || !delta_phys[1].is_finite()
        {
            return;
        }
        self.camera.pan_offset[0] += delta_phys[0];
        self.camera.pan_offset[1] += delta_phys[1];
        self.sync_camera_transform();
        self.request_redraw();
    }

    pub(super) fn active_image_dimensions(&self) -> Option<(u32, u32)> {
        let img = self.media.active_image.as_ref()?;
        Some(
            self.media
                .active_displayed_frame
                .as_ref()
                .map(|f| (f.width, f.height))
                .or_else(|| {
                    img.frames
                        .get(self.media.anim.frame_index)
                        .or_else(|| img.frames.first())
                        .map(|f| (f.width, f.height))
                })
                .unwrap_or_else(|| img.dimensions()),
        )
    }

    pub(super) fn is_active_image_zoomed_in(&self) -> bool {
        let Some((iw, ih)) = self.active_image_dimensions() else {
            return false;
        };
        let vp = [
            self.camera.last_viewport_rect.width,
            self.camera.last_viewport_rect.height,
        ];
        let padding_phys = self.active_viewport_padding_phys();
        let zoom = compute_effective_zoom_padded(self.camera.zoom_mode, [iw, ih], vp, padding_phys);
        is_image_zoomed_in([iw, ih], vp, zoom, padding_phys)
    }

    pub(super) fn apply_gesture_action(&mut self, action: GestureAction) {
        match action {
            GestureAction::None => {}
            GestureAction::PinchZoom {
                factor,
                anchor,
                pan_delta,
            } => self.pinch_zoom_by(factor, anchor, pan_delta),
            GestureAction::Pan(delta) => self.pan_by(delta),
            GestureAction::Navigate(step) => self.step_entry(step),
            GestureAction::DoubleTap => self.toggle_fullscreen(),
        }
    }
}

pub(super) fn accumulate_wheel_steps(accum: &mut f32, delta: f32) -> isize {
    if !delta.is_finite() || delta == 0.0 {
        return 0;
    }
    if (*accum > 0.0 && delta < 0.0) || (*accum < 0.0 && delta > 0.0) {
        *accum = 0.0;
    }
    *accum += delta;
    let steps = *accum as isize;
    *accum -= steps as f32;
    steps
}

pub(super) fn should_route_wheel_to_viewport(
    cursor_pos: Option<[f32; 2]>,
    viewport_rect: ViewportRect,
    has_modal: bool,
) -> bool {
    if has_modal || !viewport_rect.is_valid() {
        return false;
    }
    let Some([x, y]) = cursor_pos else {
        return true;
    };
    x >= viewport_rect.x as f32
        && x < (viewport_rect.x + viewport_rect.width) as f32
        && y >= viewport_rect.y as f32
        && y < (viewport_rect.y + viewport_rect.height) as f32
}

#[cfg(test)]
mod tests {
    use super::{accumulate_wheel_steps, should_route_wheel_to_viewport};
    use crate::render::ViewportRect;

    #[test]
    fn wheel_routing_is_scoped_to_viewport_rect() {
        let vp = ViewportRect {
            x: 0,
            y: 34,
            width: 1020,
            height: 740,
        };
        assert!(should_route_wheel_to_viewport(
            Some([500.0, 400.0]),
            vp,
            false
        ));
        assert!(!should_route_wheel_to_viewport(
            Some([1100.0, 400.0]),
            vp,
            false
        ));
        assert!(!should_route_wheel_to_viewport(
            Some([500.0, 15.0]),
            vp,
            false
        ));
        assert!(!should_route_wheel_to_viewport(
            Some([500.0, 400.0]),
            vp,
            true
        ));
    }

    #[test]
    fn wheel_accumulator_batches_fine_deltas_and_preserves_remainder() {
        let mut accum = 0.0;
        assert_eq!(accumulate_wheel_steps(&mut accum, -0.4), 0);
        assert_eq!(accumulate_wheel_steps(&mut accum, -0.4), 0);
        assert_eq!(accumulate_wheel_steps(&mut accum, -0.4), -1);
        assert!((accum - (-0.2)).abs() < 1e-5);

        // Direction reversal clears stale remainder.
        assert_eq!(accumulate_wheel_steps(&mut accum, 0.5), 0);
        assert!((accum - 0.5).abs() < 1e-5);
        assert_eq!(accumulate_wheel_steps(&mut accum, 2.0), 2);
        assert!((accum - 0.5).abs() < 1e-5);
    }
}
