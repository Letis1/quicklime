use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Fullscreen, Window, WindowId};

use crate::cache::{
    CacheKey, DEFAULT_CACHE_BUDGET_BYTES, DecodeError, ImageCache, SourceId, cache_key_for,
};
use crate::codec::jpeg_lossless::transform_jpeg_lossless;
use crate::codec::stream::AnimationStreamPlayer;
use crate::codec::{
    AnimatedFormat, DEFAULT_JPEG_QUALITY, DecodedFrame, DecodedImage, ImageMetadata, LoopCount,
    SaveFormat, encode_rgba_to_format, transform_animation, write_file_atomic,
};
use crate::ops::{
    AnimEditSession, CensorMode, CropRect, CropTransform, DeletedFileRecord, EditSession,
    FileUndoStack, Orientation, ResizeFilter, bake_monochrome_rgba, censor_rgba_region, crop_rgba,
    dirs_match, flip_horizontal, flip_vertical, next_index_after_delete, nudge_crop_rect,
    render_censor_preview_rgba, resize_rgba, rotate_90_ccw, rotate_90_cw, rotate_180,
    validate_rename_filename,
};
use crate::platform::{
    self, ClipboardContent, DragOutOutcome, FolderWatcher, RecycleOutcome, RestoreError,
    WallpaperStyle,
};
use crate::render::{
    CROP_VIEWPORT_PADDING_LOGICAL, FrameRenderer, MAX_ZOOM, MIN_ZOOM, ViewportRect,
    ViewportTransform, ZoomMode, clamp_pan_padded, compute_effective_zoom_padded,
    zoom_around_cursor,
};
use crate::settings::{self, MonitorRect, Settings, WindowRect, clamp_window_rect_to_monitors};
use crate::source::archive::{self, ArchiveOpenError};
use crate::source::{
    EntryId, EntryRevision, FolderSortOrder, FolderSource, ImageSource, MemorySource,
    SUPPORTED_ARCHIVE_EXTENSIONS, SUPPORTED_IMAGE_EXTENSIONS, SourceError, is_archive_path,
    normalized_path_id,
};
use crate::ui::{
    self, CensorUiState, CropUiState, DeleteConfirmState, PasswordPromptState,
    PermanentDeleteReason, RenameState, ResizeModalState, UiAction, UiState, UnsavedModalState,
    WindowsIntegrationState,
};

const INITIAL_WINDOW_SIZE: (f64, f64) = (1280.0, 800.0);
const MIN_WINDOW_SIZE: (f64, f64) = (480.0, 320.0);
const ZOOM_STEP_FACTOR: f32 = 1.18;

/// Custom user events routed through the `winit` event loop.
#[derive(Debug, Clone, Copy)]
pub enum AppEvent {
    DecodeReady,
    AnimFrameReady,
    FontsLoaded,
    StartupFastDecodeReady,
    SourceOpened,
    OpenFileDialog,
    StartDragOut,
    ClipboardEncoded,
    AnimEncoded,
    WallpaperFinished,
    FileOpFinished,
    FolderWatchDirty(SourceId),
    FolderRescanned,
}

struct FileOpOutcome {
    op_id: u64,
    source_id: SourceId,
    folder_dir: PathBuf,
    kind: FileOpResultKind,
}

enum FileOpResultKind {
    Recycle {
        entry_id: EntryId,
        revision: EntryRevision,
        path: PathBuf,
        display_name: String,
        file_size: Option<u64>,
        result: Result<RecycleOutcome, String>,
    },
    PermanentDelete {
        entry_id: EntryId,
        display_name: String,
        result: Result<(), String>,
    },
    Restore {
        record: DeletedFileRecord,
        result: Result<PathBuf, RestoreError>,
    },
    Rename {
        old_id: EntryId,
        old_key: CacheKey,
        new_name: String,
        result: Result<PathBuf, String>,
    },
}

struct StartupFastDecode {
    generation: u64,
    path: PathBuf,
    byte_size: u64,
    result: Result<Arc<DecodedImage>, String>,
}

type FolderRescanResults = Arc<Mutex<Vec<(SourceId, Result<FolderSource, String>)>>>;

struct ClipboardEncodedResult {
    seq: u64,
    width: u32,
    height: u32,
    toast_override: Option<String>,
    payload: Result<(Vec<u8>, Vec<u8>), String>,
}

#[derive(Debug, Clone)]
enum PendingUnsavedAction {
    StepEntry(isize),
    SelectEntry(usize),
    OpenPath(PathBuf),
    PasteImage,
    CloseWindow,
}

enum DragOutFile {
    Existing(PathBuf),
    Staged { file: PathBuf, stage_dir: PathBuf },
    CachedAnim(PathBuf),
}

impl DragOutFile {
    fn path(&self) -> &Path {
        match self {
            Self::Existing(path) | Self::Staged { file: path, .. } | Self::CachedAnim(path) => path,
        }
    }
}

#[derive(Debug, Clone)]
struct JpegLosslessPlan {
    source_bytes: Option<Arc<[u8]>>,
    current: Option<(Orientation, Option<CropRect>)>,
    undo: Vec<Option<(Orientation, Option<CropRect>)>>,
    redo: Vec<Option<(Orientation, Option<CropRect>)>>,
}

