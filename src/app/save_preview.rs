use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::codec::jpeg_lossless::transform_jpeg_lossless;
use crate::codec::{
    AnimatedFormat, PngCompressionLevel, SaveFormat, SaveOptions, WebpAnimOptions,
    detect_webp_is_lossless, encode_rgba_with_options, transform_animation_with_options,
    write_file_atomic,
};
use crate::ops::{AnimEditState, CropRect, Orientation};
use crate::ui::{SavePanelState, format_file_size};

use super::{AppEvent, QuicklimeApp};

const MAX_CACHED_PREVIEW_BYTES: usize = 64 * 1024 * 1024;
const FAST_DEBOUNCE_MS: u64 = 120;
const HEAVY_DEBOUNCE_MS: u64 = 220;

#[derive(Debug, Clone)]
pub(crate) struct SaveAnimSource {
    pub(crate) format: AnimatedFormat,
    pub(crate) frame_count: usize,
    pub(crate) raw_bytes: Arc<[u8]>,
    pub(crate) state: AnimEditState,
    pub(crate) pre_encoded: Option<Arc<[u8]>>,
}

#[derive(Debug, Clone)]
pub(crate) struct SavePreviewTarget {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: Vec<u8>,
    pub(crate) jpeg_lossless_source: Option<(Arc<[u8]>, Orientation, Option<CropRect>)>,
    pub(crate) anim_source: Option<SaveAnimSource>,
    pub(crate) original_file_size: Option<u64>,
    pub(crate) default_stem: String,
    pub(crate) default_dir: Option<PathBuf>,
    pub(crate) is_crop_export: bool,
    pub(crate) dialog_title: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct SaveEstimateRequest {
    pub(crate) format: SaveFormat,
    pub(crate) options: SaveOptions,
    pub(crate) save_animated: bool,
}

pub(crate) struct EncodedSaveOutput {
    pub(crate) bytes: Arc<[u8]>,
    pub(crate) used_lossless_jpeg: bool,
    pub(crate) used_animated: bool,
}

pub(crate) struct SaveEstimateResult {
    pub(crate) generation: u64,
    pub(crate) request: SaveEstimateRequest,
    pub(crate) byte_size: Result<u64, String>,
    pub(crate) cached_bytes: Option<Arc<[u8]>>,
    pub(crate) used_lossless_jpeg: bool,
    pub(crate) used_animated: bool,
}

struct SaveEstimateJob {
    generation: u64,
    target: Arc<SavePreviewTarget>,
    request: SaveEstimateRequest,
}

struct EstimatorQueue {
    pending: Option<SaveEstimateJob>,
    active_cancel: Arc<AtomicBool>,
    latest_generation: u64,
    latest_result: Option<SaveEstimateResult>,
    shutdown: bool,
}

struct EstimatorShared {
    queue: Mutex<EstimatorQueue>,
    cvar: Condvar,
}

/// Single-worker background encoder that computes live Save As byte-size estimates with cancellation.
pub(crate) struct SavePreviewEstimator {
    shared: Arc<EstimatorShared>,
}

impl SavePreviewEstimator {
    pub(crate) fn new(on_ready: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(EstimatorShared {
            queue: Mutex::new(EstimatorQueue {
                pending: None,
                active_cancel: Arc::new(AtomicBool::new(false)),
                latest_generation: 0,
                latest_result: None,
                shutdown: false,
            }),
            cvar: Condvar::new(),
        });

        let worker_shared = Arc::clone(&shared);
        let _ = std::thread::Builder::new()
            .name("quicklime-save-preview".to_owned())
            .spawn(move || estimator_worker_loop(worker_shared, on_ready));

        Self { shared }
    }

    pub(crate) fn submit(
        &self,
        generation: u64,
        target: Arc<SavePreviewTarget>,
        request: SaveEstimateRequest,
    ) {
        let mut q = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.latest_generation = generation;
        q.active_cancel.store(true, Ordering::Relaxed);
        q.pending = Some(SaveEstimateJob {
            generation,
            target,
            request,
        });
        self.shared.cvar.notify_one();
    }

