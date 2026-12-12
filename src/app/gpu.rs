use std::sync::Arc;

use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use crate::render::FrameRenderer;

pub(super) struct GpuState {
    pub(super) surface: wgpu::Surface<'static>,
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
    pub(super) config: wgpu::SurfaceConfiguration,
    pub(super) frame_renderer: FrameRenderer,
}

impl GpuState {
    pub(super) fn new(window: Arc<Window>) -> Result<Self, String> {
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

    pub(super) fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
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

pub(super) fn window_hwnd(window: &Window) -> Option<isize> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

pub(super) fn load_app_window_icon() -> Option<winit::window::Icon> {
    let bytes = include_bytes!("../../assets/icons/app_icon_64.png");
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    winit::window::Icon::from_rgba(img.into_raw(), w, h).ok()
}
