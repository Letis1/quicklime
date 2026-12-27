mod camera;
mod edit;
mod gesture;
mod gpu;
mod input;
mod os_ops;
mod playback;
mod qr;
mod save_preview;
mod settings_sync;
mod source;
mod startup;
mod svg_zoom;

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::window::{Fullscreen, Window, WindowId};

use crate::cache::{DEFAULT_CACHE_BUDGET_BYTES, ImageCache, SourceId};
use crate::codec::OutputColorProfile;
use crate::platform::{
    self, PrintJobOutcome, SingleInstanceServer, TouchpadPinchHook, WallpaperStyle,
};
use crate::settings::{MonitorRect, Settings, clamp_window_rect_to_monitors};
use crate::source::FolderSource;
use crate::ui::{self, UiAction, UiState};

pub(crate) use self::gpu::GpuBootstrap;

use self::camera::{CameraState, accumulate_wheel_steps, should_route_wheel_to_viewport};
use self::edit::{EditState, PendingUnsavedAction};
use self::gesture::{ScrollAxis, TouchContext, classify_mouse_wheel};
use self::gpu::GpuState;
use self::os_ops::{ClipboardEncodedResult, FileOpOutcome, OsOpsState, should_ignore_self_drop};
use self::playback::MediaState;
use self::qr::{QrScanResult, QrState};
use self::save_preview::save_preview_event_notifier;
use self::settings_sync::SettingsState;
use self::source::SourceState;
use self::startup::StartupState;
use self::svg_zoom::SvgZoomState;

const INITIAL_WINDOW_SIZE: (f64, f64) = (1280.0, 800.0);
const MIN_WINDOW_SIZE: (f64, f64) = (480.0, 320.0);
const ZOOM_STEP_FACTOR: f32 = 1.18;

/// Custom user events routed through the `winit` event loop.
pub(crate) enum AppEvent {
    GpuReady,
    DecodeReady,
    AnimFrameReady,
    SvgRasterReady,
    VideoUpdated(u64),
    FontsLoaded,
    StartupFastDecodeReady,
    SourceOpened,
    OpenFileDialog,
    StartDragOut,
    OpenPrinterProperties,
    ClipboardEncoded(Box<ClipboardEncodedResult>),
    AnimEncoded,
    SaveEstimateReady,
    WallpaperFinished(Result<WallpaperStyle, String>),
    PrintFinished(Result<PrintJobOutcome, String>),
    FileOpFinished(Box<FileOpOutcome>),
    QrScanFinished(QrScanResult),
    FolderWatchDirty(SourceId),
    FolderRescanned {
        source_id: SourceId,
        result: Result<FolderSource, String>,
    },
    TouchpadPinch {
        delta_lines: f32,
        cursor_pos: [f32; 2],
    },
    ExternalOpenRequest(Option<PathBuf>),
}

/// Top-level `winit` application controller owning the window, GPU state, cache, and UI state.
pub(crate) struct QuicklimeApp {
    proxy: EventLoopProxy<AppEvent>,
    window: Option<Arc<Window>>,
    touchpad_pinch_hook: Option<TouchpadPinchHook>,
    single_instance_server: Option<SingleInstanceServer>,
    gpu: Option<GpuState>,
    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    ui_state: UiState,
    cache: ImageCache,
    active_monitor_device: Option<String>,
    color_target: OutputColorProfile,
    startup: StartupState,
    source: SourceState,
    media: MediaState,
    edit: EditState,
    camera: CameraState,
    svg_zoom: SvgZoomState,
    os_ops: OsOpsState,
    qr: QrState,
    settings: SettingsState,
    next_repaint_at: Option<Instant>,
    should_exit: bool,
}