    pub(crate) fn cancel_all(&self) {
        let mut q = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.latest_generation = q.latest_generation.wrapping_add(1);
        q.active_cancel.store(true, Ordering::Relaxed);
        q.pending = None;
        q.latest_result = None;
    }

    pub(crate) fn take_latest_result(&self) -> Option<SaveEstimateResult> {
        self.shared
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .latest_result
            .take()
    }
}

impl Drop for SavePreviewEstimator {
    fn drop(&mut self) {
        let mut q = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.shutdown = true;
        q.pending = None;
        q.active_cancel.store(true, Ordering::Relaxed);
        self.shared.cvar.notify_all();
    }
}

fn estimator_worker_loop(shared: Arc<EstimatorShared>, on_ready: impl Fn() + Send + Sync) {
    loop {
        let (job, cancel) = {
            let mut q = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            while !q.shutdown && q.pending.is_none() {
                q = shared.cvar.wait(q).unwrap_or_else(|e| e.into_inner());
            }
            if q.shutdown {
                return;
            }
            let Some(job) = q.pending.take() else {
                continue;
            };
            let cancel = Arc::new(AtomicBool::new(false));
            q.active_cancel = Arc::clone(&cancel);
            (job, cancel)
        };

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            compute_save_output(&job.target, &job.request, &cancel)
        }))
        .unwrap_or_else(|_| Err("unexpected panic while estimating output size".to_owned()));

        if cancel.load(Ordering::Relaxed) || outcome.as_ref().is_err_and(|err| err == "cancelled") {
            continue;
        }

        let result = match outcome {
            Ok(encoded) => {
                let len = encoded.bytes.len() as u64;
                let cached_bytes =
                    (encoded.bytes.len() <= MAX_CACHED_PREVIEW_BYTES).then_some(encoded.bytes);
                SaveEstimateResult {
                    generation: job.generation,
                    request: job.request,
                    byte_size: Ok(len),
                    cached_bytes,
                    used_lossless_jpeg: encoded.used_lossless_jpeg,
                    used_animated: encoded.used_animated,
                }
            }
            Err(err) => SaveEstimateResult {
                generation: job.generation,
                request: job.request,
                byte_size: Err(err),
                cached_bytes: None,
                used_lossless_jpeg: false,
                used_animated: false,
            },
        };

        let should_notify = {
            let mut q = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            if q.latest_generation == result.generation && !q.shutdown {
                q.latest_result = Some(result);
                true
            } else {
                false
            }
        };
        if should_notify {
            on_ready();
        }
    }
}

pub(crate) fn compute_save_output(
    target: &SavePreviewTarget,
    req: &SaveEstimateRequest,
    cancel: &AtomicBool,
) -> Result<EncodedSaveOutput, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".to_owned());
    }

    if req.save_animated
        && let Some(anim) = &target.anim_source
        && anim.format.to_save_format() == req.format
    {
        let bytes: Arc<[u8]> = match anim.format {
            AnimatedFormat::Gif => {
                if anim.state.is_identity() {
                    Arc::clone(&anim.raw_bytes)
                } else if let Some(pre) = &anim.pre_encoded {
                    Arc::clone(pre)
                } else {
                    Arc::from(transform_animation_with_options(
                        &anim.raw_bytes,
                        AnimatedFormat::Gif,
                        &anim.state,
                        None,
                        None,
                        cancel,
                    )?)
                }
            }
            AnimatedFormat::Apng => {
                if anim.state.is_identity()
                    && req.options.png_compression == PngCompressionLevel::Balanced
                {
                    Arc::clone(&anim.raw_bytes)
                } else if let Some(pre) = &anim.pre_encoded
                    && req.options.png_compression == PngCompressionLevel::Fast
                {
                    Arc::clone(pre)
                } else {
                    Arc::from(transform_animation_with_options(
                        &anim.raw_bytes,
                        AnimatedFormat::Apng,
                        &anim.state,
                        None,
                        Some(req.options.png_compression),
                        cancel,
                    )?)
                }
            }
            AnimatedFormat::WebP => {
                let webp_opts = WebpAnimOptions {
                    lossless: req.options.webp_lossless,
                    quality: req.options.webp_quality,
                    effort: req.options.webp_effort,
                };
                Arc::from(transform_animation_with_options(
                    &anim.raw_bytes,
                    AnimatedFormat::WebP,
                    &anim.state,
                    Some(webp_opts),
                    None,
                    cancel,
                )?)
            }
        };
        return Ok(EncodedSaveOutput {
            bytes,
            used_lossless_jpeg: false,
            used_animated: true,
        });
    }

    if req.format == SaveFormat::Jpeg
        && req.options.jpeg_lossless
        && let Some((raw, ori, crop)) = &target.jpeg_lossless_source
    {
        if ori.is_identity() && crop.is_none() {
            return Ok(EncodedSaveOutput {
                bytes: Arc::clone(raw),
                used_lossless_jpeg: true,
                used_animated: false,
            });
        }
        if let Ok(lossless) = transform_jpeg_lossless(raw, *ori, *crop) {
            return Ok(EncodedSaveOutput {
                bytes: Arc::from(lossless),
                used_lossless_jpeg: true,
                used_animated: false,
            });
        }
    }

    let bytes = encode_rgba_with_options(
        target.width,
        target.height,
        &target.rgba,
        req.format,
        &req.options,
        Some(cancel),
    )?;
    Ok(EncodedSaveOutput {
        bytes: Arc::from(bytes),
        used_lossless_jpeg: false,
        used_animated: false,
    })
}

