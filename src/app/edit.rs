use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::codec::jpeg_lossless::transform_jpeg_lossless;
use crate::codec::{
    ANIMATION_IN_MEMORY_BUDGET_BYTES, AnimatedFormat, DEFAULT_JPEG_QUALITY, DecodedFrame,
    SaveFormat, WEBP_MAX_DIMENSION, encode_rgba_to_format, transform_animation, write_file_atomic,
};
use crate::ops::{
    AnimEditSession, AnimEditState, AnimGeometricOp, CensorMode, CropRect, CropTransform,
    EditSession, Orientation, ResizeFilter, apply_color_adjustments_rgba, apply_monochrome_rgba,
    bake_color_adjustments_rgba_in_place, bake_monochrome_rgba, censor_rgba_region, crop_rgba,
    flip_horizontal, flip_vertical, is_rgba_monochrome, render_censor_preview_rgba, resize_rgba,
    rotate_90_ccw, rotate_90_cw, rotate_180,
};
use crate::platform;
use crate::source::{MemorySource, normalized_path_id};
use crate::ui::{
    CensorUiState, ColorAdjustUiState, CropUiState, ResizeModalState, UnsavedModalState,
};

use super::{AppEvent, QuicklimeApp};

#[derive(Debug, Clone)]
pub(super) enum PendingUnsavedAction {
    StepEntry(isize),
    SelectEntry(usize),
    OpenPath(PathBuf),
    OpenMemory {
        source: Arc<MemorySource>,
        source_kind: &'static str,
    },
    PasteImage,
    CloseWindow,
}

#[derive(Debug, Clone)]
pub(super) struct JpegLosslessPlan {
    pub(super) source_bytes: Option<Arc<[u8]>>,
    pub(super) current: Option<(Orientation, Option<CropRect>)>,
    undo: Vec<Option<(Orientation, Option<CropRect>)>>,
    redo: Vec<Option<(Orientation, Option<CropRect>)>>,
}

