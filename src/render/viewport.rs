use bytemuck::{Pod, Zeroable};

pub const MIN_ZOOM: f32 = 0.02;
pub const MAX_ZOOM: f32 = 64.0;

/// Physical-pixel rectangle inside the swapchain reserved for the image viewport.
#[derive(Debug, Clone, Copy, Default)]
pub struct ViewportRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl ViewportRect {
    /// Returns true when the rectangle has non-zero area and can be rendered into.
    pub fn is_valid(self) -> bool {
        self.width > 0 && self.height > 0
    }
}

/// Active zoom policy for the image viewport.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum ZoomMode {
    #[default]
    FitToWindow,
    ActualSize,
    Manual(f32),
}

/// Camera state describing how the active image is positioned inside the viewport.
#[derive(Debug, Clone, Copy)]
pub struct ViewportTransform {
    pub zoom: f32,
    pub pan_offset: [f32; 2],
}

impl Default for ViewportTransform {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan_offset: [0.0, 0.0],
        }
    }
}

/// Computes the effective zoom scale for `mode` given `image_size` and `viewport_size`.
pub fn compute_effective_zoom(
    mode: ZoomMode,
    image_size: [u32; 2],
    viewport_size: [u32; 2],
) -> f32 {
    match mode {
        ZoomMode::ActualSize => 1.0,
        ZoomMode::Manual(z) => z.clamp(MIN_ZOOM, MAX_ZOOM),
        ZoomMode::FitToWindow => {
            if image_size[0] == 0
                || image_size[1] == 0
                || viewport_size[0] == 0
                || viewport_size[1] == 0
            {
                return 1.0;
            }
            let sx = viewport_size[0] as f32 / image_size[0] as f32;
            let sy = viewport_size[1] as f32 / image_size[1] as f32;
            sx.min(sy).min(1.0).clamp(MIN_ZOOM, MAX_ZOOM)
        }
    }
}

/// Clamps `pan` so the scaled image stays centered on fitted axes and within bounds on overflowing axes.
pub fn clamp_pan(
    pan: [f32; 2],
    image_size: [u32; 2],
    viewport_size: [u32; 2],
    zoom: f32,
) -> [f32; 2] {
    let clamp_axis = |p: f32, img_dim: u32, vp_dim: u32| -> f32 {
        let scaled = img_dim as f32 * zoom;
        let vp = vp_dim as f32;
        if scaled <= vp || vp <= 0.0 {
            0.0
        } else {
            let max_pan = (scaled - vp) * 0.5;
            p.clamp(-max_pan, max_pan)
        }
    };

    [
        clamp_axis(pan[0], image_size[0], viewport_size[0]),
        clamp_axis(pan[1], image_size[1], viewport_size[1]),
    ]
}