pub(super) struct CachedSavePreview {
    pub(super) request: SaveEstimateRequest,
    pub(super) bytes: Arc<[u8]>,
    pub(super) used_lossless_jpeg: bool,
    pub(super) used_animated: bool,
}

pub(super) struct SavePreviewRuntime {
    pub(super) estimator: SavePreviewEstimator,
    pub(super) target: Option<Arc<SavePreviewTarget>>,
    pub(super) generation: u64,
    pub(super) estimate_at: Option<Instant>,
    pub(super) cached: Option<CachedSavePreview>,
}

impl SavePreviewRuntime {
    pub(super) fn new(on_ready: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            estimator: SavePreviewEstimator::new(on_ready),
            target: None,
            generation: 0,
            estimate_at: None,
            cached: None,
        }
    }
}

impl QuicklimeApp {
    pub(super) fn open_save_as_panel(&mut self) -> bool {
        if self
            .ui_state
            .color_adjust
            .as_ref()
            .is_some_and(|c| !c.is_identity())
        {
            self.apply_color_adjust();
        }
        if self.ui_state.save_panel.is_some()
            && !self
                .edit
                .save_preview
                .target
                .as_ref()
                .is_some_and(|t| t.is_crop_export)
        {
            return true;
        }
        let Some((img_w, img_h, rgba)) = self.export_active_rgba() else {
            self.ui_state
                .show_toast("No image loaded to save", Duration::from_secs(2));
            self.request_redraw();
            return false;
        };

        let anim_source = self.build_active_save_anim_source();
        let jpeg_lossless_source = self.resolve_jpeg_lossless_source(None);
        let (default_stem, default_dir, default_ext) = self.default_save_location("");

        let initial_format = anim_source
            .as_ref()
            .map(|a| a.format.to_save_format())
            .or_else(|| SaveFormat::from_extension(&default_ext))
            .unwrap_or(SaveFormat::Png);

        let mut options = self.edit.save_options;
        if initial_format == SaveFormat::WebP {
            if let Some(anim) = &anim_source {
                if let Some(ll) = detect_webp_is_lossless(&anim.raw_bytes) {
                    options.webp_lossless = ll;
                }
            } else if let Some(raw) = self
                .source
                .source
                .as_ref()
                .and_then(|s| s.read_bytes(self.source.active_index).ok())
                && let Some(ll) = detect_webp_is_lossless(&raw)
            {
                options.webp_lossless = ll;
            }
        }
        if jpeg_lossless_source.is_some() {
            options.jpeg_lossless = true;
        }

        let original_file_size = self.ui_state.file_size;
        let dialog_title = if anim_source.is_some() {
            "Save Animation As"
        } else {
            "Save Image As"
        };
        let target = Arc::new(SavePreviewTarget {
            width: img_w,
            height: img_h,
            rgba,
            jpeg_lossless_source,
            anim_source,
            original_file_size,
            default_stem,
            default_dir,
            is_crop_export: false,
            dialog_title,
        });
        self.open_save_panel_with_target("Save As", target, initial_format, options);
        true
    }