impl JpegLosslessPlan {
    fn new() -> Self {
        Self {
            source_bytes: None,
            current: Some((Orientation::IDENTITY, None)),
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    fn push_orientation(&mut self, op: CropTransform) {
        self.undo.push(self.current);
        self.redo.clear();
        self.current = self.current.map(|(ori, crop)| (ori.compose(op), crop));
    }

    fn push_crop(&mut self, rect: CropRect) {
        self.undo.push(self.current);
        self.redo.clear();
        self.current = match self.current {
            Some((ori, None)) if ori.is_identity() => Some((Orientation::IDENTITY, Some(rect))),
            _ => None,
        };
    }

    fn push_lossy(&mut self) {
        self.undo.push(self.current);
        self.redo.clear();
        self.current = None;
    }

    fn undo(&mut self) {
        if let Some(prev) = self.undo.pop() {
            self.redo.push(self.current);
            self.current = prev;
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(self.current);
            self.current = next;
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum PixelEditKind {
    Orientation(CropTransform),
    Crop(CropRect),
    Lossy,
}

struct AnimStagedResult {
    orientation: Orientation,
    monochrome: bool,
    format: AnimatedFormat,
    bytes: Arc<[u8]>,
    staged_file: PathBuf,
    stage_dir: PathBuf,
}

struct AnimEncodeOutcome {
    generation: u64,
    orientation: Orientation,
    monochrome: bool,
    format: AnimatedFormat,
    result: Result<(Arc<[u8]>, PathBuf, PathBuf), String>,
}

struct OpenOutcome {
    generation: u64,
    path: PathBuf,
    result: OpenResult,
}

enum OpenResult {
    Folder(Result<(FolderSource, usize, bool), String>),
    Archive {
        explicit_password: Option<String>,
        resume_entry_index: Option<usize>,
        result: Result<Arc<dyn ImageSource>, ArchiveOpenError>,
    },
}

#[derive(Debug, Clone, Copy, Default)]
struct AnimPlayback {
    frame_index: usize,
    playing: bool,
    loops_done: u32,
    completed: bool,
    next_frame_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AnimTick {
    frame_changed: bool,
    playback_changed: bool,
    next_deadline: Option<Instant>,
}

impl AnimPlayback {
    fn reset_for_image(
        frame_count: usize,
        first_delay: Duration,
        is_multi_page: bool,
        now: Instant,
    ) -> Self {
        if frame_count > 1 && !is_multi_page {
            Self {
                frame_index: 0,
                playing: true,
                loops_done: 0,
                completed: false,
                next_frame_at: Some(now + first_delay),
            }
        } else {
            Self::default()
        }
    }

    fn tick(&mut self, now: Instant, frames: &[DecodedFrame], loop_count: LoopCount) -> AnimTick {
        if !self.playing || frames.len() <= 1 {
            return AnimTick {
                frame_changed: false,
                playback_changed: false,
                next_deadline: None,
            };
        }

        let Some(deadline) = self.next_frame_at else {
            return AnimTick {
                frame_changed: false,
                playback_changed: false,
                next_deadline: None,
            };
        };

        if now < deadline {
            return AnimTick {
                frame_changed: false,
                playback_changed: false,
                next_deadline: Some(deadline),
            };
        }

        let next_idx = self.frame_index + 1;
        if next_idx >= frames.len() {
            self.loops_done += 1;
            if let LoopCount::Finite(max_loops) = loop_count
                && self.loops_done >= max_loops
            {
                self.playing = false;
                self.completed = true;
                self.next_frame_at = None;
                return AnimTick {
                    frame_changed: false,
                    playback_changed: true,
                    next_deadline: None,
                };
            }
            self.frame_index = 0;
        } else {
            self.frame_index = next_idx;
        }

        let next_deadline = now + frames[self.frame_index].delay;
        self.next_frame_at = Some(next_deadline);
        AnimTick {
            frame_changed: true,
            playback_changed: false,
            next_deadline: Some(next_deadline),
        }
    }

    /// Toggles playback, restarting from frame 0 if a finite animation already completed.
    /// Returns true if `frame_index` jumped back to 0.
    #[allow(dead_code)]
    fn toggle_play(&mut self, now: Instant, frames: &[DecodedFrame]) -> bool {
        let delay = frames
            .get(self.frame_index)
            .map(|f| f.delay)
            .unwrap_or(Duration::from_millis(100));
        self.toggle_play_with_delay(now, frames.len(), delay)
    }

    fn toggle_play_with_delay(
        &mut self,
        now: Instant,
        frame_count: usize,
        current_delay: Duration,
    ) -> bool {
        if frame_count <= 1 {
            return false;
        }
        if self.playing {
            self.playing = false;
            self.next_frame_at = None;
            return false;
        }

        let restarted = if self.completed {
            self.frame_index = 0;
            self.loops_done = 0;
            self.completed = false;
            true
        } else {
            false
        };

        self.playing = true;
        self.next_frame_at = Some(now + current_delay);
        restarted
    }

    fn next_stream_target(&self, total_frames: usize, loop_count: LoopCount) -> Option<usize> {
        let next_idx = self.frame_index + 1;
        if next_idx >= total_frames {
            if let LoopCount::Finite(max_loops) = loop_count
                && self.loops_done + 1 >= max_loops
            {
                return None;
            }
            Some(0)
        } else {
            Some(next_idx)
        }
    }

    fn step(&mut self, delta: isize, frame_count: usize) {
        if frame_count <= 1 {
            return;
        }
        self.playing = false;
        self.completed = false;
        self.next_frame_at = None;
        self.frame_index =
            (self.frame_index as isize + delta).rem_euclid(frame_count as isize) as usize;
    }
}

struct GpuState {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    frame_renderer: FrameRenderer,
}

impl GpuState {
    fn new(window: Arc<Window>) -> Result<Self, String> {
        let size = window.inner_size();
        let (surface, adapter) = acquire_surface_and_adapter(window)?;

        let adapter_limits = adapter.limits();
        let limits = wgpu::Limits {
            max_texture_dimension_2d: adapter_limits.max_texture_dimension_2d.min(16_384),
            ..wgpu::Limits::default()
        };

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("quicklime_device"),
            required_features: wgpu::Features::empty(),
            required_limits: limits,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .map_err(|err| format!("failed to create wgpu device: {err}"))?;

        device.on_uncaptured_error(Arc::new(|err| {
            eprintln!("wgpu uncaptured error: {err}");
        }));

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| "surface reported no supported texture formats".to_owned())?;

        let alpha_mode = caps
            .alpha_modes
            .first()
            .copied()
            .ok_or_else(|| "surface reported no supported alpha modes".to_owned())?;

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let frame_renderer = FrameRenderer::new(&device, &queue, format);

        Ok(Self {
            surface,
            device,
            queue,
            config,
            frame_renderer,
        })
    }

    fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }
}

/// Top-level `winit` application controller owning the window, GPU state, cache, and UI state.
pub struct QuicklimeApp {
    proxy: EventLoopProxy<AppEvent>,
    window: Option<Arc<Window>>,
    gpu: Option<GpuState>,
    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    pending_fallback_fonts: Arc<Mutex<Option<ui::LoadedFallbackFonts>>>,
    startup_fast_decode: Arc<(Mutex<Option<StartupFastDecode>>, Condvar)>,
    startup_fast_in_flight: Arc<AtomicBool>,
    fast_opened_image: Option<(PathBuf, u64, Arc<DecodedImage>)>,
    ui_state: UiState,
    cache: ImageCache,
    source: Option<Arc<dyn ImageSource>>,
    active_folder: Option<Arc<FolderSource>>,
    source_id: SourceId,
    open_generation: u64,
    open_results: Arc<Mutex<Vec<OpenOutcome>>>,
    pending_clipboard: Arc<Mutex<Option<ClipboardEncodedResult>>>,
    copy_seq: Arc<AtomicU64>,
    wallpaper_results: Arc<Mutex<Vec<Result<WallpaperStyle, String>>>>,
    file_undo_stack: FileUndoStack,
    next_file_op_id: u64,
    active_file_op_id: Option<u64>,
    file_op_results: Arc<Mutex<Vec<FileOpOutcome>>>,
    folder_watcher: Option<FolderWatcher>,
    folder_rescan_at: Option<Instant>,
    folder_rescan_in_flight: bool,
    folder_rescan_pending: bool,
    folder_rescan_results: FolderRescanResults,
    pending_reload_notice_key: Option<CacheKey>,
    pending_write_retry_key: Option<CacheKey>,
    active_archive_path: Option<PathBuf>,
    drag_temp_dir: Option<PathBuf>,
    drag_temp_seq: u64,
    last_drag_out: Option<(PathBuf, Instant)>,
    archive_passwords: HashMap<PathBuf, String>,
    active_index: usize,
    active_entry_id: Option<EntryId>,
    active_image: Option<Arc<DecodedImage>>,
    active_displayed_frame: Option<Arc<DecodedFrame>>,
    edit_session: Option<EditSession>,
    jpeg_lossless: Option<JpegLosslessPlan>,
    anim_edit: Option<(AnimatedFormat, AnimEditSession)>,
    anim_source_bytes: Option<Arc<[u8]>>,
    anim_encode_generation: u64,
    anim_encode_cancel: Option<Arc<AtomicBool>>,
    anim_encode_at: Option<Instant>,
    anim_encode_in_flight: Option<(u64, Orientation, bool)>,
    anim_encode_shared: Arc<(Mutex<Option<AnimEncodeOutcome>>, Condvar)>,
    anim_staged: Option<AnimStagedResult>,
    monochrome: bool,
    monochrome_saved: bool,
    last_censor_mode: CensorMode,
    last_censor_strength: u32,
    censor_preview_key: Option<(usize, CropRect, CensorMode, u32)>,
    pending_unsaved_action: Option<PendingUnsavedAction>,
    last_self_save: Option<(PathBuf, Instant)>,
    jpeg_quality: u8,
    should_exit: bool,
    anim_stream: Option<AnimationStreamPlayer>,
    anim_waiting_frame: Option<usize>,
    anim: AnimPlayback,
    base_zoom_mode: ZoomMode,
    zoom_mode: ZoomMode,
    smooth_scaling: bool,
    pan_offset: [f32; 2],
    transform: ViewportTransform,
    last_viewport_rect: ViewportRect,
    last_cursor_pos: Option<[f32; 2]>,
    wheel_nav_accum: f32,
    modifiers: ModifiersState,
    next_repaint_at: Option<Instant>,
    settings_path: Option<PathBuf>,
    settings: Settings,
    last_saved_settings: Settings,
    settings_dirty_at: Option<Instant>,
    settings_load_error: Option<String>,
    settings_save_warned: bool,
}

impl QuicklimeApp {
    /// Creates the application state, optionally pre-loading `initial_path` at `t = 0 ms`.
    pub fn new(initial_path: Option<PathBuf>, proxy: EventLoopProxy<AppEvent>) -> Self {
        let egui_ctx = egui::Context::default();
        ui::apply_theme_fast(&egui_ctx);

        let pending_fallback_fonts = Arc::new(Mutex::new(None));
        {
            let fonts_slot = Arc::clone(&pending_fallback_fonts);
            let font_proxy = proxy.clone();
            let _ = std::thread::Builder::new()
                .name("quicklime-fonts".to_owned())
                .spawn(move || {
                    let loaded = ui::load_fallback_fonts();
                    if let Ok(mut guard) = fonts_slot.lock() {
                        *guard = Some(loaded);
                    }
                    let _ = font_proxy.send_event(AppEvent::FontsLoaded);
                });
        }

        let settings_path = settings::default_settings_path();
        let (loaded_settings, settings_load_error) = match settings_path.as_deref() {
            Some(p) => settings::load_from_path(p),
            None => (Settings::default(), None),
        };

        let ui_state = UiState {
            zoom_mode: loaded_settings.zoom_mode,
            smooth_scaling: loaded_settings.smooth_scaling,
            files_sidebar_open: loaded_settings.files_sidebar_open,
            files_sidebar_width: loaded_settings.files_sidebar_width,
            info_panel_open: loaded_settings.info_panel_open,
            info_panel_width: loaded_settings.info_panel_width,
            sort_order: loaded_settings.sort_order,
            match_explorer_sort: loaded_settings.match_explorer_sort,
            ..UiState::default()
        };

        let decode_proxy = proxy.clone();
        let cache = ImageCache::new(DEFAULT_CACHE_BUDGET_BYTES, move || {
            let _ = decode_proxy.send_event(AppEvent::DecodeReady);
        });

        let mut app = Self {
            proxy,
            window: None,
            gpu: None,
            egui_ctx,
            egui_state: None,
            pending_fallback_fonts,
            startup_fast_decode: Arc::new((Mutex::new(None), Condvar::new())),
            startup_fast_in_flight: Arc::new(AtomicBool::new(false)),
            fast_opened_image: None,
            ui_state,
            cache,
            source: None,
            active_folder: None,
            source_id: SourceId(0),
            open_generation: 0,
            open_results: Arc::new(Mutex::new(Vec::new())),
            pending_clipboard: Arc::new(Mutex::new(None)),
            copy_seq: Arc::new(AtomicU64::new(0)),
            wallpaper_results: Arc::new(Mutex::new(Vec::new())),
            file_undo_stack: FileUndoStack::default(),
            next_file_op_id: 0,
            active_file_op_id: None,
            file_op_results: Arc::new(Mutex::new(Vec::new())),
            folder_watcher: None,
            folder_rescan_at: None,
            folder_rescan_in_flight: false,
            folder_rescan_pending: false,
            folder_rescan_results: Arc::new(Mutex::new(Vec::new())),
            pending_reload_notice_key: None,
            pending_write_retry_key: None,
            active_archive_path: None,
            drag_temp_dir: None,
            drag_temp_seq: 0,
            last_drag_out: None,
            archive_passwords: HashMap::new(),
            active_index: 0,
            active_entry_id: None,
            active_image: None,
            active_displayed_frame: None,
            edit_session: None,
            jpeg_lossless: None,
            anim_edit: None,
            anim_source_bytes: None,
            anim_encode_generation: 0,
            anim_encode_cancel: None,
            anim_encode_at: None,
            anim_encode_in_flight: None,
            anim_encode_shared: Arc::new((Mutex::new(None), Condvar::new())),
            anim_staged: None,
            monochrome: false,
            monochrome_saved: false,
            last_censor_mode: CensorMode::Pixelate,
            last_censor_strength: 16,
            censor_preview_key: None,
            pending_unsaved_action: None,
            last_self_save: None,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
            should_exit: false,
            anim_stream: None,
            anim_waiting_frame: None,
            anim: AnimPlayback::default(),
            base_zoom_mode: loaded_settings.zoom_mode,
            zoom_mode: loaded_settings.zoom_mode,
            smooth_scaling: loaded_settings.smooth_scaling,
            pan_offset: [0.0, 0.0],
            transform: ViewportTransform::default(),
            last_viewport_rect: ViewportRect::default(),
            last_cursor_pos: None,
            wheel_nav_accum: 0.0,
            modifiers: ModifiersState::empty(),
            next_repaint_at: None,
            settings_path,
            last_saved_settings: loaded_settings.clone(),
            settings: loaded_settings,
            settings_dirty_at: None,
            settings_load_error,
            settings_save_warned: false,
        };

        if let Some(path) = initial_path {
            app.start_startup_open(path);
        }

        app
    }

    fn start_startup_open(&mut self, path: PathBuf) {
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

        let generation = self.open_generation;
        let ext = abs_path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        let fast_slot = Arc::clone(&self.startup_fast_decode);
        let in_flight = Arc::clone(&self.startup_fast_in_flight);
        let proxy = self.proxy.clone();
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
            self.startup_fast_in_flight.store(false, Ordering::Release);
        }
    }

    fn apply_pending_fallback_fonts(&mut self) -> bool {
        let loaded = self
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

    fn take_matching_fast_decode(&mut self) -> Option<StartupFastDecode> {
        let mut guard = self.startup_fast_decode.0.lock().ok()?;
        let ready = guard.take()?;
        if ready.generation == self.open_generation {
            Some(ready)
        } else {
            None
        }
    }

    fn apply_startup_fast_decode_if_ready(&mut self) {
        if self.active_image.is_some() {
            let _ = self.take_matching_fast_decode();
            return;
        }
        let Some(ready) = self.take_matching_fast_decode() else {
            return;
        };
        if let Ok(decoded) = ready.result {
            self.fast_opened_image = Some((ready.path, ready.byte_size, Arc::clone(&decoded)));
            self.activate_decoded_image(decoded);
            self.update_window_title();
            self.request_redraw();
        }
    }

    fn wait_and_apply_startup_fast_decode(&mut self, timeout: Duration) {
        if self.active_image.is_some() {
            return;
        }
        if self.startup_fast_in_flight.load(Ordering::Acquire) {
            let deadline = Instant::now() + timeout;
            if let Ok(mut guard) = self.startup_fast_decode.0.lock() {
                while guard.is_none() && self.startup_fast_in_flight.load(Ordering::Acquire) {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        break;
                    }
                    let (next_guard, wait_res) = self
                        .startup_fast_decode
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

    fn request_redraw(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn update_window_title(&self) {
        let Some(window) = &self.window else {
            return;
        };
        let prefix = match self.ui_state.display_name.as_deref().or_else(|| {
            self.ui_state
                .active_path
                .as_deref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
        }) {
            Some(name) if self.ui_state.entry_count > 0 => format!(
                "{name} ({}/{})",
                self.ui_state.entry_index + 1,
                self.ui_state.entry_count
            ),
            Some(name) => name.to_owned(),
            None => {
                window.set_title("Quicklime");
                return;
            }
        };
        let dirty = if self.ui_state.edit_dirty { "* " } else { "" };
        let title = if self.ui_state.archive_format.is_some()
            && let Some(arch_name) = self
                .active_archive_path
                .as_deref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
        {
            format!("{dirty}{prefix} [{arch_name}] — Quicklime")
        } else {
            format!("{dirty}{prefix} — Quicklime")
        };
        window.set_title(&title);
    }

    fn open_path(&mut self, path: PathBuf) {
        if !self.guard_unsaved(PendingUnsavedAction::OpenPath(path.clone())) {
            return;
        }
        self.open_path_immediate(path);
    }

    fn open_path_immediate(&mut self, path: PathBuf) {
        if is_archive_path(&path) && !path.is_dir() {
            self.open_archive_path(path, None, None);
            return;
        }

        self.open_generation += 1;
        let generation = self.open_generation;
        self.ui_state.password_prompt = None;
        self.ui_state.opening_label = Some("Scanning folder...".to_owned());
        self.ui_state.loading = true;
        self.ui_state.error_message = None;
        self.request_redraw();

        let worker_path = path.clone();
        let default_sort = self.settings.sort_order;
        let match_explorer = self.settings.match_explorer_sort;
        self.spawn_open_worker(path, generation, move || {
            let explorer_sort = if match_explorer {
                resolve_folder_dir(&worker_path)
                    .and_then(|dir| platform::query_explorer_sort_order(&dir))
            } else {
                None
            };
            let matched_explorer = explorer_sort.is_some();
            let chosen_sort = explorer_sort.unwrap_or(default_sort);
            OpenResult::Folder(
                FolderSource::open_with_sort(&worker_path, chosen_sort)
                    .map(|(folder, idx)| (folder, idx, matched_explorer)),
            )
        });
    }

    fn open_archive_path(
        &mut self,
        path: PathBuf,
        explicit_password: Option<String>,
        resume_entry_index: Option<usize>,
    ) {
        let abs_path = absolutize_path(&path);
        let pw_key = archive_password_key(&abs_path);
        let cached_pw = if explicit_password.is_none() {
            self.archive_passwords.get(&pw_key).cloned()
        } else {
            None
        };
        let worker_pw = explicit_password.clone().or(cached_pw);

        self.open_generation += 1;
        let generation = self.open_generation;
        self.ui_state.password_prompt = None;
        self.ui_state.opening_label = Some(if explicit_password.is_some() {
            "Unlocking archive...".to_owned()
        } else {
            "Opening archive...".to_owned()
        });
        self.ui_state.loading = true;
        self.ui_state.error_message = None;
        self.request_redraw();

        let worker_path = abs_path.clone();
        self.spawn_open_worker(abs_path, generation, move || {
            let res = archive::open_archive(&worker_path, worker_pw.as_deref());
            OpenResult::Archive {
                explicit_password,
                resume_entry_index,
                result: res,
            }
        });
    }

    fn spawn_open_worker(
        &mut self,
        path: PathBuf,
        generation: u64,
        task: impl FnOnce() -> OpenResult + Send + 'static,
    ) {
        let results = Arc::clone(&self.open_results);
        let proxy = self.proxy.clone();
        let err_path = path.clone();
        let spawn_res = std::thread::Builder::new()
            .name("quicklime-open".to_owned())
            .spawn(move || {
                let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(task)) {
                    Ok(res) => res,
                    Err(_) => OpenResult::Folder(Err(
                        "unexpected internal error while opening path".to_owned(),
                    )),
                };
                if let Ok(mut guard) = results.lock() {
                    guard.push(OpenOutcome {
                        generation,
                        path,
                        result,
                    });
                }
                let _ = proxy.send_event(AppEvent::SourceOpened);
            });
        if let Err(err) = spawn_res {
            self.apply_open_error(err_path, format!("failed to start open worker: {err}"));
        }
    }

    fn handle_source_opened(&mut self) {
        let outcomes = {
            let mut lock = self
                .open_results
                .lock()
                .expect("open results lock poisoned");
            std::mem::take(&mut *lock)
        };

        for outcome in outcomes {
            if outcome.generation != self.open_generation {
                continue;
            }
            self.ui_state.opening_label = None;

            match outcome.result {
                OpenResult::Folder(Ok((folder, start_index, matched_explorer))) => {
                    let source_label = folder.source_label().to_owned();
                    let folder_arc = Arc::new(folder);
                    let source: Arc<dyn ImageSource> = folder_arc.clone();
                    self.apply_opened_source(
                        source,
                        Some(folder_arc),
                        matched_explorer,
                        source_label,
                        None,
                        Some(outcome.path),
                        start_index,
                        "No supported images found in folder.",
                    );
                }
                OpenResult::Folder(Err(err)) => {
                    self.apply_open_error(outcome.path, err);
                }
                OpenResult::Archive {
                    explicit_password,
                    resume_entry_index,
                    result,
                } => match result {
                    Ok(source) => {
                        if let Some(pw) = explicit_password {
                            let pw_key = archive_password_key(&outcome.path);
                            self.archive_passwords.insert(pw_key, pw);
                        }
                        let source_label = source.source_label().to_owned();
                        self.apply_opened_source(
                            source,
                            None,
                            false,
                            source_label,
                            Some(outcome.path),
                            None,
                            resume_entry_index.unwrap_or(0),
                            "No supported images found in archive.",
                        );
                    }
                    Err(ArchiveOpenError::PasswordRequired) => {
                        self.ui_state.loading = false;
                        self.open_password_prompt(outcome.path, None, resume_entry_index);
                        self.request_redraw();
                    }
                    Err(ArchiveOpenError::WrongPassword) => {
                        self.ui_state.loading = false;
                        self.archive_passwords
                            .remove(&archive_password_key(&outcome.path));
                        self.open_password_prompt(
                            outcome.path,
                            Some("Incorrect password. Please try again.".to_owned()),
                            resume_entry_index,
                        );
                        self.request_redraw();
                    }
                    Err(ArchiveOpenError::Other(err)) => {
                        self.apply_open_error(outcome.path, err);
                    }
                },
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_opened_source(
        &mut self,
        source: Arc<dyn ImageSource>,
        folder: Option<Arc<FolderSource>>,
        matched_explorer: bool,
        source_label: String,
        archive_path: Option<PathBuf>,
        empty_folder_path: Option<PathBuf>,
        start_index: usize,
        empty_message: &str,
    ) {
        self.ui_state.password_prompt = None;
        self.ui_state.delete_confirm = None;
        self.ui_state.rename_prompt = None;
        self.ui_state.can_delete_entry = false;
        self.ui_state.can_rename_entry = false;
        self.wheel_nav_accum = 0.0;
        self.source_id = SourceId(self.source_id.0 + 1);
        self.pending_reload_notice_key = None;
        self.pending_write_retry_key = None;
        self.folder_rescan_at = None;
        self.folder_rescan_pending = false;
        let same_folder = self
            .active_folder
            .as_ref()
            .zip(folder.as_ref())
            .is_some_and(|(old, new)| dirs_match(old.dir_path(), new.dir_path()));
        if !same_folder {
            self.active_file_op_id = None;
            self.ui_state.file_op_label = None;
        }
        self.active_folder = folder;
        self.file_undo_stack.reset_for_dir(
            self.active_folder
                .as_ref()
                .map(|f| f.dir_path().to_path_buf()),
        );
        self.sync_undo_ui_state();
        self.active_archive_path = archive_path;
        self.ui_state.source_label = Some(source_label);
        self.ui_state.active_full_label = None;
        self.ui_state.source_kind = "Folder";
        self.ui_state.archive_format = source.archive_format();
        let caps = source.capabilities();
        self.ui_state.can_delete_entry = caps.can_delete_entry;
        self.ui_state.can_rename_entry = caps.can_rename_entry;
        self.ui_state.can_resort = caps.can_resort;
        if let Some(folder_ref) = &self.active_folder {
            self.ui_state.sort_order = folder_ref.sort_order();
            self.ui_state.sort_matched_explorer = matched_explorer;
            let watch_dir = folder_ref.dir_path().to_path_buf();
            self.start_watcher_for_folder(&watch_dir);
        } else {
            self.folder_watcher = None;
            self.ui_state.sort_matched_explorer = false;
        }
        self.ui_state.set_entries(source.entry_summaries());
        let warning = source.open_warning();
        let is_empty = source.is_empty();
        if let Some((fast_path, fast_size, fast_img)) = self.fast_opened_image.take()
            && !is_empty
            && let Some(entry_path) = source.entry_path(start_index)
            && normalized_path_id(&entry_path) == normalized_path_id(&fast_path)
            && source
                .entry_meta(start_index)
                .is_some_and(|m| m.byte_size == Some(fast_size))
            && let Some(key) = cache_key_for(source.as_ref(), self.source_id, start_index)
        {
            self.cache.insert(key, fast_img);
        }
        self.source = Some(source);

        if is_empty {
            self.active_entry_id = None;
            self.clear_active_media();
            self.ui_state.active_path = empty_folder_path;
            self.ui_state.fs_metadata = None;
            self.ui_state.display_name = None;
            self.ui_state.entry_index = 0;
            self.ui_state.entry_count = 0;
            self.ui_state.image_dimensions = None;
            self.ui_state.file_size = None;
            self.ui_state.format_name = None;
            self.ui_state.anim_frame_count = 0;
            self.ui_state.anim_playing = false;
            self.ui_state.anim_is_multi_page = false;
            self.ui_state.loading = false;
            if self.active_folder.is_some() {
                self.ui_state.error_title = None;
                self.ui_state.error_message = None;
            } else {
                self.ui_state.error_title = Some("No images found".to_owned());
                self.ui_state.error_message = Some(empty_message.to_owned());
            }
            if let Some(gpu) = &mut self.gpu {
                gpu.frame_renderer.viewport_mut().clear_image();
            }
            self.update_window_title();
            self.request_redraw();
        } else {
            self.select_entry_immediate(start_index);
        }

        if let Some(msg) = warning {
            self.ui_state.show_toast(msg, Duration::from_secs(5));
            self.request_redraw();
        }
    }

    fn apply_open_error(&mut self, path: PathBuf, err: String) {
        self.ui_state.opening_label = None;
        if self.source.is_some() {
            self.ui_state.loading =
                self.active_image.is_none() && self.ui_state.error_message.is_none();
            self.ui_state.show_toast(err, Duration::from_secs(4));
            self.request_redraw();
            return;
        }

        // Invalidate any in-flight decode from the previous source so it cannot overwrite the error.
        self.source_id = SourceId(self.source_id.0 + 1);
        self.source = None;
        self.active_folder = None;
        self.folder_watcher = None;
        self.folder_rescan_at = None;
        self.folder_rescan_pending = false;
        self.pending_reload_notice_key = None;
        self.pending_write_retry_key = None;
        self.active_file_op_id = None;
        self.ui_state.file_op_label = None;
        self.ui_state.delete_confirm = None;
        self.ui_state.rename_prompt = None;
        self.file_undo_stack.clear();
        self.sync_undo_ui_state();
        self.active_archive_path = None;
        self.active_index = 0;
        self.active_entry_id = None;
        self.clear_active_media();
        self.ui_state.password_prompt = None;
        self.ui_state.active_path = Some(path);
        self.ui_state.fs_metadata = None;
        self.ui_state.source_label = None;
        self.ui_state.active_full_label = None;
        self.ui_state.display_name = None;
        self.ui_state.source_kind = "Folder";
        self.ui_state.archive_format = None;
        self.ui_state.can_delete_entry = false;
        self.ui_state.can_rename_entry = false;
        self.ui_state.can_resort = false;
        self.ui_state.sort_matched_explorer = false;
        self.ui_state.clear_entries();
        self.ui_state.entry_index = 0;
        self.ui_state.entry_count = 0;
        self.ui_state.file_size = None;
        self.ui_state.loading = false;
        self.ui_state.image_dimensions = None;
        self.ui_state.format_name = None;
        self.ui_state.anim_frame_count = 0;
        self.ui_state.anim_playing = false;
        self.ui_state.anim_is_multi_page = false;
        self.ui_state.error_title = Some("Unable to open source".to_owned());
        self.ui_state.error_message = Some(err.clone());
        self.ui_state.show_toast(err, Duration::from_secs(3));
        if let Some(gpu) = &mut self.gpu {
            gpu.frame_renderer.viewport_mut().clear_image();
        }
        self.update_window_title();
        self.request_redraw();
    }

    fn open_password_prompt(
        &mut self,
        archive_path: PathBuf,
        error_message: Option<String>,
        resume_entry_index: Option<usize>,
    ) {
        let archive_name = archive_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| archive_path.display().to_string());
        self.ui_state.password_prompt = Some(PasswordPromptState {
            archive_path,
            archive_name,
            password: String::new(),
            error_message,
            request_focus: true,
            resume_entry_index,
        });
    }

    fn select_entry(&mut self, index: usize) {
        let Some(source) = self.source.clone() else {
            return;
        };
        if source.is_empty() {
            return;
        }
        let index = index.min(source.len() - 1);
        let cached_entry = cache_key_for(source.as_ref(), self.source_id, index)
            .and_then(|key| self.cache.get(&key));
        let already_active = cached_entry.as_ref().is_some_and(|cached| {
            self.active_image
                .as_ref()
                .is_some_and(|cur| Arc::ptr_eq(cur, cached))
        });

        if !already_active && !self.guard_unsaved(PendingUnsavedAction::SelectEntry(index)) {
            return;
        }
        self.select_entry_immediate(index);
    }

    fn select_entry_immediate(&mut self, index: usize) {
        let Some(source) = self.source.clone() else {
            return;
        };
        if source.is_empty() {
            return;
        }
        let index = index.min(source.len() - 1);
        let cached_entry = cache_key_for(source.as_ref(), self.source_id, index)
            .and_then(|key| self.cache.get(&key));
        let already_active = cached_entry.as_ref().is_some_and(|cached| {
            self.active_image
                .as_ref()
                .is_some_and(|cur| Arc::ptr_eq(cur, cached))
        });

        self.active_index = index;
        self.active_entry_id = source.entry_id(index);
        self.pending_reload_notice_key = None;
        self.pending_write_retry_key = None;

        if already_active {
            if let Some(meta) = source.entry_meta(index) {
                self.ui_state.active_path = source.entry_path(index);
                self.ui_state.active_full_label = Some(meta.full_label);
                self.ui_state.display_name = Some(meta.display_name);
                self.ui_state.file_size = meta.byte_size;
            }
            self.ui_state.entry_index = index;
            self.ui_state.entry_count = source.len();
            self.ui_state.expand_ancestors_of(index);
            self.ui_state.loading = false;
            self.refresh_fs_metadata();
            self.cache
                .request_and_prefetch(&source, self.source_id, index);
            self.update_window_title();
            self.request_redraw();
            return;
        }

        self.clear_active_media();
        self.zoom_mode = self.base_zoom_mode;
        self.pan_offset = [0.0, 0.0];

        if let Some(meta) = source.entry_meta(index) {
            self.ui_state.active_path = source.entry_path(index);
            self.ui_state.active_full_label = Some(meta.full_label);
            self.ui_state.display_name = Some(meta.display_name);
            self.ui_state.file_size = meta.byte_size;
        } else {
            self.ui_state.active_path = None;
            self.ui_state.fs_metadata = None;
            self.ui_state.active_full_label = None;
            self.ui_state.display_name = None;
            self.ui_state.file_size = None;
        }
        self.ui_state.entry_index = index;
        self.ui_state.entry_count = source.len();
        self.ui_state.expand_ancestors_of(index);
        self.ui_state.image_dimensions = None;
        self.ui_state.format_name = None;
        self.ui_state.error_title = None;
        self.ui_state.error_message = None;
        self.ui_state.anim_frame_index = 0;
        self.ui_state.anim_frame_count = 0;
        self.ui_state.anim_playing = false;
        self.ui_state.anim_is_multi_page = false;

        if let Some(key) = cache_key_for(source.as_ref(), self.source_id, index)
            && let Some(cached) = self.cache.get(&key)
        {
            self.activate_decoded_image(cached);
        } else {
            self.ui_state.loading = true;
            if let Some(gpu) = &mut self.gpu {
                gpu.frame_renderer.viewport_mut().clear_image();
            }
        }

        self.cache
            .request_and_prefetch(&source, self.source_id, index);
        self.update_window_title();
        self.request_redraw();
    }

    fn clear_active_media(&mut self) {
        self.active_image = None;
        self.active_displayed_frame = None;
        self.edit_session = None;
        self.jpeg_lossless = None;
        self.monochrome = false;
        self.monochrome_saved = false;
        self.ui_state.monochrome = false;
        self.clear_anim_edit_state();
        self.anim_stream = None;
        self.anim_waiting_frame = None;
        self.anim = AnimPlayback::default();
        self.ui_state.crop = None;
        self.ui_state.censor = None;
        self.ui_state.resize_modal = None;
        self.ui_state.image_metadata = ImageMetadata::default();
        self.ui_state.expanded_metadata_keys.clear();
        self.sync_edit_ui_state();
        self.sync_anim_seeking_ui();
    }

    fn refresh_fs_metadata(&mut self) {
        self.ui_state.fs_metadata = self
            .ui_state
            .active_path
            .as_deref()
            .filter(|_| self.ui_state.archive_format.is_none())
            .and_then(platform::query_filesystem_metadata);
    }

    fn sync_anim_seeking_ui(&mut self) {
        self.ui_state.anim_seeking = self.anim_waiting_frame.is_some();
        self.ui_state.anim_seek_progress = if self.ui_state.anim_seeking {
            self.anim_stream
                .as_ref()
                .and_then(AnimationStreamPlayer::seek_progress)
        } else {
            None
        };
    }

    fn activate_decoded_image(&mut self, img: Arc<DecodedImage>) {
        self.anim_stream = None;
        self.anim_waiting_frame = None;
        self.edit_session = None;
        self.jpeg_lossless = (img.format_name == "JPEG").then(JpegLosslessPlan::new);
        self.monochrome = false;
        self.monochrome_saved = false;
        self.ui_state.monochrome = false;
        self.clear_anim_edit_state();
        self.anim_source_bytes = img.stream.as_ref().map(|s| Arc::clone(&s.bytes));
        self.ui_state.crop = None;
        self.ui_state.censor = None;
        self.ui_state.resize_modal = None;
        self.sync_anim_seeking_ui();

        let Some(frame) = img.frames.first().cloned() else {
            return;
        };
        let mut downscaled_notice = None;
        if let Some(gpu) = &mut self.gpu {
            match gpu.frame_renderer.viewport_mut().set_image(
                &gpu.device,
                &gpu.queue,
                frame.width,
                frame.height,
                &frame.rgba,
            ) {
                Ok(scaled) => downscaled_notice = scaled,
                Err(err) => {
                    self.ui_state.loading = false;
                    self.ui_state.error_title = Some("Unable to display image".to_owned());
                    self.ui_state.error_message = Some(err);
                    return;
                }
            }
        }

        let total_frames = img.frame_count();
        let now = Instant::now();
        self.anim =
            AnimPlayback::reset_for_image(total_frames, frame.delay, img.is_multi_page, now);
        self.active_displayed_frame = Some(Arc::new(frame.clone()));

        if let Some(spec) = img.stream.clone() {
            let proxy = self.proxy.clone();
            let on_ready = Arc::new(move || {
                let _ = proxy.send_event(AppEvent::AnimFrameReady);
            });
            let stream = AnimationStreamPlayer::new(spec, frame, on_ready);
            self.ui_state.anim_frame_count = stream.total_frames();
            self.anim_stream = Some(stream);
        } else {
            self.ui_state.anim_frame_count = img.frames.len();
        }

        self.ui_state.loading = false;
        self.ui_state.error_title = None;
        self.ui_state.error_message = None;
        self.ui_state.image_dimensions = Some((
            self.active_displayed_frame.as_ref().map_or(0, |f| f.width),
            self.active_displayed_frame.as_ref().map_or(0, |f| f.height),
        ));
        self.ui_state.format_name = Some(img.format_name);
        self.ui_state.anim_frame_index = 0;
        self.ui_state.anim_playing = self.anim.playing;
        self.ui_state.anim_is_multi_page = img.is_multi_page;
        self.ui_state.image_metadata = img.metadata.clone();
        self.ui_state.expanded_metadata_keys.clear();
        self.refresh_fs_metadata();

        if let Some((tw, th)) = downscaled_notice {
            self.ui_state.show_toast(
                format!("Scaled to {tw}x{th} to fit GPU texture limit"),
                Duration::from_secs(3),
            );
        } else if img.truncated_frames {
            self.ui_state.show_toast(
                format!(
                    "Animation stopped early at {} frames due to a corrupt stream",
                    img.frames.len()
                ),
                Duration::from_secs(3),
            );
        }

        self.active_image = Some(img);
        self.sync_edit_ui_state();
        self.sync_camera_transform();
    }

    fn active_viewport_padding_phys(&self) -> f32 {
        if self.ui_state.crop.is_none() && self.ui_state.censor.is_none() {
            return 0.0;
        }
        let scale = self
            .window
            .as_ref()
            .map_or(1.0, |w| w.scale_factor() as f32);
        (CROP_VIEWPORT_PADDING_LOGICAL * scale).round()
    }

    fn sync_camera_transform(&mut self) {
        self.ui_state.smooth_scaling = self.smooth_scaling;
        self.ui_state.monochrome = self.monochrome;
        let Some(img) = &self.active_image else {
            self.transform = ViewportTransform {
                zoom: 1.0,
                pan_offset: [0.0, 0.0],
                smooth: self.smooth_scaling,
                monochrome: self.monochrome,
            };
            self.ui_state.zoom_mode = self.zoom_mode;
            self.ui_state.zoom_percent = 100.0;
            return;
        };

        let (iw, ih) = self
            .active_displayed_frame
            .as_ref()
            .map(|f| (f.width, f.height))
            .or_else(|| {
                img.frames
                    .get(self.anim.frame_index)
                    .or_else(|| img.frames.first())
                    .map(|f| (f.width, f.height))
            })
            .unwrap_or_else(|| img.dimensions());
        let vp = [
            self.last_viewport_rect.width,
            self.last_viewport_rect.height,
        ];
        let padding_phys = self.active_viewport_padding_phys();
        let zoom = compute_effective_zoom_padded(self.zoom_mode, [iw, ih], vp, padding_phys);
        self.pan_offset = clamp_pan_padded(self.pan_offset, [iw, ih], vp, zoom, padding_phys);
        self.transform = ViewportTransform {
            zoom,
            pan_offset: self.pan_offset,
            smooth: self.smooth_scaling,
            monochrome: self.monochrome,
        };
        self.ui_state.zoom_mode = self.zoom_mode;
        self.ui_state.zoom_percent = zoom * 100.0;
    }

    fn step_entry(&mut self, delta: isize) {
        let Some(source) = &self.source else {
            return;
        };
        let len = source.len();
        if len <= 1 {
            return;
        }
        if !self.guard_unsaved(PendingUnsavedAction::StepEntry(delta)) {
            return;
        }
        let next = (self.active_index as isize + delta).rem_euclid(len as isize) as usize;
        self.select_entry_immediate(next);
    }

    fn has_unsaved_edits(&self) -> bool {
        self.edit_session
            .as_ref()
            .is_some_and(EditSession::is_dirty)
            || self.anim_edit.as_ref().is_some_and(|(_, s)| s.is_dirty())
            || self.monochrome != self.monochrome_saved
    }

    fn can_undo_edit(&self) -> bool {
        self.edit_session
            .as_ref()
            .is_some_and(EditSession::can_undo)
            || self.anim_edit.as_ref().is_some_and(|(_, s)| s.can_undo())
    }

    fn can_redo_edit(&self) -> bool {
        self.edit_session
            .as_ref()
            .is_some_and(EditSession::can_redo)
            || self.anim_edit.as_ref().is_some_and(|(_, s)| s.can_redo())
    }

    fn active_anim_orientation(&self) -> Orientation {
        self.anim_edit
            .as_ref()
            .map_or(Orientation::IDENTITY, |(_, s)| s.current())
    }

    fn orient_frame(&self, frame: Arc<DecodedFrame>) -> Arc<DecodedFrame> {
        let ori = self.active_anim_orientation();
        if ori.is_identity() {
            frame
        } else {
            Arc::new(ori.apply_to_frame(frame.as_ref()))
        }
    }

    fn remove_staged_dir_if_unused(&self, file: &Path, stage_dir: &Path) {
        let recently_dragged = self
            .last_drag_out
            .as_ref()
            .is_some_and(|(p, t)| p == file && t.elapsed() < Duration::from_secs(5));
        if !recently_dragged {
            let _ = std::fs::remove_dir_all(stage_dir);
        }
    }

    fn cancel_anim_pre_encode(&mut self) {
        self.anim_encode_at = None;
        self.anim_encode_in_flight = None;
        self.anim_encode_generation = self.anim_encode_generation.wrapping_add(1);
        if let Some(cancel) = self.anim_encode_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        if let Ok(mut slot) = self.anim_encode_shared.0.lock() {
            if let Some(outcome) = slot.take()
                && let Ok((_, file, dir)) = outcome.result
            {
                self.remove_staged_dir_if_unused(&file, &dir);
            }
            self.anim_encode_shared.1.notify_all();
        }
    }

    fn clear_anim_staged(&mut self) {
        if let Some(staged) = self.anim_staged.take() {
            self.remove_staged_dir_if_unused(&staged.staged_file, &staged.stage_dir);
        }
    }

    fn clear_anim_edit_state(&mut self) {
        self.cancel_anim_pre_encode();
        self.clear_anim_staged();
        self.anim_edit = None;
        self.anim_source_bytes = None;
    }

    fn sync_edit_ui_state(&mut self) {
        let dirty = self.has_unsaved_edits();
        let can_undo = self.can_undo_edit();
        let can_redo = self.can_redo_edit();
        let can_save_in_place = if self.active_folder.is_some()
            && let Some(path) = self.ui_state.active_path.as_deref()
        {
            if let Some(session) = &self.edit_session {
                !session.source_was_multiframe && SaveFormat::from_path(path).is_some()
            } else if let Some((anim_fmt, _)) = self.anim_edit {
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

    fn apply_crop_op_to_ui(&mut self, prev_dims: (u32, u32), crop_op: Option<CropTransform>) {
        if let Some(crop) = &mut self.ui_state.crop {
            crop.drag = None;
            if let Some(op) = crop_op {
                if let Some(rect) = crop.rect {
                    crop.rect = Some(rect.transformed(op, prev_dims.0, prev_dims.1));
                }
                if op.swaps_axes() && crop.preset.is_fixed_non_square() {
                    crop.swapped = !crop.swapped;
                }
            } else {
                crop.rect = None;
            }
        }
        if let Some(censor) = &mut self.ui_state.censor {
            censor.drag = None;
            if let Some(op) = crop_op {
                if let Some(rect) = censor.rect {
                    censor.rect = Some(rect.transformed(op, prev_dims.0, prev_dims.1));
                }
            } else {
                censor.rect = None;
            }
        }
    }

    fn active_frame_for_edit(&self) -> Option<Arc<DecodedFrame>> {
        if let Some(session) = &self.edit_session {
            return Some(Arc::clone(session.current()));
        }
        if let Some(frame) = &self.active_displayed_frame {
            return Some(Arc::clone(frame));
        }
        let img = self.active_image.as_ref()?;
        img.frames
            .get(self.anim.frame_index)
            .or_else(|| img.frames.first())
            .cloned()
            .map(Arc::new)
    }

    fn activate_edited_frame(
        &mut self,
        frame: Arc<DecodedFrame>,
        prev_dims: (u32, u32),
        crop_op: Option<CropTransform>,
    ) {
        // Pause and detach multi-frame streaming when pixel edits alter the active frame.
        self.anim_stream = None;
        self.anim_waiting_frame = None;
        self.anim.playing = false;
        self.ui_state.anim_playing = false;
        self.ui_state.anim_frame_count = 1;
        self.ui_state.anim_frame_index = 0;
        self.ui_state.anim_is_multi_page = false;
        self.sync_anim_seeking_ui();

        let mut downscaled_notice = None;
        if let Some(gpu) = &mut self.gpu {
            match gpu.frame_renderer.viewport_mut().set_image(
                &gpu.device,
                &gpu.queue,
                frame.width,
                frame.height,
                &frame.rgba,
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

        self.ui_state.image_dimensions = Some((frame.width, frame.height));
        self.apply_crop_op_to_ui(prev_dims, crop_op);
        self.active_displayed_frame = Some(frame);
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

    fn apply_orientation_edit(&mut self, toast_label: &str, op: CropTransform) {
        if self.edit_session.is_none()
            && let Some(img) = self.active_image.as_ref()
            && let Some(anim_fmt) = AnimatedFormat::from_decoded(img)
        {
            if let Err(err) = self.ensure_anim_source_bytes() {
                self.ui_state.show_toast(
                    format!("Animation edit failed: {err}"),
                    Duration::from_secs(3),
                );
                self.request_redraw();
                return;
            }
            let prev_dims = self.ui_state.image_dimensions.unwrap_or((1, 1));
            let (_, session) = self
                .anim_edit
                .get_or_insert_with(|| (anim_fmt, AnimEditSession::new()));
            let next_ori = session.push(op);
            self.refresh_oriented_anim_frame(prev_dims, Some(op));
            self.schedule_anim_pre_encode(anim_fmt, next_ori);
            self.ui_state
                .show_toast(toast_label.to_owned(), Duration::from_secs(2));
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

    fn apply_pixel_transform(
        &mut self,
        toast_label: &str,
        kind: PixelEditKind,
        transform: impl FnOnce(&DecodedFrame) -> Result<DecodedFrame, String>,
    ) {
        let Some(base_frame) = self.active_frame_for_edit() else {
            return;
        };
        let prev_dims = (base_frame.width, base_frame.height);
        let was_multiframe = self
            .edit_session
            .as_ref()
            .map_or(self.ui_state.anim_frame_count > 1, |s| {
                s.source_was_multiframe
            });
        let first_edit = self.edit_session.is_none();

        let next_frame = match transform(base_frame.as_ref()) {
            Ok(f) => Arc::new(f),
            Err(err) => {
                self.ui_state.show_toast(err, Duration::from_secs(3));
                self.request_redraw();
                return;
            }
        };

        let crop_op = match kind {
            PixelEditKind::Orientation(op) => {
                if let Some(plan) = &mut self.jpeg_lossless {
                    plan.push_orientation(op);
                }
                Some(op)
            }
            PixelEditKind::Crop(rect) => {
                if let Some(plan) = &mut self.jpeg_lossless {
                    plan.push_crop(rect);
                }
                None
            }
            PixelEditKind::Lossy => {
                if let Some(plan) = &mut self.jpeg_lossless {
                    plan.push_lossy();
                }
                None
            }
        };

        self.clear_anim_edit_state();
        let session = self
            .edit_session
            .get_or_insert_with(|| EditSession::new(base_frame, was_multiframe));
        session.push_edit(Arc::clone(&next_frame), crop_op);
        self.activate_edited_frame(next_frame, prev_dims, crop_op);

        if first_edit && was_multiframe {
            self.ui_state.show_toast(
                format!("{toast_label} (editing current frame; Save As exports static image)"),
                Duration::from_secs(3),
            );
        } else {
            self.ui_state
                .show_toast(toast_label.to_owned(), Duration::from_secs(2));
        }
    }

    fn enter_crop_mode(&mut self) {
        if self.ui_state.crop.is_some() {
            self.cancel_crop_mode();
            return;
        }
        if self.ui_state.image_dimensions.is_none() {
            return;
        }
        if let Some(censor) = self.ui_state.censor.take() {
            self.last_censor_mode = censor.mode;
            self.last_censor_strength = censor.strength;
        }
        self.anim.playing = false;
        self.ui_state.anim_playing = false;
        self.ui_state.crop = Some(CropUiState::empty());
        self.sync_camera_transform();
        self.request_redraw();
    }

    fn cancel_crop_mode(&mut self) {
        self.ui_state.crop = None;
        self.sync_camera_transform();
        self.request_redraw();
    }

    fn sync_censor_preview_overlay(&mut self) {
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
            self.censor_preview_key = None;
            if let Some(gpu) = &mut self.gpu {
                gpu.frame_renderer.viewport_mut().clear_overlay_patch();
            }
            return;
        };

        let rect = rect.clamped(frame.width, frame.height);
        let key = (Arc::as_ptr(&frame) as usize, rect, mode, strength);
        let needs_upload = self.censor_preview_key != Some(key)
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
            self.censor_preview_key = Some(key);
        } else {
            self.censor_preview_key = None;
            if let Some(gpu) = &mut self.gpu {
                gpu.frame_renderer.viewport_mut().clear_overlay_patch();
            }
        }
    }

    fn enter_censor_mode(&mut self) {
        if self.ui_state.censor.is_some() {
            self.cancel_censor_mode();
            return;
        }
        if self.ui_state.image_dimensions.is_none() {
            return;
        }
        self.ui_state.crop = None;
        self.anim.playing = false;
        self.ui_state.anim_playing = false;
        self.ui_state.censor = Some(CensorUiState::new(
            self.last_censor_mode,
            self.last_censor_strength,
        ));
        self.sync_camera_transform();
        self.request_redraw();
    }

    fn cancel_censor_mode(&mut self) {
        if let Some(censor) = self.ui_state.censor.take() {
            self.last_censor_mode = censor.mode;
            self.last_censor_strength = censor.strength;
        }
        self.sync_camera_transform();
        self.request_redraw();
    }

    fn apply_censor(&mut self) {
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
        self.last_censor_mode = mode;
        self.last_censor_strength = strength;
        let label = match mode {
            CensorMode::Pixelate => format!("Pixelated {}×{}", rect.width, rect.height),
            CensorMode::Blur => format!("Blurred {}×{}", rect.width, rect.height),
            CensorMode::Black => format!("Blacked out {}×{}", rect.width, rect.height),
        };
        self.apply_pixel_transform(&label, PixelEditKind::Lossy, |frame| {
            censor_rgba_region(frame, rect, mode, strength)
        });
    }

    fn apply_crop(&mut self) {
        let Some(crop) = &self.ui_state.crop else {
            return;
        };
        let Some(rect) = crop.rect else {
            self.ui_state
                .show_toast("Drag on image to select crop area", Duration::from_secs(2));
            self.request_redraw();
            return;
        };
        self.ui_state.crop = None;
        let dims = (rect.width, rect.height);
        self.apply_pixel_transform(
            &format!("Cropped to {}×{}", dims.0, dims.1),
            PixelEditKind::Crop(rect),
            |frame| crop_rgba(frame, rect),
        );
    }

    fn crop_to_clipboard(&mut self) {
        let Some(rect) = self.ui_state.crop.as_ref().and_then(|c| c.rect) else {
            return;
        };
        let Some(frame) = self.active_frame_for_edit() else {
            return;
        };
        match crop_rgba(frame.as_ref(), rect) {
            Ok(mut cropped) => {
                if self.monochrome {
                    bake_monochrome_rgba(&mut cropped.rgba);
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

    fn crop_to_file(&mut self) {
        let Some(rect) = self.ui_state.crop.as_ref().and_then(|c| c.rect) else {
            return;
        };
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
        if self.monochrome {
            bake_monochrome_rgba(&mut cropped.rgba);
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

    fn open_resize_dialog(&mut self) {
        let Some((w, h)) = self.ui_state.image_dimensions else {
            return;
        };
        self.ui_state.crop = None;
        if let Some(censor) = self.ui_state.censor.take() {
            self.last_censor_mode = censor.mode;
            self.last_censor_strength = censor.strength;
        }
        self.ui_state.resize_modal = Some(ResizeModalState::new(w, h));
        self.request_redraw();
    }

    fn apply_resize(&mut self, width: u32, height: u32, filter: ResizeFilter) {
        self.ui_state.resize_modal = None;
        self.apply_pixel_transform(
            &format!("Resized to {width}×{height}"),
            PixelEditKind::Lossy,
            |frame| resize_rgba(frame, width, height, filter),
        );
    }

    fn ensure_jpeg_source_bytes(&mut self) -> Option<Arc<[u8]>> {
        if let Some(plan) = &self.jpeg_lossless
            && let Some(bytes) = &plan.source_bytes
        {
            return Some(Arc::clone(bytes));
        }
        let raw = self
            .source
            .as_ref()
            .and_then(|src| src.read_bytes(self.active_index).ok())
            .or_else(|| {
                self.ui_state
                    .active_path
                    .as_deref()
                    .and_then(|p| std::fs::read(p).ok())
            })?;
        let arc: Arc<[u8]> = Arc::from(raw);
        if let Some(plan) = &mut self.jpeg_lossless {
            plan.source_bytes = Some(Arc::clone(&arc));
        }
        Some(arc)
    }

    fn try_encode_lossless_jpeg(&mut self, override_crop: Option<CropRect>) -> Option<Vec<u8>> {
        if self.monochrome {
            return None;
        }
        let (ori, plan_crop) = self.jpeg_lossless.as_ref()?.current?;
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

    fn ensure_anim_source_bytes(&mut self) -> Result<Arc<[u8]>, String> {
        if let Some(bytes) = &self.anim_source_bytes {
            return Ok(Arc::clone(bytes));
        }
        if let Some(img) = &self.active_image
            && let Some(spec) = &img.stream
        {
            let bytes = Arc::clone(&spec.bytes);
            self.anim_source_bytes = Some(Arc::clone(&bytes));
            return Ok(bytes);
        }
        let source = self
            .source
            .as_ref()
            .ok_or_else(|| "no active image source".to_owned())?;
        let raw = source
            .read_bytes(self.active_index)
            .map_err(|err| format!("failed to read animation bytes: {err}"))?;
        let bytes: Arc<[u8]> = Arc::from(raw);
        self.anim_source_bytes = Some(Arc::clone(&bytes));
        Ok(bytes)
    }

    fn anim_stage_filename(&self, format: AnimatedFormat) -> String {
        let ext = format.extension();
        let fallback = format!("quicklime_anim.{ext}");
        self.ui_state
            .display_name
            .as_deref()
            .and_then(|n| Path::new(n).file_stem()?.to_str())
            .map(|stem| platform::sanitize_drag_filename(&format!("{stem}.{ext}"), &fallback))
            .unwrap_or(fallback)
    }

    fn refresh_oriented_anim_frame(
        &mut self,
        prev_dims: (u32, u32),
        crop_op: Option<CropTransform>,
    ) {
        let idx = self.anim.frame_index;
        let raw_frame = if let Some(stream) = &self.anim_stream {
            stream.get_frame(idx)
        } else if let Some(img) = &self.active_image {
            img.frames.get(idx).cloned().map(Arc::new)
        } else {
            None
        };

        if let Some(frame) = raw_frame {
            self.upload_frame_to_gpu(frame, idx);
        } else if let (Some(displayed), Some(op)) = (self.active_displayed_frame.clone(), crop_op) {
            let next = Arc::new(match op {
                CropTransform::RotateCw => rotate_90_cw(&displayed),
                CropTransform::RotateCcw => rotate_90_ccw(&displayed),
                CropTransform::Rotate180 => rotate_180(&displayed),
                CropTransform::FlipHorizontal => flip_horizontal(&displayed),
                CropTransform::FlipVertical => flip_vertical(&displayed),
            });
            self.upload_raw_frame_to_gpu(next, idx);
        }

        self.apply_crop_op_to_ui(prev_dims, crop_op);
        self.sync_edit_ui_state();
        self.update_window_title();
        self.request_redraw();
    }

    fn schedule_anim_pre_encode(&mut self, format: AnimatedFormat, orientation: Orientation) {
        self.cancel_anim_pre_encode();
        let monochrome = self.monochrome;
        if let Some(staged) = &self.anim_staged
            && staged.format == format
            && staged.orientation == orientation
            && staged.monochrome == monochrome
        {
            return;
        }
        self.clear_anim_staged();
        if orientation.is_identity() && !monochrome {
            return;
        }
        let auto_cap = match format {
            AnimatedFormat::Gif => 2000,
            AnimatedFormat::Apng | AnimatedFormat::WebP => 300,
        };
        if self.ui_state.anim_frame_count > auto_cap {
            return;
        }
        self.anim_encode_at = Some(Instant::now() + Duration::from_millis(250));
    }

    fn start_anim_pre_encode(&mut self) {
        self.anim_encode_at = None;
        let Some((format, session)) = &self.anim_edit else {
            return;
        };
        let format = *format;
        let orientation = session.current();
        let monochrome = self.monochrome;
        if orientation.is_identity() && !monochrome {
            return;
        }
        if let Some(staged) = &self.anim_staged
            && staged.format == format
            && staged.orientation == orientation
            && staged.monochrome == monochrome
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

        self.anim_encode_generation = self.anim_encode_generation.wrapping_add(1);
        let generation = self.anim_encode_generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        self.anim_encode_cancel = Some(cancel);
        self.anim_encode_in_flight = Some((generation, orientation, monochrome));

        let shared = Arc::clone(&self.anim_encode_shared);
        let proxy = self.proxy.clone();
        let stage_dir_cleanup = stage_dir.clone();
        let spawn_res = std::thread::Builder::new()
            .name("quicklime-anim-encode".to_owned())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let encoded = transform_animation(
                        &raw_bytes,
                        format,
                        orientation,
                        monochrome,
                        &cancel_worker,
                    )?;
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
                    orientation,
                    monochrome,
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
            self.anim_encode_in_flight = None;
            self.anim_encode_cancel = None;
        }
    }

    fn absorb_anim_encode_outcome(&mut self, outcome: AnimEncodeOutcome) -> Result<(), String> {
        if outcome.generation != self.anim_encode_generation {
            if let Ok((_, file, dir)) = outcome.result {
                self.remove_staged_dir_if_unused(&file, &dir);
            }
            return Err("stale animation encode discarded".to_owned());
        }
        self.anim_encode_in_flight = None;
        match outcome.result {
            Ok((bytes, staged_file, stage_dir)) => {
                self.clear_anim_staged();
                self.anim_staged = Some(AnimStagedResult {
                    orientation: outcome.orientation,
                    monochrome: outcome.monochrome,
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

    fn handle_anim_encoded(&mut self) {
        let maybe_outcome = self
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

    fn resolve_edited_anim_staged(&mut self) -> Result<(Arc<[u8]>, PathBuf), String> {
        let (format, orientation) = self
            .anim_edit
            .as_ref()
            .map(|(f, s)| (*f, s.current()))
            .ok_or_else(|| "no active animation edit session".to_owned())?;
        let monochrome = self.monochrome;

        if let Some(staged) = &self.anim_staged
            && staged.format == format
            && staged.orientation == orientation
            && staged.monochrome == monochrome
        {
            return Ok((Arc::clone(&staged.bytes), staged.staged_file.clone()));
        }

        if let Some((in_flight_gen, in_flight_ori, in_flight_mono)) = self.anim_encode_in_flight
            && in_flight_gen == self.anim_encode_generation
            && in_flight_ori == orientation
            && in_flight_mono == monochrome
        {
            let outcome = {
                let (lock, cvar) = &*self.anim_encode_shared;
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
                && let Some(staged) = &self.anim_staged
                && staged.format == format
                && staged.orientation == orientation
                && staged.monochrome == monochrome
            {
                return Ok((Arc::clone(&staged.bytes), staged.staged_file.clone()));
            }
        }

        self.cancel_anim_pre_encode();
        let raw_bytes = self.ensure_anim_source_bytes()?;
        let bytes: Arc<[u8]> = if orientation.is_identity() && !monochrome {
            raw_bytes
        } else {
            Arc::from(transform_animation(
                &raw_bytes,
                format,
                orientation,
                monochrome,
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
        self.anim_staged = Some(AnimStagedResult {
            orientation,
            monochrome,
            format,
            bytes: Arc::clone(&bytes),
            staged_file: staged_file.clone(),
            stage_dir,
        });
        Ok((bytes, staged_file))
    }

    fn resolve_anim_bytes_for_save(&mut self) -> Result<Arc<[u8]>, String> {
        let Some((_, session)) = &self.anim_edit else {
            return Err("no active animation edit session".to_owned());
        };
        if session.current().is_identity() && !self.monochrome {
            self.ensure_anim_source_bytes()
        } else {
            self.resolve_edited_anim_staged().map(|(bytes, _)| bytes)
        }
    }

    fn undo_edit(&mut self) {
        if let Some((next, crop_op)) = self.edit_session.as_mut().and_then(EditSession::undo) {
            if let Some(plan) = &mut self.jpeg_lossless {
                plan.undo();
            }
            let prev_dims = self.ui_state.image_dimensions.unwrap_or((1, 1));
            self.activate_edited_frame(next, prev_dims, crop_op);
            self.ui_state
                .show_toast("Undid edit", Duration::from_secs(2));
            return;
        }
        if let Some((anim_fmt, session)) = self.anim_edit.as_mut()
            && let Some((next_ori, crop_op)) = session.undo()
        {
            let anim_fmt = *anim_fmt;
            let prev_dims = self.ui_state.image_dimensions.unwrap_or((1, 1));
            self.refresh_oriented_anim_frame(prev_dims, Some(crop_op));
            self.schedule_anim_pre_encode(anim_fmt, next_ori);
            self.ui_state
                .show_toast("Undid edit", Duration::from_secs(2));
        }
    }

    fn redo_edit(&mut self) {
        if let Some((next, crop_op)) = self.edit_session.as_mut().and_then(EditSession::redo) {
            if let Some(plan) = &mut self.jpeg_lossless {
                plan.redo();
            }
            let prev_dims = self.ui_state.image_dimensions.unwrap_or((1, 1));
            self.activate_edited_frame(next, prev_dims, crop_op);
            self.ui_state
                .show_toast("Redid edit", Duration::from_secs(2));
            return;
        }
        if let Some((anim_fmt, session)) = self.anim_edit.as_mut()
            && let Some((next_ori, crop_op)) = session.redo()
        {
            let anim_fmt = *anim_fmt;
            let prev_dims = self.ui_state.image_dimensions.unwrap_or((1, 1));
            self.refresh_oriented_anim_frame(prev_dims, Some(crop_op));
            self.schedule_anim_pre_encode(anim_fmt, next_ori);
            self.ui_state
                .show_toast("Redid edit", Duration::from_secs(2));
        }
    }

    fn default_save_location(&self, stem_suffix: &str) -> (String, Option<PathBuf>, String) {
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

    fn record_saved_active_path(&mut self, saved_path: &Path, byte_len: u64) {
        if self
            .ui_state
            .active_path
            .as_ref()
            .is_some_and(|p| normalized_path_id(p) == normalized_path_id(saved_path))
        {
            self.last_self_save = Some((saved_path.to_path_buf(), Instant::now()));
            if let Some(entry_id) = &self.active_entry_id {
                self.cache.remove_entry(self.source_id, entry_id);
            }
            self.ui_state.file_size = Some(byte_len);
            self.refresh_fs_metadata();
        }
    }

    fn save_active_image(&mut self, force_save_as: bool) -> bool {
        if self.edit_session.is_none()
            && let Some((anim_fmt, _)) = self.anim_edit
        {
            return self.save_edited_animation(anim_fmt, force_save_as);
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
                match encode_rgba_to_format(img_w, img_h, &rgba, format, self.jpeg_quality) {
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
            if let Some(session) = &mut self.edit_session {
                session.mark_saved();
            }
            self.monochrome_saved = self.monochrome;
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

        if let Some(session) = &mut self.edit_session {
            session.mark_saved();
        }
        self.monochrome_saved = self.monochrome;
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

    fn save_edited_animation(&mut self, anim_fmt: AnimatedFormat, force_save_as: bool) -> bool {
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
            if let Some((_, session)) = &mut self.anim_edit {
                session.mark_saved();
            }
            self.monochrome_saved = self.monochrome;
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
        let mut dialog = rfd::FileDialog::new()
            .set_title("Save Animation As")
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
        let Some(mut target_path) = dialog.save_file() else {
            return false;
        };
        if target_path.extension().is_none() {
            target_path.set_extension(default_ext);
        }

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
            let encoded =
                match encode_rgba_to_format(img_w, img_h, &rgba, static_fmt, self.jpeg_quality) {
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

        if let Some((_, session)) = &mut self.anim_edit {
            session.mark_saved();
        }
        self.monochrome_saved = self.monochrome;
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
    fn prompt_save_as_rgba(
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
            match encode_rgba_to_format(width, height, rgba, format, self.jpeg_quality) {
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

    fn guard_unsaved(&mut self, action: PendingUnsavedAction) -> bool {
        if !self.has_unsaved_edits() {
            self.ui_state.crop = None;
            self.ui_state.censor = None;
            return true;
        }

        let action_description = match &action {
            PendingUnsavedAction::StepEntry(_) | PendingUnsavedAction::SelectEntry(_) => {
                "switching images"
            }
            PendingUnsavedAction::OpenPath(_) => "opening another file",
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
        self.pending_unsaved_action = Some(action);
        self.ui_state.unsaved_modal = Some(UnsavedModalState {
            display_name,
            can_save_in_place: self.ui_state.can_save_in_place,
            action_description,
        });
        self.request_redraw();
        false
    }

    fn execute_pending_unsaved_action(&mut self, action: PendingUnsavedAction) {
        match action {
            PendingUnsavedAction::StepEntry(delta) => {
                if let Some(source) = &self.source
                    && !source.is_empty()
                {
                    let len = source.len();
                    let next =
                        (self.active_index as isize + delta).rem_euclid(len as isize) as usize;
                    self.select_entry_immediate(next);
                }
            }
            PendingUnsavedAction::SelectEntry(idx) => self.select_entry_immediate(idx),
            PendingUnsavedAction::OpenPath(path) => self.open_path_immediate(path),
            PendingUnsavedAction::PasteImage => self.paste_from_clipboard_immediate(),
            PendingUnsavedAction::CloseWindow => {
                self.should_exit = true;
            }
        }
    }

    fn sync_settings_from_runtime(&mut self) {
        self.settings.zoom_mode = self.base_zoom_mode;
        self.settings.smooth_scaling = self.smooth_scaling;
        self.settings.files_sidebar_open = self.ui_state.files_sidebar_open;
        self.settings.files_sidebar_width =
            (self.ui_state.files_sidebar_width * 10.0).round() / 10.0;
        self.settings.info_panel_open = self.ui_state.info_panel_open;
        self.settings.info_panel_width = (self.ui_state.info_panel_width * 10.0).round() / 10.0;
        self.settings.match_explorer_sort = self.ui_state.match_explorer_sort;

        if let Some(window) = &self.window
            && !self.ui_state.fullscreen
            && window.is_minimized() != Some(true)
        {
            let maximized = window.is_maximized();
            self.settings.window_maximized = maximized;
            if !maximized {
                let size = window.inner_size();
                if size.width > 0
                    && size.height > 0
                    && let Ok(pos) = window.outer_position()
                    && pos.x > -30_000
                    && pos.y > -30_000
                {
                    self.settings.window_rect = Some(WindowRect {
                        x: pos.x,
                        y: pos.y,
                        width: size.width,
                        height: size.height,
                    });
                }
            }
        }

        if self.settings != self.last_saved_settings && self.settings_dirty_at.is_none() {
            self.settings_dirty_at = Some(Instant::now() + Duration::from_millis(500));
        }
    }

    fn flush_settings_if_dirty(&mut self) {
        self.settings_dirty_at = None;
        if self.settings_load_error.is_some() {
            // Preserve the user's unreadable/corrupt settings file rather than overwriting it with defaults.
            return;
        }
        if self.settings == self.last_saved_settings {
            return;
        }
        let Some(path) = &self.settings_path else {
            return;
        };
        if let Err(err) = settings::save_to_path(&self.settings, path) {
            eprintln!("warning: {err}");
            if !self.settings_save_warned {
                self.settings_save_warned = true;
                self.ui_state.show_toast(
                    format!("Could not save settings: {err}"),
                    Duration::from_secs(4),
                );
            }
        } else {
            self.last_saved_settings = self.settings.clone();
            self.settings_save_warned = false;
        }
    }

    fn set_zoom_mode(&mut self, mode: ZoomMode) {
        if !matches!(mode, ZoomMode::Manual(_)) {
            self.base_zoom_mode = mode;
        }
        self.zoom_mode = mode;
        if matches!(mode, ZoomMode::ShrinkToFit | ZoomMode::FitToWindow) {
            self.pan_offset = [0.0, 0.0];
        }
        self.sync_camera_transform();
        self.sync_settings_from_runtime();
        self.request_redraw();
    }

    fn toggle_smooth(&mut self) {
        self.smooth_scaling = !self.smooth_scaling;
        self.sync_camera_transform();
        self.sync_settings_from_runtime();
        self.ui_state.show_toast(
            if self.smooth_scaling {
                "Smooth scaling enabled"
            } else {
                "Crisp pixel scaling (nearest)"
            },
            Duration::from_secs(2),
        );
        self.request_redraw();
    }

    fn toggle_monochrome(&mut self) {
        if self.active_image.is_none() {
            return;
        }
        self.monochrome = !self.monochrome;
        self.ui_state.monochrome = self.monochrome;

        if self.edit_session.is_none()
            && let Some(img) = self.active_image.as_ref()
            && let Some(anim_fmt) = AnimatedFormat::from_decoded(img)
        {
            if let Err(err) = self.ensure_anim_source_bytes() {
                self.ui_state.show_toast(
                    format!("Monochrome filter error: {err}"),
                    Duration::from_secs(3),
                );
            } else {
                let cur_ori = self
                    .anim_edit
                    .get_or_insert_with(|| (anim_fmt, AnimEditSession::new()))
                    .1
                    .current();
                self.schedule_anim_pre_encode(anim_fmt, cur_ori);
            }
        }

        self.sync_edit_ui_state();
        self.sync_camera_transform();
        self.update_window_title();
        self.ui_state.show_toast(
            if self.monochrome {
                "Monochrome enabled"
            } else {
                "Monochrome disabled"
            },
            Duration::from_secs(2),
        );
        self.request_redraw();
    }

    fn zoom_by(&mut self, factor: f32, cursor_in_window: Option<[f32; 2]>) {
        let Some(img) = &self.active_image else {
            return;
        };
        let (iw, ih) = self
            .active_displayed_frame
            .as_ref()
            .map(|f| (f.width, f.height))
            .or_else(|| {
                img.frames
                    .get(self.anim.frame_index)
                    .or_else(|| img.frames.first())
                    .map(|f| (f.width, f.height))
            })
            .unwrap_or_else(|| img.dimensions());
        let vp = [
            self.last_viewport_rect.width,
            self.last_viewport_rect.height,
        ];
        let padding_phys = self.active_viewport_padding_phys();
        let old_zoom = compute_effective_zoom_padded(self.zoom_mode, [iw, ih], vp, padding_phys);
        let new_zoom = (old_zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);

        if let Some([wx, wy]) = cursor_in_window {
            let local = [
                wx - self.last_viewport_rect.x as f32,
                wy - self.last_viewport_rect.y as f32,
            ];
            self.pan_offset = zoom_around_cursor(old_zoom, new_zoom, self.pan_offset, local, vp);
        }

        self.zoom_mode = ZoomMode::Manual(new_zoom);
        self.sync_camera_transform();
        self.request_redraw();
    }

    fn toggle_anim_play(&mut self) {
        let Some(img) = self.active_image.clone() else {
            return;
        };
        if img.is_multi_page {
            return;
        }
        let frame_count = self
            .anim_stream
            .as_ref()
            .map(AnimationStreamPlayer::total_frames)
            .unwrap_or(img.frames.len());
        let current_delay = self
            .active_displayed_frame
            .as_ref()
            .map(|f| f.delay)
            .unwrap_or(Duration::from_millis(100));
        let restarted =
            self.anim
                .toggle_play_with_delay(Instant::now(), frame_count, current_delay);
        self.ui_state.anim_playing = self.anim.playing;
        if self.anim.playing {
            self.anim_waiting_frame = None;
            if let Some(stream) = &self.anim_stream {
                stream.set_cursor(self.anim.frame_index, true);
            }
        } else {
            self.anim_waiting_frame = None;
            if let Some(stream) = &self.anim_stream {
                stream.set_cursor(self.anim.frame_index, false);
            }
        }
        self.sync_anim_seeking_ui();
        if restarted {
            self.upload_current_anim_frame(&img);
        }
        self.request_redraw();
    }

    fn step_anim_frame(&mut self, delta: isize) {
        let Some(img) = self.active_image.clone() else {
            return;
        };
        let total = self
            .anim_stream
            .as_ref()
            .map(AnimationStreamPlayer::total_frames)
            .unwrap_or(img.frames.len());
        self.anim.step(delta, total);
        self.ui_state.anim_playing = false;
        self.ui_state.anim_frame_index = self.anim.frame_index;
        self.ui_state.anim_frame_count = total;
        if let Some(stream) = &self.anim_stream {
            stream.set_cursor(self.anim.frame_index, false);
        }
        self.upload_current_anim_frame(&img);
        self.request_redraw();
    }

    fn upload_frame_to_gpu(&mut self, frame: Arc<DecodedFrame>, frame_index: usize) {
        let frame = self.orient_frame(frame);
        self.upload_raw_frame_to_gpu(frame, frame_index);
    }

    fn upload_raw_frame_to_gpu(&mut self, frame: Arc<DecodedFrame>, frame_index: usize) {
        if let Some(gpu) = &mut self.gpu
            && let Err(err) = gpu.frame_renderer.viewport_mut().update_image_pixels(
                &gpu.device,
                &gpu.queue,
                frame.width,
                frame.height,
                &frame.rgba,
            )
        {
            self.ui_state.error_message = Some(err);
        }
        self.ui_state.image_dimensions = Some((frame.width, frame.height));
        self.ui_state.anim_frame_index = frame_index;
        self.active_displayed_frame = Some(frame);
        self.sync_camera_transform();
    }

    fn upload_current_anim_frame(&mut self, img: &DecodedImage) {
        let target_idx = self.anim.frame_index;
        if let Some(stream) = &self.anim_stream {
            if let Some(frame) = stream.get_frame(target_idx) {
                self.anim_waiting_frame = None;
                self.sync_anim_seeking_ui();
                self.upload_frame_to_gpu(frame, target_idx);
            } else {
                self.anim_waiting_frame = Some(target_idx);
                self.ui_state.anim_frame_index = target_idx;
                self.sync_anim_seeking_ui();
            }
            return;
        }
        let Some(frame) = img.frames.get(target_idx).cloned() else {
            return;
        };
        self.upload_frame_to_gpu(Arc::new(frame), target_idx);
    }

    fn advance_animation_if_due(&mut self, now: Instant) -> AnimTick {
        if !self.anim.playing {
            return AnimTick {
                frame_changed: false,
                playback_changed: false,
                next_deadline: None,
            };
        }
        let Some(img) = self.active_image.clone() else {
            return AnimTick {
                frame_changed: false,
                playback_changed: false,
                next_deadline: None,
            };
        };

        if let Some(stream) = &self.anim_stream {
            let total_frames = stream.total_frames();
            self.ui_state.anim_frame_count = total_frames;
            if total_frames <= 1 || self.anim_waiting_frame.is_some() {
                return AnimTick {
                    frame_changed: false,
                    playback_changed: false,
                    next_deadline: None,
                };
            }
            let Some(deadline) = self.anim.next_frame_at else {
                return AnimTick {
                    frame_changed: false,
                    playback_changed: false,
                    next_deadline: None,
                };
            };
            if now < deadline {
                return AnimTick {
                    frame_changed: false,
                    playback_changed: false,
                    next_deadline: Some(deadline),
                };
            }

            let Some(next_idx) = self.anim.next_stream_target(total_frames, img.loop_count) else {
                self.anim.playing = false;
                self.anim.completed = true;
                self.anim.next_frame_at = None;
                self.ui_state.anim_playing = false;
                stream.set_cursor(self.anim.frame_index, false);
                return AnimTick {
                    frame_changed: false,
                    playback_changed: true,
                    next_deadline: None,
                };
            };

            let wrapped = next_idx == 0;
            if let Some(frame) = stream.get_frame(next_idx) {
                if wrapped {
                    self.anim.loops_done += 1;
                }
                self.anim.frame_index = next_idx;
                let next_deadline = now + frame.delay;
                self.anim.next_frame_at = Some(next_deadline);
                stream.set_cursor(next_idx, true);
                self.upload_frame_to_gpu(frame, next_idx);
                return AnimTick {
                    frame_changed: true,
                    playback_changed: false,
                    next_deadline: Some(next_deadline),
                };
            }

            // Hold cleanly at current frame until the streamer decodes `next_idx`.
            self.anim_waiting_frame = Some(next_idx);
            self.anim.next_frame_at = None;
            stream.set_cursor(next_idx, true);
            self.sync_anim_seeking_ui();
            return AnimTick {
                frame_changed: false,
                playback_changed: false,
                next_deadline: None,
            };
        }

        let tick = self.anim.tick(now, &img.frames, img.loop_count);
        if tick.frame_changed {
            self.upload_current_anim_frame(&img);
        }
        if tick.playback_changed {
            self.ui_state.anim_playing = self.anim.playing;
        }
        tick
    }

    fn handle_anim_frame_ready(&mut self) {
        let Some(stream) = &self.anim_stream else {
            return;
        };
        let total = stream.total_frames();
        self.ui_state.anim_frame_count = total;
        if let Some(err) = stream.take_error() {
            self.anim.playing = false;
            self.anim.next_frame_at = None;
            self.anim_waiting_frame = None;
            self.sync_anim_seeking_ui();
            self.ui_state.anim_playing = false;
            self.ui_state.show_toast(
                format!("Animation stream stopped: {err}"),
                Duration::from_secs(4),
            );
            self.request_redraw();
            return;
        }

        let Some(target_idx) = self.anim_waiting_frame else {
            return;
        };
        let wrapped = target_idx == 0 && self.anim.frame_index > 0;
        let Some(frame) = stream.get_frame(target_idx) else {
            self.sync_anim_seeking_ui();
            self.request_redraw();
            return;
        };

        self.anim_waiting_frame = None;
        self.sync_anim_seeking_ui();
        if self.anim.playing && wrapped {
            self.anim.loops_done += 1;
        }
        self.anim.frame_index = target_idx;
        let delay = frame.delay;
        self.upload_frame_to_gpu(frame, target_idx);
        if self.anim.playing {
            self.anim.next_frame_at = Some(Instant::now() + delay);
        }
        self.request_redraw();
    }

    fn active_cache_key(&self) -> Option<crate::cache::CacheKey> {
        let source = self.source.as_deref()?;
        cache_key_for(source, self.source_id, self.active_index)
    }

    fn handle_decode_ready(&mut self) {
        let results = self.cache.poll_results();
        let Some(active_key) = self.active_cache_key() else {
            return;
        };

        for res in results {
            if res.key != active_key {
                continue;
            }
            if res.cancelled {
                if self.active_image.is_none()
                    && let Some(source) = &self.source
                {
                    self.cache
                        .request_and_prefetch(source, self.source_id, self.active_index);
                }
                continue;
            }
            match res.result {
                Ok(img) => {
                    let is_reload =
                        self.pending_reload_notice_key.take().as_ref() == Some(&res.key);
                    self.pending_write_retry_key = None;
                    self.activate_decoded_image(img);
                    if is_reload {
                        self.ui_state
                            .show_toast("Reloaded updated image", Duration::from_secs(2));
                    }
                    self.request_redraw();
                }
                Err(DecodeError::Source(SourceError::PasswordRequired)) => {
                    self.ui_state.loading = false;
                    if let Some(archive_path) = self.active_archive_path.clone() {
                        self.open_password_prompt(archive_path, None, Some(self.active_index));
                    } else {
                        self.ui_state.error_title = Some("Password required".to_owned());
                        self.ui_state.error_message =
                            Some(SourceError::PasswordRequired.to_string());
                    }
                    self.request_redraw();
                }
                Err(DecodeError::Source(SourceError::WrongPassword)) => {
                    self.ui_state.loading = false;
                    if let Some(archive_path) = self.active_archive_path.clone() {
                        self.archive_passwords
                            .remove(&archive_password_key(&archive_path));
                        self.open_password_prompt(
                            archive_path,
                            Some("Incorrect password. Please try again.".to_owned()),
                            Some(self.active_index),
                        );
                    } else {
                        self.ui_state.error_title = Some("Incorrect password".to_owned());
                        self.ui_state.error_message = Some(SourceError::WrongPassword.to_string());
                    }
                    self.request_redraw();
                }
                Err(DecodeError::Source(SourceError::NotFound(msg))) => {
                    self.pending_reload_notice_key = None;
                    self.ui_state.loading = false;
                    self.ui_state.error_title = Some("File not found".to_owned());
                    self.ui_state.error_message = Some(msg);
                    if let Some(gpu) = &mut self.gpu {
                        gpu.frame_renderer.viewport_mut().clear_image();
                    }
                    if self.active_folder.is_some() {
                        self.schedule_folder_rescan(self.source_id);
                    }
                    self.request_redraw();
                }
                Err(DecodeError::Source(SourceError::PermissionDenied(msg))) => {
                    self.pending_reload_notice_key = None;
                    self.ui_state.loading = false;
                    self.ui_state.error_title = Some("Permission denied".to_owned());
                    self.ui_state.error_message = Some(msg);
                    if let Some(gpu) = &mut self.gpu {
                        gpu.frame_renderer.viewport_mut().clear_image();
                    }
                    self.request_redraw();
                }
                Err(DecodeError::Source(SourceError::TooLarge(msg))) => {
                    self.pending_reload_notice_key = None;
                    self.ui_state.loading = false;
                    self.ui_state.error_title = Some("File too large".to_owned());
                    self.ui_state.error_message = Some(msg);
                    if let Some(gpu) = &mut self.gpu {
                        gpu.frame_renderer.viewport_mut().clear_image();
                    }
                    self.request_redraw();
                }
                Err(err) => {
                    // An external writer may have been mid-flush when the 180 ms rescan fired; schedule one retry.
                    let is_reload = self.pending_reload_notice_key.as_ref() == Some(&res.key);
                    if is_reload
                        && self.active_folder.is_some()
                        && self.pending_write_retry_key.as_ref() != Some(&res.key)
                    {
                        self.pending_write_retry_key = Some(res.key.clone());
                        self.folder_rescan_at = Some(Instant::now() + Duration::from_millis(450));
                    } else {
                        self.pending_reload_notice_key = None;
                    }
                    self.ui_state.loading = false;
                    self.ui_state.error_title = Some("Unable to decode image".to_owned());
                    self.ui_state.error_message = Some(err.to_string());
                    if let Some(gpu) = &mut self.gpu {
                        gpu.frame_renderer.viewport_mut().clear_image();
                    }
                    self.request_redraw();
                }
            }
        }
    }

    fn toggle_fullscreen(&mut self) {
        let Some(window) = &self.window else {
            return;
        };
        self.ui_state.fullscreen = !self.ui_state.fullscreen;
        if self.ui_state.fullscreen {
            window.set_fullscreen(Some(Fullscreen::Borderless(None)));
        } else {
            window.set_fullscreen(None);
        }
        self.request_redraw();
    }

    fn request_open_file_dialog(&self) {
        let _ = self.proxy.send_event(AppEvent::OpenFileDialog);
    }

    fn request_drag_out(&self) {
        let _ = self.proxy.send_event(AppEvent::StartDragOut);
    }

    /// Exports the currently displayed frame with live display filters baked into RGBA8.
    fn export_active_rgba(&self) -> Option<(u32, u32, Vec<u8>)> {
        let (w, h, mut rgba) = if let Some(frame) = &self.active_displayed_frame {
            (frame.width, frame.height, frame.rgba.clone())
        } else {
            let img = self.active_image.as_ref()?;
            let frame = img
                .frames
                .get(self.anim.frame_index)
                .or_else(|| img.frames.first())?;
            (frame.width, frame.height, frame.rgba.clone())
        };
        if self.monochrome {
            bake_monochrome_rgba(&mut rgba);
        }
        Some((w, h, rgba))
    }

    fn owner_hwnd(&self) -> Option<isize> {
        window_hwnd(self.window.as_ref()?)
    }

    fn set_active_as_wallpaper(&mut self, style: WallpaperStyle) {
        let Some((width, height, rgba)) = self.export_active_rgba() else {
            self.ui_state
                .show_toast("No image loaded", Duration::from_secs(2));
            self.request_redraw();
            return;
        };
        let Some(dest) = settings::default_wallpaper_path() else {
            self.ui_state.show_toast(
                "Wallpaper failed: unable to resolve settings folder",
                Duration::from_secs(3),
            );
            self.request_redraw();
            return;
        };

        self.ui_state.show_toast(
            format!("Setting wallpaper ({})...", style.label()),
            Duration::from_secs(2),
        );
        self.request_redraw();

        let results = Arc::clone(&self.wallpaper_results);
        let proxy = self.proxy.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("quicklime-wallpaper".to_owned())
            .spawn(move || {
                let outcome = (|| -> Result<WallpaperStyle, String> {
                    if let Some(parent) = dest.parent() {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| format!("failed to create wallpaper directory: {e}"))?;
                    }
                    let encoded = encode_rgba_to_format(
                        width,
                        height,
                        &rgba,
                        SaveFormat::Png,
                        DEFAULT_JPEG_QUALITY,
                    )?;
                    write_file_atomic(&dest, &encoded)?;
                    platform::set_desktop_wallpaper(&dest, style)?;
                    Ok(style)
                })();
                if let Ok(mut guard) = results.lock() {
                    guard.push(outcome);
                }
                let _ = proxy.send_event(AppEvent::WallpaperFinished);
            })
        {
            self.ui_state
                .show_toast(format!("Wallpaper failed: {err}"), Duration::from_secs(3));
            self.request_redraw();
        }
    }

    fn handle_wallpaper_finished(&mut self) {
        let outcomes: Vec<Result<WallpaperStyle, String>> = match self.wallpaper_results.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(_) => return,
        };
        for outcome in outcomes {
            match outcome {
                Ok(style) => {
                    self.ui_state.show_toast(
                        format!("Wallpaper set ({})", style.label()),
                        Duration::from_secs(2),
                    );
                }
                Err(err) => {
                    self.ui_state
                        .show_toast(format!("Wallpaper failed: {err}"), Duration::from_secs(3));
                }
            }
        }
        self.request_redraw();
    }

    fn copy_active_image_to_clipboard(&mut self) {
        let Some((width, height, rgba)) = self.export_active_rgba() else {
            self.ui_state
                .show_toast("No image loaded to copy", Duration::from_secs(2));
            self.request_redraw();
            return;
        };
        self.copy_rgba_to_clipboard(width, height, rgba, None);
    }

    fn copy_rgba_to_clipboard(
        &mut self,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        toast_override: Option<String>,
    ) {
        let seq = self.copy_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let latest_seq = Arc::clone(&self.copy_seq);
        let pending = Arc::clone(&self.pending_clipboard);
        let proxy = self.proxy.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("quicklime-clipboard-encode".to_owned())
            .spawn(move || {
                if latest_seq.load(Ordering::SeqCst) != seq {
                    return;
                }
                let encoded = (|| -> Result<(Vec<u8>, Vec<u8>), String> {
                    let png_bytes = platform::encode_rgba_to_png(width, height, &rgba)?;
                    let dib_bytes = platform::rgba_to_dib24(width, height, &rgba)?;
                    Ok((png_bytes, dib_bytes))
                })();
                {
                    let mut slot = pending.lock().expect("pending clipboard lock poisoned");
                    let keep_existing = slot.as_ref().is_some_and(|existing| existing.seq > seq);
                    if !keep_existing {
                        *slot = Some(ClipboardEncodedResult {
                            seq,
                            width,
                            height,
                            toast_override,
                            payload: encoded,
                        });
                    }
                }
                let _ = proxy.send_event(AppEvent::ClipboardEncoded);
            })
        {
            self.ui_state
                .show_toast(format!("Copy failed: {err}"), Duration::from_secs(3));
            self.request_redraw();
        }
    }

    fn handle_clipboard_encoded(&mut self) {
        let Some(result) = self
            .pending_clipboard
            .lock()
            .expect("pending clipboard lock poisoned")
            .take()
        else {
            return;
        };
        if result.seq != self.copy_seq.load(Ordering::SeqCst) {
            return;
        }
        match result.payload.and_then(|(png_bytes, dib_bytes)| {
            platform::publish_encoded_to_clipboard(self.owner_hwnd(), &png_bytes, &dib_bytes)
        }) {
            Ok(()) => self.ui_state.show_toast(
                result.toast_override.unwrap_or_else(|| {
                    format!("Copied {}×{} to clipboard", result.width, result.height)
                }),
                Duration::from_secs(2),
            ),
            Err(err) => self
                .ui_state
                .show_toast(format!("Copy failed: {err}"), Duration::from_secs(3)),
        }
        self.request_redraw();
    }

    fn paste_from_clipboard(&mut self) {
        if !self.guard_unsaved(PendingUnsavedAction::PasteImage) {
            return;
        }
        self.paste_from_clipboard_immediate();
    }

    fn paste_from_clipboard_immediate(&mut self) {
        match platform::read_from_clipboard() {
            Ok(Some(ClipboardContent::Files(paths))) => {
                if let Some(path) = paths.into_iter().find(|p| p.exists()) {
                    self.open_path_immediate(path);
                } else {
                    self.ui_state.show_toast(
                        "Clipboard file path no longer exists",
                        Duration::from_secs(3),
                    );
                    self.request_redraw();
                }
            }
            Ok(Some(ClipboardContent::Png(bytes))) => {
                let source: Arc<dyn ImageSource> = Arc::new(MemorySource::from_encoded(
                    "Clipboard",
                    "clipboard.png",
                    Some("png".to_string()),
                    bytes,
                ));
                self.open_generation += 1;
                self.ui_state.opening_label = None;
                self.apply_opened_source(
                    source,
                    None,
                    false,
                    "Clipboard".to_owned(),
                    None,
                    None,
                    0,
                    "Clipboard image is empty.",
                );
                self.ui_state.source_kind = "Clipboard";
                self.ui_state
                    .show_toast("Pasted image from clipboard", Duration::from_secs(2));
            }
            Ok(Some(ClipboardContent::Rgba {
                width,
                height,
                rgba,
            })) => {
                let decoded = Arc::new(DecodedImage {
                    frames: vec![DecodedFrame {
                        width,
                        height,
                        rgba: rgba.clone(),
                        delay: Duration::from_millis(100),
                    }],
                    format_name: "Clipboard",
                    loop_count: LoopCount::Infinite,
                    is_multi_page: false,
                    truncated_frames: false,
                    metadata: ImageMetadata::default(),
                    stream: None,
                });
                let source: Arc<dyn ImageSource> = Arc::new(MemorySource::from_rgba_buffer(
                    "Clipboard",
                    "clipboard.png",
                    width,
                    height,
                    rgba,
                ));
                let next_id = SourceId(self.source_id.0 + 1);
                if let Some(key) = cache_key_for(source.as_ref(), next_id, 0) {
                    self.cache.insert(key, decoded);
                }
                self.open_generation += 1;
                self.ui_state.opening_label = None;
                self.apply_opened_source(
                    source,
                    None,
                    false,
                    "Clipboard".to_owned(),
                    None,
                    None,
                    0,
                    "Clipboard image is empty.",
                );
                self.ui_state.source_kind = "Clipboard";
                self.ui_state.show_toast(
                    format!("Pasted {width}×{height} from clipboard"),
                    Duration::from_secs(2),
                );
            }
            Ok(None) => {
                self.ui_state.show_toast(
                    "Clipboard has no supported image or file",
                    Duration::from_secs(2),
                );
                self.request_redraw();
            }
            Err(err) => {
                self.ui_state
                    .show_toast(format!("Paste failed: {err}"), Duration::from_secs(3));
                self.request_redraw();
            }
        }
    }

    fn ensure_drag_temp_dir(&mut self) -> Result<PathBuf, String> {
        if let Some(dir) = &self.drag_temp_dir
            && dir.is_dir()
        {
            return Ok(dir.clone());
        }
        let temp_root = std::env::temp_dir();
        let pid = std::process::id();
        let base_nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for attempt in 0..16u128 {
            let dir = temp_root.join(format!("quicklime_drag_{pid}_{}", base_nanos + attempt));
            match std::fs::create_dir(&dir) {
                Ok(()) => {
                    self.drag_temp_dir = Some(dir.clone());
                    return Ok(dir);
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(format!("failed to create drag temp directory: {err}")),
            }
        }
        Err("failed to allocate unique drag temp directory".to_string())
    }

    fn allocate_drag_stage_path(&mut self, filename: &str) -> Result<(PathBuf, PathBuf), String> {
        let root = self.ensure_drag_temp_dir()?;
        self.drag_temp_seq += 1;
        let sub = root.join(self.drag_temp_seq.to_string());
        std::fs::create_dir_all(&sub)
            .map_err(|err| format!("failed to create drag stage subdirectory: {err}"))?;
        Ok((sub.join(filename), sub))
    }

    fn prepare_drag_out_file(&mut self) -> Result<DragOutFile, String> {
        if self.edit_session.is_none()
            && self
                .anim_edit
                .as_ref()
                .is_some_and(|(_, s)| !s.current().is_identity() || self.monochrome)
        {
            let (_, staged_file) = self.resolve_edited_anim_staged()?;
            return Ok(DragOutFile::CachedAnim(staged_file));
        }

        let is_edited = self.has_unsaved_edits();
        if !is_edited && let Some(source) = &self.source {
            if let Some(path) = source.entry_path(self.active_index)
                && path.is_file()
            {
                return Ok(DragOutFile::Existing(path));
            }

            let raw_name = source
                .entry_meta(self.active_index)
                .map(|m| m.display_name)
                .unwrap_or_else(|| "quicklime_image.png".to_string());
            let filename = platform::sanitize_drag_filename(&raw_name, "quicklime_image.png");
            if let Ok(bytes) = source.read_bytes(self.active_index) {
                let (staged, stage_dir) = self.allocate_drag_stage_path(&filename)?;
                std::fs::write(&staged, bytes)
                    .map_err(|err| format!("failed to stage drag-out file: {err}"))?;
                return Ok(DragOutFile::Staged {
                    file: staged,
                    stage_dir,
                });
            }
        }

        let (width, height, rgba) = self
            .export_active_rgba()
            .ok_or_else(|| "no decoded image available to drag out".to_string())?;
        let png_bytes = platform::encode_rgba_to_png(width, height, &rgba)?;
        let stage_name = self
            .ui_state
            .display_name
            .as_deref()
            .and_then(|n| Path::new(n).file_stem()?.to_str())
            .map(|stem| {
                platform::sanitize_drag_filename(&format!("{stem}.png"), "quicklime_image.png")
            })
            .unwrap_or_else(|| "quicklime_image.png".to_owned());
        let (staged, stage_dir) = self.allocate_drag_stage_path(&stage_name)?;
        std::fs::write(&staged, png_bytes)
            .map_err(|err| format!("failed to stage drag-out PNG: {err}"))?;
        Ok(DragOutFile::Staged {
            file: staged,
            stage_dir,
        })
    }

    fn run_drag_out(&mut self) {
        match self.prepare_drag_out_file() {
            Ok(drag_file) => {
                let path = drag_file.path().to_path_buf();
                self.last_drag_out = Some((path.clone(), Instant::now()));
                match platform::start_file_drag_out(&path) {
                    Ok(DragOutOutcome::Copied) => {
                        self.last_drag_out = Some((path, Instant::now()));
                        self.ui_state
                            .show_toast("Dropped image copy", Duration::from_secs(2));
                    }
                    Ok(DragOutOutcome::Cancelled) => {
                        self.last_drag_out = None;
                        if let DragOutFile::Staged { stage_dir, .. } = drag_file {
                            let _ = std::fs::remove_dir_all(stage_dir);
                        }
                    }
                    Err(err) => {
                        self.last_drag_out = None;
                        if let DragOutFile::Staged { stage_dir, .. } = drag_file {
                            let _ = std::fs::remove_dir_all(stage_dir);
                        }
                        self.ui_state
                            .show_toast(format!("Drag out failed: {err}"), Duration::from_secs(3));
                    }
                }
            }
            Err(err) => {
                self.ui_state
                    .show_toast(format!("Drag out failed: {err}"), Duration::from_secs(3));
            }
        }

        // OLE DoDragDrop swallows WM_LBUTTONUP inside its modal loop; release egui drag capture.
        if let Some(egui_state) = &mut self.egui_state {
            let pos = self
                .last_cursor_pos
                .and_then(|[x, y]| {
                    self.window.as_ref().map(|w| {
                        let scale = w.scale_factor() as f32;
                        egui::pos2(x / scale, y / scale)
                    })
                })
                .unwrap_or(egui::Pos2::ZERO);
            let input = egui_state.egui_input_mut();
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
            input.events.push(egui::Event::PointerGone);
        }
        self.request_redraw();
    }

    fn open_file_dialog(&mut self) {
        let all_supported: Vec<&str> = SUPPORTED_IMAGE_EXTENSIONS
            .iter()
            .chain(SUPPORTED_ARCHIVE_EXTENSIONS.iter())
            .copied()
            .collect();
        let mut dialog = rfd::FileDialog::new()
            .set_title("Open Image or Archive")
            .add_filter("Images & Archives", &all_supported)
            .add_filter("Supported Images", SUPPORTED_IMAGE_EXTENSIONS)
            .add_filter("Archives (ZIP, 7z, RAR)", SUPPORTED_ARCHIVE_EXTENSIONS)
            .add_filter("All Files", &["*"]);
        if let Some(window) = &self.window {
            dialog = dialog.set_parent(window.as_ref());
        }
        if let Some(path) = dialog.pick_file() {
            self.open_path(path);
        }
    }

    fn has_file_op_in_flight(&self) -> bool {
        self.active_file_op_id.is_some()
    }

    fn sync_undo_ui_state(&mut self) {
        self.ui_state.undo_delete_name = self
            .file_undo_stack
            .peek()
            .map(|record| record.display_name.clone());
    }

    fn spawn_file_op_worker(
        &mut self,
        status_label: &'static str,
        folder_dir: PathBuf,
        task: impl FnOnce(SourceId) -> FileOpResultKind + Send + 'static,
        on_panic: impl FnOnce() -> FileOpResultKind + Send + 'static,
    ) -> Result<(), String> {
        self.next_file_op_id += 1;
        let op_id = self.next_file_op_id;
        let source_id = self.source_id;
        let results = Arc::clone(&self.file_op_results);
        let proxy = self.proxy.clone();
        self.active_file_op_id = Some(op_id);
        self.ui_state.file_op_label = Some(status_label);
        self.request_redraw();

        let spawn_res = std::thread::Builder::new()
            .name("quicklime-file-op".to_owned())
            .spawn(move || {
                let kind = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    task(source_id)
                })) {
                    Ok(res) => res,
                    Err(_) => on_panic(),
                };
                if let Ok(mut guard) = results.lock() {
                    guard.push(FileOpOutcome {
                        op_id,
                        source_id,
                        folder_dir,
                        kind,
                    });
                }
                let _ = proxy.send_event(AppEvent::FileOpFinished);
            });

        if let Err(err) = spawn_res {
            self.active_file_op_id = None;
            self.ui_state.file_op_label = None;
            let msg = format!("File operation failed: {err}");
            self.ui_state.show_toast(&msg, Duration::from_secs(3));
            self.request_redraw();
            return Err(msg);
        }
        Ok(())
    }

    fn request_delete_active(&mut self, permanent: bool) {
        if self.has_file_op_in_flight()
            || self.ui_state.has_modal()
            || self.ui_state.opening_label.is_some()
            || self.ui_state.loading
        {
            return;
        }
        let Some(source) = &self.source else {
            return;
        };
        if source.archive_format().is_some() {
            self.ui_state.show_toast(
                "Deleting images inside an archive is not supported",
                Duration::from_secs(3),
            );
            self.request_redraw();
            return;
        }
        if !source.capabilities().can_delete_entry {
            self.ui_state.show_toast(
                "Clipboard images are not backed by a file on disk",
                Duration::from_secs(3),
            );
            self.request_redraw();
            return;
        }
        if source.is_empty() {
            return;
        }

        let Some(folder) = &self.active_folder else {
            return;
        };
        let folder_dir = folder.dir_path().to_path_buf();
        let index = self.active_index.min(folder.len().saturating_sub(1));
        let Some(entry_id) = folder.entry_id(index) else {
            return;
        };
        let Some(path) = folder.entry_path(index) else {
            return;
        };
        let revision = folder.entry_revision(index);
        let meta = folder.entry_meta(index);
        let display_name = meta
            .as_ref()
            .map(|m| m.display_name.clone())
            .unwrap_or_else(|| path.display().to_string());
        let file_size = meta.and_then(|m| m.byte_size);

        if permanent {
            self.ui_state.delete_confirm = Some(DeleteConfirmState {
                entry_id,
                expected_revision: revision,
                path,
                display_name,
                file_size,
                reason: PermanentDeleteReason::ExplicitShiftDelete,
                request_focus: true,
            });
            self.request_redraw();
            return;
        }

        let panic_id = entry_id.clone();
        let panic_path = path.clone();
        let panic_name = display_name.clone();
        let _ = self.spawn_file_op_worker(
            "Deleting...",
            folder_dir,
            move |_| {
                let result = platform::move_to_recycle_bin(&path);
                FileOpResultKind::Recycle {
                    entry_id,
                    revision,
                    path,
                    display_name,
                    file_size,
                    result,
                }
            },
            move || FileOpResultKind::Recycle {
                entry_id: panic_id,
                revision,
                path: panic_path,
                display_name: panic_name,
                file_size,
                result: Err("unexpected internal error during Recycle Bin delete".to_owned()),
            },
        );
    }

    fn confirm_permanent_delete(&mut self) {
        let Some(confirm) = self.ui_state.delete_confirm.take() else {
            return;
        };
        if self.has_file_op_in_flight() {
            return;
        }
        let Some(folder) = &self.active_folder else {
            self.request_redraw();
            return;
        };
        if folder.index_of(&confirm.entry_id).is_none() {
            self.ui_state.show_toast(
                format!("{} is no longer in the active folder", confirm.display_name),
                Duration::from_secs(3),
            );
            self.request_redraw();
            return;
        }

        let folder_dir = folder.dir_path().to_path_buf();
        let entry_id = confirm.entry_id;
        let expected_revision = confirm.expected_revision;
        let path = confirm.path;
        let display_name = confirm.display_name;
        let panic_id = entry_id.clone();
        let panic_name = display_name.clone();
        let _ = self.spawn_file_op_worker(
            "Deleting...",
            folder_dir,
            move |_| {
                let result = delete_permanently_if_revision_matches(&path, expected_revision);
                FileOpResultKind::PermanentDelete {
                    entry_id,
                    display_name,
                    result,
                }
            },
            move || FileOpResultKind::PermanentDelete {
                entry_id: panic_id,
                display_name: panic_name,
                result: Err("unexpected internal error during permanent delete".to_owned()),
            },
        );
    }

    fn request_restore_last_deleted(&mut self) {
        if self.has_file_op_in_flight()
            || self.ui_state.has_modal()
            || self.ui_state.opening_label.is_some()
        {
            return;
        }
        let Some(folder) = &self.active_folder else {
            return;
        };
        let folder_dir = folder.dir_path().to_path_buf();
        let Some(record) = self.file_undo_stack.pop() else {
            self.ui_state
                .show_toast("Nothing to restore", Duration::from_secs(2));
            self.request_redraw();
            return;
        };
        self.sync_undo_ui_state();

        let fallback_spawn = record.clone();
        let fallback_panic = record.clone();
        if self
            .spawn_file_op_worker(
                "Restoring...",
                folder_dir,
                move |_| {
                    let result = platform::restore_from_recycle_bin(&record.recycled);
                    FileOpResultKind::Restore { record, result }
                },
                move || FileOpResultKind::Restore {
                    record: fallback_panic,
                    result: Err(RestoreError::Other(
                        "unexpected internal error during restore".to_owned(),
                    )),
                },
            )
            .is_err()
        {
            self.file_undo_stack.push(fallback_spawn);
            self.sync_undo_ui_state();
        }
    }

    fn request_open_rename_modal(&mut self) {
        if self.has_file_op_in_flight()
            || self.ui_state.has_modal()
            || self.ui_state.opening_label.is_some()
            || self.ui_state.loading
        {
            return;
        }
        let Some(source) = &self.source else {
            return;
        };
        if source.archive_format().is_some() {
            self.ui_state.show_toast(
                "Renaming images inside an archive is not supported",
                Duration::from_secs(3),
            );
            self.request_redraw();
            return;
        }
        if !source.capabilities().can_rename_entry {
            self.ui_state.show_toast(
                "Clipboard images are not backed by a file on disk",
                Duration::from_secs(3),
            );
            self.request_redraw();
            return;
        }
        let Some(folder) = &self.active_folder else {
            return;
        };
        if folder.is_empty() {
            return;
        }
        let index = self.active_index.min(folder.len().saturating_sub(1));
        let Some(entry_id) = folder.entry_id(index) else {
            return;
        };
        let Some(old_path) = folder.entry_path(index) else {
            return;
        };
        let expected_revision = folder.entry_revision(index);
        let old_name = folder
            .entry_meta(index)
            .map(|m| m.display_name)
            .or_else(|| {
                old_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_owned)
            })
            .unwrap_or_default();

        self.ui_state.rename_prompt = Some(RenameState {
            entry_id,
            expected_revision,
            old_path,
            new_name: old_name.clone(),
            old_name,
            error_message: None,
            request_focus: true,
        });
        self.request_redraw();
    }

    fn submit_rename(&mut self, raw_new_name: String) {
        if self.has_file_op_in_flight() {
            return;
        }
        let Some(rename) = self.ui_state.rename_prompt.as_ref().cloned() else {
            return;
        };
        let validated = match validate_rename_filename(&raw_new_name) {
            Ok(name) => name,
            Err(err) => {
                if let Some(rp) = &mut self.ui_state.rename_prompt {
                    rp.error_message = Some(err);
                    rp.request_focus = true;
                }
                self.request_redraw();
                return;
            }
        };

        if validated == rename.old_name {
            self.ui_state.rename_prompt = None;
            self.request_redraw();
            return;
        }

        let Some(parent) = rename.old_path.parent() else {
            if let Some(rp) = &mut self.ui_state.rename_prompt {
                rp.error_message = Some("Cannot determine parent folder.".to_owned());
            }
            self.request_redraw();
            return;
        };
        let new_path = parent.join(&validated);

        let is_case_only_windows =
            cfg!(windows) && rename.old_name.eq_ignore_ascii_case(&validated);
        if !is_case_only_windows && std::fs::symlink_metadata(&new_path).is_ok() {
            if let Some(rp) = &mut self.ui_state.rename_prompt {
                rp.error_message = Some(format!("A file named \"{validated}\" already exists."));
                rp.request_focus = true;
            }
            self.request_redraw();
            return;
        }

        let Some(folder) = &self.active_folder else {
            self.ui_state.rename_prompt = None;
            self.request_redraw();
            return;
        };
        let folder_dir = folder.dir_path().to_path_buf();
        let old_id = rename.entry_id;
        let old_key = CacheKey {
            source_id: self.source_id,
            entry_id: old_id.clone(),
            revision: rename.expected_revision,
        };
        let expected_rev = rename.expected_revision;
        let old_path = rename.old_path;
        let new_name_worker = validated.clone();
        let panic_id = old_id.clone();
        let panic_key = old_key.clone();
        let panic_name = validated;

        let _ = self.spawn_file_op_worker(
            "Renaming...",
            folder_dir,
            move |_| {
                let result = rename_file_if_revision_matches(&old_path, expected_rev, &new_path)
                    .map(|()| new_path);
                FileOpResultKind::Rename {
                    old_id,
                    old_key,
                    new_name: new_name_worker,
                    result,
                }
            },
            move || FileOpResultKind::Rename {
                old_id: panic_id,
                old_key: panic_key,
                new_name: panic_name,
                result: Err("unexpected internal error during rename".to_owned()),
            },
        );
    }

    fn reveal_active_in_explorer(&mut self) {
        let target = self
            .ui_state
            .active_path
            .as_deref()
            .or(self.active_archive_path.as_deref());
        let Some(path) = target else {
            self.ui_state
                .show_toast("No file on disk to reveal", Duration::from_secs(2));
            self.request_redraw();
            return;
        };
        if let Err(err) = platform::reveal_in_explorer(path) {
            self.ui_state.show_toast(err, Duration::from_secs(3));
            self.request_redraw();
        }
    }

    fn update_windows_integration_feedback(
        &mut self,
        res: Result<(), String>,
        success_msg: &'static str,
    ) {
        let status = platform::query_windows_integration_status();
        if let Some(integ) = &mut self.ui_state.windows_integration {
            integ.status = status;
            match res {
                Ok(()) => {
                    integ.status_message = Some(success_msg.to_owned());
                    integ.error_message = None;
                }
                Err(err) => {
                    integ.error_message = Some(err);
                    integ.status_message = None;
                }
            }
        }
        self.request_redraw();
    }

    fn handle_file_op_finished(&mut self) {
        let outcomes = {
            let mut lock = self
                .file_op_results
                .lock()
                .expect("file op results lock poisoned");
            std::mem::take(&mut *lock)
        };

        for outcome in outcomes {
            if self.active_file_op_id == Some(outcome.op_id) {
                self.active_file_op_id = None;
                self.ui_state.file_op_label = None;
            }
            let same_source = outcome.source_id == self.source_id;
            let same_folder = self
                .active_folder
                .as_ref()
                .is_some_and(|f| dirs_match(f.dir_path(), &outcome.folder_dir));
            if !same_source && !same_folder {
                continue;
            }

            match outcome.kind {
                FileOpResultKind::Recycle {
                    entry_id,
                    revision,
                    path,
                    display_name,
                    file_size,
                    result,
                } => match result {
                    Ok(RecycleOutcome::Recycled(recycled)) => {
                        self.file_undo_stack.push(DeletedFileRecord {
                            entry_id: entry_id.clone(),
                            display_name: display_name.clone(),
                            recycled,
                        });
                        self.sync_undo_ui_state();
                        self.reconcile_entry_removed(&entry_id, &path);
                        self.ui_state.show_undo_toast(
                            format!("Moved {display_name} to Recycle Bin"),
                            Duration::from_secs(4),
                        );
                    }
                    Ok(RecycleOutcome::RecycledWithoutRestoreId) => {
                        self.reconcile_entry_removed(&entry_id, &path);
                        self.ui_state.show_toast(
                            format!(
                                "Moved {display_name} to Recycle Bin (restore from Windows Recycle Bin)"
                            ),
                            Duration::from_secs(4),
                        );
                    }
                    Ok(RecycleOutcome::NotRecyclable(reason)) => {
                        if same_source && !self.ui_state.has_modal() {
                            self.ui_state.delete_confirm = Some(DeleteConfirmState {
                                entry_id,
                                expected_revision: revision,
                                path,
                                display_name,
                                file_size,
                                reason: PermanentDeleteReason::RecycleBinUnavailable(reason),
                                request_focus: true,
                            });
                        } else {
                            self.ui_state.show_toast(
                                format!("{display_name} was not deleted: {reason}"),
                                Duration::from_secs(3),
                            );
                        }
                    }
                    Err(err) => {
                        self.ui_state
                            .show_toast(format!("Delete failed: {err}"), Duration::from_secs(3));
                    }
                },
                FileOpResultKind::PermanentDelete {
                    entry_id,
                    display_name,
                    result,
                } => match result {
                    Ok(()) => {
                        let dummy_path = match &entry_id {
                            EntryId::FilePath(p) => p.as_path(),
                            _ => std::path::Path::new(""),
                        };
                        let resolved_id = self
                            .active_folder
                            .as_ref()
                            .and_then(|f| f.entry_id_matching_path(&entry_id, dummy_path))
                            .unwrap_or_else(|| entry_id.clone());
                        self.cache.remove_entry(self.source_id, &resolved_id);
                        self.reconcile_entry_removed(&resolved_id, dummy_path);
                        self.ui_state.show_toast(
                            format!("Permanently deleted {display_name}"),
                            Duration::from_secs(3),
                        );
                    }
                    Err(err) => {
                        self.ui_state.show_toast(
                            format!("Permanent delete failed: {err}"),
                            Duration::from_secs(3),
                        );
                    }
                },
                FileOpResultKind::Restore { record, result } => match result {
                    Ok(restored_path) => {
                        let Some(folder) = self.active_folder.clone() else {
                            continue;
                        };
                        match folder.with_restored_file(&restored_path) {
                            Ok((updated, restored_index)) => {
                                let updated_arc = Arc::new(updated);
                                let source: Arc<dyn ImageSource> = updated_arc.clone();
                                self.active_folder = Some(updated_arc);
                                self.ui_state
                                    .update_entries_preserving_filter(source.entry_summaries());
                                self.source = Some(source);
                                self.select_entry(restored_index);
                                self.ui_state.show_toast(
                                    format!("Restored {}", record.display_name),
                                    Duration::from_secs(2),
                                );
                            }
                            Err(err) => {
                                self.ui_state.show_toast(
                                    format!("Restored file could not be loaded: {err}"),
                                    Duration::from_secs(3),
                                );
                            }
                        }
                    }
                    Err(RestoreError::NotFoundInRecycleBin(msg)) => {
                        self.ui_state.show_toast(
                            format!("Cannot restore {}: {msg}", record.display_name),
                            Duration::from_secs(3),
                        );
                    }
                    Err(RestoreError::Collision(msg)) | Err(RestoreError::Other(msg)) => {
                        let display_name = record.display_name.clone();
                        self.file_undo_stack.push(record);
                        self.sync_undo_ui_state();
                        self.ui_state.show_toast(
                            format!("Cannot restore {display_name}: {msg}"),
                            Duration::from_secs(3),
                        );
                    }
                },
                FileOpResultKind::Rename {
                    old_id,
                    old_key,
                    new_name,
                    result,
                } => match result {
                    Ok(new_path) => {
                        self.ui_state.rename_prompt = None;
                        let Some(folder) = self.active_folder.clone() else {
                            continue;
                        };
                        let old_len = folder.len();
                        let old_idx = folder.index_of(&old_id).unwrap_or(self.active_index);
                        match folder.with_renamed_file(&old_id, &new_path) {
                            Ok((updated, maybe_new_idx)) => {
                                let updated_arc = Arc::new(updated);
                                let source: Arc<dyn ImageSource> = updated_arc.clone();
                                self.active_folder = Some(updated_arc.clone());
                                self.ui_state
                                    .update_entries_preserving_filter(source.entry_summaries());
                                self.source = Some(source);

                                if let Some(new_idx) = maybe_new_idx {
                                    if let Some(new_key) =
                                        cache_key_for(updated_arc.as_ref(), self.source_id, new_idx)
                                    {
                                        self.cache.rename_entry(&old_key, new_key);
                                    }
                                    self.select_entry(new_idx);
                                } else {
                                    self.cache.remove_entry(self.source_id, &old_id);
                                    if let Some(next_idx) =
                                        next_index_after_delete(old_idx, old_len)
                                    {
                                        self.select_entry(next_idx);
                                    } else {
                                        self.enter_empty_folder_state();
                                    }
                                }
                                self.ui_state.show_toast(
                                    format!("Renamed to {new_name}"),
                                    Duration::from_secs(2),
                                );
                            }
                            Err(err) => {
                                self.ui_state.show_toast(
                                    format!("Renamed file could not be reloaded: {err}"),
                                    Duration::from_secs(3),
                                );
                            }
                        }
                    }
                    Err(err) => {
                        if let Some(rp) = &mut self.ui_state.rename_prompt {
                            rp.error_message = Some(err);
                            rp.request_focus = true;
                        } else {
                            self.ui_state.show_toast(
                                format!("Rename failed: {err}"),
                                Duration::from_secs(3),
                            );
                        }
                    }
                },
            }
        }

        if self.folder_rescan_pending && !self.has_file_op_in_flight() {
            self.start_folder_rescan_if_ready();
        }
        self.request_redraw();
    }

    fn reconcile_entry_removed(&mut self, removed_id: &EntryId, removed_path: &Path) {
        let Some(folder) = self.active_folder.clone() else {
            return;
        };
        let Some(resolved_id) = folder.entry_id_matching_path(removed_id, removed_path) else {
            return;
        };
        let was_active = self.active_entry_id.as_ref() == Some(&resolved_id);
        let old_len = folder.len();
        let removed_idx = folder.index_of(&resolved_id).unwrap_or(self.active_index);
        let updated = Arc::new(folder.without_entry(&resolved_id));
        let source: Arc<dyn ImageSource> = updated.clone();
        self.active_folder = Some(updated.clone());
        self.ui_state
            .update_entries_preserving_filter(source.entry_summaries());
        self.source = Some(source);

        if was_active {
            if let Some(next_idx) = next_index_after_delete(removed_idx, old_len) {
                self.select_entry_immediate(next_idx);
            } else {
                self.enter_empty_folder_state();
            }
        } else if let Some(active_id) = &self.active_entry_id
            && let Some(new_idx) = updated.index_of(active_id)
        {
            self.active_index = new_idx;
            self.ui_state.entry_index = new_idx;
            self.ui_state.entry_count = updated.len();
            self.update_window_title();
        }
    }

    fn apply_user_sort_order(&mut self, order: FolderSortOrder) {
        self.settings.sort_order = order;
        self.ui_state.sort_order = order;
        self.ui_state.sort_matched_explorer = false;
        self.sync_settings_from_runtime();

        let Some(folder) = self.active_folder.clone() else {
            self.request_redraw();
            return;
        };
        let resorted = Arc::new(folder.resorted(order));
        let source: Arc<dyn ImageSource> = resorted.clone();
        self.active_folder = Some(resorted.clone());
        self.ui_state
            .update_entries_preserving_filter(source.entry_summaries());
        self.source = Some(source.clone());

        if !resorted.is_empty()
            && let Some(active_id) = &self.active_entry_id
            && let Some(new_idx) = resorted.index_of(active_id)
        {
            self.active_index = new_idx;
            self.ui_state.entry_index = new_idx;
            self.ui_state.entry_count = resorted.len();
            self.ui_state.expand_ancestors_of(new_idx);
            self.cache
                .request_and_prefetch(&source, self.source_id, new_idx);
            self.update_window_title();
        }

        self.ui_state.show_toast(
            format!(
                "Sorted by {} ({})",
                order.key.label(),
                order.direction.short_label()
            ),
            Duration::from_secs(2),
        );
        self.request_redraw();
    }

    fn start_watcher_for_folder(&mut self, dir: &Path) {
        let watched_source_id = self.source_id;
        let proxy = self.proxy.clone();
        self.folder_watcher = match FolderWatcher::start(dir, move || {
            let _ = proxy.send_event(AppEvent::FolderWatchDirty(watched_source_id));
        }) {
            Ok(watcher) => Some(watcher),
            Err(err) => {
                eprintln!("warning: {err}");
                None
            }
        };
    }

    fn schedule_folder_rescan(&mut self, source_id: SourceId) {
        if source_id != self.source_id || self.active_folder.is_none() {
            return;
        }
        self.folder_rescan_at = Some(Instant::now() + Duration::from_millis(180));
    }

    fn start_folder_rescan_if_ready(&mut self) {
        if self.has_file_op_in_flight() || self.folder_rescan_in_flight {
            self.folder_rescan_pending = true;
            return;
        }
        let Some(folder) = self.active_folder.clone() else {
            self.folder_rescan_at = None;
            self.folder_rescan_pending = false;
            return;
        };
        self.folder_rescan_at = None;
        self.folder_rescan_pending = false;
        self.folder_rescan_in_flight = true;

        let source_id = self.source_id;
        let results = Arc::clone(&self.folder_rescan_results);
        let proxy = self.proxy.clone();
        let spawn_res = std::thread::Builder::new()
            .name("quicklime-rescan".to_owned())
            .spawn(move || {
                let res = folder.rescan();
                if let Ok(mut guard) = results.lock() {
                    guard.push((source_id, res));
                }
                let _ = proxy.send_event(AppEvent::FolderRescanned);
            });
        if spawn_res.is_err() {
            self.folder_rescan_in_flight = false;
        }
    }

    fn handle_folder_rescanned(&mut self) {
        let outcomes = {
            let mut lock = self
                .folder_rescan_results
                .lock()
                .expect("folder rescan results lock poisoned");
            std::mem::take(&mut *lock)
        };

        self.folder_rescan_in_flight = false;

        for (source_id, res) in outcomes {
            if source_id != self.source_id {
                continue;
            }
            let rescanned = match res {
                Ok(rescanned) => rescanned,
                Err(err) => {
                    let Some(prev_folder) = self.active_folder.clone() else {
                        continue;
                    };
                    let dir = prev_folder.dir_path();
                    if !dir.is_dir() || std::fs::read_dir(dir).is_err() {
                        self.folder_watcher = None;
                        self.folder_rescan_at = None;
                        self.folder_rescan_pending = false;
                        self.pending_reload_notice_key = None;
                        self.pending_write_retry_key = None;
                        self.enter_empty_folder_state();
                        self.ui_state.clear_entries();
                        self.ui_state.error_title = Some("Folder unavailable".to_owned());
                        self.ui_state.error_message = Some(err.clone());
                        if let Some(gpu) = &mut self.gpu {
                            gpu.frame_renderer.viewport_mut().clear_image();
                        }
                        self.ui_state.show_toast(err, Duration::from_secs(4));
                    }
                    continue;
                }
            };
            let Some(prev_folder) = self.active_folder.clone() else {
                continue;
            };
            if prev_folder.content_matches(&rescanned) {
                continue;
            }

            let old_len = prev_folder.len();
            let old_index = self.active_index;
            let old_active_id = self.active_entry_id.clone();
            let old_revision = old_active_id
                .as_ref()
                .and_then(|id| prev_folder.index_of(id))
                .map(|idx| prev_folder.entry_revision(idx));

            let updated_arc = Arc::new(rescanned);
            let source: Arc<dyn ImageSource> = updated_arc.clone();
            self.active_folder = Some(updated_arc.clone());
            self.ui_state
                .update_entries_preserving_filter(source.entry_summaries());
            self.source = Some(source.clone());

            if updated_arc.is_empty() {
                self.pending_reload_notice_key = None;
                self.enter_empty_folder_state();
            } else if let Some(active_id) = &old_active_id {
                if let Some(new_idx) = updated_arc.index_of(active_id) {
                    let new_rev = updated_arc.entry_revision(new_idx);
                    self.active_index = new_idx;
                    self.ui_state.entry_index = new_idx;
                    self.ui_state.entry_count = updated_arc.len();
                    if let Some(meta) = updated_arc.entry_meta(new_idx) {
                        self.ui_state.active_path = updated_arc.entry_path(new_idx);
                        self.ui_state.active_full_label = Some(meta.full_label);
                        self.ui_state.display_name = Some(meta.display_name);
                        self.ui_state.file_size = meta.byte_size;
                    }
                    self.ui_state.expand_ancestors_of(new_idx);
                    self.update_window_title();

                    if old_revision != Some(new_rev) {
                        let is_self_save = self
                            .last_self_save
                            .as_ref()
                            .zip(self.ui_state.active_path.as_ref())
                            .is_some_and(|((saved_path, saved_at), cur_path)| {
                                normalized_path_id(saved_path) == normalized_path_id(cur_path)
                                    && saved_at.elapsed() <= Duration::from_secs(3)
                            });
                        let is_edit_dirty = self.has_unsaved_edits();

                        if is_self_save || is_edit_dirty {
                            if is_self_save {
                                self.last_self_save = None;
                                self.refresh_fs_metadata();
                            }
                        } else {
                            self.pending_reload_notice_key =
                                cache_key_for(updated_arc.as_ref(), self.source_id, new_idx);
                            if let Some(key) = &self.pending_reload_notice_key
                                && let Some(cached) = self.cache.get(key)
                            {
                                self.pending_reload_notice_key = None;
                                self.activate_decoded_image(cached);
                                self.ui_state
                                    .show_toast("Reloaded updated image", Duration::from_secs(2));
                            } else {
                                self.cache
                                    .request_and_prefetch(&source, self.source_id, new_idx);
                            }
                        }
                    } else {
                        self.cache
                            .request_and_prefetch(&source, self.source_id, new_idx);
                    }
                } else {
                    self.pending_reload_notice_key = None;
                    let next_idx = next_index_after_delete(old_index, old_len).unwrap_or(0);
                    self.select_entry_immediate(next_idx);
                }
            } else {
                self.pending_reload_notice_key = None;
                self.select_entry_immediate(0);
            }
        }

        if self.folder_rescan_pending && !self.has_file_op_in_flight() {
            self.start_folder_rescan_if_ready();
        }
        self.request_redraw();
    }

    fn enter_empty_folder_state(&mut self) {
        self.active_index = 0;
        self.active_entry_id = None;
        self.clear_active_media();
        self.ui_state.active_path = None;
        self.ui_state.fs_metadata = None;
        self.ui_state.active_full_label = None;
        self.ui_state.display_name = None;
        self.ui_state.entry_index = 0;
        self.ui_state.entry_count = 0;
        self.ui_state.image_dimensions = None;
        self.ui_state.file_size = None;
        self.ui_state.format_name = None;
        self.ui_state.anim_frame_index = 0;
        self.ui_state.anim_frame_count = 0;
        self.ui_state.anim_playing = false;
        self.ui_state.anim_is_multi_page = false;
        self.ui_state.loading = false;
        self.ui_state.error_title = None;
        self.ui_state.error_message = None;
        self.cache.cancel_pending();
        if let Some(gpu) = &mut self.gpu {
            gpu.frame_renderer.viewport_mut().clear_image();
        }
        self.update_window_title();
    }

    fn handle_ui_actions(&mut self, actions: Vec<UiAction>) {
        for action in actions {
            match action {
                UiAction::OpenFileDialog => self.request_open_file_dialog(),
                UiAction::PrevImage => self.step_entry(-1),
                UiAction::NextImage => self.step_entry(1),
                UiAction::SelectEntry(idx) => self.select_entry(idx),
                UiAction::ZoomIn => self.zoom_by(ZOOM_STEP_FACTOR, None),
                UiAction::ZoomOut => self.zoom_by(1.0 / ZOOM_STEP_FACTOR, None),
                UiAction::ZoomShrinkToFit => self.set_zoom_mode(ZoomMode::ShrinkToFit),
                UiAction::ZoomFitWindow => self.set_zoom_mode(ZoomMode::FitToWindow),
                UiAction::ZoomActual => self.set_zoom_mode(ZoomMode::ActualSize),
                UiAction::ToggleSmooth => self.toggle_smooth(),
                UiAction::ToggleMonochrome => self.toggle_monochrome(),
                UiAction::SetWallpaper(style) => self.set_active_as_wallpaper(style),
                UiAction::CopyImage => self.copy_active_image_to_clipboard(),
                UiAction::PasteImage => self.paste_from_clipboard(),
                UiAction::StartDragOut => self.request_drag_out(),
                UiAction::OpenRenameDialog => self.request_open_rename_modal(),
                UiAction::SubmitRename(new_name) => self.submit_rename(new_name),
                UiAction::CancelRename => {
                    self.ui_state.rename_prompt = None;
                    self.request_redraw();
                }
                UiAction::RevealInExplorer => self.reveal_active_in_explorer(),
                UiAction::OpenWindowsIntegration => {
                    self.ui_state.windows_integration = Some(WindowsIntegrationState {
                        status: platform::query_windows_integration_status(),
                        status_message: None,
                        error_message: None,
                    });
                    self.request_redraw();
                }
                UiAction::CloseWindowsIntegration => {
                    self.ui_state.windows_integration = None;
                    self.request_redraw();
                }
                UiAction::SetImageAssociations(enabled) => {
                    let res = platform::set_image_associations(enabled);
                    self.update_windows_integration_feedback(
                        res,
                        if enabled {
                            "Image file associations updated."
                        } else {
                            "Image file associations removed."
                        },
                    );
                }
                UiAction::SetArchiveContextMenu(enabled) => {
                    let res = platform::set_archive_context_menu(enabled);
                    self.update_windows_integration_feedback(
                        res,
                        if enabled {
                            "Archive right-click menu enabled."
                        } else {
                            "Archive right-click menu removed."
                        },
                    );
                }
                UiAction::SetFolderContextMenu(enabled) => {
                    let res = platform::set_folder_context_menu(enabled);
                    self.update_windows_integration_feedback(
                        res,
                        if enabled {
                            "Folder right-click menu enabled."
                        } else {
                            "Folder right-click menu removed."
                        },
                    );
                }
                UiAction::OpenWindowsDefaultApps => {
                    if let Err(err) = platform::open_windows_default_apps() {
                        if let Some(integ) = &mut self.ui_state.windows_integration {
                            integ.error_message = Some(err);
                            integ.status_message = None;
                        }
                        self.request_redraw();
                    }
                }
                UiAction::DeleteImage => self.request_delete_active(false),
                UiAction::RestoreLastDeleted => self.request_restore_last_deleted(),
                UiAction::ConfirmPermanentDelete => self.confirm_permanent_delete(),
                UiAction::CancelPermanentDelete => {
                    self.ui_state.delete_confirm = None;
                    self.request_redraw();
                }
                UiAction::SetSortKey(key) => {
                    let order = FolderSortOrder {
                        key,
                        direction: self.ui_state.sort_order.direction,
                    };
                    self.apply_user_sort_order(order);
                }
                UiAction::SetSortDirection(direction) => {
                    let order = FolderSortOrder {
                        key: self.ui_state.sort_order.key,
                        direction,
                    };
                    self.apply_user_sort_order(order);
                }
                UiAction::ToggleMatchExplorerSort => {
                    self.ui_state.match_explorer_sort = !self.ui_state.match_explorer_sort;
                    self.sync_settings_from_runtime();
                    self.ui_state.show_toast(
                        if self.ui_state.match_explorer_sort {
                            "Explorer sort matching enabled"
                        } else {
                            "Explorer sort matching disabled"
                        },
                        Duration::from_secs(2),
                    );
                    self.request_redraw();
                }
                UiAction::ToggleFullscreen => self.toggle_fullscreen(),
                UiAction::ToggleFilesSidebar => {
                    self.ui_state.files_sidebar_open = !self.ui_state.files_sidebar_open;
                    self.sync_settings_from_runtime();
                    self.request_redraw();
                }
                UiAction::ToggleInfoPanel => {
                    self.ui_state.info_panel_open = !self.ui_state.info_panel_open;
                    self.sync_settings_from_runtime();
                    self.request_redraw();
                }
                UiAction::AnimTogglePlay => self.toggle_anim_play(),
                UiAction::AnimStepPrev => self.step_anim_frame(-1),
                UiAction::AnimStepNext => self.step_anim_frame(1),
                UiAction::SubmitArchivePassword {
                    path,
                    password,
                    resume_entry_index,
                } => {
                    if let Some(idx) = resume_entry_index
                        && self.active_archive_path.as_deref() == Some(path.as_path())
                        && let Some(source) = self.source.clone()
                    {
                        match source.unlock_entry(idx, &password) {
                            Ok(()) => {
                                self.ui_state.password_prompt = None;
                                self.select_entry(idx);
                            }
                            Err(SourceError::WrongPassword) => {
                                self.open_password_prompt(
                                    path,
                                    Some("Incorrect password. Please try again.".to_owned()),
                                    resume_entry_index,
                                );
                                self.request_redraw();
                            }
                            Err(_) => {
                                self.open_archive_path(path, Some(password), resume_entry_index)
                            }
                        }
                    } else {
                        self.open_archive_path(path, Some(password), resume_entry_index);
                    }
                }
                UiAction::CancelArchivePassword => {
                    self.ui_state.password_prompt = None;
                    self.request_redraw();
                }
                UiAction::ToggleCropMode => self.enter_crop_mode(),
                UiAction::ApplyCrop => self.apply_crop(),
                UiAction::CropToClipboard => self.crop_to_clipboard(),
                UiAction::CropToFile => self.crop_to_file(),
                UiAction::CancelCrop => self.cancel_crop_mode(),
                UiAction::ToggleCensorMode => self.enter_censor_mode(),
                UiAction::ApplyCensor => self.apply_censor(),
                UiAction::CancelCensor => self.cancel_censor_mode(),
                UiAction::RotateCw => {
                    self.apply_orientation_edit("Rotated 90° Right", CropTransform::RotateCw);
                }
                UiAction::RotateCcw => {
                    self.apply_orientation_edit("Rotated 90° Left", CropTransform::RotateCcw);
                }
                UiAction::Rotate180 => {
                    self.apply_orientation_edit("Rotated 180°", CropTransform::Rotate180);
                }
                UiAction::FlipHorizontal => {
                    self.apply_orientation_edit(
                        "Flipped Horizontal",
                        CropTransform::FlipHorizontal,
                    );
                }
                UiAction::FlipVertical => {
                    self.apply_orientation_edit("Flipped Vertical", CropTransform::FlipVertical);
                }
                UiAction::OpenResizeDialog => self.open_resize_dialog(),
                UiAction::ApplyResize {
                    width,
                    height,
                    filter,
                } => self.apply_resize(width, height, filter),
                UiAction::CancelResize => {
                    self.ui_state.resize_modal = None;
                    self.request_redraw();
                }
                UiAction::EditUndo => self.undo_edit(),
                UiAction::EditRedo => self.redo_edit(),
                UiAction::SaveImage => {
                    self.save_active_image(false);
                }
                UiAction::SaveImageAs => {
                    self.save_active_image(true);
                }
                UiAction::UnsavedSave => {
                    self.ui_state.unsaved_modal = None;
                    if self.save_active_image(false)
                        && let Some(action) = self.pending_unsaved_action.take()
                    {
                        self.execute_pending_unsaved_action(action);
                    }
                }
                UiAction::UnsavedSaveAs => {
                    self.ui_state.unsaved_modal = None;
                    if self.save_active_image(true)
                        && let Some(action) = self.pending_unsaved_action.take()
                    {
                        self.execute_pending_unsaved_action(action);
                    }
                }
                UiAction::UnsavedDiscard => {
                    self.ui_state.unsaved_modal = None;
                    self.edit_session = None;
                    self.jpeg_lossless = None;
                    self.monochrome = false;
                    self.monochrome_saved = false;
                    self.ui_state.monochrome = false;
                    self.clear_anim_edit_state();
                    self.ui_state.crop = None;
                    self.ui_state.censor = None;
                    self.sync_edit_ui_state();
                    self.update_window_title();
                    if let Some(action) = self.pending_unsaved_action.take() {
                        self.execute_pending_unsaved_action(action);
                    }
                }
                UiAction::UnsavedCancel => {
                    self.ui_state.unsaved_modal = None;
                    self.pending_unsaved_action = None;
                    self.request_redraw();
                }
            }
        }
    }

    fn handle_key_event(&mut self, key_event: &KeyEvent) -> bool {
        if key_event.state != ElementState::Pressed {
            return false;
        }
        let PhysicalKey::Code(code) = key_event.physical_key else {
            return false;
        };
        let (base_ch, logical_ch) =
            shortcut_chars(&key_event.key_without_modifiers(), &key_event.logical_key);
        let ctrl = self.modifiers.control_key();
        let alt = self.modifiers.alt_key();
        let shift = self.modifiers.shift_key();

        if self.ui_state.crop.is_some() {
            match code {
                KeyCode::Enter | KeyCode::NumpadEnter if !key_event.repeat => {
                    self.apply_crop();
                    return true;
                }
                KeyCode::Escape if !key_event.repeat => {
                    if self.ui_state.context_menu_pos.is_some() {
                        self.ui_state.context_menu_pos = None;
                        self.request_redraw();
                    } else {
                        self.cancel_crop_mode();
                    }
                    return true;
                }
                KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::ArrowUp
                | KeyCode::ArrowDown
                    if !alt =>
                {
                    let step = if ctrl { 10 } else { 1 };
                    let (dx, dy) = match code {
                        KeyCode::ArrowLeft => (-step, 0),
                        KeyCode::ArrowRight => (step, 0),
                        KeyCode::ArrowUp => (0, -step),
                        KeyCode::ArrowDown => (0, step),
                        _ => (0, 0),
                    };
                    let resize_edge = shift;
                    if let Some((img_w, img_h)) = self.ui_state.image_dimensions
                        && let Some(crop) = &mut self.ui_state.crop
                        && let Some(rect) = crop.rect
                    {
                        let mut next = nudge_crop_rect(rect, dx, dy, resize_edge, img_w, img_h);
                        if resize_edge
                            && let Some((rw, rh)) = crop.preset.ratio(img_w, img_h, crop.swapped)
                        {
                            next = crate::ops::fit_crop_to_aspect(next, img_w, img_h, rw, rh);
                        }
                        crop.rect = Some(next);
                        self.request_redraw();
                    }
                    return true;
                }
                KeyCode::Backspace | KeyCode::Delete if !key_event.repeat => {
                    if let Some(crop) = &mut self.ui_state.crop
                        && crop.rect.is_some()
                    {
                        crop.rect = None;
                        crop.drag = None;
                        self.request_redraw();
                    }
                    return true;
                }
                KeyCode::Space
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::F2 => {
                    return false;
                }
                _ => {}
            }
        } else if self.ui_state.censor.is_some() {
            match code {
                KeyCode::Enter | KeyCode::NumpadEnter if !key_event.repeat => {
                    self.apply_censor();
                    return true;
                }
                KeyCode::Escape if !key_event.repeat => {
                    if self.ui_state.context_menu_pos.is_some() {
                        self.ui_state.context_menu_pos = None;
                        self.request_redraw();
                    } else {
                        self.cancel_censor_mode();
                    }
                    return true;
                }
                KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::ArrowUp
                | KeyCode::ArrowDown
                    if !alt =>
                {
                    let step = if ctrl { 10 } else { 1 };
                    let (dx, dy) = match code {
                        KeyCode::ArrowLeft => (-step, 0),
                        KeyCode::ArrowRight => (step, 0),
                        KeyCode::ArrowUp => (0, -step),
                        KeyCode::ArrowDown => (0, step),
                        _ => (0, 0),
                    };
                    if let Some((img_w, img_h)) = self.ui_state.image_dimensions
                        && let Some(censor) = &mut self.ui_state.censor
                        && let Some(rect) = censor.rect
                    {
                        censor.rect = Some(nudge_crop_rect(rect, dx, dy, shift, img_w, img_h));
                        self.request_redraw();
                    }
                    return true;
                }
                KeyCode::Backspace | KeyCode::Delete if !key_event.repeat => {
                    if let Some(censor) = &mut self.ui_state.censor
                        && censor.rect.is_some()
                    {
                        censor.rect = None;
                        censor.drag = None;
                        self.request_redraw();
                    }
                    return true;
                }
                KeyCode::Space
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::F2 => {
                    return false;
                }
                _ => {}
            }
        }

        // Physical navigation, function, numpad, and escape keys (independent of character layout).
        match code {
            KeyCode::ArrowRight | KeyCode::Space | KeyCode::PageDown => {
                self.step_entry(1);
                return true;
            }
            KeyCode::ArrowLeft | KeyCode::Backspace | KeyCode::PageUp => {
                self.step_entry(-1);
                return true;
            }
            KeyCode::Home => {
                self.select_entry(0);
                return true;
            }
            KeyCode::End => {
                if let Some(source) = &self.source
                    && !source.is_empty()
                {
                    self.select_entry(source.len() - 1);
                }
                return true;
            }
            KeyCode::NumpadDivide if !ctrl => {
                if shift {
                    self.set_zoom_mode(ZoomMode::FitToWindow);
                } else {
                    self.set_zoom_mode(ZoomMode::ShrinkToFit);
                }
                return true;
            }
            KeyCode::NumpadMultiply if !ctrl => {
                self.set_zoom_mode(ZoomMode::ActualSize);
                return true;
            }
            KeyCode::NumpadAdd => {
                self.zoom_by(ZOOM_STEP_FACTOR, None);
                return true;
            }
            KeyCode::NumpadSubtract => {
                self.zoom_by(1.0 / ZOOM_STEP_FACTOR, None);
                return true;
            }
            KeyCode::F11 if !key_event.repeat && !ctrl => {
                self.toggle_fullscreen();
                return true;
            }
            KeyCode::Escape if !key_event.repeat && self.ui_state.context_menu_pos.is_some() => {
                self.ui_state.context_menu_pos = None;
                self.request_redraw();
                return true;
            }
            KeyCode::Escape if !key_event.repeat && self.ui_state.fullscreen => {
                self.toggle_fullscreen();
                return true;
            }
            KeyCode::F2 if !key_event.repeat && !ctrl && !alt && !shift => {
                self.request_open_rename_modal();
                return true;
            }
            KeyCode::Delete if !key_event.repeat && !ctrl && !alt => {
                self.request_delete_active(shift);
                return true;
            }
            _ => {}
        }

        // Character & punctuation shortcuts use OS keyboard layout characters (QWERTZ/AZERTY safe).
        if !ctrl && !alt && logical_ch == Some('/') {
            self.set_zoom_mode(ZoomMode::ShrinkToFit);
            return true;
        }
        if !ctrl && !alt && base_ch == Some('0') {
            if shift {
                self.set_zoom_mode(ZoomMode::FitToWindow);
            } else {
                self.set_zoom_mode(ZoomMode::ShrinkToFit);
            }
            return true;
        }
        if !ctrl && !alt && base_ch == Some('1') {
            self.set_zoom_mode(ZoomMode::ActualSize);
            return true;
        }
        if logical_ch == Some('+') || (!ctrl && !alt && !shift && base_ch == Some('=')) {
            self.zoom_by(ZOOM_STEP_FACTOR, None);
            return true;
        }
        if logical_ch == Some('-') || (!alt && base_ch == Some('-')) {
            self.zoom_by(1.0 / ZOOM_STEP_FACTOR, None);
            return true;
        }
        if !ctrl && !alt && (logical_ch == Some(',') || base_ch == Some(',')) {
            self.step_anim_frame(-1);
            return true;
        }
        if !ctrl && !alt && (logical_ch == Some('.') || base_ch == Some('.')) {
            self.step_anim_frame(1);
            return true;
        }

        let Some(ch) = base_ch else {
            return false;
        };

        match ch {
            's' if !key_event.repeat && ctrl && !alt => {
                self.save_active_image(shift);
                true
            }
            's' if !key_event.repeat && !ctrl && !alt => {
                self.toggle_smooth();
                true
            }
            'g' if !key_event.repeat && !ctrl && !alt && !shift => {
                self.toggle_monochrome();
                true
            }
            'x' if !key_event.repeat && !ctrl && !alt => {
                self.enter_crop_mode();
                true
            }
            'c' if !key_event.repeat && !ctrl && !alt && !shift => {
                self.enter_censor_mode();
                true
            }
            'r' if !key_event.repeat && ctrl && !alt => {
                self.open_resize_dialog();
                true
            }
            'r' if !key_event.repeat && !ctrl && !alt && !shift => {
                self.apply_orientation_edit("Rotated 90° Right", CropTransform::RotateCw);
                true
            }
            'l' if !key_event.repeat && !ctrl && !alt && !shift => {
                self.apply_orientation_edit("Rotated 90° Left", CropTransform::RotateCcw);
                true
            }
            'h' if !key_event.repeat && !ctrl && !alt && !shift => {
                self.apply_orientation_edit("Flipped Horizontal", CropTransform::FlipHorizontal);
                true
            }
            'v' if !key_event.repeat && !ctrl && !alt && !shift => {
                self.apply_orientation_edit("Flipped Vertical", CropTransform::FlipVertical);
                true
            }
            'p' if !key_event.repeat && !ctrl && !alt => {
                self.toggle_anim_play();
                true
            }
            'f' if !key_event.repeat && !ctrl && !alt => {
                self.toggle_fullscreen();
                true
            }
            'b' if !key_event.repeat && !ctrl && !alt && !self.ui_state.fullscreen => {
                self.ui_state.files_sidebar_open = !self.ui_state.files_sidebar_open;
                self.sync_settings_from_runtime();
                self.request_redraw();
                true
            }
            'i' if !key_event.repeat && !ctrl && !alt && !self.ui_state.fullscreen => {
                self.ui_state.info_panel_open = !self.ui_state.info_panel_open;
                self.sync_settings_from_runtime();
                self.request_redraw();
                true
            }
            'c' if !key_event.repeat && ctrl && !alt => {
                self.copy_active_image_to_clipboard();
                true
            }
            'v' if !key_event.repeat && ctrl && !alt => {
                self.paste_from_clipboard();
                true
            }
            'o' if !key_event.repeat && ctrl && !alt => {
                self.request_open_file_dialog();
                true
            }
            'e' if !key_event.repeat && ctrl && shift && !alt => {
                self.reveal_active_in_explorer();
                true
            }
            'y' if !key_event.repeat && ctrl && !alt && !shift => {
                self.redo_edit();
                true
            }
            'z' if !key_event.repeat && ctrl && !alt => {
                if shift {
                    self.redo_edit();
                } else if self.can_undo_edit() {
                    self.undo_edit();
                } else {
                    self.request_restore_last_deleted();
                }
                true
            }
            _ => false,
        }
    }

    fn render_frame(&mut self) {
        let now = Instant::now();
        let toast_remaining = self.ui_state.prune_toast(now);
        let anim_tick = self.advance_animation_if_due(now);

        let Some(gpu_ref) = &self.gpu else {
            return;
        };
        let surf_size = [gpu_ref.config.width, gpu_ref.config.height];
        if surf_size[0] == 0 || surf_size[1] == 0 {
            return;
        }
        self.sync_camera_transform();
        self.ui_state.viewport_surface_size = surf_size;
        self.ui_state.viewport_pan_offset = self.pan_offset;

        let (Some(window), Some(gpu), Some(egui_state)) =
            (&self.window, &mut self.gpu, &mut self.egui_state)
        else {
            return;
        };

        let raw_input = egui_state.take_egui_input(window);
        let mut frame_output = None;
        let full_output = self.egui_ctx.run_ui(raw_input, |ui| {
            frame_output = Some(ui::build_ui(ui, &mut self.ui_state));
        });

        let ui_output = frame_output.expect("egui UI closure always executes");
        egui_state.handle_platform_output(window, full_output.platform_output);

        let pixels_per_point = full_output.pixels_per_point;
        let viewport_rect = crate::render::frame::logical_rect_to_physical(
            ui_output.central_rect,
            pixels_per_point,
            gpu.config.width,
            gpu.config.height,
        );
        self.last_viewport_rect = viewport_rect;

        if ui_output.canvas_drag_delta != egui::Vec2::ZERO && self.active_image.is_some() {
            self.pan_offset[0] += ui_output.canvas_drag_delta.x * pixels_per_point;
            self.pan_offset[1] += ui_output.canvas_drag_delta.y * pixels_per_point;
        }
        self.sync_camera_transform();
        self.sync_censor_preview_overlay();

        let mut actions = ui_output.actions;
        if ui_output.canvas_double_clicked {
            actions.push(UiAction::ToggleFullscreen);
        }

        let (Some(window), Some(gpu)) = (&self.window, &mut self.gpu) else {
            self.handle_ui_actions(actions);
            return;
        };

        let textures_to_free = gpu.frame_renderer.apply_texture_updates(
            &gpu.device,
            &gpu.queue,
            full_output.textures_delta,
        );

        let surface_texture = match gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(texture)
            | wgpu::CurrentSurfaceTexture::Suboptimal(texture) => texture,
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                gpu.frame_renderer.free_textures(&textures_to_free);
                gpu.surface.configure(&gpu.device, &gpu.config);
                self.handle_ui_actions(actions);
                self.request_redraw();
                return;
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                gpu.frame_renderer.free_textures(&textures_to_free);
                self.handle_ui_actions(actions);
                return;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                gpu.frame_renderer.free_textures(&textures_to_free);
                eprintln!("surface validation error");
                self.handle_ui_actions(actions);
                return;
            }
        };

        let target_view = surface_texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let paint_jobs = self
            .egui_ctx
            .tessellate(full_output.shapes, pixels_per_point);

        let _ = gpu.frame_renderer.render_into_view(
            &gpu.device,
            &gpu.queue,
            &target_view,
            [gpu.config.width, gpu.config.height],
            pixels_per_point,
            ui_output.central_rect,
            self.transform,
            &paint_jobs,
        );

        gpu.queue.present(surface_texture);
        gpu.frame_renderer.free_textures(&textures_to_free);

        let egui_delay = full_output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|o| o.repaint_delay)
            .unwrap_or(Duration::MAX);

        let mut soonest_delay = egui_delay;
        if let Some(d) = toast_remaining {
            soonest_delay = soonest_delay.min(d);
        }
        if let Some(deadline) = anim_tick.next_deadline {
            soonest_delay = soonest_delay.min(deadline.saturating_duration_since(now));
        }

        self.next_repaint_at = if soonest_delay.is_zero() {
            window.request_redraw();
            None
        } else if soonest_delay < Duration::from_secs(60 * 60) {
            now.checked_add(soonest_delay)
        } else {
            None
        };

        self.handle_ui_actions(actions);
        self.sync_settings_from_runtime();
    }
}

impl Drop for QuicklimeApp {
    fn drop(&mut self) {
        self.cancel_anim_pre_encode();
        self.folder_watcher = None;
        self.sync_settings_from_runtime();
        self.flush_settings_if_dirty();
        if let Some(dir) = self.drag_temp_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

impl ApplicationHandler<AppEvent> for QuicklimeApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let mut monitors = Vec::new();
        let primary = event_loop.primary_monitor();
        if let Some(p) = &primary {
            let pos = p.position();
            let size = p.size();
            if size.width > 0 && size.height > 0 {
                monitors.push(MonitorRect {
                    x: pos.x,
                    y: pos.y,
                    width: size.width,
                    height: size.height,
                });
            }
        }
        for mon in event_loop.available_monitors() {
            let pos = mon.position();
            let size = mon.size();
            if size.width == 0 || size.height == 0 {
                continue;
            }
            let rect = MonitorRect {
                x: pos.x,
                y: pos.y,
                width: size.width,
                height: size.height,
            };
            if !monitors.contains(&rect) {
                monitors.push(rect);
            }
        }

        let mut attrs = Window::default_attributes()
            .with_title("Quicklime")
            .with_visible(false)
            .with_window_icon(load_app_window_icon())
            .with_min_inner_size(LogicalSize::new(MIN_WINDOW_SIZE.0, MIN_WINDOW_SIZE.1));

        if let Some(saved_rect) = self.settings.window_rect {
            let clamped = clamp_window_rect_to_monitors(
                saved_rect,
                &monitors,
                (MIN_WINDOW_SIZE.0 as u32, MIN_WINDOW_SIZE.1 as u32),
            );
            attrs = attrs
                .with_inner_size(PhysicalSize::new(clamped.width, clamped.height))
                .with_position(PhysicalPosition::new(clamped.x, clamped.y));
        } else {
            attrs = attrs.with_inner_size(LogicalSize::new(
                INITIAL_WINDOW_SIZE.0,
                INITIAL_WINDOW_SIZE.1,
            ));
        }

        let window = match event_loop.create_window(attrs) {
            Ok(win) => Arc::new(win),
            Err(err) => {
                platform::show_fatal_error_dialog(
                    "Quicklime — Window Error",
                    &format!("Failed to create application window:\n\n{err}"),
                );
                event_loop.exit();
                return;
            }
        };
        // Show the window cloaked so maximizing and the first frames happen off-screen,
        // avoiding a flash of the unpainted, unmaximized client area.
        let startup_cloaked =
            window_hwnd(&window).filter(|&hwnd| platform::set_window_cloaked(hwnd, true));
        window.set_visible(true);
        if self.settings.window_maximized {
            window.set_maximized(true);
        }

        let gpu = match GpuState::new(Arc::clone(&window)) {
            Ok(gpu) => gpu,
            Err(err) => {
                platform::show_fatal_error_dialog(
                    "Quicklime — Graphics Error",
                    &format!("Failed to initialize graphics device:\n\n{err}"),
                );
                event_loop.exit();
                return;
            }
        };
        let max_texture_side = gpu.device.limits().max_texture_dimension_2d as usize;
        let egui_state = egui_winit::State::new(
            self.egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &*window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(max_texture_side),
        );

        self.window = Some(window);
        self.gpu = Some(gpu);
        self.egui_state = Some(egui_state);

        self.apply_pending_fallback_fonts();
        self.handle_source_opened();
        self.wait_and_apply_startup_fast_decode(Duration::from_millis(80));
        self.update_window_title();

        if let Some(msg) = &self.settings_load_error {
            self.ui_state.show_toast(
                format!("Settings not loaded (keeping file untouched): {msg}"),
                Duration::from_secs(5),
            );
        }

        if let Some(hwnd) = startup_cloaked {
            self.render_frame();
            platform::set_window_cloaked(hwnd, false);
        } else {
            self.request_redraw();
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::DecodeReady => self.handle_decode_ready(),
            AppEvent::AnimFrameReady => self.handle_anim_frame_ready(),
            AppEvent::FontsLoaded => {
                if self.apply_pending_fallback_fonts() {
                    self.request_redraw();
                }
            }
            AppEvent::StartupFastDecodeReady => self.apply_startup_fast_decode_if_ready(),
            AppEvent::SourceOpened => self.handle_source_opened(),
            AppEvent::OpenFileDialog => self.open_file_dialog(),
            AppEvent::StartDragOut => self.run_drag_out(),
            AppEvent::ClipboardEncoded => self.handle_clipboard_encoded(),
            AppEvent::AnimEncoded => self.handle_anim_encoded(),
            AppEvent::WallpaperFinished => self.handle_wallpaper_finished(),
            AppEvent::FileOpFinished => self.handle_file_op_finished(),
            AppEvent::FolderWatchDirty(source_id) => self.schedule_folder_rescan(source_id),
            AppEvent::FolderRescanned => self.handle_folder_rescanned(),
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        if let WindowEvent::ModifiersChanged(mods) = &event {
            self.modifiers = mods.state();
            self.wheel_nav_accum = 0.0;
        }
        if let WindowEvent::CursorMoved { position, .. } = &event {
            self.last_cursor_pos = Some([position.x as f32, position.y as f32]);
        }

        // Route viewport wheel gestures before egui sees them because CentralPanel claims pointer input.
        let overlay_blocks_wheel = self.ui_state.has_modal()
            || self.ui_state.context_menu_pos.is_some()
            || egui::Popup::is_any_open(&self.egui_ctx);
        if let WindowEvent::MouseWheel { delta, .. } = &event
            && should_route_wheel_to_viewport(
                self.last_cursor_pos,
                self.last_viewport_rect,
                overlay_blocks_wheel,
            )
        {
            let scroll = match delta {
                MouseScrollDelta::LineDelta(_, y) => *y,
                MouseScrollDelta::PixelDelta(pos) => pos.y as f32 / 40.0,
            };
            if scroll.abs() > f32::EPSILON {
                if self.modifiers.control_key() {
                    let factor = ZOOM_STEP_FACTOR.powf(scroll.clamp(-8.0, 8.0));
                    self.zoom_by(factor, self.last_cursor_pos);
                } else if self.ui_state.crop.is_none() && self.ui_state.censor.is_none() {
                    let steps = accumulate_wheel_steps(&mut self.wheel_nav_accum, scroll);
                    if steps != 0 {
                        self.step_entry(-steps);
                    }
                }
                return;
            }
        }

        let mut needs_redraw = false;
        let mut consumed_by_egui = false;

        if let (Some(window), Some(egui_state)) = (&self.window, &mut self.egui_state) {
            let response = egui_state.on_window_event(window, &event);
            consumed_by_egui = response.consumed;
            needs_redraw = response.repaint;
        }

        match event {
            WindowEvent::CloseRequested => {
                if !self.guard_unsaved(PendingUnsavedAction::CloseWindow) {
                    return;
                }
                self.sync_settings_from_runtime();
                self.flush_settings_if_dirty();
                event_loop.exit();
                return;
            }
            WindowEvent::Moved(_) => {
                self.sync_settings_from_runtime();
            }
            WindowEvent::Resized(new_size) => {
                if let Some(gpu) = &mut self.gpu {
                    gpu.resize(new_size.width, new_size.height);
                }
                self.sync_settings_from_runtime();
                needs_redraw = true;
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                needs_redraw = true;
            }
            WindowEvent::DroppedFile(path) => {
                if should_ignore_self_drop(
                    &path,
                    self.last_drag_out.as_ref(),
                    self.drag_temp_dir.as_deref(),
                    Instant::now(),
                ) {
                    self.last_drag_out = None;
                    self.ui_state.toast = None;
                    self.request_redraw();
                    return;
                }
                self.open_path(path);
                return;
            }
            WindowEvent::KeyboardInput { event, .. }
                if !consumed_by_egui
                    && !self.egui_ctx.egui_wants_keyboard_input()
                    && !self.ui_state.has_modal() =>
            {
                if self.handle_key_event(&event) {
                    needs_redraw = true;
                }
            }
            WindowEvent::RedrawRequested => {
                self.render_frame();
                return;
            }
            _ => {}
        }

        if needs_redraw {
            self.request_redraw();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.should_exit {
            self.sync_settings_from_runtime();
            self.flush_settings_if_dirty();
            event_loop.exit();
            return;
        }
        let now = Instant::now();
        if let Some(dirty_at) = self.settings_dirty_at
            && now >= dirty_at
        {
            self.flush_settings_if_dirty();
        }
        if let Some(rescan_at) = self.folder_rescan_at
            && now >= rescan_at
        {
            self.start_folder_rescan_if_ready();
        }
        if let Some(encode_at) = self.anim_encode_at
            && now >= encode_at
        {
            self.start_anim_pre_encode();
        }

        let tick = self.advance_animation_if_due(now);
        if tick.frame_changed || tick.playback_changed {
            self.request_redraw();
        }

        let mut soonest_deadline = self.next_repaint_at;
        if let Some(anim_at) = tick.next_deadline {
            soonest_deadline = Some(match soonest_deadline {
                Some(d) => d.min(anim_at),
                None => anim_at,
            });
        }
        if let Some(dirty_at) = self.settings_dirty_at {
            soonest_deadline = Some(match soonest_deadline {
                Some(d) => d.min(dirty_at),
                None => dirty_at,
            });
        }
        if let Some(rescan_at) = self.folder_rescan_at {
            soonest_deadline = Some(match soonest_deadline {
                Some(d) => d.min(rescan_at),
                None => rescan_at,
            });
        }
        if let Some(encode_at) = self.anim_encode_at {
            soonest_deadline = Some(match soonest_deadline {
                Some(d) => d.min(encode_at),
                None => encode_at,
            });
        }

        match soonest_deadline {
            Some(deadline) if now >= deadline => {
                if self.next_repaint_at.is_some_and(|d| now >= d) {
                    self.next_repaint_at = None;
                    self.request_redraw();
                }
                event_loop.set_control_flow(ControlFlow::Wait);
            }
            Some(deadline) => {
                event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
            }
            None => {
                event_loop.set_control_flow(ControlFlow::Wait);
            }
        }
    }
}

fn acquire_surface_and_adapter(
    window: Arc<Window>,
) -> Result<(wgpu::Surface<'static>, wgpu::Adapter), String> {
    #[cfg(windows)]
    {
        // Try DX12 directly on Windows to avoid Vulkan loader/overlay enumeration latency on startup.
        let mut dx12_desc = wgpu::InstanceDescriptor::new_without_display_handle();
        dx12_desc.backends = wgpu::Backends::DX12;
        let dx12 = wgpu::Instance::new(dx12_desc);
        if let Ok(surface) = dx12.create_surface(Arc::clone(&window))
            && let Ok(adapter) =
                pollster::block_on(dx12.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: false,
                    apply_limit_buckets: false,
                }))
        {
            return Ok((surface, adapter));
        }
    }

    let instance = wgpu::Instance::default();
    let surface = instance
        .create_surface(window)
        .map_err(|err| format!("failed to create wgpu surface: {err}"))?;
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: Some(&surface),
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .or_else(|_| {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            force_fallback_adapter: true,
            apply_limit_buckets: false,
        }))
    })
    .map_err(|err| format!("failed to find a suitable GPU adapter: {err}"))?;

    Ok((surface, adapter))
}

fn window_hwnd(window: &Window) -> Option<isize> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

fn load_app_window_icon() -> Option<winit::window::Icon> {
    let bytes = include_bytes!("../assets/icons/app_icon_64.png");
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    winit::window::Icon::from_rgba(img.into_raw(), w, h).ok()
}

fn resolve_folder_dir(path: &Path) -> Option<PathBuf> {
    let abs = absolutize_path(path);
    let meta = std::fs::metadata(&abs).ok()?;
    if meta.is_dir() {
        Some(abs)
    } else {
        abs.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
    }
}

fn rename_file_if_revision_matches(
    old_path: &Path,
    expected: EntryRevision,
    new_path: &Path,
) -> Result<(), String> {
    let sym = std::fs::symlink_metadata(old_path)
        .map_err(|err| format!("failed to inspect {}: {err}", old_path.display()))?;
    if sym.is_dir() || std::fs::metadata(old_path).is_ok_and(|m| m.is_dir()) {
        return Err(format!(
            "refusing to rename directory: {}",
            old_path.display()
        ));
    }
    let meta = std::fs::metadata(old_path).unwrap_or(sym);
    let current = EntryRevision {
        byte_size: meta.len(),
        modified: meta.modified().ok(),
    };
    if current != expected {
        return Err("file changed on disk while rename was open; cancelled".to_owned());
    }
    platform::rename_file_no_replace(old_path, new_path)
}

fn delete_permanently_if_revision_matches(
    path: &Path,
    expected: EntryRevision,
) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("failed to inspect {}: {err}", path.display()))?;
    if meta.is_dir() || std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err(format!("refusing to delete directory: {}", path.display()));
    }
    if !meta.is_file() && !meta.file_type().is_symlink() {
        return Err(format!("file does not exist: {}", path.display()));
    }
    let current = EntryRevision {
        byte_size: meta.len(),
        modified: meta.modified().ok(),
    };
    if current != expected {
        return Err(
            "file changed on disk while confirmation was open; permanent delete cancelled"
                .to_owned(),
        );
    }
    platform::delete_permanently(path)
}

fn absolutize_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn archive_password_key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_ascii_lowercase())
    } else {
        path.to_path_buf()
    }
}

fn paths_match(a: &Path, b: &Path) -> bool {
    archive_password_key(&absolutize_path(a)) == archive_password_key(&absolutize_path(b))
}

fn should_ignore_self_drop(
    dropped: &Path,
    last_drag_out: Option<&(PathBuf, Instant)>,
    drag_temp_dir: Option<&Path>,
    now: Instant,
) -> bool {
    if let Some(root) = drag_temp_dir {
        let norm_dropped = archive_password_key(&absolutize_path(dropped));
        let norm_root = archive_password_key(&absolutize_path(root));
        if norm_dropped.starts_with(norm_root) {
            return true;
        }
    }

    if let Some((dragged, at)) = last_drag_out
        && now.saturating_duration_since(*at) < Duration::from_millis(500)
        && paths_match(dropped, dragged)
    {
        return true;
    }

    false
}

fn accumulate_wheel_steps(accum: &mut f32, delta: f32) -> isize {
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

fn should_route_wheel_to_viewport(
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

fn single_ascii_lower(key: &Key) -> Option<char> {
    let Key::Character(s) = key else {
        return None;
    };
    let mut chars = s.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    Some(ch.to_ascii_lowercase())
}

fn shortcut_chars(key_without_mods: &Key, logical_key: &Key) -> (Option<char>, Option<char>) {
    (
        single_ascii_lower(key_without_mods),
        single_ascii_lower(logical_key),
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use winit::keyboard::Key;

    use super::{
        AnimPlayback, accumulate_wheel_steps, shortcut_chars, should_ignore_self_drop,
        should_route_wheel_to_viewport,
    };
    use crate::codec::{DecodedFrame, LoopCount};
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
    fn animation_tick_waits_between_frames_and_restarts_after_finite_completion() {
        let t0 = Instant::now();
        let frames = [
            DecodedFrame {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
                delay: Duration::from_millis(100),
            },
            DecodedFrame {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
                delay: Duration::from_millis(100),
            },
        ];
        let mut anim = AnimPlayback::reset_for_image(frames.len(), frames[0].delay, false, t0);

        // Before deadline: must not trigger a frame or playback redraw.
        let early = anim.tick(
            t0 + Duration::from_millis(40),
            &frames,
            LoopCount::Finite(1),
        );
        assert!(!early.frame_changed);
        assert!(!early.playback_changed);
        assert!(early.next_deadline.is_some());

        // Advance to frame 1.
        let f1 = anim.tick(
            t0 + Duration::from_millis(100),
            &frames,
            LoopCount::Finite(1),
        );
        assert!(f1.frame_changed);
        assert_eq!(anim.frame_index, 1);

        // Pause mid-animation and resume: keeps frame index 1.
        assert!(!anim.toggle_play(t0 + Duration::from_millis(120), &frames));
        assert!(!anim.playing);
        assert!(!anim.toggle_play(t0 + Duration::from_millis(130), &frames));
        assert!(anim.playing);
        assert_eq!(anim.frame_index, 1);

        // Complete finite loop: stops at frame 1 with completed = true.
        let done = anim.tick(
            t0 + Duration::from_millis(240),
            &frames,
            LoopCount::Finite(1),
        );
        assert!(!done.frame_changed);
        assert!(done.playback_changed);
        assert!(!anim.playing);
        assert!(anim.completed);

        // Pressing Play after finite completion restarts at frame 0.
        assert!(anim.toggle_play(t0 + Duration::from_millis(300), &frames));
        assert!(anim.playing);
        assert!(!anim.completed);
        assert_eq!(anim.frame_index, 0);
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

    #[test]
    fn self_drop_guard_suppresses_immediate_matching_and_staged_drops() {
        let now = Instant::now();
        let dragged = PathBuf::from(r"C:\Pictures\Page01.png");
        let recent = (dragged.clone(), now);

        assert!(should_ignore_self_drop(
            &PathBuf::from(r"c:\pictures\page01.png"),
            Some(&recent),
            None,
            now + Duration::from_millis(100),
        ));
        assert!(!should_ignore_self_drop(
            &dragged,
            Some(&recent),
            None,
            now + Duration::from_millis(600),
        ));
        assert!(!should_ignore_self_drop(
            &PathBuf::from(r"C:\Pictures\Other.png"),
            Some(&recent),
            None,
            now + Duration::from_millis(50),
        ));

        let stage_root = PathBuf::from(r"C:\Temp\quicklime_drag_123");
        assert!(should_ignore_self_drop(
            &PathBuf::from(r"c:\temp\quicklime_drag_123\1\page.png"),
            None,
            Some(&stage_root),
            now + Duration::from_secs(10),
        ));
    }

    #[test]
    fn permanent_delete_aborts_if_file_changed_while_modal_open() {
        let unique = format!(
            "quicklime_perm_rev_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let file = dir.join("target.png");
        std::fs::write(&file, b"original-bytes").expect("write original");
        let meta = std::fs::metadata(&file).expect("stat original");
        let expected = crate::source::EntryRevision {
            byte_size: meta.len(),
            modified: meta.modified().ok(),
        };

        std::fs::write(&file, b"replaced-with-newer-contents").expect("replace file");
        let res = super::delete_permanently_if_revision_matches(&file, expected);
        assert!(res.is_err(), "modified file must not be deleted");
        assert!(file.exists(), "replacement file must remain on disk");

        let dir_res = super::delete_permanently_if_revision_matches(
            &dir,
            crate::source::EntryRevision::default(),
        );
        assert!(dir_res.is_err(), "directory paths must be rejected");
        assert!(dir.is_dir(), "directory must remain intact");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shortcut_chars_respect_qwertz_and_international_key_mappings() {
        // German QWERTZ Z/Y and Ctrl+Y / Ctrl+Z base chars map cleanly to printed letters.
        assert_eq!(
            shortcut_chars(
                &Key::Character("z".into()),
                &Key::Character("\u{1a}".into())
            ),
            (Some('z'), Some('\u{1a}'))
        );
        assert_eq!(
            shortcut_chars(
                &Key::Character("y".into()),
                &Key::Character("\u{19}".into())
            ),
            (Some('y'), Some('\u{19}'))
        );
        // German Shift+0 yields '=' while base remains '0' so Shift+0 fits without triggering '+' zoom.
        assert_eq!(
            shortcut_chars(&Key::Character("0".into()), &Key::Character("=".into())),
            (Some('0'), Some('='))
        );
        // US Shift+'=' yields '+' on logical key; German '+' key yields '+' directly.
        assert_eq!(
            shortcut_chars(&Key::Character("=".into()), &Key::Character("+".into())),
            (Some('='), Some('+'))
        );
    }
}
