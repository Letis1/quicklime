use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use winit::event_loop::EventLoopProxy;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use crate::render::FrameRenderer;

use super::AppEvent;

const PREFERRED_STARTUP_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8UnormSrgb;
const MAX_PIPELINE_CACHE_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) struct PrewarmedGpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    format: wgpu::TextureFormat,
    frame_renderer: FrameRenderer,
    pipeline_cache: Option<wgpu::PipelineCache>,
}

struct GpuBootstrapShared {
    result: Option<Result<PrewarmedGpu, String>>,
    proxy: Option<EventLoopProxy<AppEvent>>,
}

/// Asynchronous `t = 0 ms` GPU initialization handle started before window creation.
pub(crate) struct GpuBootstrap {
    shared: Arc<Mutex<GpuBootstrapShared>>,
}

impl GpuBootstrap {
    /// Spawns background GPU + shader pipeline initialization immediately.
    pub(crate) fn start() -> Self {
        let shared = Arc::new(Mutex::new(GpuBootstrapShared {
            result: None,
            proxy: None,
        }));
        let worker_shared = Arc::clone(&shared);
        let spawn_res = std::thread::Builder::new()
            .name("quicklime-gpu-init".to_owned())
            .spawn(move || run_gpu_bootstrap(worker_shared));
        if let Err(err) = spawn_res {
            let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
            guard.result = Some(Err(format!("failed to start GPU init thread: {err}")));
        }
        Self { shared }
    }

    /// Attaches the event-loop proxy, notifying immediately if GPU initialization already finished.
    pub(crate) fn attach_proxy(&self, proxy: EventLoopProxy<AppEvent>) {
        let already_ready = {
            let mut guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            guard.proxy = Some(proxy.clone());
            guard.result.is_some()
        };
        if already_ready {
            let _ = proxy.send_event(AppEvent::GpuReady);
        }
    }

    /// Takes the completed GPU bootstrap result if ready.
    pub(super) fn take_ready(&self) -> Option<Result<PrewarmedGpu, String>> {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .result
            .take()
    }
}

struct BootstrapCompletionGuard {
    shared: Option<Arc<Mutex<GpuBootstrapShared>>>,
}

impl BootstrapCompletionGuard {
    fn publish(mut self, outcome: Result<PrewarmedGpu, String>) {
        if let Some(shared) = self.shared.take() {
            let proxy = {
                let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                guard.result = Some(outcome);
                guard.proxy.clone()
            };
            if let Some(proxy) = proxy {
                let _ = proxy.send_event(AppEvent::GpuReady);
            }
        }
    }
}

impl Drop for BootstrapCompletionGuard {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.take() {
            let proxy = {
                let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                if guard.result.is_none() {
                    guard.result = Some(Err(
                        "graphics initialization panicked unexpectedly".to_owned()
                    ));
                }
                guard.proxy.clone()
            };
            if let Some(proxy) = proxy {
                let _ = proxy.send_event(AppEvent::GpuReady);
            }
        }
    }
}

fn run_gpu_bootstrap(shared: Arc<Mutex<GpuBootstrapShared>>) {
    let guard = BootstrapCompletionGuard {
        shared: Some(shared),
    };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(prewarm_gpu));
    match outcome {
        Ok(Ok((prewarmed, cache_to_save))) => {
            guard.publish(Ok(prewarmed));
            if let Some(save_task) = cache_to_save {
                persist_pipeline_cache(save_task);
            }
        }
        Ok(Err(err)) => guard.publish(Err(err)),
        Err(_) => guard.publish(Err(
            "graphics initialization panicked unexpectedly".to_owned()
        )),
    }
}