    pub(super) fn open_crop_save_panel(
        &mut self,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        crop_rect: CropRect,
        anim_source: Option<SaveAnimSource>,
    ) {
        let jpeg_lossless_source = if anim_source.is_some() {
            None
        } else {
            self.resolve_jpeg_lossless_source(Some(crop_rect))
        };
        let (default_stem, default_dir, default_ext) = self.default_save_location("_crop");
        let initial_format = anim_source.as_ref().map_or_else(
            || SaveFormat::from_extension(&default_ext).unwrap_or(SaveFormat::Png),
            |a| a.format.to_save_format(),
        );
        let mut options = self.edit.save_options;
        if jpeg_lossless_source.is_some() {
            options.jpeg_lossless = true;
        }
        if let Some(anim) = &anim_source
            && anim.format == AnimatedFormat::WebP
            && let Some(lossless) = detect_webp_is_lossless(&anim.raw_bytes)
        {
            options.webp_lossless = lossless;
        }
        let dialog_title = if anim_source.is_some() {
            "Save Cropped Animation"
        } else {
            "Save Cropped Region"
        };
        let target = Arc::new(SavePreviewTarget {
            width,
            height,
            rgba,
            jpeg_lossless_source,
            anim_source,
            original_file_size: None,
            default_stem,
            default_dir,
            is_crop_export: true,
            dialog_title,
        });
        self.open_save_panel_with_target("Save Crop", target, initial_format, options);
    }

    fn open_save_panel_with_target(
        &mut self,
        title: &'static str,
        target: Arc<SavePreviewTarget>,
        initial_format: SaveFormat,
        options: SaveOptions,
    ) {
        self.clear_adjust_panel();
        if let Some(censor) = self.ui_state.censor.take() {
            self.edit.last_censor_mode = censor.mode;
            self.edit.last_censor_strength = censor.strength;
        }
        if !target.is_crop_export {
            self.ui_state.crop = None;
        }

        let has_alpha = target.rgba.as_chunks::<4>().0.iter().any(|px| px[3] < 255);
        let anim_format = target.anim_source.as_ref().map(|a| a.format);
        let anim_frame_count = target.anim_source.as_ref().map_or(1, |a| a.frame_count);

        self.edit.save_preview.estimator.cancel_all();
        self.edit.save_preview.estimate_at = None;
        self.edit.save_preview.cached = None;
        self.edit.save_preview.target = Some(Arc::clone(&target));

        self.ui_state.save_panel = Some(SavePanelState {
            title,
            default_stem: target.default_stem.clone(),
            format: initial_format,
            options,
            image_dimensions: (target.width, target.height),
            has_alpha,
            original_file_size: target.original_file_size,
            jpeg_lossless_eligible: target.jpeg_lossless_source.is_some(),
            anim_format,
            anim_frame_count,
            save_animated: anim_format.is_some(),
            estimated_bytes: None,
            estimating: true,
            estimate_error: None,
            used_lossless_jpeg: false,
            used_animated: false,
        });

        self.sync_camera_transform();
        self.start_save_estimate_now();
        self.request_redraw();
    }

    pub(super) fn close_save_panel(&mut self, clear_pending_unsaved: bool) {
        self.edit.save_preview.estimator.cancel_all();
        self.edit.save_preview.estimate_at = None;
        self.edit.save_preview.target = None;
        self.edit.save_preview.cached = None;
        self.ui_state.save_panel = None;
        if clear_pending_unsaved {
            self.edit.pending_unsaved_action = None;
        }
        self.sync_camera_transform();
        self.request_redraw();
    }

