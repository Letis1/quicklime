use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};

use crate::cache::cache_key_for;
use crate::codec::{DecodedFrame, DecodedImage};
use crate::platform;
use crate::source::{
    EntryRevision, ImageSource, is_archive_path, is_video_path, normalized_path_id,
};
use crate::ui;

use super::gpu::{GpuBootstrap, PrewarmedGpu};
use super::{AppEvent, QuicklimeApp, absolutize_path};

pub(super) struct StartupFastDecode {
    generation: u64,
    path: PathBuf,
    revision: EntryRevision,
    result: Result<Arc<DecodedImage>, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OverlayPreviewAction {
    Skip,
    Set,
    Clear,
}

pub(super) struct StartupState {
    pub(super) gpu_bootstrap: Option<GpuBootstrap>,
    pub(super) pending_gpu: Option<Result<PrewarmedGpu, String>>,
    pub(super) paint_overlay: Option<platform::StartupPaintOverlay>,
    pub(super) last_overlay_frame: Option<Weak<DecodedFrame>>,
    pub(super) window_revealed: bool,
    pub(super) first_gpu_frame_presented: bool,
    pub(super) pending_fallback_fonts: Arc<Mutex<Option<ui::LoadedFallbackFonts>>>,
    pub(super) fast_decode: Arc<(Mutex<Option<StartupFastDecode>>, Condvar)>,
    pub(super) fast_in_flight: Arc<AtomicBool>,
    pub(super) fast_target: Option<(u64, PathBuf, EntryRevision)>,
    pub(super) fast_opened_image: Option<(PathBuf, EntryRevision, Arc<DecodedImage>)>,
}

impl StartupState {
    pub(super) fn new(
        pending_fallback_fonts: Arc<Mutex<Option<ui::LoadedFallbackFonts>>>,
        gpu_bootstrap: Option<GpuBootstrap>,
    ) -> Self {
        Self {
            gpu_bootstrap,
            pending_gpu: None,
            paint_overlay: None,
            last_overlay_frame: None,
            window_revealed: false,
            first_gpu_frame_presented: false,
            pending_fallback_fonts,
            fast_decode: Arc::new((Mutex::new(None), Condvar::new())),
            fast_in_flight: Arc::new(AtomicBool::new(false)),
            fast_target: None,
            fast_opened_image: None,
        }
    }

    pub(super) fn plan_overlay_preview_update(
        &mut self,
        frame: Option<&Arc<DecodedFrame>>,
    ) -> OverlayPreviewAction {
        match frame {
            Some(frame) => {
                if self
                    .last_overlay_frame
                    .as_ref()
                    .and_then(Weak::upgrade)
                    .is_some_and(|prev| Arc::ptr_eq(&prev, frame))
                {
                    return OverlayPreviewAction::Skip;
                }
                self.last_overlay_frame = Some(Arc::downgrade(frame));
                OverlayPreviewAction::Set
            }
            None => {
                if self.last_overlay_frame.take().is_some() {
                    OverlayPreviewAction::Clear
                } else {
                    OverlayPreviewAction::Skip
                }
            }
        }
    }

    pub(super) fn matches(
        &self,
        open_generation: u64,
        path: &Path,
        revision: EntryRevision,
    ) -> bool {
        if !self.fast_in_flight.load(Ordering::Acquire) {
            return false;
        }
        self.fast_target
            .as_ref()
            .is_some_and(|(target_gen, target_path, target_rev)| {
                *target_gen == open_generation
                    && *target_rev == revision
                    && normalized_path_id(target_path) == normalized_path_id(path)
            })
    }
}

struct FastDecodeCompletionGuard<N: FnOnce()> {
    generation: u64,
    path: Option<PathBuf>,
    initial_revision: EntryRevision,
    fast_slot: Arc<(Mutex<Option<StartupFastDecode>>, Condvar)>,
    in_flight: Arc<AtomicBool>,
    on_ready: Option<N>,
}

impl<N: FnOnce()> FastDecodeCompletionGuard<N> {
    fn publish(mut self, revision: EntryRevision, result: Result<Arc<DecodedImage>, String>) {
        if let Some(path) = self.path.take() {
            let mut guard = self.fast_slot.0.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(StartupFastDecode {
                generation: self.generation,
                path,
                revision,
                result,
            });
            self.in_flight.store(false, Ordering::Release);
            self.fast_slot.1.notify_all();
            drop(guard);
            if let Some(on_ready) = self.on_ready.take() {
                on_ready();
            }
        }
    }
}

impl<N: FnOnce()> Drop for FastDecodeCompletionGuard<N> {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let mut guard = self.fast_slot.0.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(StartupFastDecode {
                generation: self.generation,
                path,
                revision: self.initial_revision,
                result: Err("decoder panicked during startup fast decode".to_owned()),
            });
            self.in_flight.store(false, Ordering::Release);
            self.fast_slot.1.notify_all();
            drop(guard);
            if let Some(on_ready) = self.on_ready.take() {
                on_ready();
            }
        }
    }
}