impl QuicklimeApp {
    /// Creates the application state, optionally pre-loading `initial_path` at `t = 0 ms`.
    pub(crate) fn new(
        initial_path: Option<PathBuf>,
        proxy: EventLoopProxy<AppEvent>,
        settings_path: Option<PathBuf>,
        loaded_settings: Settings,
        settings_load_error: Option<String>,
        single_instance_server: Option<SingleInstanceServer>,
        gpu_bootstrap: Option<GpuBootstrap>,
    ) -> Self {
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

        let ui_state = UiState {
            zoom_mode: loaded_settings.zoom_mode,
            smooth_scaling: loaded_settings.smooth_scaling,
            files_sidebar_open: loaded_settings.files_sidebar_open,
            files_sidebar_width: loaded_settings.files_sidebar_width,
            info_panel_open: loaded_settings.info_panel_open,
            info_panel_width: loaded_settings.info_panel_width,
            sort_order: loaded_settings.sort_order,
            match_explorer_sort: loaded_settings.match_explorer_sort,
            keybindings: loaded_settings.keybindings.clone(),
            ..UiState::default()
        };

        let initial_monitor_icc = platform::query_monitor_icc_profile(None);
        let active_monitor_device = initial_monitor_icc
            .as_ref()
            .map(|m| m.device_name.clone())
            .or_else(|| platform::query_monitor_device_name(None));
        let color_target = OutputColorProfile::from_monitor(initial_monitor_icc.as_ref());

        let decode_proxy = proxy.clone();
        let mut cache = ImageCache::new(DEFAULT_CACHE_BUDGET_BYTES, move || {
            let _ = decode_proxy.send_event(AppEvent::DecodeReady);
        });
        cache.set_color_target(color_target.clone());

        let camera = CameraState::new(loaded_settings.zoom_mode, loaded_settings.smooth_scaling);
        let svg_proxy = proxy.clone();
        let svg_zoom = SvgZoomState::new(move || {
            let _ = svg_proxy.send_event(AppEvent::SvgRasterReady);
        });
        let media = MediaState::new(
            loaded_settings.video_volume,
            loaded_settings.video_muted,
            loaded_settings.video_loop,
        );
        let settings = SettingsState::new(settings_path, loaded_settings, settings_load_error);
        let save_notifier = save_preview_event_notifier(proxy.clone());

        let mut app = Self {
            proxy,
            window: None,
            touchpad_pinch_hook: None,
            single_instance_server,
            gpu: None,
            egui_ctx,
            egui_state: None,
            ui_state,
            cache,
            active_monitor_device,
            color_target,
            startup: StartupState::new(pending_fallback_fonts, gpu_bootstrap),
            source: SourceState::new(),
            media,
            edit: EditState::new(save_notifier),
            camera,
            svg_zoom,
            os_ops: OsOpsState::new(),
            qr: QrState::default(),
            settings,
            next_repaint_at: None,
            should_exit: false,
        };

        if let Some(path) = initial_path {
            app.start_startup_open(path);
        }

        app
    }

    pub(super) fn request_redraw(&self) {
        if self.gpu.is_some()
            && let Some(window) = &self.window
        {
            window.request_redraw();
        }
    }

    fn schedule_repaint_at(&mut self, deadline: Instant) {
        self.next_repaint_at = Some(match self.next_repaint_at {
            Some(existing) => existing.min(deadline),
            None => deadline,
        });
    }