    fn build_active_save_anim_source(&mut self) -> Option<SaveAnimSource> {
        if self.edit.session.is_some() {
            return None;
        }
        let img = self.media.active_image.as_ref()?;
        let anim_fmt = AnimatedFormat::from_decoded(img)?;
        let frame_count = img.frame_count();
        let raw_bytes = self.ensure_anim_source_bytes().ok()?;
        let state = self
            .edit
            .anim_edit
            .as_ref()
            .map(|(_, s)| s.current().clone())
            .unwrap_or_default();
        let pre_encoded = self
            .edit
            .anim_staged
            .as_ref()
            .filter(|st| st.format == anim_fmt && st.state == state)
            .map(|st| Arc::clone(&st.bytes));

        Some(SaveAnimSource {
            format: anim_fmt,
            frame_count,
            raw_bytes,
            state,
            pre_encoded,
        })
    }

    fn resolve_jpeg_lossless_source(
        &mut self,
        override_crop: Option<CropRect>,
    ) -> Option<(Arc<[u8]>, Orientation, Option<CropRect>)> {
        let (ori, plan_crop) = self.edit.jpeg_lossless.as_ref()?.current?;
        let (eff_ori, eff_crop) = if let Some(rect) = override_crop {
            if !ori.is_identity() || plan_crop.is_some() {
                return None;
            }
            (Orientation::IDENTITY, Some(rect))
        } else {
            (ori, plan_crop)
        };
        let raw = self.ensure_jpeg_source_bytes()?;
        Some((raw, eff_ori, eff_crop))
    }

    pub(super) fn schedule_save_estimate(&mut self) {
        let Some(panel) = &mut self.ui_state.save_panel else {
            return;
        };
        let req = SaveEstimateRequest {
            format: panel.format,
            options: panel.options,
            save_animated: panel.effective_animated(),
        };
        if let Some(cached) = &self.edit.save_preview.cached
            && cached.request == req
        {
            panel.estimated_bytes = Some(cached.bytes.len() as u64);
            panel.estimating = false;
            panel.estimate_error = None;
            panel.used_lossless_jpeg = cached.used_lossless_jpeg;
            panel.used_animated = cached.used_animated;
            self.edit.save_preview.estimate_at = None;
            return;
        }

        let debounce_ms = if req.format == SaveFormat::Avif
            || (req.save_animated && req.format == SaveFormat::WebP)
        {
            HEAVY_DEBOUNCE_MS
        } else {
            FAST_DEBOUNCE_MS
        };
        panel.estimating = true;
        panel.estimate_error = None;
        self.edit.save_preview.generation = self.edit.save_preview.generation.wrapping_add(1);
        self.edit.save_preview.estimator.cancel_all();
        self.edit.save_preview.estimate_at =
            Some(Instant::now() + Duration::from_millis(debounce_ms));
        self.request_redraw();
    }

    pub(super) fn start_save_estimate_now(&mut self) {
        self.edit.save_preview.estimate_at = None;
        let Some(panel) = &mut self.ui_state.save_panel else {
            return;
        };
        let Some(target) = self.edit.save_preview.target.clone() else {
            return;
        };
        let req = SaveEstimateRequest {
            format: panel.format,
            options: panel.options,
            save_animated: panel.effective_animated(),
        };
        self.edit.save_preview.generation = self.edit.save_preview.generation.wrapping_add(1);
        let generation = self.edit.save_preview.generation;
        panel.estimating = true;
        panel.estimate_error = None;
        self.edit
            .save_preview
            .estimator
            .submit(generation, target, req);
    }

    pub(super) fn handle_save_estimate_ready(&mut self) {
        let Some(res) = self.edit.save_preview.estimator.take_latest_result() else {
            return;
        };
        if res.generation != self.edit.save_preview.generation {
            return;
        }
        let Some(panel) = &mut self.ui_state.save_panel else {
            return;
        };
        panel.estimating = false;
        match res.byte_size {
            Ok(bytes_len) => {
                panel.estimated_bytes = Some(bytes_len);
                panel.estimate_error = None;
                panel.used_lossless_jpeg = res.used_lossless_jpeg;
                panel.used_animated = res.used_animated;
                self.edit.save_preview.cached = res.cached_bytes.map(|bytes| CachedSavePreview {
                    request: res.request,
                    bytes,
                    used_lossless_jpeg: res.used_lossless_jpeg,
                    used_animated: res.used_animated,
                });
            }
            Err(err) => {
                panel.estimated_bytes = None;
                panel.estimate_error = Some(err);
                panel.used_lossless_jpeg = false;
                panel.used_animated = false;
                self.edit.save_preview.cached = None;
            }
        }
        self.request_redraw();
    }

