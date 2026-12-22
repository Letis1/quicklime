use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::codec::{
    OutputColorProfile, SVG_MAX_TEXTURE_DIM, SVG_RERASTER_MIN_ZOOM, SvgRasterizedRegion,
    SvgVectorSource, SvgZoomRegion, compute_svg_zoom_region, compute_visible_image_rect,
};

use super::QuicklimeApp;

pub(super) const SVG_RERASTER_DEBOUNCE: Duration = Duration::from_millis(60);

struct SvgRasterJob {
    generation: u64,
    source: Arc<SvgVectorSource>,
    region: SvgZoomRegion,
    color_target: OutputColorProfile,
}

pub(super) struct SvgRasterOutcome {
    pub(super) generation: u64,
    pub(super) source: Arc<SvgVectorSource>,
    pub(super) result: Result<SvgRasterizedRegion, String>,
}

struct WorkerPending {
    job: Option<SvgRasterJob>,
    shutdown: bool,
}

struct WorkerShared {
    pending: Mutex<WorkerPending>,
    cv: Condvar,
    latest_generation: AtomicU64,
    result: Mutex<Option<SvgRasterOutcome>>,
}

pub(super) struct SvgZoomWorker {
    shared: Arc<WorkerShared>,
    notify: Arc<dyn Fn() + Send + Sync>,
    handle: Option<JoinHandle<()>>,
}

impl SvgZoomWorker {
    pub(super) fn new(on_ready: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            shared: Arc::new(WorkerShared {
                pending: Mutex::new(WorkerPending {
                    job: None,
                    shutdown: false,
                }),
                cv: Condvar::new(),
                latest_generation: AtomicU64::new(0),
                result: Mutex::new(None),
            }),
            notify: Arc::new(on_ready),
            handle: None,
        }
    }

    fn ensure_spawned(&mut self) -> bool {
        if self.handle.is_some() {
            return true;
        }
        let shared = Arc::clone(&self.shared);
        let notify = Arc::clone(&self.notify);
        match std::thread::Builder::new()
            .name("quicklime-svg-raster".to_owned())
            .spawn(move || svg_worker_loop(shared, notify))
        {
            Ok(handle) => {
                self.handle = Some(handle);
                true
            }
            Err(_) => false,
        }
    }

    fn submit(&mut self, job: SvgRasterJob) -> bool {
        if !self.ensure_spawned() {
            return false;
        }
        self.shared
            .latest_generation
            .store(job.generation, Ordering::Release);
        {
            let mut pending = self
                .shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending.job = Some(job);
            self.shared.cv.notify_one();
        }
        true
    }

    fn cancel(&self, new_generation: u64) {
        self.shared
            .latest_generation
            .store(new_generation, Ordering::Release);
        {
            let mut pending = self
                .shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending.job = None;
        }
        if let Ok(mut result) = self.shared.result.lock() {
            *result = None;
        }
    }

    fn take_result(&self) -> Option<SvgRasterOutcome> {
        self.shared
            .result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }
}

impl Drop for SvgZoomWorker {
    fn drop(&mut self) {
        {
            let mut pending = self
                .shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending.shutdown = true;
            pending.job = None;
            self.shared.cv.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn svg_worker_loop(shared: Arc<WorkerShared>, notify: Arc<dyn Fn() + Send + Sync>) {
    loop {
        let job = {
            let mut pending = shared.pending.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if pending.shutdown {
                    return;
                }
                if let Some(job) = pending.job.take() {
                    break job;
                }
                pending = shared.cv.wait(pending).unwrap_or_else(|e| e.into_inner());
            }
        };

        if job.generation != shared.latest_generation.load(Ordering::Acquire) {
            continue;
        }

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut rendered = job.source.rasterize_region(job.region)?;
            if !job.color_target.is_srgb() {
                let transform =
                    crate::codec::color::compile_rgba_transform(None, &job.color_target);
                transform.apply_in_place(&mut rendered.rgba);
            }
            Ok(rendered)
        }))
        .unwrap_or_else(|_| Err("SVG zoom rasterizer panicked".to_owned()));

        if job.generation != shared.latest_generation.load(Ordering::Acquire) {
            continue;
        }

        let should_notify = {
            let mut slot = shared.result.lock().unwrap_or_else(|e| e.into_inner());
            if slot
                .as_ref()
                .is_none_or(|existing| existing.generation <= job.generation)
            {
                *slot = Some(SvgRasterOutcome {
                    generation: job.generation,
                    source: job.source,
                    result,
                });
                true
            } else {
                false
            }
        };

        if should_notify {
            notify();
        }
    }
}

