use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Fullscreen, Window, WindowId};

use crate::render::{ViewportRect, ViewportRenderer, ViewportTransform};
use crate::ui::{self, UiAction, UiState};

const INITIAL_WINDOW_SIZE: (f64, f64) = (1280.0, 800.0);
const MIN_WINDOW_SIZE: (f64, f64) = (480.0, 320.0);
const CLEAR_COLOR: wgpu::Color = wgpu::Color {
    r: 0.086,
    g: 0.090,
    b: 0.102,
    a: 1.0,
};

struct GpuState {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    viewport: ViewportRenderer,
    egui_renderer: egui_wgpu::Renderer,
}

impl GpuState {
    fn new(window: Arc<Window>) -> Self {
        let size = window.inner_size();
        let instance = wgpu::Instance::default();
        let surface = instance
            .create_surface(window)
            .expect("failed to create wgpu surface");

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .expect("failed to find a suitable GPU adapter");

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("quicklime_device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .expect("failed to create wgpu device");

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .unwrap_or(caps.formats[0]);

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let viewport = ViewportRenderer::new(&device, &queue, format);
        let egui_renderer =
            egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::default());

        Self {
            surface,
            device,
            queue,
            config,
            viewport,
            egui_renderer,
        }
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

/// Top-level `winit` application controller owning the window, GPU state, and UI state.
pub struct QuicklimeApp {
    window: Option<Arc<Window>>,
    gpu: Option<GpuState>,
    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    ui_state: UiState,
    transform: ViewportTransform,
    modifiers: ModifiersState,
    next_repaint_at: Option<Instant>,
}

impl QuicklimeApp {
    /// Creates the application state, optionally pre-selecting an initial path from CLI arguments.
    pub fn new(initial_path: Option<PathBuf>) -> Self {
        let egui_ctx = egui::Context::default();
        ui::apply_theme(&egui_ctx);

        let mut ui_state = UiState::default();
        if let Some(path) = initial_path {
            ui_state.active_path = Some(path);
        }

        Self {
            window: None,
            gpu: None,
            egui_ctx,
            egui_state: None,
            ui_state,
            transform: ViewportTransform::default(),
            modifiers: ModifiersState::empty(),
            next_repaint_at: None,
        }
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
        let title = match self
            .ui_state
            .active_path
            .as_deref()
            .and_then(|p| p.file_name())
        {
            Some(name) => format!("{} — Quicklime", name.to_string_lossy()),
            None => "Quicklime".to_owned(),
        };
        window.set_title(&title);
    }

    fn set_active_path(&mut self, path: PathBuf) {
        let display_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        self.ui_state.active_path = Some(path);
        self.ui_state
            .show_toast(format!("Selected {display_name}"), Duration::from_secs(2));
        self.update_window_title();
        self.request_redraw();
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

    fn open_file_dialog(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Open Image or Archive")
            .pick_file();
        if let Some(path) = picked {
            self.set_active_path(path);
        }
    }

    fn handle_ui_actions(&mut self, actions: Vec<UiAction>) {
        for action in actions {
            match action {
                UiAction::OpenFileDialog => self.open_file_dialog(),
                UiAction::ToggleFullscreen => self.toggle_fullscreen(),
                UiAction::ToggleDrawer => {
                    self.ui_state.drawer_open = !self.ui_state.drawer_open;
                    self.request_redraw();
                }
                UiAction::SelectDrawerTab(tab) => {
                    self.ui_state.drawer_tab = tab;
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

        match code {
            KeyCode::KeyF | KeyCode::F11 if !self.modifiers.control_key() => {
                self.toggle_fullscreen();
                true
            }
            KeyCode::Escape if self.ui_state.fullscreen => {
                self.toggle_fullscreen();
                true
            }
            KeyCode::KeyI if !self.modifiers.control_key() && !self.ui_state.fullscreen => {
                self.ui_state.drawer_open = !self.ui_state.drawer_open;
                self.request_redraw();
                true
            }
            KeyCode::KeyO if self.modifiers.control_key() => {
                self.open_file_dialog();
                true
            }
            _ => false,
        }
    }

    fn render_frame(&mut self) {
        let (Some(window), Some(gpu), Some(egui_state)) =
            (&self.window, &mut self.gpu, &mut self.egui_state)
        else {
            return;
        };

        if gpu.config.width == 0 || gpu.config.height == 0 {
            return;
        }

        let now = Instant::now();
        let toast_remaining = self.ui_state.prune_toast(now);

        let raw_input = egui_state.take_egui_input(window);
        let mut frame_output = None;
        let full_output = self.egui_ctx.run_ui(raw_input, |ui| {
            frame_output = Some(ui::build_ui(ui, &self.ui_state));
        });

        let ui_output = frame_output.expect("egui UI closure always executes");
        egui_state.handle_platform_output(window, full_output.platform_output);

        let mut textures_delta = full_output.textures_delta;
        for (id, deltas) in std::mem::take(&mut textures_delta.set) {
            for image_delta in &deltas {
                gpu.egui_renderer
                    .update_texture(&gpu.device, &gpu.queue, id, image_delta);
            }
        }
        let textures_to_free = std::mem::take(&mut textures_delta.free);
        textures_delta.clear();

        let pixels_per_point = full_output.pixels_per_point;
        let viewport_rect = logical_rect_to_physical(
            ui_output.central_rect,
            pixels_per_point,
            gpu.config.width,
            gpu.config.height,
        );

        let surface_texture = match gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(texture)
            | wgpu::CurrentSurfaceTexture::Suboptimal(texture) => texture,
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                for id in &textures_to_free {
                    gpu.egui_renderer.free_texture(id);
                }
                gpu.surface.configure(&gpu.device, &gpu.config);
                return;
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                for id in &textures_to_free {
                    gpu.egui_renderer.free_texture(id);
                }
                return;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                for id in &textures_to_free {
                    gpu.egui_renderer.free_texture(id);
                }
                eprintln!("surface validation error");
                return;
            }
        };

        let target_view = surface_texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("quicklime_frame_encoder"),
            });

        // Clear the entire surface once before drawing the viewport and UI chrome.
        {
            let _clear_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clear_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(CLEAR_COLOR),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }

        gpu.viewport.render(
            &mut encoder,
            &gpu.queue,
            &target_view,
            viewport_rect,
            self.transform,
        );

        let screen_descriptor = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [gpu.config.width, gpu.config.height],
            pixels_per_point,
        };

        let paint_jobs = self
            .egui_ctx
            .tessellate(full_output.shapes, pixels_per_point);

        gpu.egui_renderer.update_buffers(
            &gpu.device,
            &gpu.queue,
            &mut encoder,
            &paint_jobs,
            &screen_descriptor,
        );

        {
            let render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("egui_render_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let mut render_pass = render_pass.forget_lifetime();
            gpu.egui_renderer
                .render(&mut render_pass, &paint_jobs, &screen_descriptor);
        }

        gpu.queue.submit(std::iter::once(encoder.finish()));
        gpu.queue.present(surface_texture);

        for id in &textures_to_free {
            gpu.egui_renderer.free_texture(id);
        }

        let egui_delay = full_output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|o| o.repaint_delay)
            .unwrap_or(Duration::MAX);

        let soonest_delay = match toast_remaining {
            Some(toast_delay) => egui_delay.min(toast_delay),
            None => egui_delay,
        };

        self.next_repaint_at = if soonest_delay.is_zero() {
            window.request_redraw();
            None
        } else if soonest_delay < Duration::from_secs(60 * 60) {
            now.checked_add(soonest_delay)
        } else {
            None
        };

        let mut actions = ui_output.actions;
        if ui_output.canvas_double_clicked {
            actions.push(UiAction::ToggleFullscreen);
        }
        self.handle_ui_actions(actions);
    }
}

impl ApplicationHandler for QuicklimeApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let attrs = Window::default_attributes()
            .with_title("Quicklime")
            .with_inner_size(LogicalSize::new(
                INITIAL_WINDOW_SIZE.0,
                INITIAL_WINDOW_SIZE.1,
            ))
            .with_min_inner_size(LogicalSize::new(MIN_WINDOW_SIZE.0, MIN_WINDOW_SIZE.1));

        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .expect("failed to create main window"),
        );

        let gpu = GpuState::new(Arc::clone(&window));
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
        self.update_window_title();
        self.request_redraw();
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        if let WindowEvent::ModifiersChanged(mods) = &event {
            self.modifiers = mods.state();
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
                event_loop.exit();
                return;
            }
            WindowEvent::Resized(new_size) => {
                if let Some(gpu) = &mut self.gpu {
                    gpu.resize(new_size.width, new_size.height);
                }
                needs_redraw = true;
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                needs_redraw = true;
            }
            WindowEvent::DroppedFile(path) => {
                self.set_active_path(path);
                return;
            }
            WindowEvent::KeyboardInput { event, .. } if !consumed_by_egui => {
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
        match self.next_repaint_at {
            Some(deadline) if Instant::now() >= deadline => {
                self.next_repaint_at = None;
                self.request_redraw();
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

/// Converts an `egui` logical rectangle into a clamped physical-pixel viewport rectangle.
fn logical_rect_to_physical(
    rect: egui::Rect,
    pixels_per_point: f32,
    surface_width: u32,
    surface_height: u32,
) -> ViewportRect {
    if surface_width == 0 || surface_height == 0 {
        return ViewportRect::default();
    }

    let x0 = (rect.min.x * pixels_per_point).round().max(0.0) as u32;
    let y0 = (rect.min.y * pixels_per_point).round().max(0.0) as u32;
    let x1 = (rect.max.x * pixels_per_point).round().max(0.0) as u32;
    let y1 = (rect.max.y * pixels_per_point).round().max(0.0) as u32;

    let x = x0.min(surface_width);
    let y = y0.min(surface_height);
    let width = x1.min(surface_width).saturating_sub(x);
    let height = y1.min(surface_height).saturating_sub(y);

    ViewportRect {
        x,
        y,
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::logical_rect_to_physical;

    #[test]
    fn logical_rect_clamps_to_surface_bounds() {
        let rect = egui::Rect::from_min_max(egui::pos2(-5.0, 34.0), egui::pos2(800.0, 600.0));
        let phys = logical_rect_to_physical(rect, 1.5, 1000, 800);
        assert_eq!(phys.x, 0);
        assert_eq!(phys.y, 51);
        assert_eq!(phys.width, 1000);
        assert_eq!(phys.height, 749);
    }

    #[test]
    fn empty_surface_yields_invalid_viewport_rect() {
        let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(500.0, 400.0));
        let phys = logical_rect_to_physical(rect, 1.0, 0, 400);
        assert!(!phys.is_valid());
    }
}