    pub(super) fn confirm_save_panel(&mut self) {
        let Some(panel) = self.ui_state.save_panel.clone() else {
            return;
        };
        let Some(target) = self.edit.save_preview.target.clone() else {
            return;
        };

        let default_ext = panel.format.extension();
        let mut dialog = rfd::FileDialog::new()
            .set_title(target.dialog_title)
            .set_file_name(format!("{}.{default_ext}", target.default_stem));

        if panel.effective_animated()
            && let Some(anim_fmt) = panel.anim_format
        {
            dialog = match anim_fmt {
                AnimatedFormat::Gif => dialog.add_filter("Animated GIF (*.gif)", &["gif"]),
                AnimatedFormat::Apng => {
                    dialog.add_filter("Animated PNG (*.png;*.apng)", &["png", "apng"])
                }
                AnimatedFormat::WebP => dialog.add_filter("Animated WebP (*.webp)", &["webp"]),
            };
        } else {
            let (label, exts) = panel.format.dialog_filter();
            dialog = dialog.add_filter(label, exts);
        }
        for &fmt in &SaveFormat::ALL {
            if fmt == panel.format && !panel.effective_animated() {
                continue;
            }
            let (label, exts) = fmt.dialog_filter();
            dialog = dialog.add_filter(label, exts);
        }
        if let Some(dir) = target.default_dir.as_deref()
            && dir.is_dir()
        {
            dialog = dialog.set_directory(dir);
        }
        if let Some(window) = &self.window {
            dialog = dialog.set_parent(window.as_ref());
        }

        let Some(mut target_path) = dialog.save_file() else {
            return;
        };
        if target_path.extension().is_none() {
            target_path.set_extension(default_ext);
        }
        let Some(chosen_format) = SaveFormat::from_path(&target_path) else {
            self.ui_state.show_toast(
                "Unsupported save format (use PNG, JPEG, WebP, AVIF, JXL, GIF, TIFF, BMP, TGA, or QOI)",
                Duration::from_secs(4),
            );
            self.request_redraw();
            return;
        };

        let save_animated = panel.save_animated
            && target
                .anim_source
                .as_ref()
                .is_some_and(|a| a.format.to_save_format() == chosen_format);
        let req = SaveEstimateRequest {
            format: chosen_format,
            options: panel.options,
            save_animated,
        };

        let encoded = if let Some(cached) = &self.edit.save_preview.cached
            && cached.request == req
        {
            EncodedSaveOutput {
                bytes: Arc::clone(&cached.bytes),
                used_lossless_jpeg: cached.used_lossless_jpeg,
                used_animated: cached.used_animated,
            }
        } else {
            match compute_save_output(&target, &req, &AtomicBool::new(false)) {
                Ok(out) => out,
                Err(err) => {
                    self.ui_state
                        .show_toast(format!("Save failed: {err}"), Duration::from_secs(4));
                    self.request_redraw();
                    return;
                }
            }
        };

        if let Err(err) = write_file_atomic(&target_path, &encoded.bytes) {
            self.ui_state
                .show_toast(format!("Save failed: {err}"), Duration::from_secs(4));
            self.request_redraw();
            return;
        }

        let byte_len = encoded.bytes.len() as u64;
        self.edit.save_options = panel.options;
        self.close_save_panel(false);

        let saved_full_document =
            !target.is_crop_export && (self.edit.anim_edit.is_none() || encoded.used_animated);
        if !target.is_crop_export {
            if let Some(session) = &mut self.edit.session {
                session.mark_saved();
            }
            if encoded.used_animated
                && let Some((_, session)) = &mut self.edit.anim_edit
            {
                session.mark_saved();
            }
            self.record_saved_active_path(&target_path, byte_len);
            self.sync_edit_ui_state();
            self.update_window_title();
        }

        let name = target_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("image");
        let size_str = format_file_size(byte_len);
        let suffix = if encoded.used_lossless_jpeg {
            format!(" (lossless, {size_str})")
        } else {
            format!(" ({size_str})")
        };
        let msg = if target.is_crop_export {
            format!("Saved crop to {name}{suffix}")
        } else if target.anim_source.is_some() && !encoded.used_animated {
            format!("Saved frame to {name}{suffix}")
        } else {
            format!("Saved {name}{suffix}")
        };
        self.ui_state.show_toast(msg, Duration::from_secs(2));

        let pending_action = self.edit.pending_unsaved_action.take();
        if saved_full_document
            && !self.edit.has_unsaved_edits()
            && let Some(action) = pending_action
        {
            self.execute_pending_unsaved_action(action);
        }
        self.request_redraw();
    }
}