pub(super) struct SvgZoomState {
    generation: u64,
    displayed: Option<(Arc<SvgVectorSource>, SvgZoomRegion)>,
    in_flight: Option<(Arc<SvgVectorSource>, SvgZoomRegion)>,
    pending: Option<(Arc<SvgVectorSource>, SvgZoomRegion)>,
    pub(super) debounce_at: Option<Instant>,
    worker: SvgZoomWorker,
}

impl SvgZoomState {
    pub(super) fn new(on_ready: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            generation: 0,
            displayed: None,
            in_flight: None,
            pending: None,
            debounce_at: None,
            worker: SvgZoomWorker::new(on_ready),
        }
    }
}

impl QuicklimeApp {
    fn active_svg_source(&self) -> Option<Arc<SvgVectorSource>> {
        if self.ui_state.crop.is_some()
            || self.ui_state.censor.is_some()
            || self.ui_state.color_adjust.is_some()
        {
            return None;
        }
        if self
            .edit
            .session
            .as_ref()
            .is_some_and(|session| !session.is_at_initial())
        {
            return None;
        }
        if self.edit.anim_edit.is_some() {
            return None;
        }
        let img = self.media.active_image.as_ref()?;
        let source = img.svg.as_ref()?;
        if let Some(frame) = &self.media.active_displayed_frame
            && [frame.width, frame.height] != source.base_size()
        {
            return None;
        }
        Some(Arc::clone(source))
    }

    pub(super) fn cancel_and_clear_svg_zoom(&mut self) {
        self.svg_zoom.generation = self.svg_zoom.generation.wrapping_add(1);
        self.svg_zoom.worker.cancel(self.svg_zoom.generation);
        self.svg_zoom.displayed = None;
        self.svg_zoom.in_flight = None;
        self.svg_zoom.pending = None;
        self.svg_zoom.debounce_at = None;
        if let Some(gpu) = &mut self.gpu {
            gpu.frame_renderer.viewport_mut().clear_vector_detail();
        }
    }

    pub(super) fn sync_svg_zoom_state(&mut self) {
        let Some(source) = self.active_svg_source() else {
            let has_state = self.svg_zoom.displayed.is_some()
                || self.svg_zoom.in_flight.is_some()
                || self.svg_zoom.pending.is_some()
                || self.svg_zoom.debounce_at.is_some()
                || self
                    .gpu
                    .as_ref()
                    .is_some_and(|g| g.frame_renderer.viewport().has_vector_detail());
            if has_state {
                self.cancel_and_clear_svg_zoom();
            }
            return;
        };

        let rect = self.camera.last_viewport_rect;
        if !rect.is_valid() {
            return;
        }

        let transform = self.camera.transform;
        if !transform.zoom.is_finite() || transform.zoom <= SVG_RERASTER_MIN_ZOOM {
            let has_state = self.svg_zoom.displayed.is_some()
                || self.svg_zoom.in_flight.is_some()
                || self.svg_zoom.pending.is_some()
                || self.svg_zoom.debounce_at.is_some()
                || self
                    .gpu
                    .as_ref()
                    .is_some_and(|g| g.frame_renderer.viewport().has_vector_detail());
            if has_state {
                self.cancel_and_clear_svg_zoom();
            }
            return;
        }

        let vp_size = [rect.width, rect.height];
        let Some((vis_min, vis_max)) = compute_visible_image_rect(
            source.base_size(),
            vp_size,
            transform.pan_offset,
            transform.zoom,
            transform.smooth,
        ) else {
            return;
        };

        if let Some((disp_src, disp_region)) = &self.svg_zoom.displayed
            && (!Arc::ptr_eq(disp_src, &source) || !disp_region.is_scale_reusable(transform.zoom))
        {
            self.svg_zoom.displayed = None;
            if let Some(gpu) = &mut self.gpu {
                gpu.frame_renderer.viewport_mut().clear_vector_detail();
            }
        }

        if let Some((disp_src, disp_region)) = &self.svg_zoom.displayed
            && Arc::ptr_eq(disp_src, &source)
            && disp_region.covers_visible(vis_min, vis_max, transform.zoom)
        {
            if self.svg_zoom.pending.is_some()
                || self.svg_zoom.in_flight.is_some()
                || self.svg_zoom.debounce_at.is_some()
            {
                self.svg_zoom.generation = self.svg_zoom.generation.wrapping_add(1);
                self.svg_zoom.worker.cancel(self.svg_zoom.generation);
                self.svg_zoom.pending = None;
                self.svg_zoom.in_flight = None;
                self.svg_zoom.debounce_at = None;
            }
            return;
        }

        if let Some((flt_src, flt_region)) = &self.svg_zoom.in_flight
            && Arc::ptr_eq(flt_src, &source)
            && flt_region.covers_visible(vis_min, vis_max, transform.zoom)
        {
            self.svg_zoom.pending = None;
            self.svg_zoom.debounce_at = None;
            return;
        }

        if let Some((pend_src, pend_region)) = &self.svg_zoom.pending
            && Arc::ptr_eq(pend_src, &source)
            && pend_region.covers_visible(vis_min, vis_max, transform.zoom)
        {
            return;
        }

        let max_tex_dim = self.gpu.as_ref().map_or(SVG_MAX_TEXTURE_DIM, |g| {
            g.device.limits().max_texture_dimension_2d
        });
        let Some(region) = compute_svg_zoom_region(
            source.base_size(),
            vp_size,
            transform.pan_offset,
            transform.zoom,
            transform.smooth,
            max_tex_dim,
        ) else {
            return;
        };

        self.svg_zoom.pending = Some((source, region));
        self.svg_zoom.debounce_at = Some(Instant::now() + SVG_RERASTER_DEBOUNCE);
    }