fn run_startup_fast_decode<F, N>(
    generation: u64,
    path: PathBuf,
    initial_revision: EntryRevision,
    fast_slot: Arc<(Mutex<Option<StartupFastDecode>>, Condvar)>,
    in_flight: Arc<AtomicBool>,
    decode: F,
    on_ready: N,
) where
    F: FnOnce(&Path) -> Result<(Arc<DecodedImage>, EntryRevision), String>,
    N: FnOnce(),
{
    let guard = FastDecodeCompletionGuard {
        generation,
        path: Some(path.clone()),
        initial_revision,
        fast_slot,
        in_flight,
        on_ready: Some(on_ready),
    };
    let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decode(&path))) {
        Ok(Ok((decoded, revision))) => (revision, Ok(decoded)),
        Ok(Err(err)) => (initial_revision, Err(err)),
        Err(_) => (
            initial_revision,
            Err("decoder panicked during startup fast decode".to_owned()),
        ),
    };
    guard.publish(outcome.0, outcome.1);
}

impl QuicklimeApp {
    pub(super) fn start_startup_open(&mut self, path: PathBuf) {
        self.open_path_immediate(path.clone());
        if is_archive_path(&path) && !path.is_dir() {
            return;
        }
        let abs_path = absolutize_path(&path);
        if is_video_path(&abs_path) {
            return;
        }
        let Ok(meta) = std::fs::metadata(&abs_path) else {
            return;
        };
        if !meta.is_file() {
            return;
        }

        let byte_size = meta.len();
        let initial_revision = EntryRevision {
            byte_size,
            modified: meta.modified().ok(),
        };
        let file_name = abs_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        self.ui_state.active_path = Some(abs_path.clone());
        self.ui_state.display_name = file_name;
        self.ui_state.file_size = Some(byte_size);
        if self.ui_state.info_panel_open {
            self.ui_state.fs_metadata = platform::query_filesystem_metadata(&abs_path);
        }

        let generation = self.source.open_generation;
        let ext = abs_path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        let fast_slot = Arc::clone(&self.startup.fast_decode);
        let in_flight = Arc::clone(&self.startup.fast_in_flight);
        let color_target = self.color_target.clone();
        let proxy = self.proxy.clone();
        self.startup.fast_target = Some((generation, abs_path.clone(), initial_revision));
        in_flight.store(true, Ordering::Release);

        let spawn_res = std::thread::Builder::new()
            .name("quicklime-fast-open".to_owned())
            .spawn(move || {
                run_startup_fast_decode(
                    generation,
                    abs_path,
                    initial_revision,
                    fast_slot,
                    in_flight,
                    |path| {
                        let (bytes, revision) =
                            crate::source::folder::read_bytes_and_revision_with_limit(
                                path,
                                crate::source::folder::MAX_ENCODED_FILE_BYTES,
                            )
                            .map_err(|err| err.to_string())?;
                        let decoded = crate::codec::decode_bytes_with_profile(
                            &bytes,
                            ext.as_deref(),
                            &color_target,
                        )?;
                        Ok((Arc::new(decoded), revision))
                    },
                    move || {
                        let _ = proxy.send_event(AppEvent::StartupFastDecodeReady);
                    },
                );
            });
        if spawn_res.is_err() {
            self.startup.fast_target = None;
            self.startup.fast_in_flight.store(false, Ordering::Release);
        }
    }

    pub(super) fn startup_fast_decode_matches(&self, path: &Path, revision: EntryRevision) -> bool {
        self.startup
            .matches(self.source.open_generation, path, revision)
    }

    pub(super) fn startup_fast_decode_matches_entry(
        &self,
        source: &dyn ImageSource,
        index: usize,
    ) -> bool {
        source.entry_meta(index).and_then(|m| m.byte_size).is_some()
            && source
                .entry_path(index)
                .is_some_and(|p| self.startup_fast_decode_matches(&p, source.entry_revision(index)))
    }