/// Computes the new pan offset when zooming from `old_zoom` to `new_zoom` around `cursor_in_viewport`.
pub fn zoom_around_cursor(
    old_zoom: f32,
    new_zoom: f32,
    old_pan: [f32; 2],
    cursor_in_viewport: [f32; 2],
    viewport_size: [u32; 2],
) -> [f32; 2] {
    if old_zoom <= 0.0 || new_zoom <= 0.0 {
        return old_pan;
    }
    let ratio = new_zoom / old_zoom;
    let cx = cursor_in_viewport[0] - viewport_size[0] as f32 * 0.5;
    let cy = cursor_in_viewport[1] - viewport_size[1] as f32 * 0.5;
    [
        cx - (cx - old_pan[0]) * ratio,
        cy - (cy - old_pan[1]) * ratio,
    ]
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct ViewportUniforms {
    viewport_size: [f32; 2],
    image_size: [f32; 2],
    pan_offset: [f32; 2],
    zoom: f32,
    has_image: u32,
}

/// Renders the active image inside the unobstructed central viewport rectangle.
pub struct ViewportRenderer {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    uniform_buffer: wgpu::Buffer,
    linear_sampler: wgpu::Sampler,
    nearest_sampler: wgpu::Sampler,
    bind_group: wgpu::BindGroup,
    active_texture: Option<wgpu::Texture>,
    image_size: [u32; 2],
    has_image: bool,
}

impl ViewportRenderer {
    /// Creates the viewport render pipeline with an initial empty placeholder texture.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viewport_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("viewport.wgsl").into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("viewport_bind_group_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viewport_pipeline_layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("viewport_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewport_uniforms"),
            size: std::mem::size_of::<ViewportUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("viewport_linear_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let nearest_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("viewport_nearest_sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let placeholder_view = Self::create_placeholder_texture(device, queue);
        let bind_group = Self::create_bind_group(
            device,
            &bind_group_layout,
            &uniform_buffer,
            &placeholder_view,
            &linear_sampler,
            &nearest_sampler,
        );

        Self {
            pipeline,
            bind_group_layout,
            uniform_buffer,
            linear_sampler,
            nearest_sampler,
            bind_group,
            active_texture: None,
            image_size: [1, 1],
            has_image: false,
        }
    }

    /// Uploads a new RGBA8 image texture to the GPU for display in the viewport.
    pub fn set_image(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) {
        if width == 0 || height == 0 {
            self.clear_image();
            return;
        }

        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewport_image_texture"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        Self::write_rgba(queue, &texture, width, height, rgba);

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.bind_group = Self::create_bind_group(
            device,
            &self.bind_group_layout,
            &self.uniform_buffer,
            &view,
            &self.linear_sampler,
            &self.nearest_sampler,
        );
        self.active_texture = Some(texture);
        self.image_size = [width, height];
        self.has_image = true;
    }

    /// Reuses the existing GPU texture when dimensions match, or allocates a new one otherwise.
    pub fn update_image_pixels(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) {
        if self.has_image
            && self.image_size == [width, height]
            && let Some(texture) = &self.active_texture
        {
            Self::write_rgba(queue, texture, width, height, rgba);
        } else {
            self.set_image(device, queue, width, height, rgba);
        }
    }

    /// Marks the viewport as empty so only the backdrop is rendered.
    pub fn clear_image(&mut self) {
        self.has_image = false;
    }

    fn write_rgba(
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) {
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * width),
                rows_per_image: Some(height),
            },
            size,
        );
    }

    /// Draws the viewport strictly clipped to `rect` inside `target_view`.
    pub fn render(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        queue: &wgpu::Queue,
        target_view: &wgpu::TextureView,
        rect: ViewportRect,
        transform: ViewportTransform,
    ) {
        if !rect.is_valid() {
            return;
        }

        let uniforms = ViewportUniforms {
            viewport_size: [rect.width as f32, rect.height as f32],
            image_size: [self.image_size[0] as f32, self.image_size[1] as f32],
            pan_offset: transform.pan_offset,
            zoom: transform.zoom,
            has_image: u32::from(self.has_image),
        };
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("viewport_render_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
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

        pass.set_viewport(
            rect.x as f32,
            rect.y as f32,
            rect.width as f32,
            rect.height as f32,
            0.0,
            1.0,
        );
        pass.set_scissor_rect(rect.x, rect.y, rect.width, rect.height);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    fn create_placeholder_texture(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
        let size = wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewport_placeholder_texture"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[0, 0, 0, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            size,
        );
        texture.create_view(&wgpu::TextureViewDescriptor::default())
    }

    fn create_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        uniform_buffer: &wgpu::Buffer,
        texture_view: &wgpu::TextureView,
        linear_sampler: &wgpu::Sampler,
        nearest_sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("viewport_bind_group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(texture_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(linear_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(nearest_sampler),
                },
            ],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{ZoomMode, compute_effective_zoom, zoom_around_cursor};

    #[test]
    fn fit_to_window_shrinks_large_and_preserves_small_images() {
        let shrunk = compute_effective_zoom(ZoomMode::FitToWindow, [4000, 2000], [1000, 800]);
        assert!((shrunk - 0.25).abs() < 1e-6);

        let small = compute_effective_zoom(ZoomMode::FitToWindow, [256, 256], [1000, 800]);
        assert!((small - 1.0).abs() < 1e-6);
    }

    #[test]
    fn zoom_around_cursor_keeps_anchor_pixel_fixed() {
        let viewport = [1000, 800];
        let cursor = [700.0, 250.0];
        let old_zoom = 1.0;
        let new_zoom = 2.0;
        let old_pan = [20.0, -10.0];

        let new_pan = zoom_around_cursor(old_zoom, new_zoom, old_pan, cursor, viewport);
        let old_img_pt = [
            (cursor[0] - 500.0 - old_pan[0]) / old_zoom,
            (cursor[1] - 400.0 - old_pan[1]) / old_zoom,
        ];
        let new_img_pt = [
            (cursor[0] - 500.0 - new_pan[0]) / new_zoom,
            (cursor[1] - 400.0 - new_pan[1]) / new_zoom,
        ];
        assert!((old_img_pt[0] - new_img_pt[0]).abs() < 1e-4);
        assert!((old_img_pt[1] - new_img_pt[1]).abs() < 1e-4);
    }
}
