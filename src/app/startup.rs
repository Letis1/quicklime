use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::cache::cache_key_for;
use crate::codec::DecodedImage;
use crate::platform;
use crate::source::{is_archive_path, normalized_path_id};
use crate::ui;

use super::{AppEvent, QuicklimeApp, absolutize_path};

pub(super) struct StartupFastDecode {
    generation: u64,
    path: PathBuf,
    byte_size: u64,
    result: Result<Arc<DecodedImage>, String>,
}

pub(super) struct StartupState {
    pub(super) pending_fallback_fonts: Arc<Mutex<Option<ui::LoadedFallbackFonts>>>,
    pub(super) fast_decode: Arc<(Mutex<Option<StartupFastDecode>>, Condvar)>,
    pub(super) fast_in_flight: Arc<AtomicBool>,
    pub(super) fast_target: Option<(u64, PathBuf, u64)>,
    pub(super) fast_opened_image: Option<(PathBuf, u64, Arc<DecodedImage>)>,
}

impl StartupState {
    pub(super) fn new(pending_fallback_fonts: Arc<Mutex<Option<ui::LoadedFallbackFonts>>>) -> Self {
        Self {
            pending_fallback_fonts,
            fast_decode: Arc::new((Mutex::new(None), Condvar::new())),
            fast_in_flight: Arc::new(AtomicBool::new(false)),
            fast_target: None,
            fast_opened_image: None,
        }
    }
}

impl QuicklimeApp {
    pub(super) fn start_startup_open(&mut self, path: PathBuf) {
        self.open_path_immediate(path.clone());
        if is_archive_path(&path) && !path.is_dir() {
            return;
        }
        let abs_path = absolutize_path(&path);
        let Ok(meta) = std::fs::metadata(&abs_path) else {
            return;
        };
        if !meta.is_file() {
            return;
        }

        let byte_size = meta.len();
        let file_name = abs_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        self.ui_state.active_path = Some(abs_path.clone());
        self.ui_state.display_name = file_name;
        self.ui_state.file_size = Some(byte_size);
        self.ui_state.fs_metadata = platform::query_filesystem_metadata(&abs_path);

        let generation = self.source.open_generation;
        let ext = abs_path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        let fast_slot = Arc::clone(&self.startup.fast_decode);
        let in_flight = Arc::clone(&self.startup.fast_in_flight);
        let proxy = self.proxy.clone();
        self.startup.fast_target = Some((generation, abs_path.clone(), byte_size));
        in_flight.store(true, Ordering::Release);

        let spawn_res = std::thread::Builder::new()
            .name("quicklime-fast-open".to_owned())
            .spawn(move || {
                let result = (|| -> Result<Arc<DecodedImage>, String> {
                    let bytes = crate::source::folder::read_bytes_with_limit(
                        &abs_path,
                        crate::source::folder::MAX_ENCODED_FILE_BYTES,
                    )
                    .map_err(|err| err.to_string())?;
                    let decoded = crate::codec::decode_bytes(&bytes, ext.as_deref())?;
                    Ok(Arc::new(decoded))
                })();

                if let Ok(mut guard) = fast_slot.0.lock() {
                    *guard = Some(StartupFastDecode {
                        generation,
                        path: abs_path,
                        byte_size,
                        result,
                    });
                }
                in_flight.store(false, Ordering::Release);
                fast_slot.1.notify_all();
                let _ = proxy.send_event(AppEvent::StartupFastDecodeReady);
            });
        if spawn_res.is_err() {
            self.startup.fast_target = None;
            self.startup.fast_in_flight.store(false, Ordering::Release);
        }
    }

    pub(super) fn startup_fast_decode_matches(&self, path: &Path, byte_size: u64) -> bool {
        if !self.startup.fast_in_flight.load(Ordering::Acquire) {
            return false;
        }
        self.startup
            .fast_target
            .as_ref()
            .is_some_and(|(target_gen, target_path, target_size)| {
                *target_gen == self.source.open_generation
                    && *target_size == byte_size
                    && normalized_path_id(target_path) == normalized_path_id(path)
            })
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
        let mut guard = self.startup.fast_decode.0.lock().ok()?;
        let ready = guard.take()?;
        self.startup.fast_target = None;
        if ready.generation == self.source.open_generation {
            Some(ready)
        } else {
            None
        }
    }

    pub(super) fn apply_startup_fast_decode_if_ready(&mut self) {
        if self.media.active_image.is_some() {
            let _ = self.take_matching_fast_decode();
            return;
        }
        let Some(ready) = self.take_matching_fast_decode() else {
            return;
        };
        match ready.result {
            Ok(decoded) => {
                if let Some(source) = &self.source.source {
                    let still_active = source
                        .entry_path(self.source.active_index)
                        .is_some_and(|p| normalized_path_id(&p) == normalized_path_id(&ready.path))
                        && source
                            .entry_meta(self.source.active_index)
                            .is_some_and(|m| m.byte_size == Some(ready.byte_size));
                    if still_active {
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
                    }
                } else {
                    self.startup.fast_opened_image =
                        Some((ready.path, ready.byte_size, Arc::clone(&decoded)));
                    self.activate_decoded_image(decoded);
                    self.update_window_title();
                    self.request_redraw();
                }
            }
            Err(_) => {
                if let Some(source) = &self.source.source
                    && self.media.active_image.is_none()
                {
                    let still_active = source
                        .entry_path(self.source.active_index)
                        .is_some_and(|p| normalized_path_id(&p) == normalized_path_id(&ready.path))
                        && source
                            .entry_meta(self.source.active_index)
                            .is_some_and(|m| m.byte_size == Some(ready.byte_size));
                    if still_active {
                        self.cache.request_and_prefetch(
                            source,
                            self.source.source_id,
                            self.source.active_index,
                        );
                    }
                }
            }
        }
    }

    pub(super) fn wait_and_apply_startup_fast_decode(&mut self, timeout: Duration) {
        if self.media.active_image.is_some() {
            return;
        }
        if self.startup.fast_in_flight.load(Ordering::Acquire) {
            let deadline = Instant::now() + timeout;
            if let Ok(mut guard) = self.startup.fast_decode.0.lock() {
                while guard.is_none() && self.startup.fast_in_flight.load(Ordering::Acquire) {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        break;
                    }
                    let (next_guard, wait_res) = self
                        .startup
                        .fast_decode
                        .1
                        .wait_timeout(guard, rem)
                        .unwrap_or_else(|e| e.into_inner());
                    guard = next_guard;
                    if wait_res.timed_out() {
                        break;
                    }
                }
            }
        }
        self.apply_startup_fast_decode_if_ready();
    }
}