impl JpegLosslessPlan {
    pub(super) fn new() -> Self {
        Self {
            source_bytes: None,
            current: Some((Orientation::IDENTITY, None)),
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub(super) fn push_orientation(&mut self, op: CropTransform) {
        self.undo.push(self.current);
        self.redo.clear();
        self.current = self.current.map(|(ori, crop)| (ori.compose(op), crop));
    }

    pub(super) fn push_crop(&mut self, rect: CropRect) {
        self.undo.push(self.current);
        self.redo.clear();
        self.current = match self.current {
            Some((ori, None)) if ori.is_identity() => Some((Orientation::IDENTITY, Some(rect))),
            _ => None,
        };
    }

    pub(super) fn push_lossy(&mut self) {
        self.undo.push(self.current);
        self.redo.clear();
        self.current = None;
    }

    pub(super) fn undo(&mut self) {
        if let Some(prev) = self.undo.pop() {
            self.redo.push(self.current);
            self.current = prev;
        }
    }

    pub(super) fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(self.current);
            self.current = next;
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum PixelEditKind {
    Orientation(CropTransform),
    Crop(CropRect),
    Lossy,
}

pub(super) struct AnimStagedResult {
    pub(super) state: AnimEditState,
    pub(super) format: AnimatedFormat,
    pub(super) bytes: Arc<[u8]>,
    pub(super) staged_file: PathBuf,
    pub(super) stage_dir: PathBuf,
}

pub(super) struct AnimEncodeOutcome {
    pub(super) generation: u64,
    pub(super) state: AnimEditState,
    pub(super) format: AnimatedFormat,
    pub(super) result: Result<(Arc<[u8]>, PathBuf, PathBuf), String>,
}

/// Bounded LRU cache of geometrically transformed animation frames for smooth playback.
pub(super) struct AnimFrameCache {
    ops: Vec<AnimGeometricOp>,
    entries: HashMap<usize, (u64, Arc<DecodedFrame>)>,
    total_bytes: usize,
    tick: u64,
    budget_bytes: usize,
}

impl AnimFrameCache {
    pub(super) fn new(budget_bytes: usize) -> Self {
        Self {
            ops: Vec::new(),
            entries: HashMap::new(),
            total_bytes: 0,
            tick: 0,
            budget_bytes,
        }
    }

    pub(super) fn clear(&mut self) {
        self.ops.clear();
        self.entries.clear();
        self.total_bytes = 0;
        self.tick = 0;
    }

    pub(super) fn ensure_ops(&mut self, ops: &[AnimGeometricOp]) {
        if self.ops.as_slice() != ops {
            self.entries.clear();
            self.total_bytes = 0;
            self.tick = 0;
            self.ops.clear();
            self.ops.extend_from_slice(ops);
        }
    }

    pub(super) fn get(&mut self, frame_index: usize) -> Option<Arc<DecodedFrame>> {
        self.tick = self.tick.wrapping_add(1);
        let entry = self.entries.get_mut(&frame_index)?;
        entry.0 = self.tick;
        Some(Arc::clone(&entry.1))
    }

    pub(super) fn insert(&mut self, frame_index: usize, frame: Arc<DecodedFrame>) {
        let bytes = frame.rgba.len();
        if bytes > self.budget_bytes {
            return;
        }
        if let Some((_, old)) = self.entries.remove(&frame_index) {
            self.total_bytes = self.total_bytes.saturating_sub(old.rgba.len());
        }
        while self.total_bytes.saturating_add(bytes) > self.budget_bytes {
            let Some((&evict_key, _)) = self.entries.iter().min_by_key(|(_, (t, _))| *t) else {
                break;
            };
            if let Some((_, removed)) = self.entries.remove(&evict_key) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.rgba.len());
            }
        }
        self.tick = self.tick.wrapping_add(1);
        self.entries.insert(frame_index, (self.tick, frame));
        self.total_bytes = self.total_bytes.saturating_add(bytes);
    }

    #[cfg(test)]
    pub(super) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

pub(super) enum AnimDeltaFallback {
    Orientation(CropTransform),
    Crop(CropRect),
    Resize(u32, u32, ResizeFilter),
}

pub(super) struct EditState {
    pub(super) session: Option<EditSession>,
    pub(super) jpeg_lossless: Option<JpegLosslessPlan>,
    pub(super) anim_edit: Option<(AnimatedFormat, AnimEditSession)>,
    pub(super) anim_frame_cache: AnimFrameCache,
    pub(super) anim_resume_after_crop: bool,
    pub(super) anim_source_bytes: Option<Arc<[u8]>>,
    pub(super) anim_encode_generation: u64,
    pub(super) anim_encode_cancel: Option<Arc<AtomicBool>>,
    pub(super) anim_encode_at: Option<Instant>,
    pub(super) anim_encode_in_flight: Option<(u64, AnimEditState)>,
    pub(super) anim_encode_shared: Arc<(Mutex<Option<AnimEncodeOutcome>>, Condvar)>,
    pub(super) anim_staged: Option<AnimStagedResult>,
    pub(super) last_censor_mode: CensorMode,
    pub(super) last_censor_strength: u32,
    pub(super) censor_preview_key: Option<(usize, CropRect, CensorMode, u32)>,
    pub(super) pending_unsaved_action: Option<PendingUnsavedAction>,
    pub(super) last_self_save: Option<(PathBuf, Instant)>,
    pub(super) jpeg_quality: u8,
}

impl EditState {
    pub(super) fn new() -> Self {
        Self {
            session: None,
            jpeg_lossless: None,
            anim_edit: None,
            anim_frame_cache: AnimFrameCache::new(ANIMATION_IN_MEMORY_BUDGET_BYTES),
            anim_resume_after_crop: false,
            anim_source_bytes: None,
            anim_encode_generation: 0,
            anim_encode_cancel: None,
            anim_encode_at: None,
            anim_encode_in_flight: None,
            anim_encode_shared: Arc::new((Mutex::new(None), Condvar::new())),
            anim_staged: None,
            last_censor_mode: CensorMode::Pixelate,
            last_censor_strength: 16,
            censor_preview_key: None,
            pending_unsaved_action: None,
            last_self_save: None,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
        }
    }

    pub(super) fn has_unsaved_edits(&self) -> bool {
        self.session.as_ref().is_some_and(EditSession::is_dirty)
            || self
                .anim_edit
                .as_ref()
                .is_some_and(|(_, session)| session.is_dirty())
    }

    pub(super) fn can_undo(&self) -> bool {
        self.session.as_ref().is_some_and(EditSession::can_undo)
            || self
                .anim_edit
                .as_ref()
                .is_some_and(|(_, session)| session.can_undo())
    }

    pub(super) fn can_redo(&self) -> bool {
        self.session.as_ref().is_some_and(EditSession::can_redo)
            || self
                .anim_edit
                .as_ref()
                .is_some_and(|(_, session)| session.can_redo())
    }

    pub(super) fn active_anim_monochrome(&self) -> bool {
        self.session.is_none()
            && self
                .anim_edit
                .as_ref()
                .is_some_and(|(_, s)| s.is_monochrome())
    }
}

impl QuicklimeApp {
    pub(super) fn editable_anim_info(&self) -> Option<(AnimatedFormat, (u32, u32))> {
        if self.edit.session.is_some() {
            return None;
        }
        let img = self.media.active_image.as_ref()?;
        let fmt = AnimatedFormat::from_decoded(img)?;
        Some((fmt, img.dimensions()))
    }

    pub(super) fn transform_anim_frame(
        &mut self,
        frame: Arc<DecodedFrame>,
        frame_index: usize,
    ) -> Result<Arc<DecodedFrame>, String> {
        if self.edit.session.is_some() {
            return Ok(frame);
        }
        let Some((_, session)) = &self.edit.anim_edit else {
            return Ok(frame);
        };
        let state = session.current();
        if !state.has_geometric_ops() {
            return Ok(frame);
        }
        let state = state.clone();
        self.edit.anim_frame_cache.ensure_ops(&state.ops);
        if let Some(cached) = self.edit.anim_frame_cache.get(frame_index) {
            return Ok(cached);
        }
        let transformed = Arc::new(state.apply_geometry_to_frame(frame.as_ref())?);
        self.edit
            .anim_frame_cache
            .insert(frame_index, Arc::clone(&transformed));
        Ok(transformed)
    }

    pub(super) fn resume_anim_playback_if_needed(&mut self) {
        if !std::mem::take(&mut self.edit.anim_resume_after_crop) {
            return;
        }
        if self.edit.session.is_none()
            && !self.media.anim.playing
            && self.ui_state.anim_frame_count > 1
            && !self.ui_state.anim_is_multi_page
        {
            self.toggle_anim_play();
        }
    }

    pub(super) fn remove_staged_dir_if_unused(&self, file: &Path, stage_dir: &Path) {
        let recently_dragged = self
            .os_ops
            .last_drag_out
            .as_ref()
            .is_some_and(|(p, t)| p == file && t.elapsed() < Duration::from_secs(5));
        if !recently_dragged {
            let _ = std::fs::remove_dir_all(stage_dir);
        }
    }

    pub(super) fn cancel_anim_pre_encode(&mut self) {
        self.edit.anim_encode_at = None;
        self.edit.anim_encode_in_flight = None;
        self.edit.anim_encode_generation = self.edit.anim_encode_generation.wrapping_add(1);
        if let Some(cancel) = self.edit.anim_encode_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        if let Ok(mut slot) = self.edit.anim_encode_shared.0.lock() {
            if let Some(outcome) = slot.take()
                && let Ok((_, file, dir)) = outcome.result
            {
                self.remove_staged_dir_if_unused(&file, &dir);
            }
            self.edit.anim_encode_shared.1.notify_all();
        }
    }

    pub(super) fn clear_anim_staged(&mut self) {
        if let Some(staged) = self.edit.anim_staged.take() {
            self.remove_staged_dir_if_unused(&staged.staged_file, &staged.stage_dir);
        }
    }

    pub(super) fn clear_anim_edit_state(&mut self) {
        self.cancel_anim_pre_encode();
        self.clear_anim_staged();
        self.edit.anim_edit = None;
        self.edit.anim_frame_cache.clear();
        self.edit.anim_resume_after_crop = false;
        self.edit.anim_source_bytes = None;
    }

    pub(super) fn sync_edit_ui_state(&mut self) {
        let dirty = self.edit.has_unsaved_edits();
        let can_undo = self.edit.can_undo();
        let can_redo = self.edit.can_redo();
        let can_save_in_place = if self.source.active_folder.is_some()
            && let Some(path) = self.ui_state.active_path.as_deref()
        {
            if let Some(session) = &self.edit.session {
                !session.source_was_multiframe && SaveFormat::from_path(path).is_some()
            } else if let Some((anim_fmt, _)) = &self.edit.anim_edit {
                anim_fmt.matches_path(path)
            } else {
                self.ui_state.anim_frame_count <= 1 && SaveFormat::from_path(path).is_some()
            }
        } else {
            false
        };

        self.ui_state.edit_dirty = dirty;
        self.ui_state.can_edit_undo = can_undo;
        self.ui_state.can_edit_redo = can_redo;
        self.ui_state.can_save_in_place = can_save_in_place;
    }

    pub(super) fn apply_crop_op_to_ui(
        &mut self,
        prev_dims: (u32, u32),
        crop_op: Option<CropTransform>,
    ) {
        let dims_changed = self.ui_state.image_dimensions != Some(prev_dims);
        if let Some(crop) = &mut self.ui_state.crop {
            crop.drag = None;
            if let Some(op) = crop_op {
                if let Some(rect) = crop.rect {
                    crop.rect = Some(rect.transformed(op, prev_dims.0, prev_dims.1));
                }
                if op.swaps_axes() && crop.preset.is_fixed_non_square() {
                    crop.swapped = !crop.swapped;
                }
            } else if dims_changed {
                crop.rect = None;
            }
        }
        if let Some(censor) = &mut self.ui_state.censor {
            censor.drag = None;
            if let Some(op) = crop_op {
                if let Some(rect) = censor.rect {
                    censor.rect = Some(rect.transformed(op, prev_dims.0, prev_dims.1));
                }
            } else if dims_changed {
                censor.rect = None;
            }
        }
    }

    pub(super) fn active_frame_for_edit(&self) -> Option<Arc<DecodedFrame>> {
        if let Some(session) = &self.edit.session {
            return Some(Arc::clone(session.current()));
        }
        if let Some(frame) = &self.media.active_displayed_frame {
            return Some(Arc::clone(frame));
        }
        let img = self.media.active_image.as_ref()?;
        img.frames
            .get(self.media.anim.frame_index)
            .or_else(|| img.frames.first())
            .cloned()
    }

    pub(super) fn activate_edited_frame(
        &mut self,
        frame: Arc<DecodedFrame>,
        prev_dims: (u32, u32),
        crop_op: Option<CropTransform>,
    ) {
        self.cancel_and_clear_svg_zoom();
        // Pause and detach multi-frame streaming when pixel edits alter the active frame.
        self.media.anim_stream = None;
        self.media.anim_waiting_frame = None;
        self.media.anim.playing = false;
        self.ui_state.anim_playing = false;
        self.ui_state.anim_frame_count = 1;
        self.ui_state.anim_frame_index = 0;
        self.ui_state.anim_is_multi_page = false;
        self.sync_anim_seeking_ui();

        let dims = (frame.width, frame.height);
        let mut downscaled_notice = None;
        if let Some(gpu) = &mut self.gpu {
            match gpu.frame_renderer.viewport_mut().set_image_frame(
                &gpu.device,
                &gpu.queue,
                Arc::clone(&frame),
                None,
            ) {
                Ok(scaled) => downscaled_notice = scaled,
                Err(err) => {
                    self.ui_state.show_toast(
                        format!("Failed to update viewport: {err}"),
                        Duration::from_secs(3),
                    );
                    return;
                }
            }
        }

        self.ui_state.image_dimensions = Some(dims);
        self.apply_crop_op_to_ui(prev_dims, crop_op);
        self.media.active_displayed_frame = Some(frame);
        self.sync_edit_ui_state();
        self.sync_camera_transform();
        self.update_window_title();
        if let Some((tw, th)) = downscaled_notice {
            self.ui_state.show_toast(
                format!("Scaled to {tw}×{th} to fit GPU texture limit"),
                Duration::from_secs(3),
            );
        }
        self.request_redraw();
    }

    pub(super) fn apply_orientation_edit(&mut self, toast_label: &str, op: CropTransform) {
        if let Some((anim_fmt, (src_w, src_h))) = self.editable_anim_info() {
            if let Err(err) = self.ensure_anim_source_bytes() {
                self.ui_state.show_toast(
                    format!("Animation edit failed: {err}"),
                    Duration::from_secs(3),
                );
                self.request_redraw();
                return;
            }
            let prev_dims = self.ui_state.image_dimensions.unwrap_or((src_w, src_h));
            let (_, session) = self
                .edit
                .anim_edit
                .get_or_insert_with(|| (anim_fmt, AnimEditSession::new(src_w, src_h)));
            let next_state = session.push(op);
            self.refresh_edited_anim_frame(
                prev_dims,
                Some(op),
                Some(AnimDeltaFallback::Orientation(op)),
            );
            self.schedule_anim_pre_encode(anim_fmt, &next_state);
            return;
        }

        self.apply_pixel_transform(toast_label, PixelEditKind::Orientation(op), |f| {
            Ok(match op {
                CropTransform::RotateCw => rotate_90_cw(f),
                CropTransform::RotateCcw => rotate_90_ccw(f),
                CropTransform::Rotate180 => rotate_180(f),
                CropTransform::FlipHorizontal => flip_horizontal(f),
                CropTransform::FlipVertical => flip_vertical(f),
            })
        });
    }

    pub(super) fn apply_pixel_transform(
        &mut self,
        toast_label: &str,
        kind: PixelEditKind,
        transform: impl FnOnce(&DecodedFrame) -> Result<DecodedFrame, String>,
    ) -> bool {
        let Some(base_frame) = self.active_frame_for_edit() else {
            return false;
        };
        let base_frame = if self.edit.active_anim_monochrome() {
            Arc::new(apply_monochrome_rgba(base_frame.as_ref()))
        } else {
            base_frame
        };
        let prev_dims = (base_frame.width, base_frame.height);
        let was_multiframe = self
            .edit
            .session
            .as_ref()
            .map_or(self.ui_state.anim_frame_count > 1, |s| {
                s.source_was_multiframe
            });
        let first_edit = self.edit.session.is_none();

        let next_frame = match transform(base_frame.as_ref()) {
            Ok(f) => Arc::new(f),
            Err(err) => {
                self.ui_state.show_toast(err, Duration::from_secs(3));
                self.request_redraw();
                return false;
            }
        };

        let crop_op = match kind {
            PixelEditKind::Orientation(op) => {
                if let Some(plan) = &mut self.edit.jpeg_lossless {
                    plan.push_orientation(op);
                }
                Some(op)
            }
            PixelEditKind::Crop(rect) => {
                if let Some(plan) = &mut self.edit.jpeg_lossless {
                    plan.push_crop(rect);
                }
                None
            }
            PixelEditKind::Lossy => {
                if let Some(plan) = &mut self.edit.jpeg_lossless {
                    plan.push_lossy();
                }
                None
            }
        };

        self.clear_anim_edit_state();
        let session = self
            .edit
            .session
            .get_or_insert_with(|| EditSession::new(base_frame, was_multiframe));
        session.push_edit(Arc::clone(&next_frame), crop_op);
        self.activate_edited_frame(next_frame, prev_dims, crop_op);

        if first_edit && was_multiframe {
            self.ui_state.show_toast(
                format!("{toast_label} (editing current frame; Save As exports static image)"),
                Duration::from_secs(3),
            );
        }
        true
    }

    pub(super) fn enter_crop_mode(&mut self) {
        if self.ui_state.crop.is_some() {
            self.cancel_crop_mode();
            return;
        }
        if self.ui_state.image_dimensions.is_none() {
            return;
        }
        if let Some(censor) = self.ui_state.censor.take() {
            self.edit.last_censor_mode = censor.mode;
            self.edit.last_censor_strength = censor.strength;
        }
        self.ui_state.color_adjust = None;
        self.edit.anim_resume_after_crop = self.media.anim.playing;
        self.media.anim.playing = false;
        self.ui_state.anim_playing = false;
        self.ui_state.crop = Some(CropUiState::empty());
        self.cancel_and_clear_svg_zoom();
        self.sync_camera_transform();
        self.request_redraw();
    }

    pub(super) fn cancel_crop_mode(&mut self) {
        self.ui_state.crop = None;
        self.resume_anim_playback_if_needed();
        self.sync_camera_transform();
        self.request_redraw();
    }

    pub(super) fn sync_censor_preview_overlay(&mut self) {
        if self.gpu.is_none() {
            return;
        }
        let target = self
            .ui_state
            .censor
            .as_ref()
            .and_then(|c| c.rect.map(|r| (r, c.mode, c.strength)))
            .and_then(|(r, mode, strength)| {
                self.active_frame_for_edit()
                    .map(|frame| (frame, r, mode, strength))
            });

        let Some((frame, rect, mode, strength)) = target else {
            self.edit.censor_preview_key = None;
            if let Some(gpu) = &mut self.gpu {
                gpu.frame_renderer.viewport_mut().clear_overlay_patch();
            }
            return;
        };

        let rect = rect.clamped(frame.width, frame.height);
        let key = (Arc::as_ptr(&frame) as usize, rect, mode, strength);
        let needs_upload = self.edit.censor_preview_key != Some(key)
            || self
                .gpu
                .as_ref()
                .is_some_and(|gpu| !gpu.frame_renderer.viewport().has_overlay_patch());
        if !needs_upload {
            return;
        }

        let uploaded = match mode {
            CensorMode::Black => {
                let gpu = self.gpu.as_mut().expect("gpu checked above");
                gpu.frame_renderer.viewport_mut().set_overlay_patch(
                    &gpu.device,
                    &gpu.queue,
                    [rect.x, rect.y],
                    [rect.width, rect.height],
                    1,
                    1,
                    &[0, 0, 0, 255],
                )
            }
            CensorMode::Pixelate | CensorMode::Blur => {
                match render_censor_preview_rgba(&frame, rect, mode, strength, 1024) {
                    Ok((pw, ph, rgba)) => {
                        let gpu = self.gpu.as_mut().expect("gpu checked above");
                        gpu.frame_renderer.viewport_mut().set_overlay_patch(
                            &gpu.device,
                            &gpu.queue,
                            [rect.x, rect.y],
                            [rect.width, rect.height],
                            pw,
                            ph,
                            &rgba,
                        )
                    }
                    Err(err) => Err(err),
                }
            }
        };
        if uploaded.is_ok() {
            self.edit.censor_preview_key = Some(key);
        } else {
            self.edit.censor_preview_key = None;
            if let Some(gpu) = &mut self.gpu {
                gpu.frame_renderer.viewport_mut().clear_overlay_patch();
            }
        }
    }

    pub(super) fn enter_censor_mode(&mut self) {
        if self.ui_state.censor.is_some() {
            self.cancel_censor_mode();
            return;
        }
        if self.ui_state.image_dimensions.is_none() {
            return;
        }
        self.ui_state.crop = None;
        self.edit.anim_resume_after_crop = false;
        self.ui_state.color_adjust = None;
        self.media.anim.playing = false;
        self.ui_state.anim_playing = false;
        self.ui_state.censor = Some(CensorUiState::new(
            self.edit.last_censor_mode,
            self.edit.last_censor_strength,
        ));
        self.cancel_and_clear_svg_zoom();
        self.sync_camera_transform();
        self.request_redraw();
    }

    pub(super) fn cancel_censor_mode(&mut self) {
        if let Some(censor) = self.ui_state.censor.take() {
            self.edit.last_censor_mode = censor.mode;
            self.edit.last_censor_strength = censor.strength;
        }
        self.sync_camera_transform();
        self.request_redraw();
    }

    pub(super) fn apply_censor(&mut self) {
        let Some(censor) = &self.ui_state.censor else {
            return;
        };
        let Some(rect) = censor.rect else {
            self.ui_state.show_toast(
                "Drag on image to select region to censor",
                Duration::from_secs(2),
            );
            self.request_redraw();
            return;
        };
        let mode = censor.mode;
        let strength = censor.strength;
        self.edit.last_censor_mode = mode;
        self.edit.last_censor_strength = strength;
        let label = match mode {
            CensorMode::Pixelate => format!("Pixelated {}×{}", rect.width, rect.height),
            CensorMode::Blur => format!("Blurred {}×{}", rect.width, rect.height),
            CensorMode::Black => format!("Blacked out {}×{}", rect.width, rect.height),
        };
        if self.apply_pixel_transform(&label, PixelEditKind::Lossy, |frame| {
            censor_rgba_region(frame, rect, mode, strength)
        }) && let Some(censor) = &mut self.ui_state.censor
        {
            censor.rect = None;
            censor.drag = None;
        }
    }

    pub(super) fn enter_color_adjust_mode(&mut self) {
        if self.ui_state.color_adjust.is_some() {
            self.cancel_color_adjust_mode();
            return;
        }
        if self.ui_state.image_dimensions.is_none() {
            return;
        }
        self.ui_state.crop = None;
        self.edit.anim_resume_after_crop = false;
        if let Some(censor) = self.ui_state.censor.take() {
            self.edit.last_censor_mode = censor.mode;
            self.edit.last_censor_strength = censor.strength;
        }
        if self.ui_state.info_panel_open {
            self.ui_state.info_panel_open = false;
            self.sync_settings_from_runtime();
        }
        self.ui_state.color_adjust = Some(ColorAdjustUiState::default());
        self.sync_camera_transform();
        self.request_redraw();
    }

    pub(super) fn cancel_color_adjust_mode(&mut self) {
        self.ui_state.color_adjust = None;
        self.sync_camera_transform();
        self.request_redraw();
    }

    pub(super) fn apply_color_adjust(&mut self) {
        let Some(state) = self.ui_state.color_adjust.take() else {
            return;
        };
        let params = state.params.clamped();
        if params.is_identity() {
            self.sync_camera_transform();
            self.request_redraw();
            return;
        }
        self.apply_pixel_transform("Adjusted colors", PixelEditKind::Lossy, |frame| {
            apply_color_adjustments_rgba(frame, params)
        });
    }

    pub(super) fn apply_crop(&mut self) {
        let Some(crop) = &self.ui_state.crop else {
            return;
        };
        let Some(rect) = crop.rect else {
            self.ui_state
                .show_toast("No crop area selected", Duration::from_secs(2));
            self.request_redraw();
            return;
        };

        if let Some((anim_fmt, (src_w, src_h))) = self.editable_anim_info() {
            if let Err(err) = self.ensure_anim_source_bytes() {
                self.ui_state.show_toast(
                    format!("Animation crop failed: {err}"),
                    Duration::from_secs(3),
                );
                self.request_redraw();
                return;
            }
            let prev_dims = self.ui_state.image_dimensions.unwrap_or((src_w, src_h));
            let (_, session) = self
                .edit
                .anim_edit
                .get_or_insert_with(|| (anim_fmt, AnimEditSession::new(src_w, src_h)));
            let changed = session.push_crop(rect);
            let next_state = session.current().clone();
            self.ui_state.crop = None;
            if changed {
                self.refresh_edited_anim_frame(
                    prev_dims,
                    None,
                    Some(AnimDeltaFallback::Crop(rect)),
                );
                self.schedule_anim_pre_encode(anim_fmt, &next_state);
            } else {
                self.sync_camera_transform();
                self.request_redraw();
            }
            self.resume_anim_playback_if_needed();
            return;
        }

        self.edit.anim_resume_after_crop = false;
        self.ui_state.crop = None;
        let dims = (rect.width, rect.height);
        self.apply_pixel_transform(
            &format!("Cropped to {}×{}", dims.0, dims.1),
            PixelEditKind::Crop(rect),
            |frame| crop_rgba(frame, rect),
        );
    }

    pub(super) fn crop_to_clipboard(&mut self) {
        let Some(rect) = self.ui_state.crop.as_ref().and_then(|c| c.rect) else {
            return;
        };
        let Some(frame) = self.active_frame_for_edit() else {
            return;
        };
        match crop_rgba(frame.as_ref(), rect) {
            Ok(mut cropped) => {
                if self.edit.active_anim_monochrome() {
                    bake_monochrome_rgba(&mut cropped.rgba);
                }
                if let Some(img) = &self.media.active_image {
                    crate::codec::color::convert_rgba_to_srgb_in_place(
                        &mut cropped.rgba,
                        &img.color_target,
                    );
                }
                let toast = format!(
                    "Copied {}×{} crop to clipboard",
                    cropped.width, cropped.height
                );
                self.copy_rgba_to_clipboard(
                    cropped.width,
                    cropped.height,
                    cropped.rgba,
                    Some(toast),
                );
            }
            Err(err) => {
                self.ui_state.show_toast(err, Duration::from_secs(3));
                self.request_redraw();
            }
        }
    }

    pub(super) fn crop_to_file(&mut self) {
        let Some(rect) = self.ui_state.crop.as_ref().and_then(|c| c.rect) else {
            return;
        };
        if let Some((anim_fmt, (src_w, src_h))) = self.editable_anim_info() {
            let (cur_w, cur_h) = self.ui_state.image_dimensions.unwrap_or((src_w, src_h));
            let mut export_state = self
                .edit
                .anim_edit
                .as_ref()
                .map_or_else(AnimEditState::default, |(_, s)| s.current().clone());
            export_state.push_crop(rect, cur_w, cur_h);

            let (default_stem, default_dir, _) = self.default_save_location("_crop");
            let default_ext = anim_fmt.extension();
            let Some(target_path) = self.prompt_anim_save_path(
                "Save Cropped Animation",
                anim_fmt,
                &default_stem,
                default_dir.as_deref(),
                default_ext,
            ) else {
                return;
            };

            let write_res = if anim_fmt.matches_path(&target_path) {
                self.ensure_anim_source_bytes().and_then(|raw_bytes| {
                    let encoded = transform_animation(
                        &raw_bytes,
                        anim_fmt,
                        &export_state,
                        &AtomicBool::new(false),
                    )?;
                    write_file_atomic(&target_path, &encoded)
                })
            } else {
                let Some(static_fmt) = SaveFormat::from_path(&target_path) else {
                    self.ui_state.show_toast(
                        format!(
                            "Unsupported save format (use {} or PNG/JPEG/WebP/AVIF/JXL/GIF/TIFF/BMP/TGA/QOI)",
                            anim_fmt.display_name()
                        ),
                        Duration::from_secs(4),
                    );
                    self.request_redraw();
                    return;
                };
                let Some(frame) = self.active_frame_for_edit() else {
                    return;
                };
                crop_rgba(frame.as_ref(), rect).and_then(|mut cropped| {
                    if self.edit.active_anim_monochrome() {
                        bake_monochrome_rgba(&mut cropped.rgba);
                    }
                    let encoded = encode_rgba_to_format(
                        cropped.width,
                        cropped.height,
                        &cropped.rgba,
                        static_fmt,
                        self.edit.jpeg_quality,
                    )?;
                    write_file_atomic(&target_path, &encoded)
                })
            };

            match write_res {
                Ok(()) => {
                    let name = target_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("crop");
                    self.ui_state
                        .show_toast(format!("Saved crop to {name}"), Duration::from_secs(2));
                }
                Err(err) => {
                    self.ui_state
                        .show_toast(format!("Save failed: {err}"), Duration::from_secs(4));
                }
            }
            self.request_redraw();
            return;
        }

        let Some(frame) = self.active_frame_for_edit() else {
            return;
        };
        let mut cropped = match crop_rgba(frame.as_ref(), rect) {
            Ok(f) => f,
            Err(err) => {
                self.ui_state.show_toast(err, Duration::from_secs(3));
                self.request_redraw();
                return;
            }
        };
        if self.edit.active_anim_monochrome() {
            bake_monochrome_rgba(&mut cropped.rgba);
        }
        if let Some(img) = &self.media.active_image {
            crate::codec::color::convert_rgba_to_srgb_in_place(
                &mut cropped.rgba,
                &img.color_target,
            );
        }
        let (default_stem, default_dir, default_ext) = self.default_save_location("_crop");
        if let Some((saved_path, _fmt, _bytes, lossless)) = self.prompt_save_as_rgba(
            "Save Cropped Region",
            &default_stem,
            default_dir.as_deref(),
            &default_ext,
            cropped.width,
            cropped.height,
            &cropped.rgba,
            Some(rect),
        ) {
            let name = saved_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("crop");
            let suffix = if lossless { " (lossless)" } else { "" };
            self.ui_state.show_toast(
                format!("Saved crop to {name}{suffix}"),
                Duration::from_secs(2),
            );
            self.request_redraw();
        }
    }

    pub(super) fn open_resize_dialog(&mut self) {
        let Some((w, h)) = self.ui_state.image_dimensions else {
            return;
        };
        self.ui_state.crop = None;
        self.edit.anim_resume_after_crop = false;
        if let Some(censor) = self.ui_state.censor.take() {
            self.edit.last_censor_mode = censor.mode;
            self.edit.last_censor_strength = censor.strength;
        }
        self.ui_state.color_adjust = None;
        self.ui_state.resize_modal = Some(ResizeModalState::new(w, h));
        self.request_redraw();
    }

    pub(super) fn apply_resize(&mut self, width: u32, height: u32, filter: ResizeFilter) {
        self.ui_state.resize_modal = None;
        if let Some((anim_fmt, (src_w, src_h))) = self.editable_anim_info() {
            if anim_fmt == AnimatedFormat::WebP
                && (width > WEBP_MAX_DIMENSION || height > WEBP_MAX_DIMENSION)
            {
                self.ui_state.show_toast(
                    format!("Animated WebP dimensions cannot exceed {WEBP_MAX_DIMENSION} pixels."),
                    Duration::from_secs(3),
                );
                self.request_redraw();
                return;
            }
            if let Err(err) = self.ensure_anim_source_bytes() {
                self.ui_state.show_toast(
                    format!("Animation resize failed: {err}"),
                    Duration::from_secs(3),
                );
                self.request_redraw();
                return;
            }
            let prev_dims = self.ui_state.image_dimensions.unwrap_or((src_w, src_h));
            let (_, session) = self
                .edit
                .anim_edit
                .get_or_insert_with(|| (anim_fmt, AnimEditSession::new(src_w, src_h)));
            match session.push_resize(width, height, filter) {
                Ok(true) => {
                    let next_state = session.current().clone();
                    self.refresh_edited_anim_frame(
                        prev_dims,
                        None,
                        Some(AnimDeltaFallback::Resize(width, height, filter)),
                    );
                    self.schedule_anim_pre_encode(anim_fmt, &next_state);
                }
                Ok(false) => {
                    self.request_redraw();
                }
                Err(err) => {
                    self.ui_state.show_toast(err, Duration::from_secs(3));
                    self.request_redraw();
                }
            }
            return;
        }

        self.apply_pixel_transform(
            &format!("Resized to {width}×{height}"),
            PixelEditKind::Lossy,
            |frame| resize_rgba(frame, width, height, filter),
        );
    }

    pub(super) fn ensure_jpeg_source_bytes(&mut self) -> Option<Arc<[u8]>> {
        if let Some(plan) = &self.edit.jpeg_lossless
            && let Some(bytes) = &plan.source_bytes
        {
            return Some(Arc::clone(bytes));
        }
        let raw = self
            .source
            .source
            .as_ref()
            .and_then(|src| src.read_bytes(self.source.active_index).ok())
            .or_else(|| {
                self.ui_state
                    .active_path
                    .as_deref()
                    .and_then(|p| std::fs::read(p).ok())
            })?;
        let arc: Arc<[u8]> = Arc::from(raw);
        if let Some(plan) = &mut self.edit.jpeg_lossless {
            plan.source_bytes = Some(Arc::clone(&arc));
        }
        Some(arc)
    }

    pub(super) fn try_encode_lossless_jpeg(
        &mut self,
        override_crop: Option<CropRect>,
    ) -> Option<Vec<u8>> {
        let (ori, plan_crop) = self.edit.jpeg_lossless.as_ref()?.current?;
        let (eff_ori, eff_crop) = if let Some(rect) = override_crop {
            if !ori.is_identity() || plan_crop.is_some() {
                return None;
            }
            (Orientation::IDENTITY, Some(rect))
        } else {
            (ori, plan_crop)
        };
        let source = self.ensure_jpeg_source_bytes()?;
        transform_jpeg_lossless(&source, eff_ori, eff_crop).ok()
    }

    pub(super) fn ensure_anim_source_bytes(&mut self) -> Result<Arc<[u8]>, String> {
        if let Some(bytes) = &self.edit.anim_source_bytes {
            return Ok(Arc::clone(bytes));
        }
        if let Some(img) = &self.media.active_image
            && let Some(spec) = &img.stream
        {
            let bytes = Arc::clone(&spec.bytes);
            self.edit.anim_source_bytes = Some(Arc::clone(&bytes));
            return Ok(bytes);
        }
        let source = self
            .source
            .source
            .as_ref()
            .ok_or_else(|| "no active image source".to_owned())?;
        let raw = source
            .read_bytes(self.source.active_index)
            .map_err(|err| format!("failed to read animation bytes: {err}"))?;
        let bytes: Arc<[u8]> = Arc::from(raw);
        self.edit.anim_source_bytes = Some(Arc::clone(&bytes));
        Ok(bytes)
    }

    pub(super) fn anim_stage_filename(&self, format: AnimatedFormat) -> String {
        let ext = format.extension();
        let fallback = format!("quicklime_anim.{ext}");
        self.ui_state
            .display_name
            .as_deref()
            .and_then(|n| Path::new(n).file_stem()?.to_str())
            .map(|stem| platform::sanitize_drag_filename(&format!("{stem}.{ext}"), &fallback))
            .unwrap_or(fallback)
    }

    pub(super) fn refresh_edited_anim_frame(
        &mut self,
        prev_dims: (u32, u32),
        crop_op: Option<CropTransform>,
        fallback: Option<AnimDeltaFallback>,
    ) {
        self.edit.anim_frame_cache.clear();
        let idx = self.media.anim.frame_index;
        let raw_frame = if let Some(stream) = &self.media.anim_stream {
            stream.get_frame(idx)
        } else if let Some(img) = &self.media.active_image {
            img.frames.get(idx).cloned()
        } else {
            None
        };

        if let Some(frame) = raw_frame {
            self.upload_frame_to_gpu(frame, idx);
        } else if let (Some(displayed), Some(delta)) =
            (self.media.active_displayed_frame.clone(), fallback)
        {
            let next_res = match delta {
                AnimDeltaFallback::Orientation(op) => Ok(match op {
                    CropTransform::RotateCw => rotate_90_cw(&displayed),
                    CropTransform::RotateCcw => rotate_90_ccw(&displayed),
                    CropTransform::Rotate180 => rotate_180(&displayed),
                    CropTransform::FlipHorizontal => flip_horizontal(&displayed),
                    CropTransform::FlipVertical => flip_vertical(&displayed),
                }),
                AnimDeltaFallback::Crop(rect) => crop_rgba(&displayed, rect),
                AnimDeltaFallback::Resize(w, h, filter) => resize_rgba(&displayed, w, h, filter),
            };
            if let Ok(next) = next_res {
                self.upload_raw_frame_to_gpu(Arc::new(next), idx);
            }
        } else if let Some((_, session)) = &self.edit.anim_edit {
            self.ui_state.image_dimensions = Some(session.current_dimensions());
            self.sync_camera_transform();
        }

        self.apply_crop_op_to_ui(prev_dims, crop_op);
        self.sync_edit_ui_state();
        self.update_window_title();
        self.request_redraw();
    }

    pub(super) fn schedule_anim_pre_encode(
        &mut self,
        format: AnimatedFormat,
        state: &AnimEditState,
    ) {
        self.cancel_anim_pre_encode();
        if let Some(staged) = &self.edit.anim_staged
            && staged.format == format
            && staged.state == *state
        {
            return;
        }
        self.clear_anim_staged();
        if state.is_identity() {
            return;
        }
        let is_lossless_gif = format == AnimatedFormat::Gif && state.lossless_gif_plan().is_some();
        let auto_cap = if is_lossless_gif { 2000 } else { 300 };
        if self.ui_state.anim_frame_count > auto_cap {
            return;
        }
        if !is_lossless_gif {
            let (out_w, out_h) = self
                .edit
                .anim_edit
                .as_ref()
                .map(|(_, s)| s.current_dimensions())
                .or(self.ui_state.image_dimensions)
                .unwrap_or((1, 1));
            let total_pixels = (out_w as u64)
                .saturating_mul(out_h as u64)
                .saturating_mul(self.ui_state.anim_frame_count as u64);
            if total_pixels > 200_000_000 {
                return;
            }
        }
        self.edit.anim_encode_at = Some(Instant::now() + Duration::from_millis(250));
    }

    pub(super) fn start_anim_pre_encode(&mut self) {
        self.edit.anim_encode_at = None;
        let Some((format, session)) = &self.edit.anim_edit else {
            return;
        };
        let format = *format;
        let state = session.current().clone();
        if state.is_identity() {
            return;
        }
        if let Some(staged) = &self.edit.anim_staged
            && staged.format == format
            && staged.state == state
        {
            return;
        }
        let Ok(raw_bytes) = self.ensure_anim_source_bytes() else {
            return;
        };
        let stage_name = self.anim_stage_filename(format);
        let Ok((staged_file, stage_dir)) = self.allocate_drag_stage_path(&stage_name) else {
            return;
        };

        self.edit.anim_encode_generation = self.edit.anim_encode_generation.wrapping_add(1);
        let generation = self.edit.anim_encode_generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        self.edit.anim_encode_cancel = Some(cancel);
        self.edit.anim_encode_in_flight = Some((generation, state.clone()));

        let shared = Arc::clone(&self.edit.anim_encode_shared);
        let proxy = self.proxy.clone();
        let stage_dir_cleanup = stage_dir.clone();
        let spawn_res = std::thread::Builder::new()
            .name("quicklime-anim-encode".to_owned())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let encoded = transform_animation(&raw_bytes, format, &state, &cancel_worker)?;
                    if cancel_worker.load(Ordering::Relaxed) {
                        return Err("cancelled".to_owned());
                    }
                    std::fs::write(&staged_file, &encoded)
                        .map_err(|err| format!("failed to stage animated output: {err}"))?;
                    Ok((Arc::from(encoded), staged_file.clone(), stage_dir.clone()))
                }))
                .unwrap_or_else(|_| Err("unexpected panic while encoding animation".to_owned()));

