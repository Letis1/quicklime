use std::borrow::Cow;

use bytemuck::{Pod, Zeroable};

use crate::ops::ColorAdjustments;

pub const MIN_ZOOM: f32 = 0.02;
pub const MAX_ZOOM: f32 = 64.0;
/// Logical inset margin around the image in Crop Mode so corner/edge handles stay clear of bars.
pub const CROP_VIEWPORT_PADDING_LOGICAL: f32 = 16.0;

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
    /// Shrinks images larger than the viewport, keeping smaller ones at 1:1.
    #[default]
    ShrinkToFit,
    /// Scales images both down and up to fit the viewport.
    FitToWindow,
    ActualSize,
    Manual(f32),
}

/// Camera and live GPU display state for the active image viewport.
#[derive(Debug, Clone, Copy)]
pub struct ViewportTransform {
    pub zoom: f32,
    pub pan_offset: [f32; 2],
    pub smooth: bool,
    pub monochrome: bool,
    pub color_adjust: ColorAdjustments,
}

impl Default for ViewportTransform {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan_offset: [0.0, 0.0],
            smooth: true,
            monochrome: false,
            color_adjust: ColorAdjustments::IDENTITY,
        }
    }
}

/// Computes the effective zoom scale for `mode` given `image_size` and `viewport_size`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn compute_effective_zoom(
    mode: ZoomMode,
    image_size: [u32; 2],
    viewport_size: [u32; 2],
) -> f32 {
    compute_effective_zoom_padded(mode, image_size, viewport_size, 0.0)
}

/// Computes the effective zoom scale while reserving `padding_phys` around fitted images.
pub fn compute_effective_zoom_padded(
    mode: ZoomMode,
    image_size: [u32; 2],
    viewport_size: [u32; 2],
    padding_phys: f32,
) -> f32 {
    match mode {
        ZoomMode::ActualSize => 1.0,
        ZoomMode::Manual(z) => z.clamp(MIN_ZOOM, MAX_ZOOM),
        ZoomMode::ShrinkToFit | ZoomMode::FitToWindow => {
            if image_size[0] == 0
                || image_size[1] == 0
                || viewport_size[0] == 0
                || viewport_size[1] == 0
            {
                return 1.0;
            }
            let pad = padding_phys.max(0.0) * 2.0;
            let avail_w = (viewport_size[0] as f32 - pad).max(1.0);
            let avail_h = (viewport_size[1] as f32 - pad).max(1.0);
            let sx = avail_w / image_size[0] as f32;
            let sy = avail_h / image_size[1] as f32;
            let ratio = sx.min(sy);
            // Allow ultra-wide/tall images to shrink past MIN_ZOOM so fitting never crops.
            if matches!(mode, ZoomMode::ShrinkToFit) {
                ratio.clamp(f32::MIN_POSITIVE, 1.0)
            } else {
                ratio.clamp(f32::MIN_POSITIVE, MAX_ZOOM)
            }
        }
    }
}