struct CacheSaveTask {
    path: PathBuf,
    previous_bytes: Option<Vec<u8>>,
    cache: wgpu::PipelineCache,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InitCandidate {
    Specific {
        backends: wgpu::Backends,
        fallback: bool,
    },
    Default {
        fallback: bool,
    },
}

fn init_candidates(
    preferred: &[wgpu::Backends],
    skip_backend: Option<wgpu::Backend>,
) -> Vec<InitCandidate> {
    let skip_bits = skip_backend.map(wgpu::Backends::from);
    let mut candidates = Vec::with_capacity(preferred.len() + 2);
    for &backends in preferred {
        if skip_bits.is_some_and(|skip| backends == skip) {
            continue;
        }
        candidates.push(InitCandidate::Specific {
            backends,
            fallback: false,
        });
    }
    candidates.push(InitCandidate::Default { fallback: false });
    candidates.push(InitCandidate::Default { fallback: true });
    candidates
}

fn try_candidates<T, F>(candidates: &[InitCandidate], mut attempt: F) -> Result<T, String>
where
    F: FnMut(InitCandidate) -> Result<T, String>,
{
    let mut last_err = None;
    for &candidate in candidates {
        match attempt(candidate) {
            Ok(value) => return Ok(value),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| "failed to initialize graphics device".to_owned()))
}

fn prewarm_gpu() -> Result<(PrewarmedGpu, Option<CacheSaveTask>), String> {
    let candidates = init_candidates(backend_preference_order(), None);
    let (instance, adapter, device, queue, pipeline_cache, cache_save) =
        try_candidates(&candidates, |candidate| {
            let (instance, fallback) = instance_for_candidate(candidate);
            let adapter = request_adapter(&instance, None, fallback)?;
            let (device, queue, pipeline_cache, cache_save) = create_device_and_cache(&adapter)?;
            Ok((instance, adapter, device, queue, pipeline_cache, cache_save))
        })?;

    let frame_renderer = FrameRenderer::new_with_cache(
        &device,
        &queue,
        PREFERRED_STARTUP_FORMAT,
        pipeline_cache.clone(),
    );

    Ok((
        PrewarmedGpu {
            instance,
            adapter,
            device,
            queue,
            format: PREFERRED_STARTUP_FORMAT,
            frame_renderer,
            pipeline_cache,
        },
        cache_save,
    ))
}

pub(super) struct GpuState {
    pub(super) surface: wgpu::Surface<'static>,
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
    pub(super) config: wgpu::SurfaceConfiguration,
    pub(super) frame_renderer: FrameRenderer,
}

impl GpuState {
    /// Attaches a pre-initialized GPU context to `window`, falling back to surface-scoped init
    /// only if the pre-selected adapter cannot present to this window.
    pub(super) fn attach_window(
        prewarmed: PrewarmedGpu,
        window: Arc<Window>,
    ) -> Result<Self, String> {
        let size = window.inner_size();
        let prewarmed_backend = prewarmed.adapter.get_info().backend;
        let Ok(surface) = prewarmed.instance.create_surface(Arc::clone(&window)) else {
            drop(prewarmed);
            return Self::new_for_window_skipping(window, Some(prewarmed_backend));
        };

        let caps = surface.get_capabilities(&prewarmed.adapter);
        if caps.formats.is_empty() || caps.alpha_modes.is_empty() {
            drop(surface);
            drop(prewarmed);
            return Self::new_for_window_skipping(window, None);
        }

        let format = if caps.formats.contains(&prewarmed.format) {
            prewarmed.format
        } else {
            caps.formats
                .iter()
                .copied()
                .find(wgpu::TextureFormat::is_srgb)
                .or_else(|| caps.formats.first().copied())
                .ok_or_else(|| "surface reported no supported texture formats".to_owned())?
        };
        let alpha_mode = caps.alpha_modes[0];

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
        surface.configure(&prewarmed.device, &config);

        let frame_renderer = if format == prewarmed.format {
            prewarmed.frame_renderer
        } else {
            FrameRenderer::new_with_cache(
                &prewarmed.device,
                &prewarmed.queue,
                format,
                prewarmed.pipeline_cache,
            )
        };

        Ok(Self {
            surface,
            device: prewarmed.device,
            queue: prewarmed.queue,
            config,
            frame_renderer,
        })
    }

    pub(super) fn new_for_window(window: Arc<Window>) -> Result<Self, String> {
        Self::new_for_window_skipping(window, None)
    }