    pub(super) fn apply_pending_fallback_fonts(&mut self) -> bool {
        let loaded = self
            .startup
            .pending_fallback_fonts
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        let Some(fonts) = loaded else {
            return false;
        };
        ui::install_fallback_fonts(&self.egui_ctx, fonts);
        true
    }

    pub(super) fn take_matching_fast_decode(&mut self) -> Option<StartupFastDecode> {
        let mut guard = self
            .startup
            .fast_decode
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ready = guard.take()?;
        self.startup.fast_target = None;
        if ready.generation == self.source.open_generation {
            Some(ready)
        } else {
            None
        }
    }

    pub(super) fn apply_startup_fast_decode_if_ready(&mut self) {
        if self.media.active_image.is_some() || self.media.video_player.is_some() {
            let _ = self.take_matching_fast_decode();
            return;
        }
        let Some(ready) = self.take_matching_fast_decode() else {
            return;
        };
        match ready.result {
            Ok(decoded) => {
                if let Some(source) = self.source.source.clone() {
                    let same_path = source
                        .entry_path(self.source.active_index)
                        .is_some_and(|p| normalized_path_id(&p) == normalized_path_id(&ready.path));
                    let same_revision = source
                        .entry_meta(self.source.active_index)
                        .and_then(|m| m.byte_size)
                        .is_some()
                        && source.entry_revision(self.source.active_index) == ready.revision;
                    if same_path && same_revision && decoded.color_target == self.color_target {
                        if let Some(key) = cache_key_for(
                            source.as_ref(),
                            self.source.source_id,
                            self.source.active_index,
                        ) {
                            self.cache.insert(key, Arc::clone(&decoded));
                        }
                        self.activate_decoded_image(decoded);
                        self.update_window_title();
                        self.request_redraw();
                    } else if same_path
                        && self.media.active_image.is_none()
                        && self.media.video_player.is_none()
                    {
                        self.cache.request_and_prefetch(
                            &source,
                            self.source.source_id,
                            self.source.active_index,
                        );
                    }
                } else {
                    self.startup.fast_opened_image =
                        Some((ready.path, ready.revision, Arc::clone(&decoded)));
                    self.activate_decoded_image(decoded);
                    self.update_window_title();
                    self.request_redraw();
                }
            }
            Err(_) => {
                if let Some(source) = self.source.source.clone()
                    && self.media.active_image.is_none()
                    && self.media.video_player.is_none()
                    && source
                        .entry_path(self.source.active_index)
                        .is_some_and(|p| normalized_path_id(&p) == normalized_path_id(&ready.path))
                {
                    self.cache.request_and_prefetch(
                        &source,
                        self.source.source_id,
                        self.source.active_index,
                    );
                }
            }
        }
    }

    pub(super) fn startup_chrome_layout_for_scale(
        &self,
        scale_factor: f32,
    ) -> platform::StartupChromeLayout {
        platform::StartupChromeLayout {
            scale_factor,
            fullscreen: self.ui_state.fullscreen,
            files_sidebar_open: self.ui_state.files_sidebar_open,
            files_sidebar_width: self.ui_state.files_sidebar_width,
            info_panel_open: self.ui_state.info_panel_open,
            info_panel_width: self.ui_state.info_panel_width,
            zoom_mode: self.camera.zoom_mode,
            smooth_scaling: self.camera.smooth_scaling,
        }
    }

    pub(super) fn startup_chrome_layout(&self) -> platform::StartupChromeLayout {
        self.startup_chrome_layout_for_scale(self.window_scale_factor())
    }

    pub(super) fn sync_startup_overlay_preview(&mut self) {
        if self.startup.paint_overlay.is_none() {
            self.startup.last_overlay_frame = None;
            return;
        }
        let action = self
            .startup
            .plan_overlay_preview_update(self.media.active_displayed_frame.as_ref());
        let Some(overlay) = &self.startup.paint_overlay else {
            return;
        };
        match action {
            OverlayPreviewAction::Skip => {}
            OverlayPreviewAction::Set => {
                if let Some(frame) = &self.media.active_displayed_frame {
                    overlay.set_preview_frame(
                        frame.width,
                        frame.height,
                        &frame.rgba,
                        self.startup.window_revealed,
                    );
                }
            }
            OverlayPreviewAction::Clear => {
                overlay.clear_preview_frame();
            }
        }
    }