/// Clamps `pan` while allowing `padding_phys` overscroll beyond overflowing edges for edge handles.
pub fn clamp_pan_padded(
    pan: [f32; 2],
    image_size: [u32; 2],
    viewport_size: [u32; 2],
    zoom: f32,
    padding_phys: f32,
) -> [f32; 2] {
    let pad = padding_phys.max(0.0) * 2.0;
    let clamp_axis = |p: f32, img_dim: u32, vp_dim: u32| -> f32 {
        let scaled = img_dim as f32 * zoom + pad;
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

/// Logical-coordinate mapping between image pixels and the rendered viewport quad.
#[derive(Debug, Clone, Copy)]
pub struct ImageScreenMapping {
    pub image_min: [f32; 2],
    pub zoom_logical: f32,
    #[allow(dead_code)]
    pub image_size: [u32; 2],
}

impl ImageScreenMapping {
    /// Converts image-pixel coordinates `(ix, iy)` into logical screen coordinates.
    pub fn image_to_screen(self, ix: f32, iy: f32) -> [f32; 2] {
        [
            self.image_min[0] + ix * self.zoom_logical,
            self.image_min[1] + iy * self.zoom_logical,
        ]
    }

    /// Converts logical screen coordinates `(sx, sy)` into image-pixel coordinates.
    pub fn screen_to_image(self, sx: f32, sy: f32) -> [f32; 2] {
        if self.zoom_logical <= 0.0 {
            return [0.0, 0.0];
        }
        [
            (sx - self.image_min[0]) / self.zoom_logical,
            (sy - self.image_min[1]) / self.zoom_logical,
        ]
    }
}

/// Computes the exact logical screen mapping matching `viewport.wgsl` projection and snapping.
pub fn compute_image_screen_mapping(
    viewport_rect: ViewportRect,
    pixels_per_point: f32,
    image_size: [u32; 2],
    zoom_mode: ZoomMode,
    pan_offset: [f32; 2],
    smooth: bool,
    padding_phys: f32,
) -> Option<ImageScreenMapping> {
    if !viewport_rect.is_valid()
        || image_size[0] == 0
        || image_size[1] == 0
        || !pixels_per_point.is_finite()
        || pixels_per_point <= 0.0
    {
        return None;
    }

    let vp_size = [viewport_rect.width, viewport_rect.height];
    let zoom = compute_effective_zoom_padded(zoom_mode, image_size, vp_size, padding_phys);
    let clamped_pan = clamp_pan_padded(pan_offset, image_size, vp_size, zoom, padding_phys);

    let center_x = vp_size[0] as f32 * 0.5 + clamped_pan[0];
    let center_y = vp_size[1] as f32 * 0.5 + clamped_pan[1];
    let scaled_w = image_size[0] as f32 * zoom;
    let scaled_h = image_size[1] as f32 * zoom;
    let raw_left = center_x - scaled_w * 0.5;
    let raw_top = center_y - scaled_h * 0.5;

    let is_one_to_one = (zoom - 1.0).abs() < 0.0001;
    let (local_left, local_top) = if is_one_to_one || !smooth {
        ((raw_left + 0.5).floor(), (raw_top + 0.5).floor())
    } else {
        (raw_left, raw_top)
    };

    let phys_min_x = viewport_rect.x as f32 + local_left;
    let phys_min_y = viewport_rect.y as f32 + local_top;
    let inv_ppp = 1.0 / pixels_per_point;

    Some(ImageScreenMapping {
        image_min: [phys_min_x * inv_ppp, phys_min_y * inv_ppp],
        zoom_logical: zoom * inv_ppp,
        image_size,
    })
}

/// Fits `(width, height)` within `max_dim` while preserving aspect ratio.
pub fn fit_texture_dimensions(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    if max_dim == 0 {
        return (1, 1);
    }
    if width <= max_dim && height <= max_dim {
        return (width.max(1), height.max(1));
    }
    let scale = (f64::from(max_dim) / f64::from(width.max(1)))
        .min(f64::from(max_dim) / f64::from(height.max(1)));
    let out_w = (f64::from(width) * scale)
        .floor()
        .clamp(1.0, f64::from(max_dim)) as u32;
    let out_h = (f64::from(height) * scale)
        .floor()
        .clamp(1.0, f64::from(max_dim)) as u32;
    (out_w, out_h)
}

fn prepare_texture_pixels<'a>(
    width: u32,
    height: u32,
    rgba: &'a [u8],
    max_dim: u32,
) -> Result<(u32, u32, Cow<'a, [u8]>), String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "image dimensions overflow RGBA byte count".to_owned())?;
    if rgba.len() != expected {
        return Err(format!(
            "RGBA buffer length mismatch: expected {expected} bytes for {width}x{height}, got {}",
            rgba.len()
        ));
    }

    let (tex_w, tex_h) = fit_texture_dimensions(width, height, max_dim);
    if (tex_w, tex_h) == (width, height) {
        return Ok((tex_w, tex_h, Cow::Borrowed(rgba)));
    }

    Ok((
        tex_w,
        tex_h,
        Cow::Owned(downscale_rgba_premultiplied(
            width, height, rgba, tex_w, tex_h,
        )),
    ))
}

fn downscale_rgba_premultiplied(
    width: u32,
    height: u32,
    rgba: &[u8],
    target_w: u32,
    target_h: u32,
) -> Vec<u8> {
    let src_w = width as usize;
    let src_h = height as usize;
    let dst_w = target_w as usize;
    let dst_h = target_h as usize;
    let mut out = vec![0u8; dst_w * dst_h * 4];

    for dy in 0..dst_h {
        let y0 = (dy * src_h) / dst_h;
        let y1 = (((dy + 1) * src_h) / dst_h).max(y0 + 1).min(src_h);
        for dx in 0..dst_w {
            let x0 = (dx * src_w) / dst_w;
            let x1 = (((dx + 1) * src_w) / dst_w).max(x0 + 1).min(src_w);

            let mut sum_r = 0u64;
            let mut sum_g = 0u64;
            let mut sum_b = 0u64;
            let mut sum_a = 0u64;
            let mut count = 0u64;

            for sy in y0..y1 {
                let row_base = sy * src_w;
                for sx in x0..x1 {
                    let idx = (row_base + sx) * 4;
                    let a = u64::from(rgba[idx + 3]);
                    sum_r += u64::from(rgba[idx]) * a;
                    sum_g += u64::from(rgba[idx + 1]) * a;
                    sum_b += u64::from(rgba[idx + 2]) * a;
                    sum_a += a;
                    count += 1;
                }
            }

            let dst_idx = (dy * dst_w + dx) * 4;
            if sum_a == 0 || count == 0 {
                continue;
            }
            let out_a = ((sum_a + count / 2) / count).min(255) as u8;
            let half_a = sum_a / 2;
            out[dst_idx] = ((sum_r + half_a) / sum_a).min(255) as u8;
            out[dst_idx + 1] = ((sum_g + half_a) / sum_a).min(255) as u8;
            out[dst_idx + 2] = ((sum_b + half_a) / sum_a).min(255) as u8;
            out[dst_idx + 3] = out_a;
        }
    }

    out
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct ViewportUniforms {
    viewport_size: [f32; 2],
    image_size: [f32; 2],
    pan_offset: [f32; 2],
    zoom: f32,
    /// Bit 0 = has_image, Bit 1 = smooth scaling, Bit 2 = monochrome Rec.709 luma, Bit 3 = tiled detail, Bit 4 = overlay patch, Bit 5 = color adjustments.
    flags: u32,
    tile_origin: [f32; 2],
    tile_size: [f32; 2],
    tile_apron: [f32; 2],
    _pad: [f32; 2],
    color_tone: [f32; 4],
    color_balance: [f32; 4],
}

struct GpuTile {
    origin: [u32; 2],
    size: [u32; 2],
    apron: [u32; 2],
    _texture: wgpu::Texture,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

struct OverlayPatch {
    origin: [u32; 2],
    size: [u32; 2],
    tex_size: [u32; 2],
    mip_count: u32,
    texture: wgpu::Texture,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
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
    texture_size: [u32; 2],
    image_size: [u32; 2],
    has_image: bool,
    tiles: Vec<GpuTile>,
    overlay_patch: Option<OverlayPatch>,
    overview_scale: f32,
    #[cfg(test)]
    max_texture_dim_override: Option<u32>,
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
            texture_size: [1, 1],
            image_size: [1, 1],
            has_image: false,
            tiles: Vec::new(),
            overlay_patch: None,
            overview_scale: 1.0,
            #[cfg(test)]
            max_texture_dim_override: None,
        }
    }

    #[cfg(test)]
    pub fn set_max_texture_dim_override(&mut self, limit: Option<u32>) {
        self.max_texture_dim_override = limit;
    }

    #[cfg(test)]
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    fn effective_max_dim(&self, device: &wgpu::Device) -> u32 {
        let hw = device.limits().max_texture_dimension_2d;
        #[cfg(test)]
        {
            self.max_texture_dim_override.map_or(hw, |lim| lim.min(hw))
        }
        #[cfg(not(test))]
        {
            hw
        }
    }

    /// Uploads a new RGBA8 image to the GPU, using full-resolution apron-padded GPU tiles when
    /// dimensions exceed the hardware texture limit so zooming in keeps full native detail.
    pub fn set_image(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<Option<(u32, u32)>, String> {
        self.overlay_patch = None;
        if width == 0 || height == 0 {
            self.clear_image();
            return Ok(None);
        }

        let max_dim = self.effective_max_dim(device);
        if width <= max_dim && height <= max_dim {
            let (tex_w, tex_h, pixels) = prepare_texture_pixels(width, height, rgba, max_dim)?;
            let mip_level_count = tex_w.max(tex_h).ilog2() + 1;
            let texture = Self::create_rgba_texture(
                device,
                queue,
                "viewport_image_texture",
                tex_w,
                tex_h,
                mip_level_count,
                &pixels,
            );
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
            self.texture_size = [tex_w, tex_h];
            self.image_size = [width, height];
            self.has_image = true;
            self.tiles.clear();
            self.overview_scale = 1.0;
            return Ok(None);
        }

        // Oversized image: upload an overview proxy plus a grid of full-res apron-padded tiles.
        let overview_limit = max_dim.min(4096);
        let (ov_w, ov_h, ov_pixels) = prepare_texture_pixels(width, height, rgba, overview_limit)?;
        let ov_mips = ov_w.max(ov_h).ilog2() + 1;
        let ov_texture = Self::create_rgba_texture(
            device,
            queue,
            "viewport_overview_texture",
            ov_w,
            ov_h,
            ov_mips,
            &ov_pixels,
        );
        let ov_view = ov_texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.bind_group = Self::create_bind_group(
            device,
            &self.bind_group_layout,
            &self.uniform_buffer,
            &ov_view,
            &self.linear_sampler,
            &self.nearest_sampler,
        );
        self.active_texture = Some(ov_texture);
        self.texture_size = [ov_w, ov_h];
        self.overview_scale = (ov_w as f32 / width as f32).max(ov_h as f32 / height as f32);

        let apron = if max_dim >= 64 { 8 } else { 4 };
        let tile_step = ((max_dim.saturating_sub(apron * 2)) & !7).clamp(16, 2048);
        let max_tile_mips = if apron >= 8 { 4u32 } else { 3u32 };

        let mut new_tiles = Vec::new();
        let src_w = width as usize;
        let mut ty = 0u32;
        while ty < height {
            let tile_h = (height - ty).min(tile_step);
            let apron_t = ty.min(apron);
            let apron_b = (height - (ty + tile_h)).min(apron);
            let copy_y0 = (ty - apron_t) as usize;
            let copy_h = (apron_t + tile_h + apron_b) as usize;

            let mut tx = 0u32;
            while tx < width {
                let tile_w = (width - tx).min(tile_step);
                let apron_l = tx.min(apron);
                let apron_r = (width - (tx + tile_w)).min(apron);
                let copy_x0 = (tx - apron_l) as usize;
                let copy_w = (apron_l + tile_w + apron_r) as usize;

                let mut tile_rgba = Vec::with_capacity(copy_w * copy_h * 4);
                for row in copy_y0..(copy_y0 + copy_h) {
                    let row_start = (row * src_w + copy_x0) * 4;
                    tile_rgba.extend_from_slice(&rgba[row_start..row_start + copy_w * 4]);
                }

                let mips = ((copy_w as u32).min(copy_h as u32).ilog2() + 1).min(max_tile_mips);
                let tile_tex = Self::create_rgba_texture(
                    device,
                    queue,
                    "viewport_tile_texture",
                    copy_w as u32,
                    copy_h as u32,
                    mips,
                    &tile_rgba,
                );
                let tile_view = tile_tex.create_view(&wgpu::TextureViewDescriptor::default());
                let tile_uniform = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("viewport_tile_uniforms"),
                    size: std::mem::size_of::<ViewportUniforms>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let tile_bg = Self::create_bind_group(
                    device,
                    &self.bind_group_layout,
                    &tile_uniform,
                    &tile_view,
                    &self.linear_sampler,
                    &self.nearest_sampler,
                );
                new_tiles.push(GpuTile {
                    origin: [tx, ty],
                    size: [tile_w, tile_h],
                    apron: [apron_l, apron_t],
                    _texture: tile_tex,
                    uniform_buffer: tile_uniform,
                    bind_group: tile_bg,
                });

                tx += tile_step;
            }
            ty += tile_step;
        }

        self.tiles = new_tiles;
        self.image_size = [width, height];
        self.has_image = true;
        Ok(None)
    }

    fn create_rgba_texture(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &str,
        tex_w: u32,
        tex_h: u32,
        mip_level_count: u32,
        pixels: &[u8],
    ) -> wgpu::Texture {
        let size = wgpu::Extent3d {
            width: tex_w,
            height: tex_h,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        Self::write_rgba_mips(queue, &texture, tex_w, tex_h, mip_level_count, pixels);
        texture
    }

    /// Reuses the existing GPU texture when dimensions match, or allocates a new one otherwise.
    pub fn update_image_pixels(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<Option<(u32, u32)>, String> {
        let max_dim = self.effective_max_dim(device);
        if !self.tiles.is_empty() || width > max_dim || height > max_dim {
            return self.set_image(device, queue, width, height, rgba);
        }

        let (tex_w, tex_h, pixels) = prepare_texture_pixels(width, height, rgba, max_dim)?;
        if self.has_image
            && self.texture_size == [tex_w, tex_h]
            && let Some(texture) = &self.active_texture
        {
            let mip_count = tex_w.max(tex_h).ilog2() + 1;
            Self::write_rgba_mips(queue, texture, tex_w, tex_h, mip_count, &pixels);
            self.image_size = [width, height];
            return Ok(None);
        }

        self.set_image(device, queue, width, height, rgba)
    }

    /// Marks the viewport as empty so only the backdrop is rendered.
    pub fn clear_image(&mut self) {
        self.has_image = false;
        self.tiles.clear();
        self.overlay_patch = None;
    }

    /// Returns whether a live GPU overlay patch is currently active.
    pub fn has_overlay_patch(&self) -> bool {
        self.overlay_patch.is_some()
    }

    /// Removes any active GPU overlay patch without altering the base image.
    pub fn clear_overlay_patch(&mut self) {
        self.overlay_patch = None;
    }

    /// Uploads or updates an RGBA8 overlay patch at image-space `origin`..`origin + size`.
    #[allow(clippy::too_many_arguments)]
    pub fn set_overlay_patch(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        origin: [u32; 2],
        size: [u32; 2],
        tex_w: u32,
        tex_h: u32,
        rgba: &[u8],
    ) -> Result<(), String> {
        if size[0] == 0 || size[1] == 0 || tex_w == 0 || tex_h == 0 {
            return Err("overlay patch dimensions must be positive".to_owned());
        }
        let expected = (tex_w as usize)
            .checked_mul(tex_h as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "overlay patch byte count overflow".to_owned())?;
        if rgba.len() != expected {
            return Err("overlay patch RGBA buffer length mismatch".to_owned());
        }

        let mip_count = if tex_w == size[0] && tex_h == size[1] {
            tex_w.max(tex_h).ilog2() + 1
        } else {
            1
        };

        if let Some(patch) = &mut self.overlay_patch
            && patch.tex_size == [tex_w, tex_h]
            && patch.mip_count == mip_count
        {
            Self::write_rgba_mips(queue, &patch.texture, tex_w, tex_h, mip_count, rgba);
            patch.origin = origin;
            patch.size = size;
            return Ok(());
        }

        let texture = Self::create_rgba_texture(
            device,
            queue,
            "viewport_overlay_patch_texture",
            tex_w,
            tex_h,
            mip_count,
            rgba,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewport_overlay_patch_uniforms"),
            size: std::mem::size_of::<ViewportUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = Self::create_bind_group(
            device,
            &self.bind_group_layout,
            &uniform_buffer,
            &view,
            &self.linear_sampler,
            &self.nearest_sampler,
        );

        self.overlay_patch = Some(OverlayPatch {
            origin,
            size,
            tex_size: [tex_w, tex_h],
            mip_count,
            texture,
            uniform_buffer,
            bind_group,
        });
        Ok(())
    }

    fn write_rgba_mips(
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
        mip_count: u32,
        rgba: &[u8],
    ) {
        Self::write_mip_level(queue, texture, 0, width, height, rgba);
        if mip_count <= 1 {
            return;
        }
        let mut prev_w = width;
        let mut prev_h = height;
        let mut prev_buf = Cow::Borrowed(rgba);
        for level in 1..mip_count {
            let next_w = (prev_w / 2).max(1);
            let next_h = (prev_h / 2).max(1);
            let next_pixels =
                downscale_rgba_premultiplied(prev_w, prev_h, prev_buf.as_ref(), next_w, next_h);
            Self::write_mip_level(queue, texture, level, next_w, next_h, &next_pixels);
            prev_w = next_w;
            prev_h = next_h;
            prev_buf = Cow::Owned(next_pixels);
        }
    }

    fn write_mip_level(
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        mip_level: u32,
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
                mip_level,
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

        let color_adjust_active = !transform.color_adjust.is_identity();
        let (color_tone, color_balance) = transform.color_adjust.to_shader_uniforms();
        let base_flags = u32::from(self.has_image)
            | (u32::from(transform.smooth) << 1)
            | (u32::from(transform.monochrome) << 2)
            | (u32::from(color_adjust_active) << 5);

        let overview_uniforms = ViewportUniforms {
            viewport_size: [rect.width as f32, rect.height as f32],
            image_size: [self.image_size[0] as f32, self.image_size[1] as f32],
            pan_offset: transform.pan_offset,
            zoom: transform.zoom,
            flags: base_flags,
            tile_origin: [0.0, 0.0],
            tile_size: [self.image_size[0] as f32, self.image_size[1] as f32],
            tile_apron: [0.0, 0.0],
            _pad: [0.0, 0.0],
            color_tone,
            color_balance,
        };
        queue.write_buffer(
            &self.uniform_buffer,
            0,
            bytemuck::bytes_of(&overview_uniforms),
        );

        let use_tiles =
            self.has_image && !self.tiles.is_empty() && transform.zoom > self.overview_scale;

        let mut visible_tiles: Vec<(usize, [u32; 4])> = Vec::new();
        let mut overlay_scissor: Option<[u32; 4]> = None;
        if use_tiles || (self.has_image && self.overlay_patch.is_some()) {
            let vp_w = rect.width as f32;
            let vp_h = rect.height as f32;
            let scaled_w = self.image_size[0] as f32 * transform.zoom;
            let scaled_h = self.image_size[1] as f32 * transform.zoom;
            let is_one_to_one = (transform.zoom - 1.0).abs() < 0.0001;
            let raw_tl_x = vp_w * 0.5 + transform.pan_offset[0] - scaled_w * 0.5;
            let raw_tl_y = vp_h * 0.5 + transform.pan_offset[1] - scaled_h * 0.5;
            let (tl_x, tl_y) = if is_one_to_one || !transform.smooth {
                ((raw_tl_x + 0.5).floor(), (raw_tl_y + 0.5).floor())
            } else {
                (raw_tl_x, raw_tl_y)
            };

            if use_tiles {
                for (idx, tile) in self.tiles.iter().enumerate() {
                    let s_min_x = tl_x + tile.origin[0] as f32 * transform.zoom;
                    let s_min_y = tl_y + tile.origin[1] as f32 * transform.zoom;
                    let s_max_x = tl_x + (tile.origin[0] + tile.size[0]) as f32 * transform.zoom;
                    let s_max_y = tl_y + (tile.origin[1] + tile.size[1]) as f32 * transform.zoom;

                    let sc_x0 = s_min_x.floor().max(0.0);
                    let sc_y0 = s_min_y.floor().max(0.0);
                    let sc_x1 = s_max_x.ceil().min(vp_w);
                    let sc_y1 = s_max_y.ceil().min(vp_h);
                    if sc_x1 <= sc_x0 || sc_y1 <= sc_y0 {
                        continue;
                    }

                    let tile_uniforms = ViewportUniforms {
                        viewport_size: [vp_w, vp_h],
                        image_size: [self.image_size[0] as f32, self.image_size[1] as f32],
                        pan_offset: transform.pan_offset,
                        zoom: transform.zoom,
                        flags: base_flags | 8u32,
                        tile_origin: [tile.origin[0] as f32, tile.origin[1] as f32],
                        tile_size: [tile.size[0] as f32, tile.size[1] as f32],
                        tile_apron: [tile.apron[0] as f32, tile.apron[1] as f32],
                        _pad: [0.0, 0.0],
                        color_tone,
                        color_balance,
                    };
                    queue.write_buffer(&tile.uniform_buffer, 0, bytemuck::bytes_of(&tile_uniforms));
                    let scissor = [
                        rect.x + sc_x0 as u32,
                        rect.y + sc_y0 as u32,
                        (sc_x1 as u32 - sc_x0 as u32).max(1),
                        (sc_y1 as u32 - sc_y0 as u32).max(1),
                    ];
                    visible_tiles.push((idx, scissor));
                }
            }

            if self.has_image
                && let Some(patch) = &self.overlay_patch
            {
                let s_min_x = tl_x + patch.origin[0] as f32 * transform.zoom;
                let s_min_y = tl_y + patch.origin[1] as f32 * transform.zoom;
                let s_max_x = tl_x + (patch.origin[0] + patch.size[0]) as f32 * transform.zoom;
                let s_max_y = tl_y + (patch.origin[1] + patch.size[1]) as f32 * transform.zoom;

                let sc_x0 = s_min_x.floor().max(0.0);
                let sc_y0 = s_min_y.floor().max(0.0);
                let sc_x1 = s_max_x.ceil().min(vp_w);
                let sc_y1 = s_max_y.ceil().min(vp_h);
                if sc_x1 > sc_x0 && sc_y1 > sc_y0 {
                    let patch_uniforms = ViewportUniforms {
                        viewport_size: [vp_w, vp_h],
                        image_size: [self.image_size[0] as f32, self.image_size[1] as f32],
                        pan_offset: transform.pan_offset,
                        zoom: transform.zoom,
                        flags: base_flags | 16u32,
                        tile_origin: [patch.origin[0] as f32, patch.origin[1] as f32],
                        tile_size: [patch.size[0] as f32, patch.size[1] as f32],
                        tile_apron: [0.0, 0.0],
                        _pad: [0.0, 0.0],
                        color_tone,
                        color_balance,
                    };
                    queue.write_buffer(
                        &patch.uniform_buffer,
                        0,
                        bytemuck::bytes_of(&patch_uniforms),
                    );
                    overlay_scissor = Some([
                        rect.x + sc_x0 as u32,
                        rect.y + sc_y0 as u32,
                        (sc_x1 as u32 - sc_x0 as u32).max(1),
                        (sc_y1 as u32 - sc_y0 as u32).max(1),
                    ]);
                }
            }
        }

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

        for (idx, scissor) in visible_tiles {
            let [sx, sy, sw, sh] = scissor;
            pass.set_scissor_rect(sx, sy, sw, sh);
            pass.set_bind_group(0, &self.tiles[idx].bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        if let (Some(patch), Some([sx, sy, sw, sh])) = (&self.overlay_patch, overlay_scissor) {
            pass.set_scissor_rect(sx, sy, sw, sh);
            pass.set_bind_group(0, &patch.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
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
    use super::{
        ViewportRect, ZoomMode, compute_effective_zoom, compute_image_screen_mapping,
        fit_texture_dimensions, prepare_texture_pixels, zoom_around_cursor,
    };

    #[test]
    fn fit_modes_distinguish_shrink_only_and_bidirectional_fit() {
        let shrunk = compute_effective_zoom(ZoomMode::ShrinkToFit, [4000, 2000], [1000, 800]);
        assert!((shrunk - 0.25).abs() < 1e-6);

        let small_shrink = compute_effective_zoom(ZoomMode::ShrinkToFit, [256, 256], [1000, 800]);
        assert!((small_shrink - 1.0).abs() < 1e-6);

        let small_fit = compute_effective_zoom(ZoomMode::FitToWindow, [256, 256], [1000, 800]);
        assert!((small_fit - 3.125).abs() < 1e-6);
    }

    #[test]
    fn fit_to_window_allows_panoramas_below_manual_min_zoom() {
        let zoom_shrink = compute_effective_zoom(ZoomMode::ShrinkToFit, [40_000, 400], [600, 600]);
        let zoom_fit = compute_effective_zoom(ZoomMode::FitToWindow, [40_000, 400], [600, 600]);
        assert!(
            (zoom_shrink - 0.015).abs() < 1e-5,
            "expected 0.015, got {zoom_shrink}"
        );
        assert!(
            (zoom_fit - 0.015).abs() < 1e-5,
            "expected 0.015, got {zoom_fit}"
        );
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

    #[test]
    fn oversized_texture_dimensions_are_downscaled_within_limit() {
        assert_eq!(fit_texture_dimensions(16_384, 8_192, 8_192), (8_192, 4_096));
        assert_eq!(fit_texture_dimensions(100, 40_000, 8_192), (20, 8_192));

        // 2x2 image: left half opaque red, right half transparent green.
        let rgba = vec![255, 0, 0, 255, 0, 255, 0, 0, 255, 0, 0, 255, 0, 255, 0, 0];
        let (tw, th, scaled) =
            prepare_texture_pixels(2, 2, &rgba, 1).expect("downscale should succeed");
        assert_eq!((tw, th), (1, 1));
        assert_eq!(scaled.as_ref(), &[255, 0, 0, 128]);
    }

    #[test]
    fn image_screen_mapping_round_trips_across_dpi_and_snapping() {
        let vp = ViewportRect {
            x: 30,
            y: 60,
            width: 900,
            height: 600,
        };

        for (ppp, zoom_mode, smooth) in [
            (1.0, ZoomMode::ShrinkToFit, true),
            (1.5, ZoomMode::ActualSize, false),
            (1.5, ZoomMode::Manual(2.0), true),
        ] {
            let mapping = compute_image_screen_mapping(
                vp,
                ppp,
                [400, 300],
                zoom_mode,
                [12.5, -8.0],
                smooth,
                0.0,
            )
            .expect("mapping");
            let pt = mapping.image_to_screen(123.0, 211.0);
            let back = mapping.screen_to_image(pt[0], pt[1]);
            assert!((back[0] - 123.0).abs() < 1e-4, "x mismatch: {back:?}");
            assert!((back[1] - 211.0).abs() < 1e-4, "y mismatch: {back:?}");
        }

        // With 16px crop padding, even a large fitted image keeps >= 16px clearance from all edges.
        let padded = compute_image_screen_mapping(
            vp,
            1.0,
            [1600, 1200],
            ZoomMode::ShrinkToFit,
            [0.0, 0.0],
            true,
            16.0,
        )
        .expect("padded mapping");
        let top_left = padded.image_to_screen(0.0, 0.0);
        let bottom_right = padded.image_to_screen(1600.0, 1200.0);
        assert!(top_left[0] >= vp.x as f32 + 16.0 - 1e-4);
        assert!(top_left[1] >= vp.y as f32 + 16.0 - 1e-4);
        assert!(bottom_right[0] <= (vp.x + vp.width) as f32 - 16.0 + 1e-4);
        assert!(bottom_right[1] <= (vp.y + vp.height) as f32 - 16.0 + 1e-4);
    }
}