    fn new_for_window_skipping(
        window: Arc<Window>,
        skip_backend: Option<wgpu::Backend>,
    ) -> Result<Self, String> {
        let size = window.inner_size();
        let candidates = init_candidates(backend_preference_order(), skip_backend);
        let (surface, device, queue, format, alpha_mode, pipeline_cache, cache_save) =
            try_candidates(&candidates, |candidate| {
                let (instance, fallback) = instance_for_candidate(candidate);
                let surface = instance
                    .create_surface(Arc::clone(&window))
                    .map_err(|err| format!("failed to create wgpu surface: {err}"))?;
                let adapter = request_adapter(&instance, Some(&surface), fallback)?;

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

                let (device, queue, pipeline_cache, cache_save) =
                    create_device_and_cache(&adapter)?;
                Ok((
                    surface,
                    device,
                    queue,
                    format,
                    alpha_mode,
                    pipeline_cache,
                    cache_save,
                ))
            })?;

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

        let frame_renderer = FrameRenderer::new_with_cache(&device, &queue, format, pipeline_cache);
        if let Some(save_task) = cache_save {
            let _ = std::thread::Builder::new()
                .name("quicklime-shader-cache".to_owned())
                .spawn(move || persist_pipeline_cache(save_task));
        }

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

fn create_device_and_cache(
    adapter: &wgpu::Adapter,
) -> Result<
    (
        wgpu::Device,
        wgpu::Queue,
        Option<wgpu::PipelineCache>,
        Option<CacheSaveTask>,
    ),
    String,
> {
    let adapter_limits = adapter.limits();
    let limits = wgpu::Limits {
        max_texture_dimension_2d: adapter_limits.max_texture_dimension_2d.min(16_384),
        ..wgpu::Limits::default()
    };

    let supports_pipeline_cache = adapter.features().contains(wgpu::Features::PIPELINE_CACHE);
    let required_features = if supports_pipeline_cache {
        wgpu::Features::PIPELINE_CACHE
    } else {
        wgpu::Features::empty()
    };

    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("quicklime_device"),
        required_features,
        required_limits: limits,
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        memory_hints: wgpu::MemoryHints::Performance,
        trace: wgpu::Trace::Off,
    }))
    .map_err(|err| format!("failed to create wgpu device: {err}"))?;

    device.on_uncaptured_error(Arc::new(|err| {
        eprintln!("wgpu uncaptured error: {err}");
    }));

    let (pipeline_cache, cache_save) = if supports_pipeline_cache {
        let info = adapter.get_info();
        if let Some(cache_path) = pipeline_cache_path(&info) {
            let existing = read_pipeline_cache(&cache_path);
            // SAFETY: `wgpu` validates Vulkan pipeline cache headers internally and falls back cleanly.
            let cache = unsafe {
                device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                    label: Some("quicklime_pipeline_cache"),
                    data: existing.as_deref(),
                    fallback: true,
                })
            };
            let save_task = CacheSaveTask {
                path: cache_path,
                previous_bytes: existing,
                cache: cache.clone(),
            };
            (Some(cache), Some(save_task))
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    Ok((device, queue, pipeline_cache, cache_save))
}

fn backend_preference_order() -> &'static [wgpu::Backends] {
    #[cfg(windows)]
    {
        if let Ok(raw) = std::env::var("QUICKLIME_GPU_BACKEND") {
            if raw.eq_ignore_ascii_case("dx12") {
                return &[wgpu::Backends::DX12, wgpu::Backends::VULKAN];
            }
            if raw.eq_ignore_ascii_case("vulkan") {
                return &[wgpu::Backends::VULKAN, wgpu::Backends::DX12];
            }
        }
        // Prefer Vulkan on Windows because wgpu-hal's DX12 adapter enumeration creates a full
        // ID3D12Device per adapter and runs uncached FXC optimization on every cold launch.
        &[wgpu::Backends::VULKAN, wgpu::Backends::DX12]
    }
    #[cfg(not(windows))]
    {
        &[]
    }
}

fn create_instance_for_backends(backends: wgpu::Backends) -> wgpu::Instance {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = backends;
    if backends.contains(wgpu::Backends::DX12) {
        // Skip probing missing dxcompiler.dll on Windows when falling back to DX12.
        desc.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::Fxc;
    }
    wgpu::Instance::new(desc)
}

fn instance_for_candidate(candidate: InitCandidate) -> (wgpu::Instance, bool) {
    match candidate {
        InitCandidate::Specific { backends, fallback } => {
            (create_instance_for_backends(backends), fallback)
        }
        InitCandidate::Default { fallback } => (wgpu::Instance::default(), fallback),
    }
}