    pub(super) fn dispatch_pending_svg_reraster(&mut self) {
        self.svg_zoom.debounce_at = None;
        let Some((source, region)) = self.svg_zoom.pending.take() else {
            return;
        };
        if !self
            .active_svg_source()
            .is_some_and(|active| Arc::ptr_eq(&active, &source))
        {
            return;
        }

        self.svg_zoom.generation = self.svg_zoom.generation.wrapping_add(1);
        let generation = self.svg_zoom.generation;
        if self.svg_zoom.worker.submit(SvgRasterJob {
            generation,
            source: Arc::clone(&source),
            region,
            color_target: self.color_target.clone(),
        }) {
            self.svg_zoom.in_flight = Some((source, region));
        }
    }

    pub(super) fn handle_svg_raster_ready(&mut self) {
        let Some(outcome) = self.svg_zoom.worker.take_result() else {
            return;
        };
        if outcome.generation != self.svg_zoom.generation {
            return;
        }
        self.svg_zoom.in_flight = None;

        let Some(active) = self.active_svg_source() else {
            return;
        };
        if !Arc::ptr_eq(&active, &outcome.source) {
            return;
        }
        if self.camera.transform.zoom <= SVG_RERASTER_MIN_ZOOM {
            return;
        }

        let Ok(raster) = outcome.result else {
            return;
        };
        if !raster.region.is_scale_reusable(self.camera.transform.zoom) {
            self.request_redraw();
            return;
        }

        if let Some(gpu) = &mut self.gpu
            && gpu
                .frame_renderer
                .viewport_mut()
                .set_vector_detail(
                    &gpu.device,
                    &gpu.queue,
                    raster.region.origin,
                    raster.region.size,
                    raster.region.tex_size[0],
                    raster.region.tex_size[1],
                    &raster.rgba,
                )
                .is_ok()
        {
            self.svg_zoom.displayed = Some((outcome.source, raster.region));
            self.request_redraw();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::{SvgRasterJob, SvgZoomWorker};
    use crate::codec::{compute_svg_zoom_region, decode_bytes};

    #[test]
    fn worker_cancels_stale_generation_and_delivers_latest() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
            <rect width="100" height="100" fill="rgb(20, 40, 80)"/>
            <circle cx="50" cy="50" r="30" fill="rgb(240, 200, 60)"/>
        </svg>"#;
        let decoded = decode_bytes(svg, Some("svg")).expect("decode svg");
        let source = decoded.svg.expect("retained svg vector source");

        let (tx, rx) = mpsc::channel();
        let mut worker = SvgZoomWorker::new(move || {
            let _ = tx.send(());
        });

        let region_a = compute_svg_zoom_region([100, 100], [400, 400], [0.0, 0.0], 4.0, true, 4096)
            .expect("region A");
        let region_b = compute_svg_zoom_region([100, 100], [400, 400], [0.0, 0.0], 8.0, true, 4096)
            .expect("region B");

        assert!(worker.submit(SvgRasterJob {
            generation: 1,
            source: Arc::clone(&source),
            region: region_a,
            color_target: super::OutputColorProfile::srgb(),
        }));
        worker.cancel(2);
        assert!(worker.submit(SvgRasterJob {
            generation: 3,
            source: Arc::clone(&source),
            region: region_b,
            color_target: super::OutputColorProfile::srgb(),
        }));

        let deadline = Instant::now() + Duration::from_secs(3);
        let outcome = loop {
            if let Some(out) = worker.take_result()
                && out.generation == 3
            {
                break out;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for SVG zoom worker"
            );
            let _ = rx.recv_timeout(remaining);
        };

        let raster = outcome.result.expect("svg zoom rasterization succeeded");
        assert_eq!(raster.region, region_b);
        assert_eq!(
            raster.rgba.len(),
            (region_b.tex_size[0] * region_b.tex_size[1] * 4) as usize
        );
    }
}