    pub(super) fn update_window_title(&self) {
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
                .source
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

    pub(super) fn toggle_fullscreen(&mut self) {
        let Some(window) = &self.window else {
            return;
        };
        self.ui_state.fullscreen = !self.ui_state.fullscreen;
        if self.ui_state.fullscreen {
            window.set_fullscreen(Some(Fullscreen::Borderless(None)));
        } else {
            window.set_fullscreen(None);
        }
        if self.startup.paint_overlay.is_some() {
            let layout = self.startup_chrome_layout();
            if let Some(overlay) = &self.startup.paint_overlay {
                overlay.set_layout(layout);
            }
        }
        self.request_redraw();
    }

    pub(super) fn owner_hwnd(&self) -> Option<isize> {
        gpu::window_hwnd(self.window.as_ref()?)
    }

    fn window_scale_factor(&self) -> f32 {
        self.window
            .as_ref()
            .map_or(1.0, |w| w.scale_factor() as f32)
    }

    fn overlay_blocks_viewport_gesture(&self) -> bool {
        self.ui_state.has_modal()
            || self.ui_state.context_menu_pos.is_some()
            || egui::Popup::is_any_open(&self.egui_ctx)
    }

    fn is_box_tool_dragging(&self) -> bool {
        self.ui_state
            .crop
            .as_ref()
            .is_some_and(|c| c.drag.is_some())
            || self
                .ui_state
                .censor
                .as_ref()
                .is_some_and(|c| c.drag.is_some())
    }

    fn cancel_egui_primary_pointer(&mut self) {
        let scale = self.window_scale_factor().max(0.1);
        let pos = self
            .camera
            .last_cursor_pos
            .map(|[x, y]| egui::pos2(x / scale, y / scale))
            .unwrap_or(egui::Pos2::ZERO);
        if let Some(egui_state) = &mut self.egui_state {
            let input = egui_state.egui_input_mut();
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
            input.events.push(egui::Event::PointerGone);
        }
    }

    pub(super) fn refresh_monitor_color_profile(&mut self, force_requery: bool) {
        let hwnd = self.owner_hwnd();
        let new_device = platform::query_monitor_device_name(hwnd);
        if !force_requery && new_device == self.active_monitor_device {
            return;
        }
        self.active_monitor_device = new_device;
        let monitor_icc = platform::query_monitor_icc_profile(hwnd);
        let new_target = OutputColorProfile::from_monitor(monitor_icc.as_ref());
        if new_target == self.color_target {
            return;
        }
        self.color_target = new_target.clone();
        self.cache.set_color_target(new_target);
        self.cancel_and_clear_svg_zoom();

        if !self.edit.has_unsaved_edits()
            && let Some(source) = self.source.source.clone()
        {
            self.cache.request_and_prefetch(
                &source,
                self.source.source_id,
                self.source.active_index,
            );
        }
    }

    pub(super) fn render_frame(&mut self) -> bool {
        let now = Instant::now();
        let toast_remaining = self.ui_state.prune_toast(now);
        let anim_tick = self.advance_animation_if_due(now);

        let Some(gpu_ref) = &self.gpu else {
            return false;
        };
        let surf_size = [gpu_ref.config.width, gpu_ref.config.height];
        if surf_size[0] == 0 || surf_size[1] == 0 {
            return false;
        }
        self.sync_camera_transform();
        self.ui_state.viewport_surface_size = surf_size;
        self.ui_state.viewport_pan_offset = self.camera.pan_offset;

        let (Some(window), Some(gpu), Some(egui_state)) =
            (&self.window, &mut self.gpu, &mut self.egui_state)
        else {
            return false;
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
        self.camera.last_viewport_rect = viewport_rect;

        if ui_output.canvas_drag_delta != egui::Vec2::ZERO
            && (self.media.active_image.is_some() || self.media.video_player.is_some())
        {
            self.camera.pan_offset[0] += ui_output.canvas_drag_delta.x * pixels_per_point;
            self.camera.pan_offset[1] += ui_output.canvas_drag_delta.y * pixels_per_point;
        }
        self.sync_camera_transform();
        self.sync_svg_zoom_state();
        self.sync_censor_preview_overlay();

        let mut actions = ui_output.actions;
        if ui_output.canvas_double_clicked {
            actions.push(UiAction::ToggleFullscreen);
        }

        let Some(gpu) = &mut self.gpu else {
            self.handle_ui_actions(actions);
            return false;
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
                return false;
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                gpu.frame_renderer.free_textures(&textures_to_free);
                self.handle_ui_actions(actions);
                self.schedule_repaint_at(Instant::now() + Duration::from_millis(16));
                return false;
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                gpu.frame_renderer.free_textures(&textures_to_free);
                self.handle_ui_actions(actions);
                if !self.startup.first_gpu_frame_presented {
                    self.schedule_repaint_at(Instant::now() + Duration::from_millis(250));
                }
                return false;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                gpu.frame_renderer.free_textures(&textures_to_free);
                eprintln!("surface validation error");
                self.handle_ui_actions(actions);
                return false;
            }
        };

        let target_view = surface_texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let paint_jobs = self
            .egui_ctx
            .tessellate(full_output.shapes, pixels_per_point);

        let (_, needs_more_tiles) = gpu.frame_renderer.render_into_view(
            &gpu.device,
            &gpu.queue,
            &target_view,
            [gpu.config.width, gpu.config.height],
            pixels_per_point,
            ui_output.central_rect,
            self.camera.transform,
            &paint_jobs,
        );

        gpu.queue.present(surface_texture);
        gpu.frame_renderer.free_textures(&textures_to_free);

        let present_now = Instant::now();
        let mut first_present_redraw = false;
        let mut first_present_anim_deadline = None;
        if !self.startup.first_gpu_frame_presented {
            self.startup.first_gpu_frame_presented = true;
            if let Some(frame) = &self.media.active_displayed_frame {
                first_present_anim_deadline = self.media.anim.start_clock(present_now, frame.delay);
            }
            if self.apply_pending_fallback_fonts() {
                first_present_redraw = true;
            }
        }

        let egui_delay = full_output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|o| o.repaint_delay)
            .unwrap_or(Duration::MAX);

        let mut soonest_delay = if needs_more_tiles || first_present_redraw {
            Duration::ZERO
        } else {
            egui_delay
        };
        if let Some(d) = toast_remaining {
            soonest_delay = soonest_delay.min(d);
        }
        if let Some(deadline) = anim_tick.next_deadline.or(first_present_anim_deadline) {
            soonest_delay = soonest_delay.min(deadline.saturating_duration_since(present_now));
        }

        self.next_repaint_at = if soonest_delay.is_zero() {
            self.request_redraw();
            None
        } else if soonest_delay < Duration::from_secs(60 * 60) {
            present_now.checked_add(soonest_delay)
        } else {
            None
        };

        self.handle_ui_actions(actions);
        self.sync_settings_from_runtime();
        true
    }
    fn try_complete_gpu_bootstrap(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_some() {
            return;
        }
        if let Some(bootstrap) = &self.startup.gpu_bootstrap
            && let Some(outcome) = bootstrap.take_ready()
        {
            self.startup.pending_gpu = Some(outcome);
            self.startup.gpu_bootstrap = None;
        }

        let Some(window) = self.window.as_ref().map(Arc::clone) else {
            return;
        };
        let Some(gpu_res) = self.startup.pending_gpu.take() else {
            return;
        };

        let gpu = match gpu_res {
            Ok(prewarmed) => GpuState::attach_window(prewarmed, Arc::clone(&window)),
            Err(prewarm_err) => GpuState::new_for_window(Arc::clone(&window))
                .map_err(|window_err| format!("{prewarm_err}\nfallback failed: {window_err}")),
        };
        let gpu = match gpu {
            Ok(gpu) => gpu,
            Err(err) => {
                self.startup.paint_overlay = None;
                self.startup.last_overlay_frame = None;
                platform::show_fatal_error_dialog(
                    "Quicklime — Graphics Error",
                    &format!("Failed to initialize graphics device:\n\n{err}"),
                );
                event_loop.exit();
                return;
            }
        };

        let max_texture_side = gpu.device.limits().max_texture_dimension_2d as usize;
        if let Some(egui_state) = &mut self.egui_state {
            egui_state.set_max_texture_side(max_texture_side);
        } else {
            self.egui_state = Some(egui_winit::State::new(
                self.egui_ctx.clone(),
                egui::ViewportId::ROOT,
                &*window,
                Some(window.scale_factor() as f32),
                window.theme(),
                Some(max_texture_side),
            ));
        }

        let scale = window.scale_factor() as f32;
        self.camera.last_viewport_rect = if self.ui_state.fullscreen {
            crate::render::ViewportRect {
                x: 0,
                y: 0,
                width: gpu.config.width,
                height: gpu.config.height,
            }
        } else {
            let top_h = (40.0 * scale).round() as u32;
            let bot_h = (32.0 * scale).round() as u32;
            let left_w = if self.ui_state.files_sidebar_open {
                (self.ui_state.files_sidebar_width * scale).round() as u32
            } else {
                0
            };
            let right_w = if self.ui_state.info_panel_open {
                (self.ui_state.info_panel_width * scale).round() as u32
            } else {
                0
            };
            crate::render::ViewportRect {
                x: left_w.min(gpu.config.width),
                y: top_h.min(gpu.config.height),
                width: gpu.config.width.saturating_sub(left_w + right_w),
                height: gpu.config.height.saturating_sub(top_h + bot_h),
            }
        };

        self.gpu = Some(gpu);

        self.sync_active_media_to_gpu();
        if self.initial_ui_needs_fallback_fonts() {
            self.apply_pending_fallback_fonts();
        }
        // Remove the GDI startup paint subclass immediately before presenting frame 1 so
        // any redraws requested during render_frame() flow straight to winit.
        self.startup.paint_overlay = None;
        self.startup.last_overlay_frame = None;
        let _ = self.render_frame();
    }
}