fn request_adapter(
    instance: &wgpu::Instance,
    compatible_surface: Option<&wgpu::Surface<'_>>,
    force_fallback_adapter: bool,
) -> Result<wgpu::Adapter, String> {
    let power_preference = if force_fallback_adapter {
        wgpu::PowerPreference::LowPower
    } else {
        wgpu::PowerPreference::HighPerformance
    };
    pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference,
        compatible_surface,
        force_fallback_adapter,
        apply_limit_buckets: false,
    }))
    .map_err(|err| format!("failed to find a suitable GPU adapter: {err}"))
}

fn pipeline_cache_path(adapter_info: &wgpu::AdapterInfo) -> Option<PathBuf> {
    let key = wgpu::util::pipeline_cache_key(adapter_info)?;
    let root = cache_root_dir()?;
    Some(root.join("shader_cache").join(format!("{key}.bin")))
}

fn cache_root_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .map(|dir| PathBuf::from(dir).join("Quicklime"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_CACHE_HOME")
            .map(|dir| PathBuf::from(dir).join("quicklime"))
            .or_else(|| {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache").join("quicklime"))
            })
    }
}

fn read_pipeline_cache(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_PIPELINE_CACHE_BYTES {
        return None;
    }
    std::fs::read(path).ok()
}

fn persist_pipeline_cache(task: CacheSaveTask) {
    let Some(data) = task.cache.get_data() else {
        return;
    };
    let _ = write_pipeline_cache_if_changed(&task.path, task.previous_bytes.as_deref(), &data);
}

fn write_pipeline_cache_if_changed(
    path: &Path,
    previous_bytes: Option<&[u8]>,
    data: &[u8],
) -> bool {
    if data.is_empty() || data.len() as u64 > MAX_PIPELINE_CACHE_BYTES {
        return false;
    }
    if previous_bytes == Some(data) {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return false;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    if std::fs::write(&tmp, data).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    if crate::platform::replace_file_atomic(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_candidates_skips_failed_backend_and_retries_fallbacks() {
        let preferred = [wgpu::Backends::VULKAN, wgpu::Backends::DX12];
        let all = init_candidates(&preferred, None);
        assert_eq!(
            all,
            vec![
                InitCandidate::Specific {
                    backends: wgpu::Backends::VULKAN,
                    fallback: false,
                },
                InitCandidate::Specific {
                    backends: wgpu::Backends::DX12,
                    fallback: false,
                },
                InitCandidate::Default { fallback: false },
                InitCandidate::Default { fallback: true },
            ]
        );

        let skipped = init_candidates(&preferred, Some(wgpu::Backend::Vulkan));
        assert_eq!(
            skipped,
            vec![
                InitCandidate::Specific {
                    backends: wgpu::Backends::DX12,
                    fallback: false,
                },
                InitCandidate::Default { fallback: false },
                InitCandidate::Default { fallback: true },
            ]
        );

        let mut tried = Vec::new();
        let chosen = try_candidates(&all, |candidate| {
            tried.push(candidate);
            if matches!(
                candidate,
                InitCandidate::Specific {
                    backends,
                    fallback: false,
                } if backends == wgpu::Backends::DX12
            ) {
                Ok("dx12")
            } else {
                Err("device creation failed".to_owned())
            }
        });
        assert_eq!(chosen, Ok("dx12"));
        assert_eq!(tried.len(), 2);
    }

    #[test]
    fn write_pipeline_cache_checks_content_not_only_length() {
        let unique = format!(
            "quicklime_cache_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let dir = std::env::temp_dir().join(unique);
        let cache_path = dir.join("shader.bin");

        let initial = b"ABCD1234";
        assert!(write_pipeline_cache_if_changed(&cache_path, None, initial));
        assert_eq!(std::fs::read(&cache_path).unwrap(), initial);

        assert!(!write_pipeline_cache_if_changed(
            &cache_path,
            Some(initial),
            initial
        ));

        let replacement_same_len = b"WXYZ9876";
        assert_eq!(replacement_same_len.len(), initial.len());
        assert!(write_pipeline_cache_if_changed(
            &cache_path,
            Some(initial),
            replacement_same_len
        ));
        assert_eq!(std::fs::read(&cache_path).unwrap(), replacement_same_len);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