    pub(super) fn initial_ui_needs_fallback_fonts(&self) -> bool {
        let has_non_ascii = |s: &str| !s.is_ascii();
        self.ui_state
            .display_name
            .as_deref()
            .is_some_and(has_non_ascii)
            || self
                .ui_state
                .source_label
                .as_deref()
                .is_some_and(has_non_ascii)
            || self
                .ui_state
                .active_path
                .as_deref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .is_some_and(has_non_ascii)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn startup_fast_decode_panic_clears_in_flight_and_notifies_waiter() {
        let fast_slot = Arc::new((Mutex::new(None::<StartupFastDecode>), Condvar::new()));
        let in_flight = Arc::new(AtomicBool::new(true));
        let notified = Arc::new(AtomicUsize::new(0));
        let rev = EntryRevision {
            byte_size: 128,
            modified: Some(UNIX_EPOCH + Duration::from_secs(10)),
        };

        let waiter_slot = Arc::clone(&fast_slot);
        let waiter_flag = Arc::clone(&in_flight);
        let waiter = std::thread::spawn(move || {
            let mut guard = waiter_slot.0.lock().unwrap_or_else(|e| e.into_inner());
            while guard.is_none() && waiter_flag.load(Ordering::Acquire) {
                guard = waiter_slot.1.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
            guard.as_ref().map(|r| r.result.is_err())
        });

        let worker_slot = Arc::clone(&fast_slot);
        let worker_flag = Arc::clone(&in_flight);
        let worker_notified = Arc::clone(&notified);
        let worker = std::thread::spawn(move || {
            run_startup_fast_decode(
                7,
                PathBuf::from("corrupt.png"),
                rev,
                worker_slot,
                worker_flag,
                |_path| -> Result<(Arc<DecodedImage>, EntryRevision), String> {
                    panic!("simulated decoder panic");
                },
                move || {
                    worker_notified.fetch_add(1, Ordering::SeqCst);
                },
            );
        });

        worker.join().expect("worker thread join");
        assert!(!in_flight.load(Ordering::Acquire));
        assert_eq!(notified.load(Ordering::SeqCst), 1);
        assert_eq!(waiter.join().expect("waiter join"), Some(true));
    }

    #[test]
    fn startup_fast_decode_matches_checks_modified_timestamp_when_size_is_identical() {
        let rev_a = EntryRevision {
            byte_size: 4096,
            modified: Some(UNIX_EPOCH + Duration::from_secs(100)),
        };
        let rev_b = EntryRevision {
            byte_size: 4096,
            modified: Some(UNIX_EPOCH + Duration::from_secs(200)),
        };

        let mut startup = StartupState::new(Arc::new(Mutex::new(None)), None);
        let path = PathBuf::from("same_size.png");
        startup.fast_target = Some((3, path.clone(), rev_a));
        startup.fast_in_flight.store(true, Ordering::Release);

        assert!(startup.matches(3, &path, rev_a));
        assert!(!startup.matches(3, &path, rev_b));
        assert!(!startup.matches(4, &path, rev_a));
    }

    #[test]
    fn overlay_preview_plan_deduplicates_same_frame_and_clears_once() {
        let mut startup = StartupState::new(Arc::new(Mutex::new(None)), None);
        let frame_a = Arc::new(DecodedFrame {
            width: 2,
            height: 2,
            rgba: vec![0; 16],
            delay: Duration::ZERO,
        });
        let frame_b = Arc::new(DecodedFrame {
            width: 2,
            height: 2,
            rgba: vec![255; 16],
            delay: Duration::ZERO,
        });

        assert_eq!(
            startup.plan_overlay_preview_update(None),
            OverlayPreviewAction::Skip
        );
        assert_eq!(
            startup.plan_overlay_preview_update(Some(&frame_a)),
            OverlayPreviewAction::Set
        );
        assert_eq!(
            startup.plan_overlay_preview_update(Some(&frame_a)),
            OverlayPreviewAction::Skip
        );
        assert_eq!(
            startup.plan_overlay_preview_update(Some(&frame_b)),
            OverlayPreviewAction::Set
        );
        assert_eq!(
            startup.plan_overlay_preview_update(None),
            OverlayPreviewAction::Clear
        );
        assert_eq!(
            startup.plan_overlay_preview_update(None),
            OverlayPreviewAction::Skip
        );
    }
}