impl Drop for QuicklimeApp {
    fn drop(&mut self) {
        self.startup.paint_overlay = None;
        self.startup.last_overlay_frame = None;
        self.single_instance_server = None;
        self.touchpad_pinch_hook = None;
        self.cancel_and_clear_svg_zoom();
        self.begin_shutdown_all_videos();
        self.cancel_anim_pre_encode();
        if let Some(cancel) = &self.qr.active_cancel {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.source.folder_watcher = None;
        self.sync_settings_from_runtime();
        self.flush_settings_if_dirty();
        if let Some(dir) = self.os_ops.drag_temp_dir.take() {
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
            .with_window_icon(gpu::load_app_window_icon())
            .with_min_inner_size(LogicalSize::new(MIN_WINDOW_SIZE.0, MIN_WINDOW_SIZE.1));

        if let Some(saved_rect) = self.settings.current.window_rect {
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
        let hwnd = gpu::window_hwnd(&window);
        let paint_overlay = hwnd.and_then(|raw_hwnd| {
            platform::apply_dark_window_chrome(raw_hwnd);
            let layout = self.startup_chrome_layout_for_scale(window.scale_factor() as f32);
            platform::install_startup_paint_overlay(raw_hwnd, layout)
        });

        self.touchpad_pinch_hook = hwnd.and_then(|raw_hwnd| {
            let pinch_proxy = self.proxy.clone();
            platform::install_touchpad_pinch_hook(
                raw_hwnd,
                Arc::clone(&self.camera.ctrl_key_pressed),
                move |delta_lines, cursor_pos| {
                    let _ = pinch_proxy.send_event(AppEvent::TouchpadPinch {
                        delta_lines,
                        cursor_pos,
                    });
                },
            )
        });

        self.window = Some(Arc::clone(&window));
        self.egui_state = Some(egui_winit::State::new(
            self.egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &*window,
            Some(window.scale_factor() as f32),
            window.theme(),
            None,
        ));
        self.startup.paint_overlay = paint_overlay;

        self.refresh_monitor_color_profile(false);
        self.handle_source_opened();
        self.apply_startup_fast_decode_if_ready();
        self.sync_startup_overlay_preview();
        self.update_window_title();

        if let Some(msg) = &self.settings.load_error {
            self.ui_state.show_toast(
                format!("Settings not loaded (keeping file untouched): {msg}"),
                Duration::from_secs(5),
            );
        }

        // Cloak only across show/maximize and the synchronous GDI darkroom paint so the window
        // appears immediately with zero white flash or maximize jump while GPU boots in parallel.
        if let Some(raw_hwnd) = hwnd {
            let brief_cloak = platform::set_window_cloaked(raw_hwnd, true);
            window.set_visible(true);
            if self.settings.current.window_maximized {
                window.set_maximized(true);
            }
            self.startup.window_revealed = true;
            if let Some(overlay) = &self.startup.paint_overlay {
                overlay.force_paint_now();
            }
            if brief_cloak {
                platform::set_window_cloaked(raw_hwnd, false);
            }
        } else {
            window.set_visible(true);
            if self.settings.current.window_maximized {
                window.set_maximized(true);
            }
            self.startup.window_revealed = true;
        }

        self.try_complete_gpu_bootstrap(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::GpuReady => self.try_complete_gpu_bootstrap(event_loop),
            AppEvent::DecodeReady => self.handle_decode_ready(),
            AppEvent::AnimFrameReady => self.handle_anim_frame_ready(),
            AppEvent::SvgRasterReady => self.handle_svg_raster_ready(),
            AppEvent::VideoUpdated(session_id) => self.handle_video_updated(session_id),
            AppEvent::FontsLoaded => {
                if self.startup.first_gpu_frame_presented && self.apply_pending_fallback_fonts() {
                    self.request_redraw();
                }
            }
            AppEvent::StartupFastDecodeReady => self.apply_startup_fast_decode_if_ready(),
            AppEvent::SourceOpened => self.handle_source_opened(),
            AppEvent::OpenFileDialog => self.open_file_dialog(),
            AppEvent::StartDragOut => self.run_drag_out(),
            AppEvent::OpenPrinterProperties => self.open_printer_properties(),
            AppEvent::ClipboardEncoded(result) => self.handle_clipboard_encoded(*result),
            AppEvent::AnimEncoded => self.handle_anim_encoded(),
            AppEvent::SaveEstimateReady => self.handle_save_estimate_ready(),
            AppEvent::WallpaperFinished(outcome) => self.handle_wallpaper_finished(outcome),
            AppEvent::PrintFinished(outcome) => self.handle_print_finished(outcome),
            AppEvent::FileOpFinished(outcome) => self.handle_file_op_finished(*outcome),
            AppEvent::QrScanFinished(result) => self.handle_qr_scan_finished(result),
            AppEvent::FolderWatchDirty(source_id) => self.schedule_folder_rescan(source_id),
            AppEvent::FolderRescanned { source_id, result } => {
                self.handle_folder_rescanned(source_id, result);
            }
            AppEvent::TouchpadPinch {
                delta_lines,
                cursor_pos,
            } => {
                self.camera.last_cursor_pos = Some(cursor_pos);
                let overlay_blocked = self.overlay_blocks_viewport_gesture();
                if should_route_wheel_to_viewport(
                    Some(cursor_pos),
                    self.camera.last_viewport_rect,
                    overlay_blocked,
                ) && !self.is_box_tool_dragging()
                {
                    let action = self.camera.gestures.on_touchpad_pinch_lines(
                        delta_lines,
                        Some(cursor_pos),
                        ZOOM_STEP_FACTOR,
                    );
                    self.apply_gesture_action(action);
                }
            }
            AppEvent::ExternalOpenRequest(path) => {
                if let Some(window) = &self.window {
                    window.set_minimized(false);
                    window.focus_window();
                }
                if let Some(hwnd) = self.owner_hwnd() {
                    platform::bring_window_to_foreground(hwnd);
                }
                if let Some(path) = path {
                    self.open_path(path);
                }
                self.request_redraw();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        if let WindowEvent::ModifiersChanged(mods) = &event {
            self.camera.modifiers = mods.state();
            self.camera
                .ctrl_key_pressed
                .store(mods.state().control_key(), Ordering::Relaxed);
            self.camera.wheel_nav_accum = 0.0;
            self.camera.gestures.reset_horizontal_scroll();
        }
        if let WindowEvent::Focused(false) = &event {
            self.camera.ctrl_key_pressed.store(false, Ordering::Relaxed);
            self.camera.wheel_nav_accum = 0.0;
            self.camera.gestures.reset_all();
        }
        if let WindowEvent::CursorMoved { position, .. } = &event {
            self.camera.last_cursor_pos = Some([position.x as f32, position.y as f32]);
        }

        // Route viewport wheel and trackpad/touch gestures before egui sees them because CentralPanel claims pointer input.
        let overlay_blocks_gesture = self.overlay_blocks_viewport_gesture();
        let allow_nav = self.ui_state.crop.is_none()
            && self.ui_state.censor.is_none()
            && self.ui_state.color_adjust.is_none()
            && self.ui_state.save_panel.is_none();

        if let WindowEvent::PinchGesture { delta, .. } = &event
            && should_route_wheel_to_viewport(
                self.camera.last_cursor_pos,
                self.camera.last_viewport_rect,
                overlay_blocks_gesture,
            )
            && !self.is_box_tool_dragging()
        {
            let action = self
                .camera
                .gestures
                .on_pinch_gesture(*delta, self.camera.last_cursor_pos);
            self.apply_gesture_action(action);
            return;
        }

        if let WindowEvent::PanGesture { delta, phase, .. } = &event
            && should_route_wheel_to_viewport(
                self.camera.last_cursor_pos,
                self.camera.last_viewport_rect,
                overlay_blocks_gesture,
            )
            && !self.is_box_tool_dragging()
        {
            let is_zoomed_in = self.is_active_image_zoomed_in();
            let scale = self.window_scale_factor();
            let action = self.camera.gestures.on_pan_gesture(
                [delta.x, delta.y],
                *phase,
                scale,
                is_zoomed_in,
                allow_nav,
                Instant::now(),
            );
            self.apply_gesture_action(action);
            return;
        }

        if let WindowEvent::Touch(touch) = &event {
            let pos = [touch.location.x as f32, touch.location.y as f32];
            let scale = self.window_scale_factor();
            let ctx = TouchContext {
                viewport_rect: self.camera.last_viewport_rect,
                scale_factor: scale,
                has_active_image: self.active_image_dimensions().is_some(),
                is_zoomed_in: self.is_active_image_zoomed_in(),
                allow_navigation: allow_nav,
                box_tool_active: self.ui_state.crop.is_some() || self.ui_state.censor.is_some(),
                box_tool_dragging: self.is_box_tool_dragging(),
                overlay_blocked: overlay_blocks_gesture,
            };
            let outcome =
                self.camera
                    .gestures
                    .on_touch(touch.id, touch.phase, pos, ctx, Instant::now());
            if outcome.cancel_egui_pointer {
                self.cancel_egui_primary_pointer();
            }
            self.apply_gesture_action(outcome.action);
            if outcome.consumed_for_egui {
                return;
            }
        }

        if let WindowEvent::MouseWheel { delta, phase, .. } = &event
            && should_route_wheel_to_viewport(
                self.camera.last_cursor_pos,
                self.camera.last_viewport_rect,
                overlay_blocks_gesture,
            )
        {
            let scale = self.window_scale_factor();
            if self.camera.modifiers.control_key() {
                let scroll = match delta {
                    MouseScrollDelta::LineDelta(_, y) => *y,
                    MouseScrollDelta::PixelDelta(pos) => pos.y as f32 / (40.0 * scale.max(0.1)),
                };
                if scroll.is_finite() && scroll.abs() > f32::EPSILON {
                    if !self.is_box_tool_dragging() {
                        let factor = ZOOM_STEP_FACTOR.powf(scroll.clamp(-8.0, 8.0));
                        self.zoom_by(factor, self.camera.last_cursor_pos);
                    }
                    return;
                }
            } else {
                match classify_mouse_wheel(*delta, scale) {
                    ScrollAxis::Horizontal { dx_lines, pan_px } => {
                        if !self.is_box_tool_dragging() {
                            let is_zoomed_in = self.is_active_image_zoomed_in();
                            let action = self.camera.gestures.on_horizontal_scroll(
                                dx_lines,
                                pan_px,
                                *phase,
                                is_zoomed_in,
                                allow_nav,
                                Instant::now(),
                            );
                            self.apply_gesture_action(action);
                        }
                        return;
                    }
                    ScrollAxis::Vertical { dy_lines } => {
                        if allow_nav {
                            let steps =
                                accumulate_wheel_steps(&mut self.camera.wheel_nav_accum, dy_lines);
                            if steps != 0 {
                                self.step_entry(-steps);
                            }
                        }
                        return;
                    }
                    ScrollAxis::None => {}
                }
            }
        }

        // Intercept raw keystrokes while the Preferences shortcut recorder is active so egui
        // does not steal Tab, Space, Enter, Escape, or arrow keys.
        if let WindowEvent::KeyboardInput { event, .. } = &event
            && self.ui_state.is_capturing_shortcut()
        {
            self.handle_shortcut_capture_key(event);
            self.request_redraw();
            return;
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
                self.refresh_monitor_color_profile(false);
                self.sync_settings_from_runtime();
            }
            WindowEvent::Resized(new_size) => {
                if let Some(gpu) = &mut self.gpu {
                    gpu.resize(new_size.width, new_size.height);
                } else if self.startup.paint_overlay.is_some() {
                    let layout = self.startup_chrome_layout();
                    if let Some(overlay) = &self.startup.paint_overlay {
                        overlay.set_layout(layout);
                    }
                }
                self.refresh_monitor_color_profile(false);
                self.sync_settings_from_runtime();
                needs_redraw = true;
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                if self.gpu.is_none() && self.startup.paint_overlay.is_some() {
                    let layout = self.startup_chrome_layout();
                    if let Some(overlay) = &self.startup.paint_overlay {
                        overlay.set_layout(layout);
                    }
                }
                self.refresh_monitor_color_profile(false);
                needs_redraw = true;
            }
            WindowEvent::DroppedFile(path) => {
                if should_ignore_self_drop(
                    &path,
                    self.os_ops.last_drag_out.as_ref(),
                    self.os_ops.drag_temp_dir.as_deref(),
                    Instant::now(),
                ) {
                    self.os_ops.last_drag_out = None;
                    self.ui_state.toast = None;
                    self.request_redraw();
                    return;
                }
                self.open_dropped_path(path);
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
                let _ = self.render_frame();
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
        if let Some(dirty_at) = self.settings.dirty_at
            && now >= dirty_at
        {
            self.flush_settings_if_dirty();
        }
        if let Some(rescan_at) = self.source.folder_rescan_at
            && now >= rescan_at
        {
            self.start_folder_rescan_if_ready();
        }
        if let Some(encode_at) = self.edit.anim_encode_at
            && now >= encode_at
        {
            self.start_anim_pre_encode();
        }
        if let Some(svg_at) = self.svg_zoom.debounce_at
            && now >= svg_at
        {
            self.dispatch_pending_svg_reraster();
        }
        if let Some(est_at) = self.edit.save_preview.estimate_at
            && now >= est_at
        {
            self.start_save_estimate_now();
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
        if let Some(dirty_at) = self.settings.dirty_at {
            soonest_deadline = Some(match soonest_deadline {
                Some(d) => d.min(dirty_at),
                None => dirty_at,
            });
        }
        if let Some(rescan_at) = self.source.folder_rescan_at {
            soonest_deadline = Some(match soonest_deadline {
                Some(d) => d.min(rescan_at),
                None => rescan_at,
            });
        }
        if let Some(encode_at) = self.edit.anim_encode_at {
            soonest_deadline = Some(match soonest_deadline {
                Some(d) => d.min(encode_at),
                None => encode_at,
            });
        }
        if let Some(svg_at) = self.svg_zoom.debounce_at {
            soonest_deadline = Some(match soonest_deadline {
                Some(d) => d.min(svg_at),
                None => svg_at,
            });
        }
        if let Some(est_at) = self.edit.save_preview.estimate_at {
            soonest_deadline = Some(match soonest_deadline {
                Some(d) => d.min(est_at),
                None => est_at,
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

pub(super) fn resolve_folder_dir(path: &Path) -> Option<PathBuf> {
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

pub(super) fn absolutize_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

pub(super) fn archive_password_key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_ascii_lowercase())
    } else {
        path.to_path_buf()
    }
}

pub(super) fn paths_match(a: &Path, b: &Path) -> bool {
    archive_password_key(&absolutize_path(a)) == archive_password_key(&absolutize_path(b))
}