pub(crate) fn save_preview_event_notifier(
    proxy: winit::event_loop::EventLoopProxy<AppEvent>,
) -> impl Fn() + Send + Sync + 'static {
    move || {
        let _ = proxy.send_event(AppEvent::SaveEstimateReady);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use super::{
        SaveEstimateRequest, SavePreviewEstimator, SavePreviewTarget, compute_save_output,
    };
    use crate::codec::{SaveFormat, SaveOptions, encode_rgba_with_options};

    fn sample_target(w: u32, h: u32) -> Arc<SavePreviewTarget> {
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[
                    ((x * 13 + y * 5) % 256) as u8,
                    ((x * 7 + y * 19) % 256) as u8,
                    ((x * 29 + y * 3) % 256) as u8,
                    255,
                ]);
            }
        }
        Arc::new(SavePreviewTarget {
            width: w,
            height: h,
            rgba,
            jpeg_lossless_source: None,
            anim_source: None,
            original_file_size: Some(12_345),
            default_stem: "sample".to_owned(),
            default_dir: None,
            is_crop_export: false,
            dialog_title: "Save Image As",
        })
    }

    #[test]
    fn estimator_computes_exact_byte_size_and_supersedes_stale_generations() {
        let target = sample_target(64, 48);
        let ready = Arc::new((Mutex::new(0u64), Condvar::new()));
        let ready_cb = Arc::clone(&ready);
        let estimator = SavePreviewEstimator::new(move || {
            let (lock, cvar) = &*ready_cb;
            let mut count = lock.lock().expect("lock");
            *count += 1;
            cvar.notify_all();
        });

        // Rapidly submit 4 generations; only the final generation must survive as latest.
        for (gen_idx, quality) in [(1u64, 20u8), (2, 40), (3, 70), (4, 88)] {
            estimator.submit(
                gen_idx,
                Arc::clone(&target),
                SaveEstimateRequest {
                    format: SaveFormat::Jpeg,
                    options: SaveOptions {
                        jpeg_quality: quality,
                        jpeg_lossless: false,
                        ..SaveOptions::default()
                    },
                    save_animated: false,
                },
            );
        }

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut final_res = None;
        while std::time::Instant::now() < deadline {
            if let Some(res) = estimator.take_latest_result()
                && res.generation == 4
            {
                final_res = Some(res);
                break;
            }
            let (lock, cvar) = &*ready;
            let guard = lock.lock().expect("lock");
            let _ = cvar
                .wait_timeout(guard, Duration::from_millis(50))
                .expect("wait");
        }

        let res = final_res.expect("expected generation 4 estimate result");
        let expected = encode_rgba_with_options(
            target.width,
            target.height,
            &target.rgba,
            SaveFormat::Jpeg,
            &res.request.options,
            None,
        )
        .expect("direct encode");
        assert_eq!(res.byte_size.expect("ok size"), expected.len() as u64);
        assert_eq!(
            res.cached_bytes.as_deref().expect("cached bytes"),
            expected.as_slice()
        );
    }

    #[test]
    fn compute_save_output_respects_pre_cancelled_token() {
        let target = sample_target(16, 16);
        let cancel = AtomicBool::new(true);
        let res = compute_save_output(
            &target,
            &SaveEstimateRequest {
                format: SaveFormat::Png,
                options: SaveOptions::default(),
                save_animated: false,
            },
            &cancel,
        );
        assert!(cancel.load(Ordering::Relaxed));
        assert!(res.is_err());
    }
}