                if result.is_err() {
                    let _ = std::fs::remove_dir_all(&stage_dir);
                }

                let outcome = AnimEncodeOutcome {
                    generation,
                    state,
                    format,
                    result,
                };
                {
                    let mut guard = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                    if guard
                        .as_ref()
                        .is_none_or(|cur| cur.generation <= generation)
                    {
                        *guard = Some(outcome);
                    } else if let Ok((_, _, old_dir)) = outcome.result {
                        let _ = std::fs::remove_dir_all(old_dir);
                    }
                    shared.1.notify_all();
                }
                let _ = proxy.send_event(AppEvent::AnimEncoded);
            });

        if spawn_res.is_err() {
            let _ = std::fs::remove_dir_all(&stage_dir_cleanup);
            self.edit.anim_encode_in_flight = None;
            self.edit.anim_encode_cancel = None;
        }
    }

    pub(super) fn absorb_anim_encode_outcome(
        &mut self,
        outcome: AnimEncodeOutcome,
    ) -> Result<(), String> {
        if outcome.generation != self.edit.anim_encode_generation {
            if let Ok((_, file, dir)) = outcome.result {
                self.remove_staged_dir_if_unused(&file, &dir);
            }
            return Err("stale animation encode discarded".to_owned());
        }
        self.edit.anim_encode_in_flight = None;
        match outcome.result {
            Ok((bytes, staged_file, stage_dir)) => {
                self.clear_anim_staged();
                self.edit.anim_staged = Some(AnimStagedResult {
                    state: outcome.state,
                    format: outcome.format,
                    bytes,
                    staged_file,
                    stage_dir,
                });
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    pub(super) fn handle_anim_encoded(&mut self) {
        let maybe_outcome = self
            .edit
            .anim_encode_shared
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let Some(outcome) = maybe_outcome else {
            return;
        };
        let _ = self.absorb_anim_encode_outcome(outcome);
    }

    pub(super) fn resolve_edited_anim_staged(&mut self) -> Result<(Arc<[u8]>, PathBuf), String> {
        let (format, state) = self
            .edit
            .anim_edit
            .as_ref()
            .map(|(f, s)| (*f, s.current().clone()))
            .ok_or_else(|| "no active animation edit session".to_owned())?;

        if let Some(staged) = &self.edit.anim_staged
            && staged.format == format
            && staged.state == state
        {
            return Ok((Arc::clone(&staged.bytes), staged.staged_file.clone()));
        }

        if let Some((in_flight_gen, in_flight_state)) = self.edit.anim_encode_in_flight.clone()
            && in_flight_gen == self.edit.anim_encode_generation
            && in_flight_state == state
        {
            let outcome = {
                let (lock, cvar) = &*self.edit.anim_encode_shared;
                let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(existing) = guard.as_ref()
                        && existing.generation == in_flight_gen
                    {
                        break guard.take().expect("checked matching generation");
                    }
                    guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
            };
            if self.absorb_anim_encode_outcome(outcome).is_ok()
                && let Some(staged) = &self.edit.anim_staged
                && staged.format == format
                && staged.state == state
            {
                return Ok((Arc::clone(&staged.bytes), staged.staged_file.clone()));
            }
        }

        self.cancel_anim_pre_encode();
        let raw_bytes = self.ensure_anim_source_bytes()?;
        let bytes: Arc<[u8]> = if state.is_identity() {
            raw_bytes
        } else {
            Arc::from(transform_animation(
                &raw_bytes,
                format,
                &state,
                &AtomicBool::new(false),
            )?)
        };
        let stage_name = self.anim_stage_filename(format);
        let (staged_file, stage_dir) = self.allocate_drag_stage_path(&stage_name)?;
        if let Err(err) = std::fs::write(&staged_file, &bytes) {
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(format!("failed to stage animated file: {err}"));
        }
        self.clear_anim_staged();
        self.edit.anim_staged = Some(AnimStagedResult {
            state,
            format,
            bytes: Arc::clone(&bytes),
            staged_file: staged_file.clone(),
            stage_dir,
        });
        Ok((bytes, staged_file))
    }

    pub(super) fn resolve_anim_bytes_for_save(&mut self) -> Result<Arc<[u8]>, String> {
        let Some((_, session)) = &self.edit.anim_edit else {
            return Err("no active animation edit session".to_owned());
        };
        if session.current().is_identity() {
            self.ensure_anim_source_bytes()
        } else {
            self.resolve_edited_anim_staged().map(|(bytes, _)| bytes)
        }
    }

    pub(super) fn undo_edit(&mut self) {
        if let Some((next, crop_op)) = self.edit.session.as_mut().and_then(EditSession::undo) {
            if let Some(plan) = &mut self.edit.jpeg_lossless {
                plan.undo();
            }
            let prev_dims = self.ui_state.image_dimensions.unwrap_or((1, 1));
            self.activate_edited_frame(next, prev_dims, crop_op);
            return;
        }
        let anim_undo = if let Some((anim_fmt, session)) = self.edit.anim_edit.as_mut() {
            let prev_ops = session.current().ops.clone();
            session.undo().map(|(next_state, crop_op)| {
                (*anim_fmt, prev_ops != next_state.ops, next_state, crop_op)
            })
        } else {
            None
        };
        if let Some((anim_fmt, geom_changed, next_state, crop_op)) = anim_undo {
            if geom_changed {
                let prev_dims = self.ui_state.image_dimensions.unwrap_or((1, 1));
                self.refresh_edited_anim_frame(prev_dims, crop_op, None);
            } else {
                self.sync_edit_ui_state();
                self.sync_camera_transform();
                self.update_window_title();
                self.request_redraw();
            }
            self.schedule_anim_pre_encode(anim_fmt, &next_state);
        }
    }

    pub(super) fn redo_edit(&mut self) {
        if let Some((next, crop_op)) = self.edit.session.as_mut().and_then(EditSession::redo) {
            if let Some(plan) = &mut self.edit.jpeg_lossless {
                plan.redo();
            }
            let prev_dims = self.ui_state.image_dimensions.unwrap_or((1, 1));
            self.activate_edited_frame(next, prev_dims, crop_op);
            return;
        }
        let anim_redo = if let Some((anim_fmt, session)) = self.edit.anim_edit.as_mut() {
            let prev_ops = session.current().ops.clone();
            session.redo().map(|(next_state, crop_op)| {
                (*anim_fmt, prev_ops != next_state.ops, next_state, crop_op)
            })
        } else {
            None
        };
        if let Some((anim_fmt, geom_changed, next_state, crop_op)) = anim_redo {
            if geom_changed {
                let prev_dims = self.ui_state.image_dimensions.unwrap_or((1, 1));
                self.refresh_edited_anim_frame(prev_dims, crop_op, None);
            } else {
                self.sync_edit_ui_state();
                self.sync_camera_transform();
                self.update_window_title();
                self.request_redraw();
            }
            self.schedule_anim_pre_encode(anim_fmt, &next_state);
        }
    }

    pub(super) fn default_save_location(
        &self,
        stem_suffix: &str,
    ) -> (String, Option<PathBuf>, String) {
        let active_path = self.ui_state.active_path.as_deref();
        let default_dir = active_path
            .and_then(|p| p.parent())
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf);
        let raw_name = self
            .ui_state
            .display_name
            .as_deref()
            .or_else(|| {
                active_path
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
            })
            .unwrap_or("image.png");
        let stem = Path::new(raw_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("image");
        let default_ext = active_path
            .and_then(SaveFormat::from_path)
            .map(|f| f.extension())
            .unwrap_or("png")
            .to_owned();
        (format!("{stem}{stem_suffix}"), default_dir, default_ext)
    }

    pub(super) fn record_saved_active_path(&mut self, saved_path: &Path, byte_len: u64) {
        if self
            .ui_state
            .active_path
            .as_ref()
            .is_some_and(|p| normalized_path_id(p) == normalized_path_id(saved_path))
        {
            self.edit.last_self_save = Some((saved_path.to_path_buf(), Instant::now()));
            if let Some(entry_id) = &self.source.active_entry_id {
                self.cache.remove_entry(self.source.source_id, entry_id);
            }
            self.ui_state.file_size = Some(byte_len);
            self.refresh_fs_metadata();
        }
    }

    pub(super) fn save_active_image(&mut self, force_save_as: bool) -> bool {
        if self
            .ui_state
            .color_adjust
            .as_ref()
            .is_some_and(|c| !c.params.is_identity())
        {
            self.apply_color_adjust();
        }
        if self.edit.session.is_none()
            && let Some((anim_fmt, _)) = &self.edit.anim_edit
        {
            return self.save_edited_animation(*anim_fmt, force_save_as);
        }

        let Some((img_w, img_h, rgba)) = self.export_active_rgba() else {
            self.ui_state
                .show_toast("No image loaded to save", Duration::from_secs(2));
            self.request_redraw();
            return false;
        };

        if !force_save_as
            && self.ui_state.can_save_in_place
            && let Some(target_path) = self.ui_state.active_path.clone()
            && let Some(format) = SaveFormat::from_path(&target_path)
        {
            let mut used_lossless = false;
            let encoded = if format == SaveFormat::Jpeg
                && let Some(lossless) = self.try_encode_lossless_jpeg(None)
            {
                used_lossless = true;
                lossless
            } else {
                match encode_rgba_to_format(img_w, img_h, &rgba, format, self.edit.jpeg_quality) {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        self.ui_state
                            .show_toast(format!("Save failed: {err}"), Duration::from_secs(4));
                        self.request_redraw();
                        return false;
                    }
                }
            };
            let byte_len = encoded.len() as u64;
            if let Err(err) = write_file_atomic(&target_path, &encoded) {
                self.ui_state
                    .show_toast(format!("Save failed: {err}"), Duration::from_secs(4));
                self.request_redraw();
                return false;
            }
            self.record_saved_active_path(&target_path, byte_len);
            if let Some(session) = &mut self.edit.session {
                session.mark_saved();
            }
            self.sync_edit_ui_state();
            self.update_window_title();
            let name = self.ui_state.display_name.as_deref().unwrap_or("image");
            let suffix = if used_lossless { " (lossless)" } else { "" };
            self.ui_state
                .show_toast(format!("Saved {name}{suffix}"), Duration::from_secs(2));
            self.request_redraw();
            return true;
        }

        let (default_stem, default_dir, default_ext) = self.default_save_location("");
        let Some((saved_path, _format, byte_len, used_lossless)) = self.prompt_save_as_rgba(
            "Save Image As",
            &default_stem,
            default_dir.as_deref(),
            &default_ext,
            img_w,
            img_h,
            &rgba,
            None,
        ) else {
            return false;
        };

        if let Some(session) = &mut self.edit.session {
            session.mark_saved();
        }
        self.record_saved_active_path(&saved_path, byte_len as u64);
        self.sync_edit_ui_state();
        self.update_window_title();
        let name = saved_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("image");
        let suffix = if used_lossless { " (lossless)" } else { "" };
        self.ui_state
            .show_toast(format!("Saved {name}{suffix}"), Duration::from_secs(2));
        self.request_redraw();
        true
    }

    fn prompt_anim_save_path(
        &self,
        title: &str,
        anim_fmt: AnimatedFormat,
        default_stem: &str,
        default_dir: Option<&Path>,
        default_ext: &str,
    ) -> Option<PathBuf> {
        let mut dialog = rfd::FileDialog::new()
            .set_title(title)
            .set_file_name(format!("{default_stem}.{default_ext}"));
        dialog = match anim_fmt {
            AnimatedFormat::Gif => dialog.add_filter("Animated GIF (*.gif)", &["gif"]),
            AnimatedFormat::Apng => {
                dialog.add_filter("Animated PNG (*.png;*.apng)", &["png", "apng"])
            }
            AnimatedFormat::WebP => dialog.add_filter("Animated WebP (*.webp)", &["webp"]),
        };
        dialog = dialog
            .add_filter("PNG Image (*.png)", &["png"])
            .add_filter("JPEG Image (*.jpg;*.jpeg)", &["jpg", "jpeg"])
            .add_filter("WebP Image (*.webp)", &["webp"])
            .add_filter("AVIF Image (*.avif)", &["avif"])
            .add_filter("JPEG XL Image (*.jxl)", &["jxl"])
            .add_filter("GIF Image (*.gif)", &["gif"])
            .add_filter("TIFF Image (*.tif;*.tiff)", &["tif", "tiff"])
            .add_filter("BMP Image (*.bmp)", &["bmp"])
            .add_filter("TGA Image (*.tga)", &["tga"])
            .add_filter("QOI Image (*.qoi)", &["qoi"]);
        if let Some(dir) = default_dir
            && dir.is_dir()
        {
            dialog = dialog.set_directory(dir);
        }
        if let Some(window) = &self.window {
            dialog = dialog.set_parent(window.as_ref());
        }
        let mut target_path = dialog.save_file()?;
        if target_path.extension().is_none() {
            target_path.set_extension(default_ext);
        }
        Some(target_path)
    }

    pub(super) fn save_edited_animation(
        &mut self,
        anim_fmt: AnimatedFormat,
        force_save_as: bool,
    ) -> bool {
        if !force_save_as
            && self.ui_state.can_save_in_place
            && let Some(target_path) = self.ui_state.active_path.clone()
            && anim_fmt.matches_path(&target_path)
        {
            let encoded = match self.resolve_anim_bytes_for_save() {
                Ok(bytes) => bytes,
                Err(err) => {
                    self.ui_state
                        .show_toast(format!("Save failed: {err}"), Duration::from_secs(4));
                    self.request_redraw();
                    return false;
                }
            };
            let byte_len = encoded.len() as u64;
            if let Err(err) = write_file_atomic(&target_path, &encoded) {
                self.ui_state
                    .show_toast(format!("Save failed: {err}"), Duration::from_secs(4));
                self.request_redraw();
                return false;
            }
            self.record_saved_active_path(&target_path, byte_len);
            if let Some((_, session)) = &mut self.edit.anim_edit {
                session.mark_saved();
            }
            self.sync_edit_ui_state();
            self.update_window_title();
            let name = self.ui_state.display_name.as_deref().unwrap_or("animation");
            self.ui_state
                .show_toast(format!("Saved {name}"), Duration::from_secs(2));
            self.request_redraw();
            return true;
        }

        let (default_stem, default_dir, _) = self.default_save_location("");
        let default_ext = anim_fmt.extension();
        let Some(target_path) = self.prompt_anim_save_path(
            "Save Animation As",
            anim_fmt,
            &default_stem,
            default_dir.as_deref(),
            default_ext,
        ) else {
            return false;
        };

        let byte_len = if anim_fmt.matches_path(&target_path) {
            let encoded = match self.resolve_anim_bytes_for_save() {
                Ok(bytes) => bytes,
                Err(err) => {
                    self.ui_state
                        .show_toast(format!("Save failed: {err}"), Duration::from_secs(4));
                    self.request_redraw();
                    return false;
                }
            };
            if let Err(err) = write_file_atomic(&target_path, &encoded) {
                self.ui_state
                    .show_toast(format!("Save failed: {err}"), Duration::from_secs(4));
                self.request_redraw();
                return false;
            }
            encoded.len() as u64
        } else {
            let Some(static_fmt) = SaveFormat::from_path(&target_path) else {
                self.ui_state.show_toast(
                    format!(
                        "Unsupported save format (use {} or PNG/JPEG/WebP/AVIF/JXL/GIF/TIFF/BMP/TGA/QOI)",
                        anim_fmt.display_name()
                    ),
                    Duration::from_secs(4),
                );
                self.request_redraw();
                return false;
            };
            let Some((img_w, img_h, rgba)) = self.export_active_rgba() else {
                return false;
            };
            let encoded = match encode_rgba_to_format(
                img_w,
                img_h,
                &rgba,
                static_fmt,
                self.edit.jpeg_quality,
            ) {
                Ok(bytes) => bytes,
                Err(err) => {
                    self.ui_state
                        .show_toast(format!("Save failed: {err}"), Duration::from_secs(4));
                    self.request_redraw();
                    return false;
                }
            };
            if let Err(err) = write_file_atomic(&target_path, &encoded) {
                self.ui_state
                    .show_toast(format!("Save failed: {err}"), Duration::from_secs(4));
                self.request_redraw();
                return false;
            }
            encoded.len() as u64
        };

        if let Some((_, session)) = &mut self.edit.anim_edit {
            session.mark_saved();
        }
        self.record_saved_active_path(&target_path, byte_len);
        self.sync_edit_ui_state();
        self.update_window_title();
        let name = target_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("animation");
        self.ui_state
            .show_toast(format!("Saved {name}"), Duration::from_secs(2));
        self.request_redraw();
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn prompt_save_as_rgba(
        &mut self,
        title: &str,
        default_stem: &str,
        default_dir: Option<&Path>,
        default_ext: &str,
        width: u32,
        height: u32,
        rgba: &[u8],
        lossless_crop_override: Option<CropRect>,
    ) -> Option<(PathBuf, SaveFormat, usize, bool)> {
        let mut dialog = rfd::FileDialog::new()
            .set_title(title)
            .set_file_name(format!("{default_stem}.{default_ext}"))
            .add_filter("PNG Image (*.png)", &["png"])
            .add_filter("JPEG Image (*.jpg;*.jpeg)", &["jpg", "jpeg"])
            .add_filter("WebP Image (*.webp)", &["webp"])
            .add_filter("AVIF Image (*.avif)", &["avif"])
            .add_filter("JPEG XL Image (*.jxl)", &["jxl"])
            .add_filter("GIF Image (*.gif)", &["gif"])
            .add_filter("TIFF Image (*.tif;*.tiff)", &["tif", "tiff"])
            .add_filter("BMP Image (*.bmp)", &["bmp"])
            .add_filter("TGA Image (*.tga)", &["tga"])
            .add_filter("QOI Image (*.qoi)", &["qoi"]);
        if let Some(dir) = default_dir
            && dir.is_dir()
        {
            dialog = dialog.set_directory(dir);
        }
        if let Some(window) = &self.window {
            dialog = dialog.set_parent(window.as_ref());
        }
        let mut target_path = dialog.save_file()?;
        if target_path.extension().is_none() {
            target_path.set_extension(default_ext);
        }
        let Some(format) = SaveFormat::from_path(&target_path) else {
            self.ui_state.show_toast(
                "Unsupported save format (use PNG, JPEG, WebP, AVIF, JXL, GIF, TIFF, BMP, TGA, or QOI)",
                Duration::from_secs(4),
            );
            self.request_redraw();
            return None;
        };

        let mut used_lossless = false;
        let encoded = if format == SaveFormat::Jpeg
            && let Some(lossless) = self.try_encode_lossless_jpeg(lossless_crop_override)
        {
            used_lossless = true;
            lossless
        } else {
            match encode_rgba_to_format(width, height, rgba, format, self.edit.jpeg_quality) {
                Ok(bytes) => bytes,
                Err(err) => {
                    self.ui_state
                        .show_toast(format!("Save failed: {err}"), Duration::from_secs(4));
                    self.request_redraw();
                    return None;
                }
            }
        };
        let byte_len = encoded.len();
        if let Err(err) = write_file_atomic(&target_path, &encoded) {
            self.ui_state
                .show_toast(format!("Save failed: {err}"), Duration::from_secs(4));
            self.request_redraw();
            return None;
        }
        Some((target_path, format, byte_len, used_lossless))
    }

    pub(super) fn guard_unsaved(&mut self, action: PendingUnsavedAction) -> bool {
        if !self.edit.has_unsaved_edits() {
            self.ui_state.crop = None;
            self.ui_state.censor = None;
            self.ui_state.color_adjust = None;
            return true;
        }

        let action_description = match &action {
            PendingUnsavedAction::StepEntry(_) | PendingUnsavedAction::SelectEntry(_) => {
                "switching images"
            }
            PendingUnsavedAction::OpenPath(_) => "opening another file",
            PendingUnsavedAction::OpenMemory { .. } => "opening another image",
            PendingUnsavedAction::PasteImage => "pasting from clipboard",
            PendingUnsavedAction::CloseWindow => "closing Quicklime",
        }
        .to_owned();
        let display_name = self
            .ui_state
            .display_name
            .clone()
            .unwrap_or_else(|| "Current image".to_owned());

        self.sync_edit_ui_state();
        self.edit.pending_unsaved_action = Some(action);
        self.ui_state.unsaved_modal = Some(UnsavedModalState {
            display_name,
            can_save_in_place: self.ui_state.can_save_in_place,
            action_description,
        });
        self.request_redraw();
        false
    }

    pub(super) fn execute_pending_unsaved_action(&mut self, action: PendingUnsavedAction) {
        match action {
            PendingUnsavedAction::StepEntry(delta) => {
                if let Some(source) = &self.source.source
                    && !source.is_empty()
                {
                    let len = source.len();
                    let next = (self.source.active_index as isize + delta).rem_euclid(len as isize)
                        as usize;
                    self.select_entry_immediate(next);
                }
            }
            PendingUnsavedAction::SelectEntry(idx) => self.select_entry_immediate(idx),
            PendingUnsavedAction::OpenPath(path) => self.open_path_immediate(path),
            PendingUnsavedAction::OpenMemory {
                source,
                source_kind,
            } => self.open_memory_source_immediate(source, source_kind),
            PendingUnsavedAction::PasteImage => self.paste_from_clipboard_immediate(),
            PendingUnsavedAction::CloseWindow => {
                self.should_exit = true;
            }
        }
    }

    pub(super) fn apply_monochrome(&mut self) {
        if self.media.active_image.is_none() {
            return;
        }
        if let Some((anim_fmt, (src_w, src_h))) = self.editable_anim_info() {
            if self.edit.active_anim_monochrome() {
                self.ui_state
                    .show_toast("Already monochrome", Duration::from_secs(2));
                self.request_redraw();
                return;
            }
            if let Err(err) = self.ensure_anim_source_bytes() {
                self.ui_state.show_toast(
                    format!("Monochrome edit failed: {err}"),
                    Duration::from_secs(3),
                );
                self.request_redraw();
                return;
            }
            let (_, session) = self
                .edit
                .anim_edit
                .get_or_insert_with(|| (anim_fmt, AnimEditSession::new(src_w, src_h)));
            if !session.push_monochrome() {
                return;
            }
            let next_state = session.current().clone();
            self.schedule_anim_pre_encode(anim_fmt, &next_state);
            self.sync_edit_ui_state();
            self.sync_camera_transform();
            self.update_window_title();
            self.request_redraw();
            return;
        }

        let Some(frame) = self.active_frame_for_edit() else {
            return;
        };
        if is_rgba_monochrome(&frame.rgba) {
            self.ui_state
                .show_toast("Already monochrome", Duration::from_secs(2));
            self.request_redraw();
            return;
        }
        self.apply_pixel_transform("Converted to monochrome", PixelEditKind::Lossy, |f| {
            Ok(apply_monochrome_rgba(f))
        });
    }

    /// Exports the currently displayed frame with live display filters baked into RGBA8.
    pub(super) fn export_active_rgba(&self) -> Option<(u32, u32, Vec<u8>)> {
        let (w, h, mut rgba) = if let Some(frame) = &self.media.active_displayed_frame {
            (frame.width, frame.height, frame.rgba.clone())
        } else {
            let img = self.media.active_image.as_ref()?;
            let frame = img
                .frames
                .get(self.media.anim.frame_index)
                .or_else(|| img.frames.first())?;
            (frame.width, frame.height, frame.rgba.clone())
        };
        if self.edit.active_anim_monochrome() {
            bake_monochrome_rgba(&mut rgba);
        }
        if let Some(adj) = self
            .ui_state
            .color_adjust
            .as_ref()
            .filter(|c| !c.compare_original && !c.params.is_identity())
        {
            bake_color_adjustments_rgba_in_place(&mut rgba, adj.params);
        }
        if let Some(img) = &self.media.active_image {
            crate::codec::color::convert_rgba_to_srgb_in_place(&mut rgba, &img.color_target);
        }
        Some((w, h, rgba))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::AnimFrameCache;
    use crate::codec::DecodedFrame;
    use crate::ops::{AnimGeometricOp, CropRect, Orientation};

    fn dummy_frame(w: u32, h: u32, tag: u8) -> Arc<DecodedFrame> {
        Arc::new(DecodedFrame {
            width: w,
            height: h,
            rgba: vec![tag; (w * h * 4) as usize],
            delay: Duration::from_millis(50),
        })
    }

    #[test]
    fn anim_frame_cache_enforces_lru_byte_budget_and_invalidates_on_op_change() {
        // 32-byte budget holds at most two 2x2 RGBA frames (16 bytes each).
        let mut cache = AnimFrameCache::new(32);
        let ops_a = vec![AnimGeometricOp::Crop(CropRect {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        })];
        cache.ensure_ops(&ops_a);

        cache.insert(0, dummy_frame(2, 2, 10));
        cache.insert(1, dummy_frame(2, 2, 20));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 32);

        // Touch frame 0 so frame 1 becomes LRU, then insert frame 2 -> evicts frame 1.
        assert_eq!(cache.get(0).expect("hit 0").rgba[0], 10);
        cache.insert(2, dummy_frame(2, 2, 30));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 32);
        assert!(cache.get(1).is_none());
        assert_eq!(cache.get(0).expect("kept 0").rgba[0], 10);
        assert_eq!(cache.get(2).expect("hit 2").rgba[0], 30);

        // A single frame larger than budget is skipped without evicting existing entries.
        cache.insert(3, dummy_frame(4, 4, 40));
        assert!(cache.get(3).is_none());
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 32);

        // Changing geometric ops invalidates the cache immediately.
        let ops_b = vec![AnimGeometricOp::Orient(Orientation {
            flip_h: true,
            rot_cw: 0,
        })];
        cache.ensure_ops(&ops_b);
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.total_bytes(), 0);
    }
}
