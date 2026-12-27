use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bytemuck::{Pod, Zeroable};

use crate::codec::DecodedFrame;
use crate::ops::{ColorAdjustments, SpatialFilter, gaussian_kernel_weights};

pub const MIN_ZOOM: f32 = 0.02;
pub const MAX_ZOOM: f32 = 64.0;
/// Logical inset margin around the image in Crop Mode so corner/edge handles stay clear of bars.
pub const CROP_VIEWPORT_PADDING_LOGICAL: f32 = 16.0;
pub(crate) const SINGLE_TEXTURE_MAX_PIXELS: u64 = 8_192 * 8_192;
pub(crate) const OVERVIEW_MAX_DIM: u32 = 4_096;

/// Returns whether an image of `(width, height)` should use tiled GPU upload instead of a single texture.
pub(crate) fn should_use_tiled_upload(width: u32, height: u32, max_dim: u32) -> bool {
    width > max_dim
        || height > max_dim
        || (u64::from(width) * u64::from(height) > SINGLE_TEXTURE_MAX_PIXELS)
}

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
    pub spatial_filter: Option<SpatialFilter>,
}

impl Default for ViewportTransform {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan_offset: [0.0, 0.0],
            smooth: true,
            monochrome: false,
            color_adjust: ColorAdjustments::IDENTITY,
            spatial_filter: None,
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

pub(crate) fn downscale_rgba_premultiplied(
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
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return out;
    }

    let threads = if src_w.saturating_mul(src_h) >= 4_000_000 && dst_h >= 64 {
        std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 8))
            .unwrap_or(1)
            .min(dst_h)
    } else {
        1
    };

    if threads <= 1 {
        downscale_band(src_w, src_h, rgba, dst_w, dst_h, 0, dst_h, &mut out);
        return out;
    }

    let out_row_bytes = dst_w * 4;
    let rows_per_band = dst_h.div_ceil(threads);
    std::thread::scope(|scope| {
        for (band_idx, dst_band) in out.chunks_mut(rows_per_band * out_row_bytes).enumerate() {
            let dy_start = band_idx * rows_per_band;
            let band_rows = dst_band.len() / out_row_bytes;
            let dy_end = dy_start + band_rows;
            scope.spawn(move || {
                downscale_band(src_w, src_h, rgba, dst_w, dst_h, dy_start, dy_end, dst_band);
            });
        }
    });

    out
}

#[allow(clippy::too_many_arguments)]
fn downscale_band(
    src_w: usize,
    src_h: usize,
    rgba: &[u8],
    dst_w: usize,
    dst_h: usize,
    dy_start: usize,
    dy_end: usize,
    dst_band: &mut [u8],
) {
    let src_row_bytes = src_w * 4;
    for (local_y, dy) in (dy_start..dy_end).enumerate() {
        let y0 = (dy * src_h) / dst_h;
        let y1 = (((dy + 1) * src_h) / dst_h).max(y0 + 1).min(src_h);
        let strip = &rgba[y0 * src_row_bytes..y1 * src_row_bytes];
        let all_opaque = strip.as_chunks::<4>().0.iter().all(|px| px[3] == 255);
        let dst_row = &mut dst_band[local_y * dst_w * 4..(local_y + 1) * dst_w * 4];

        if all_opaque {
            let max_block_px = (y1 - y0) * src_w.div_ceil(dst_w).max(1);
            if max_block_px <= 65_536 {
                for (dx, dst_px) in dst_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let x0 = (dx * src_w) / dst_w;
                    let x1 = (((dx + 1) * src_w) / dst_w).max(x0 + 1).min(src_w);
                    let mut sum_r = 0u32;
                    let mut sum_g = 0u32;
                    let mut sum_b = 0u32;
                    let count = ((y1 - y0) * (x1 - x0)) as u32;
                    for sy in y0..y1 {
                        let row_slice = &rgba[(sy * src_w + x0) * 4..(sy * src_w + x1) * 4];
                        for px in row_slice.as_chunks::<4>().0 {
                            sum_r += u32::from(px[0]);
                            sum_g += u32::from(px[1]);
                            sum_b += u32::from(px[2]);
                        }
                    }
                    let half = count / 2;
                    *dst_px = [
                        ((sum_r + half) / count) as u8,
                        ((sum_g + half) / count) as u8,
                        ((sum_b + half) / count) as u8,
                        255,
                    ];
                }
            } else {
                for (dx, dst_px) in dst_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let x0 = (dx * src_w) / dst_w;
                    let x1 = (((dx + 1) * src_w) / dst_w).max(x0 + 1).min(src_w);
                    let mut sum_r = 0u64;
                    let mut sum_g = 0u64;
                    let mut sum_b = 0u64;
                    let count = ((y1 - y0) * (x1 - x0)) as u64;
                    for sy in y0..y1 {
                        let row_slice = &rgba[(sy * src_w + x0) * 4..(sy * src_w + x1) * 4];
                        for px in row_slice.as_chunks::<4>().0 {
                            sum_r += u64::from(px[0]);
                            sum_g += u64::from(px[1]);
                            sum_b += u64::from(px[2]);
                        }
                    }
                    let half = count / 2;
                    *dst_px = [
                        ((sum_r + half) / count) as u8,
                        ((sum_g + half) / count) as u8,
                        ((sum_b + half) / count) as u8,
                        255,
                    ];
                }
            }
        } else {
            for (dx, dst_px) in dst_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let x0 = (dx * src_w) / dst_w;
                let x1 = (((dx + 1) * src_w) / dst_w).max(x0 + 1).min(src_w);

                let mut sum_r = 0u64;
                let mut sum_g = 0u64;
                let mut sum_b = 0u64;
                let mut sum_a = 0u64;
                let count = ((y1 - y0) * (x1 - x0)) as u64;

                for sy in y0..y1 {
                    let row_slice = &rgba[(sy * src_w + x0) * 4..(sy * src_w + x1) * 4];
                    for px in row_slice.as_chunks::<4>().0 {
                        let a = u64::from(px[3]);
                        sum_r += u64::from(px[0]) * a;
                        sum_g += u64::from(px[1]) * a;
                        sum_b += u64::from(px[2]) * a;
                        sum_a += a;
                    }
                }

                if sum_a == 0 || count == 0 {
                    continue;
                }
                let out_a = ((sum_a + count / 2) / count).min(255) as u8;
                let half_a = sum_a / 2;
                *dst_px = [
                    ((sum_r + half_a) / sum_a).min(255) as u8,
                    ((sum_g + half_a) / sum_a).min(255) as u8,
                    ((sum_b + half_a) / sum_a).min(255) as u8,
                    out_a,
                ];
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn extract_tile_rgba(
    src_w: u32,
    src_h: u32,
    rgba: &[u8],
    copy_x0: u32,
    copy_y0: u32,
    copy_w: u32,
    copy_h: u32,
    lod: u32,
) -> (u32, u32, Vec<u8>) {
    let src_w_usize = src_w as usize;
    let src_h_usize = src_h as usize;
    let x0 = copy_x0 as usize;
    let y0 = copy_y0 as usize;
    let cw = copy_w as usize;
    let ch = copy_h as usize;

    if lod <= 1 {
        let mut tile_rgba = Vec::with_capacity(cw * ch * 4);
        let row_bytes = cw * 4;
        for row in y0..(y0 + ch) {
            let row_start = (row * src_w_usize + x0) * 4;
            tile_rgba.extend_from_slice(&rgba[row_start..row_start + row_bytes]);
        }
        return (copy_w, copy_h, tile_rgba);
    }

    let lod_usize = lod as usize;
    let tex_w = copy_w.div_ceil(lod).max(1);
    let tex_h = copy_h.div_ceil(lod).max(1);
    let tw = tex_w as usize;
    let th = tex_h as usize;
    let mut tile_rgba = vec![0u8; tw * th * 4];
    let tile_x_end = (x0 + cw).min(src_w_usize);

    for dy in 0..th {
        let by0 = (y0 + dy * lod_usize).min(src_h_usize.saturating_sub(1));
        let by1 = (y0 + (dy + 1) * lod_usize).min(src_h_usize).max(by0 + 1);
        let all_opaque = (by0..by1).all(|sy| {
            let row_slice = &rgba[(sy * src_w_usize + x0) * 4..(sy * src_w_usize + tile_x_end) * 4];
            row_slice.as_chunks::<4>().0.iter().all(|px| px[3] == 255)
        });
        let dst_row = &mut tile_rgba[dy * tw * 4..(dy + 1) * tw * 4];

        if all_opaque {
            for (dx, dst_px) in dst_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let bx0 = (x0 + dx * lod_usize).min(src_w_usize.saturating_sub(1));
                let bx1 = (x0 + (dx + 1) * lod_usize).min(src_w_usize).max(bx0 + 1);
                let mut sum_r = 0u32;
                let mut sum_g = 0u32;
                let mut sum_b = 0u32;
                let count = ((by1 - by0) * (bx1 - bx0)) as u32;
                for sy in by0..by1 {
                    let row_slice =
                        &rgba[(sy * src_w_usize + bx0) * 4..(sy * src_w_usize + bx1) * 4];
                    for px in row_slice.as_chunks::<4>().0 {
                        sum_r += u32::from(px[0]);
                        sum_g += u32::from(px[1]);
                        sum_b += u32::from(px[2]);
                    }
                }
                let half = count / 2;
                *dst_px = [
                    ((sum_r + half) / count) as u8,
                    ((sum_g + half) / count) as u8,
                    ((sum_b + half) / count) as u8,
                    255,
                ];
            }
        } else {
            for (dx, dst_px) in dst_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let bx0 = (x0 + dx * lod_usize).min(src_w_usize.saturating_sub(1));
                let bx1 = (x0 + (dx + 1) * lod_usize).min(src_w_usize).max(bx0 + 1);
                let mut sum_r = 0u64;
                let mut sum_g = 0u64;
                let mut sum_b = 0u64;
                let mut sum_a = 0u64;
                let count = ((by1 - by0) * (bx1 - bx0)) as u64;
                for sy in by0..by1 {
                    let row_slice =
                        &rgba[(sy * src_w_usize + bx0) * 4..(sy * src_w_usize + bx1) * 4];
                    for px in row_slice.as_chunks::<4>().0 {
                        let a = u64::from(px[3]);
                        sum_r += u64::from(px[0]) * a;
                        sum_g += u64::from(px[1]) * a;
                        sum_b += u64::from(px[2]) * a;
                        sum_a += a;
                    }
                }
                if sum_a == 0 || count == 0 {
                    continue;
                }
                let out_a = ((sum_a + count / 2) / count).min(255) as u8;
                let half_a = sum_a / 2;
                *dst_px = [
                    ((sum_r + half_a) / sum_a).min(255) as u8,
                    ((sum_g + half_a) / sum_a).min(255) as u8,
                    ((sum_b + half_a) / sum_a).min(255) as u8,
                    out_a,
                ];
            }
        }
    }

    (tex_w, tex_h, tile_rgba)
}

const TILE_CACHE_VRAM_BUDGET_BYTES: usize = 384 * 1024 * 1024;
const TILE_UPLOAD_BUDGET_PER_FRAME_BYTES: usize = 64 * 1024 * 1024;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct ViewportUniforms {
    viewport_size: [f32; 2],
    image_size: [f32; 2],
    pan_offset: [f32; 2],
    zoom: f32,
    /// Bit 0 = has_image, Bit 1 = smooth scaling, Bit 2 = monochrome Rec.709 luma, Bit 3 = tiled detail, Bit 4 = overlay patch, Bit 5 = color adjustments, Bit 6 = vector detail.
    flags: u32,
    tile_origin: [f32; 2],
    tile_size: [f32; 2],
    tile_apron: [f32; 2],
    tile_lod: f32,
    _pad: f32,
    color_tone: [f32; 4],
    color_balance: [f32; 4],
    levels_in: [f32; 4],
    levels_out: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct FilterUniforms {
    mode: u32,
    kernel_radius: u32,
    flags: u32,
    _pad: u32,
    params: [f32; 4],
    weights: [[f32; 4]; 8],
}

struct FilteredPreview {
    tex_size: [u32; 2],
    mip_count: u32,
    source_generation: u64,
    applied_filter: Option<SpatialFilter>,
    temp_texture: wgpu::Texture,
    output_texture: wgpu::Texture,
    viewport_bind_group: wgpu::BindGroup,
}

struct CachedGpuTile {
    origin: [u32; 2],
    size: [u32; 2],
    apron: [u32; 2],
    lod: u32,
    vram_bytes: usize,
    last_used_frame: u64,
    _texture: wgpu::Texture,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

struct TiledImageState {
    source: Arc<DecodedFrame>,
    tile_step: u32,
    apron: u32,
    max_tile_mips: u32,
    cols: u32,
    rows: u32,
    loaded: HashMap<(u32, u32, u32), CachedGpuTile>,
    loaded_bytes: usize,
    frame_counter: u64,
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

struct VectorDetailLayer {
    origin: [f32; 2],
    size: [f32; 2],
    tex_size: [u32; 2],
    texture: wgpu::Texture,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

struct TileUploadSpec {
    tx: u32,
    ty: u32,
    tile_w: u32,
    tile_h: u32,
    apron_l: u32,
    apron_t: u32,
    copy_x0: u32,
    copy_y0: u32,
    copy_w: u32,
    copy_h: u32,
    mips: u32,
    est_vram: usize,
}

fn compute_tile_upload_spec(
    tiled: &TiledImageState,
    img_w: u32,
    img_h: u32,
    gx: u32,
    gy: u32,
    lod: u32,
) -> TileUploadSpec {
    let tx = gx * tiled.tile_step;
    let ty = gy * tiled.tile_step;
    let tile_w = (img_w - tx).min(tiled.tile_step);
    let tile_h = (img_h - ty).min(tiled.tile_step);
    let apron_t = ty.min(tiled.apron);
    let apron_b = (img_h - (ty + tile_h)).min(tiled.apron);
    let apron_l = tx.min(tiled.apron);
    let apron_r = (img_w - (tx + tile_w)).min(tiled.apron);
    let copy_x0 = tx - apron_l;
    let copy_y0 = ty - apron_t;
    let copy_w = apron_l + tile_w + apron_r;
    let copy_h = apron_t + tile_h + apron_b;

    let est_tex_w = copy_w.div_ceil(lod).max(1);
    let est_tex_h = copy_h.div_ceil(lod).max(1);
    let est_base = (est_tex_w as usize) * (est_tex_h as usize) * 4;
    let max_mips = tiled.max_tile_mips.saturating_sub(lod.ilog2()).max(1);
    let mips = (est_tex_w.min(est_tex_h).ilog2() + 1).min(max_mips);
    let est_vram = est_base + if mips > 1 { est_base / 3 } else { 0 };

    TileUploadSpec {
        tx,
        ty,
        tile_w,
        tile_h,
        apron_l,
        apron_t,
        copy_x0,
        copy_y0,
        copy_w,
        copy_h,
        mips,
        est_vram,
    }
}

struct FilterPipelines {
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline_f16: wgpu::RenderPipeline,
    pipeline_srgb: wgpu::RenderPipeline,
    uniform_h: wgpu::Buffer,
    uniform_v: wgpu::Buffer,
}

/// Renders the active image inside the unobstructed central viewport rectangle.
pub struct ViewportRenderer {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    mipmap_pipeline: wgpu::RenderPipeline,
    mipmap_bind_group_layout: wgpu::BindGroupLayout,
    filter_pipelines: Option<FilterPipelines>,
    pipeline_cache: Option<wgpu::PipelineCache>,
    uniform_buffer: wgpu::Buffer,
    linear_sampler: wgpu::Sampler,
    nearest_sampler: wgpu::Sampler,
    bind_group: wgpu::BindGroup,
    active_texture: Option<wgpu::Texture>,
    active_texture_mips: u32,
    texture_size: [u32; 2],
    image_size: [u32; 2],
    has_image: bool,
    source_generation: u64,
    filtered_preview: Option<FilteredPreview>,
    tiled: Option<TiledImageState>,
    vector_detail: Option<VectorDetailLayer>,
    overlay_patch: Option<OverlayPatch>,
    overview_scale: f32,
    #[cfg(test)]
    max_texture_dim_override: Option<u32>,
    #[cfg(test)]
    tile_vram_budget_override: Option<usize>,
}

impl ViewportRenderer {
    /// Creates the viewport render pipeline with an initial empty placeholder texture,
    /// using an optional `pipeline_cache` and lazy spatial-filter pipelines.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        pipeline_cache: Option<wgpu::PipelineCache>,
    ) -> Self {
        let cache_ref = pipeline_cache.as_ref();
        let ((bind_group_layout, pipeline), (mipmap_bind_group_layout, mipmap_pipeline)) =
            std::thread::scope(|scope| {
                let mipmap_handle = scope.spawn(|| {
                    let mipmap_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("mipmap_shader"),
                        source: wgpu::ShaderSource::Wgsl(include_str!("mipmap.wgsl").into()),
                    });
                    let mipmap_bind_group_layout =
                        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                            label: Some("mipmap_bind_group_layout"),
                            entries: &[wgpu::BindGroupLayoutEntry {
                                binding: 0,
                                visibility: wgpu::ShaderStages::FRAGMENT,
                                ty: wgpu::BindingType::Texture {
                                    sample_type: wgpu::TextureSampleType::Float {
                                        filterable: false,
                                    },
                                    view_dimension: wgpu::TextureViewDimension::D2,
                                    multisampled: false,
                                },
                                count: None,
                            }],
                        });
                    let mipmap_pipeline_layout =
                        device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                            label: Some("mipmap_pipeline_layout"),
                            bind_group_layouts: &[Some(&mipmap_bind_group_layout)],
                            immediate_size: 0,
                        });
                    let mipmap_pipeline =
                        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                            label: Some("mipmap_pipeline"),
                            layout: Some(&mipmap_pipeline_layout),
                            vertex: wgpu::VertexState {
                                module: &mipmap_shader,
                                entry_point: Some("vs_mipmap"),
                                buffers: &[],
                                compilation_options: wgpu::PipelineCompilationOptions::default(),
                            },
                            fragment: Some(wgpu::FragmentState {
                                module: &mipmap_shader,
                                entry_point: Some("fs_mipmap"),
                                targets: &[Some(wgpu::ColorTargetState {
                                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                                    blend: Some(wgpu::BlendState::REPLACE),
                                    write_mask: wgpu::ColorWrites::ALL,
                                })],
                                compilation_options: wgpu::PipelineCompilationOptions::default(),
                            }),
                            primitive: wgpu::PrimitiveState::default(),
                            depth_stencil: None,
                            multisample: wgpu::MultisampleState::default(),
                            multiview_mask: None,
                            cache: cache_ref,
                        });
                    (mipmap_bind_group_layout, mipmap_pipeline)
                });

                let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("viewport_shader"),
                    source: wgpu::ShaderSource::Wgsl(include_str!("viewport.wgsl").into()),
                });

                let bind_group_layout =
                    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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
                                    sample_type: wgpu::TextureSampleType::Float {
                                        filterable: true,
                                    },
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
                                ty: wgpu::BindingType::Sampler(
                                    wgpu::SamplerBindingType::NonFiltering,
                                ),
                                count: None,
                            },
                        ],
                    });

                let pipeline_layout =
                    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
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
                    cache: cache_ref,
                });

                let mipmap_res = mipmap_handle
                    .join()
                    .expect("mipmap pipeline builder thread panicked");
                ((bind_group_layout, pipeline), mipmap_res)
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
            mipmap_pipeline,
            mipmap_bind_group_layout,
            filter_pipelines: None,
            pipeline_cache,
            uniform_buffer,
            linear_sampler,
            nearest_sampler,
            bind_group,
            active_texture: None,
            active_texture_mips: 1,
            texture_size: [1, 1],
            image_size: [1, 1],
            has_image: false,
            source_generation: 0,
            filtered_preview: None,
            tiled: None,
            vector_detail: None,
            overlay_patch: None,
            overview_scale: 1.0,
            #[cfg(test)]
            max_texture_dim_override: None,
            #[cfg(test)]
            tile_vram_budget_override: None,
        }
    }

    fn create_filter_pipelines(
        device: &wgpu::Device,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> FilterPipelines {
        let filter_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("filter_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("filter.wgsl").into()),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("filter_bind_group_layout"),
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
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("filter_pipeline_layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let create_filter_pipeline = |label: &str, target_fmt: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &filter_shader,
                    entry_point: Some("vs_filter"),
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &filter_shader,
                    entry_point: Some("fs_filter"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_fmt,
                        blend: Some(wgpu::BlendState::REPLACE),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: pipeline_cache,
            })
        };
        let pipeline_f16 =
            create_filter_pipeline("filter_pipeline_f16", wgpu::TextureFormat::Rgba16Float);
        let pipeline_srgb =
            create_filter_pipeline("filter_pipeline_srgb", wgpu::TextureFormat::Rgba8UnormSrgb);
        let uniform_h = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("filter_uniforms_h"),
            size: std::mem::size_of::<FilterUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform_v = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("filter_uniforms_v"),
            size: std::mem::size_of::<FilterUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        FilterPipelines {
            bind_group_layout,
            pipeline_f16,
            pipeline_srgb,
            uniform_h,
            uniform_v,
        }
    }

    #[cfg(test)]
    pub fn set_max_texture_dim_override(&mut self, limit: Option<u32>) {
        self.max_texture_dim_override = limit;
    }

    #[cfg(test)]
    pub fn set_tile_vram_budget_override(&mut self, budget: Option<usize>) {
        self.tile_vram_budget_override = budget;
    }

    #[cfg(test)]
    pub fn tile_count(&self) -> usize {
        self.tiled
            .as_ref()
            .map_or(0, |t| (t.cols * t.rows) as usize)
    }

    #[cfg(test)]
    pub fn loaded_tile_count(&self) -> usize {
        self.tiled.as_ref().map_or(0, |t| t.loaded.len())
    }

    #[cfg(test)]
    pub fn loaded_tile_bytes(&self) -> usize {
        self.tiled.as_ref().map_or(0, |t| t.loaded_bytes)
    }

    fn effective_tile_vram_budget(&self) -> usize {
        #[cfg(test)]
        {
            self.tile_vram_budget_override
                .unwrap_or(TILE_CACHE_VRAM_BUDGET_BYTES)
        }
        #[cfg(not(test))]
        {
            TILE_CACHE_VRAM_BUDGET_BYTES
        }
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

    /// Uploads a new RGBA8 image from a byte slice to the GPU.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set_image(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<Option<(u32, u32)>, String> {
        let frame = Arc::new(DecodedFrame {
            width,
            height,
            rgba: rgba.to_vec(),
            delay: Duration::from_millis(100),
        });
        self.set_image_frame(device, queue, frame, None)
    }

    /// Uploads a new RGBA8 `DecodedFrame` to the GPU without cloning the frame buffer, using an
    /// overview proxy and lazy apron-padded LOD tiles for oversized or ultra-high-res images.
    pub fn set_image_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: Arc<DecodedFrame>,
        precomputed_overview: Option<Arc<DecodedFrame>>,
    ) -> Result<Option<(u32, u32)>, String> {
        self.overlay_patch = None;
        self.vector_detail = None;
        let width = frame.width;
        let height = frame.height;
        if width == 0 || height == 0 {
            self.clear_image();
            return Ok(None);
        }

        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "image dimensions overflow RGBA byte count".to_owned())?;
        if frame.rgba.len() != expected {
            return Err(format!(
                "RGBA buffer length mismatch: expected {expected} bytes for {width}x{height}, got {}",
                frame.rgba.len()
            ));
        }

        let max_dim = self.effective_max_dim(device);
        if !should_use_tiled_upload(width, height, max_dim) {
            let (tex_w, tex_h, pixels) =
                prepare_texture_pixels(width, height, &frame.rgba, max_dim)?;
            let mip_level_count = tex_w.max(tex_h).ilog2() + 1;
            let texture = self.create_rgba_texture(
                device,
                queue,
                "viewport_image_texture",
                [tex_w, tex_h],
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
            self.active_texture_mips = mip_level_count;
            self.texture_size = [tex_w, tex_h];
            self.image_size = [width, height];
            self.has_image = true;
            self.source_generation = self.source_generation.wrapping_add(1);
            self.filtered_preview = None;
            self.tiled = None;
            self.overview_scale = 1.0;
            return Ok(None);
        }

        // Oversized or >64 MP image: upload only the overview proxy immediately; upload visible LOD tiles lazily.
        let overview_limit = max_dim.min(OVERVIEW_MAX_DIM);
        let (ov_w, ov_h) = fit_texture_dimensions(width, height, overview_limit);
        let ov_pixels: Cow<'_, [u8]> = if let Some(ov) = &precomputed_overview
            && ov.width == ov_w
            && ov.height == ov_h
            && ov.rgba.len() == (ov_w as usize) * (ov_h as usize) * 4
        {
            Cow::Borrowed(&ov.rgba)
        } else {
            Cow::Owned(downscale_rgba_premultiplied(
                width,
                height,
                &frame.rgba,
                ov_w,
                ov_h,
            ))
        };
        let ov_mips = ov_w.max(ov_h).ilog2() + 1;
        let ov_texture = self.create_rgba_texture(
            device,
            queue,
            "viewport_overview_texture",
            [ov_w, ov_h],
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
        self.active_texture_mips = ov_mips;
        self.texture_size = [ov_w, ov_h];
        self.overview_scale = (ov_w as f32 / width as f32).max(ov_h as f32 / height as f32);

        let apron = if max_dim >= 256 {
            16
        } else if max_dim >= 64 {
            8
        } else {
            4
        };
        let tile_step = ((max_dim.saturating_sub(apron * 2)) & !7).clamp(16, 2048);
        let max_tile_mips = if apron >= 8 { 4u32 } else { 3u32 };
        let cols = width.div_ceil(tile_step);
        let rows = height.div_ceil(tile_step);

        self.tiled = Some(TiledImageState {
            source: frame,
            tile_step,
            apron,
            max_tile_mips,
            cols,
            rows,
            loaded: HashMap::new(),
            loaded_bytes: 0,
            frame_counter: 0,
        });
        self.image_size = [width, height];
        self.has_image = true;
        self.source_generation = self.source_generation.wrapping_add(1);
        self.filtered_preview = None;
        Ok(None)
    }

    fn create_rgba_texture(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &str,
        tex_size: [u32; 2],
        mip_level_count: u32,
        pixels: &[u8],
    ) -> wgpu::Texture {
        let [tex_w, tex_h] = tex_size;
        let texture = Self::alloc_rgba_texture(device, label, tex_w, tex_h, mip_level_count);
        Self::write_mip_level(queue, &texture, 0, tex_w, tex_h, pixels);
        if mip_level_count > 1 {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("viewport_mipmap_encoder"),
            });
            Self::generate_mips(
                &self.mipmap_pipeline,
                &self.mipmap_bind_group_layout,
                device,
                &mut encoder,
                &texture,
                mip_level_count,
            );
            queue.submit(std::iter::once(encoder.finish()));
        }
        texture
    }

    fn alloc_rgba_texture(
        device: &wgpu::Device,
        label: &str,
        tex_w: u32,
        tex_h: u32,
        mip_level_count: u32,
    ) -> wgpu::Texture {
        let size = wgpu::Extent3d {
            width: tex_w,
            height: tex_h,
            depth_or_array_layers: 1,
        };
        let mut usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        if mip_level_count > 1 {
            usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
        }
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage,
            view_formats: &[],
        })
    }

    fn generate_mips(
        mipmap_pipeline: &wgpu::RenderPipeline,
        mipmap_bind_group_layout: &wgpu::BindGroupLayout,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        mip_level_count: u32,
    ) {
        for level in 1..mip_level_count {
            let src_view = texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("mipmap_src_view"),
                base_mip_level: level - 1,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let dst_view = texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("mipmap_dst_view"),
                base_mip_level: level,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mipmap_bind_group"),
                layout: mipmap_bind_group_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&src_view),
                }],
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mipmap_gen_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &dst_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(mipmap_pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    /// Reuses the existing GPU texture for a `DecodedFrame` when dimensions match, or uploads fresh.
    pub fn update_image_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: Arc<DecodedFrame>,
        precomputed_overview: Option<Arc<DecodedFrame>>,
    ) -> Result<Option<(u32, u32)>, String> {
        let width = frame.width;
        let height = frame.height;
        let max_dim = self.effective_max_dim(device);
        if self.tiled.is_some() || should_use_tiled_upload(width, height, max_dim) {
            return self.set_image_frame(device, queue, frame, precomputed_overview);
        }

        let (tex_w, tex_h, pixels) = prepare_texture_pixels(width, height, &frame.rgba, max_dim)?;
        let mip_count = tex_w.max(tex_h).ilog2() + 1;
        if self.has_image
            && self.active_texture_mips == mip_count
            && self.texture_size == [tex_w, tex_h]
            && let Some(texture) = &self.active_texture
        {
            Self::write_mip_level(queue, texture, 0, tex_w, tex_h, &pixels);
            if mip_count > 1 {
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("viewport_update_mipmap_encoder"),
                });
                Self::generate_mips(
                    &self.mipmap_pipeline,
                    &self.mipmap_bind_group_layout,
                    device,
                    &mut encoder,
                    texture,
                    mip_count,
                );
                queue.submit(std::iter::once(encoder.finish()));
            }
            self.image_size = [width, height];
            self.source_generation = self.source_generation.wrapping_add(1);
            return Ok(None);
        }

        self.set_image_frame(device, queue, frame, precomputed_overview)
    }

    /// Uploads a single-mip RGBA8 video frame to the GPU, reusing the existing texture when possible.
    pub fn update_video_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<Option<(u32, u32)>, String> {
        self.overlay_patch = None;
        self.vector_detail = None;
        self.filtered_preview = None;
        if width == 0 || height == 0 {
            self.clear_image();
            return Ok(None);
        }

        let max_dim = self.effective_max_dim(device);
        let (tex_w, tex_h, pixels) = prepare_texture_pixels(width, height, rgba, max_dim)?;
        let downscaled = ((tex_w, tex_h) != (width, height)).then_some((tex_w, tex_h));

        if self.has_image
            && self.tiled.is_none()
            && self.active_texture_mips == 1
            && self.texture_size == [tex_w, tex_h]
            && let Some(texture) = &self.active_texture
        {
            Self::write_mip_level(queue, texture, 0, tex_w, tex_h, &pixels);
            self.image_size = [width, height];
            self.source_generation = self.source_generation.wrapping_add(1);
            return Ok(downscaled);
        }

        let texture = self.create_rgba_texture(
            device,
            queue,
            "viewport_video_texture",
            [tex_w, tex_h],
            1,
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
        self.active_texture_mips = 1;
        self.texture_size = [tex_w, tex_h];
        self.image_size = [width, height];
        self.has_image = true;
        self.source_generation = self.source_generation.wrapping_add(1);
        self.filtered_preview = None;
        self.tiled = None;
        self.vector_detail = None;
        self.overview_scale = 1.0;
        Ok(downscaled)
    }

    /// Marks the viewport as empty so only the backdrop is rendered.
    pub fn clear_image(&mut self) {
        self.has_image = false;
        self.source_generation = self.source_generation.wrapping_add(1);
        self.active_texture_mips = 1;
        self.filtered_preview = None;
        self.tiled = None;
        self.vector_detail = None;
        self.overlay_patch = None;
    }

    /// Returns whether a high-resolution vector detail layer is currently uploaded.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn has_vector_detail(&self) -> bool {
        self.vector_detail.is_some()
    }

    /// Removes any active vector detail layer, falling back cleanly to the base raster.
    pub fn clear_vector_detail(&mut self) {
        self.vector_detail = None;
    }

    /// Uploads or updates a high-resolution RGBA8 vector detail texture covering image-space `origin..origin + size`.
    #[allow(clippy::too_many_arguments)]
    pub fn set_vector_detail(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        origin: [f32; 2],
        size: [f32; 2],
        tex_w: u32,
        tex_h: u32,
        rgba: &[u8],
    ) -> Result<(), String> {
        if !origin[0].is_finite()
            || !origin[1].is_finite()
            || !size[0].is_finite()
            || !size[1].is_finite()
            || size[0] <= 0.0
            || size[1] <= 0.0
            || tex_w == 0
            || tex_h == 0
        {
            return Err("vector detail dimensions must be positive and finite".to_owned());
        }
        let max_dim = self.effective_max_dim(device);
        if tex_w > max_dim || tex_h > max_dim {
            return Err(format!(
                "vector detail texture {tex_w}x{tex_h} exceeds GPU max texture dimension {max_dim}"
            ));
        }
        let expected = (tex_w as usize)
            .checked_mul(tex_h as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "vector detail byte count overflow".to_owned())?;
        if rgba.len() != expected {
            return Err("vector detail RGBA buffer length mismatch".to_owned());
        }

        if let Some(detail) = &mut self.vector_detail
            && detail.tex_size == [tex_w, tex_h]
        {
            Self::write_mip_level(queue, &detail.texture, 0, tex_w, tex_h, rgba);
            detail.origin = origin;
            detail.size = size;
            return Ok(());
        }

        let texture = self.create_rgba_texture(
            device,
            queue,
            "viewport_vector_detail_texture",
            [tex_w, tex_h],
            1,
            rgba,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewport_vector_detail_uniforms"),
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

        self.vector_detail = Some(VectorDetailLayer {
            origin,
            size,
            tex_size: [tex_w, tex_h],
            texture,
            uniform_buffer,
            bind_group,
        });
        Ok(())
    }

    /// Releases cached GPU spatial filter preview textures when leaving Filter mode.
    pub fn clear_filtered_preview(&mut self) {
        self.filtered_preview = None;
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
            Self::write_mip_level(queue, &patch.texture, 0, tex_w, tex_h, rgba);
            if mip_count > 1 {
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("viewport_overlay_mipmap_encoder"),
                });
                Self::generate_mips(
                    &self.mipmap_pipeline,
                    &self.mipmap_bind_group_layout,
                    device,
                    &mut encoder,
                    &patch.texture,
                    mip_count,
                );
                queue.submit(std::iter::once(encoder.finish()));
            }
            patch.origin = origin;
            patch.size = size;
            return Ok(());
        }

        let texture = self.create_rgba_texture(
            device,
            queue,
            "viewport_overlay_patch_texture",
            [tex_w, tex_h],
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

    fn pack_filter_weights(weights: [f32; 32]) -> [[f32; 4]; 8] {
        std::array::from_fn(|i| {
            [
                weights[i * 4],
                weights[i * 4 + 1],
                weights[i * 4 + 2],
                weights[i * 4 + 3],
            ]
        })
    }

    fn ensure_filtered_preview(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        queue: &wgpu::Queue,
        filter: SpatialFilter,
    ) -> bool {
        let Some(src_tex) = &self.active_texture else {
            return false;
        };
        let [tex_w, tex_h] = self.texture_size;
        if tex_w == 0 || tex_h == 0 {
            return false;
        }
        let mip_count = tex_w.max(tex_h).ilog2() + 1;

        let needs_alloc = self
            .filtered_preview
            .as_ref()
            .is_none_or(|p| p.tex_size != [tex_w, tex_h] || p.mip_count != mip_count);
        if needs_alloc {
            let size = wgpu::Extent3d {
                width: tex_w,
                height: tex_h,
                depth_or_array_layers: 1,
            };
            let temp_texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("viewport_filter_temp_f16"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let output_texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("viewport_filter_output_srgb"),
                size,
                mip_level_count: mip_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let output_full_view =
                output_texture.create_view(&wgpu::TextureViewDescriptor::default());
            let viewport_bind_group = Self::create_bind_group(
                device,
                &self.bind_group_layout,
                &self.uniform_buffer,
                &output_full_view,
                &self.linear_sampler,
                &self.nearest_sampler,
            );
            self.filtered_preview = Some(FilteredPreview {
                tex_size: [tex_w, tex_h],
                mip_count,
                source_generation: u64::MAX,
                applied_filter: None,
                temp_texture,
                output_texture,
                viewport_bind_group,
            });
        }

        let preview = self
            .filtered_preview
            .as_mut()
            .expect("filtered_preview allocated above");
        if preview.source_generation == self.source_generation
            && preview.applied_filter == Some(filter)
        {
            return true;
        }

        let src_mip0 = src_tex.create_view(&wgpu::TextureViewDescriptor {
            label: Some("filter_src_mip0"),
            base_mip_level: 0,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let temp_view = preview
            .temp_texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let out_mip0 = preview
            .output_texture
            .create_view(&wgpu::TextureViewDescriptor {
                label: Some("filter_out_mip0"),
                base_mip_level: 0,
                mip_level_count: Some(1),
                ..Default::default()
            });

        let run_pass = |encoder: &mut wgpu::CommandEncoder,
                        pipeline: &wgpu::RenderPipeline,
                        target: &wgpu::TextureView,
                        bg: &wgpu::BindGroup,
                        label: &str| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bg, &[]);
            pass.draw(0..3, 0..1);
        };

        let filters = self.filter_pipelines.get_or_insert_with(|| {
            Self::create_filter_pipelines(device, self.pipeline_cache.as_ref())
        });

        match filter {
            SpatialFilter::GaussianBlur { radius } => {
                let (half, raw_weights) = gaussian_kernel_weights(radius);
                let weights = Self::pack_filter_weights(raw_weights);
                let u_h = FilterUniforms {
                    mode: 1,
                    kernel_radius: half as u32,
                    flags: 0,
                    _pad: 0,
                    params: [0.0; 4],
                    weights,
                };
                let u_v = FilterUniforms {
                    mode: 2,
                    kernel_radius: half as u32,
                    flags: 0,
                    _pad: 0,
                    params: [0.0; 4],
                    weights,
                };
                queue.write_buffer(&filters.uniform_h, 0, bytemuck::bytes_of(&u_h));
                queue.write_buffer(&filters.uniform_v, 0, bytemuck::bytes_of(&u_v));

                let bg_h = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("filter_bg_h"),
                    layout: &filters.bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: filters.uniform_h.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&src_mip0),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&src_mip0),
                        },
                    ],
                });
                let bg_v = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("filter_bg_v"),
                    layout: &filters.bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: filters.uniform_v.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&temp_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&src_mip0),
                        },
                    ],
                });
                run_pass(
                    encoder,
                    &filters.pipeline_f16,
                    &temp_view,
                    &bg_h,
                    "filter_blur_h_pass",
                );
                run_pass(
                    encoder,
                    &filters.pipeline_srgb,
                    &out_mip0,
                    &bg_v,
                    "filter_blur_v_pass",
                );
            }
            SpatialFilter::UnsharpMask {
                amount,
                radius,
                threshold,
            } => {
                let (half, raw_weights) = gaussian_kernel_weights(radius);
                let weights = Self::pack_filter_weights(raw_weights);
                let u_h = FilterUniforms {
                    mode: 1,
                    kernel_radius: half as u32,
                    flags: 0,
                    _pad: 0,
                    params: [0.0; 4],
                    weights,
                };
                let u_v = FilterUniforms {
                    mode: 3,
                    kernel_radius: half as u32,
                    flags: 0,
                    _pad: 0,
                    params: [amount / 100.0, f32::from(threshold) / 255.0, 0.0, 0.0],
                    weights,
                };
                queue.write_buffer(&filters.uniform_h, 0, bytemuck::bytes_of(&u_h));
                queue.write_buffer(&filters.uniform_v, 0, bytemuck::bytes_of(&u_v));

                let bg_h = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("filter_usm_bg_h"),
                    layout: &filters.bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: filters.uniform_h.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&src_mip0),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&src_mip0),
                        },
                    ],
                });
                let bg_v = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("filter_usm_bg_v"),
                    layout: &filters.bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: filters.uniform_v.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&temp_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&src_mip0),
                        },
                    ],
                });
                run_pass(
                    encoder,
                    &filters.pipeline_f16,
                    &temp_view,
                    &bg_h,
                    "filter_usm_h_pass",
                );
                run_pass(
                    encoder,
                    &filters.pipeline_srgb,
                    &out_mip0,
                    &bg_v,
                    "filter_usm_v_pass",
                );
            }
            SpatialFilter::EdgeDetect {
                strength,
                blend,
                color,
            } => {
                let u = FilterUniforms {
                    mode: 4,
                    kernel_radius: 1,
                    flags: u32::from(color),
                    _pad: 0,
                    params: [strength, blend / 100.0, 0.0, 0.0],
                    weights: [[0.0; 4]; 8],
                };
                queue.write_buffer(&filters.uniform_v, 0, bytemuck::bytes_of(&u));
                let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("filter_edge_bg"),
                    layout: &filters.bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: filters.uniform_v.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&src_mip0),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&src_mip0),
                        },
                    ],
                });
                run_pass(
                    encoder,
                    &filters.pipeline_srgb,
                    &out_mip0,
                    &bg,
                    "filter_edge_pass",
                );
            }
            SpatialFilter::Emboss {
                strength,
                angle_deg,
                blend,
            } => {
                let rad = angle_deg.to_radians();
                let u = FilterUniforms {
                    mode: 5,
                    kernel_radius: 1,
                    flags: 0,
                    _pad: 0,
                    params: [strength, rad.cos(), rad.sin(), blend / 100.0],
                    weights: [[0.0; 4]; 8],
                };
                queue.write_buffer(&filters.uniform_v, 0, bytemuck::bytes_of(&u));
                let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("filter_emboss_bg"),
                    layout: &filters.bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: filters.uniform_v.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&src_mip0),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&src_mip0),
                        },
                    ],
                });
                run_pass(
                    encoder,
                    &filters.pipeline_srgb,
                    &out_mip0,
                    &bg,
                    "filter_emboss_pass",
                );
            }
        }

        if mip_count > 1 {
            Self::generate_mips(
                &self.mipmap_pipeline,
                &self.mipmap_bind_group_layout,
                device,
                encoder,
                &preview.output_texture,
                mip_count,
            );
        }
        preview.source_generation = self.source_generation;
        preview.applied_filter = Some(filter);
        true
    }

    /// Draws the viewport strictly clipped to `rect` inside `target_view`, lazily uploading
    /// visible LOD tiles up to the per-frame budget and returning whether more tiles remain.
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        queue: &wgpu::Queue,
        target_view: &wgpu::TextureView,
        rect: ViewportRect,
        transform: ViewportTransform,
    ) -> bool {
        if !rect.is_valid() {
            return false;
        }

        let color_adjust_active = !transform.color_adjust.is_identity();
        let (color_tone, color_balance, levels_in, levels_out) =
            transform.color_adjust.to_shader_uniforms();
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
            tile_lod: 1.0,
            _pad: 0.0,
            color_tone,
            color_balance,
            levels_in,
            levels_out,
        };
        queue.write_buffer(
            &self.uniform_buffer,
            0,
            bytemuck::bytes_of(&overview_uniforms),
        );

        let effective_filter = transform
            .spatial_filter
            .map(SpatialFilter::clamped)
            .filter(|f| !f.is_identity())
            .map(|f| {
                if self.tiled.is_some() {
                    f.scaled_for_proxy(self.overview_scale)
                } else {
                    f
                }
            });
        let use_filtered_preview = if self.has_image
            && let Some(filter) = effective_filter
        {
            self.ensure_filtered_preview(device, encoder, queue, filter)
        } else {
            false
        };

        let use_tiles = self.has_image
            && !use_filtered_preview
            && self.tiled.is_some()
            && transform.zoom > self.overview_scale;

        let mut visible_tiles: Vec<((u32, u32, u32), [u32; 4])> = Vec::new();
        let mut vector_detail_scissor: Option<[u32; 4]> = None;
        let mut overlay_scissor: Option<[u32; 4]> = None;
        let mut needs_more_tiles = false;

        if use_tiles
            || (self.has_image && (self.vector_detail.is_some() || self.overlay_patch.is_some()))
        {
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

            let vram_budget = self.effective_tile_vram_budget();
            if use_tiles && let Some(tiled) = &mut self.tiled {
                let img_w = self.image_size[0];
                let img_h = self.image_size[1];

                let img_vis_min_x = ((0.0 - tl_x) / transform.zoom).max(0.0);
                let img_vis_max_x = ((vp_w - tl_x) / transform.zoom).min(img_w as f32);
                let img_vis_min_y = ((0.0 - tl_y) / transform.zoom).max(0.0);
                let img_vis_max_y = ((vp_h - tl_y) / transform.zoom).min(img_h as f32);

                tiled.frame_counter += 1;
                let current_frame = tiled.frame_counter;
                let mut uploaded_bytes = 0usize;
                let mut uploaded_count = 0usize;

                struct VisibleTile {
                    gx: u32,
                    gy: u32,
                    scissor: [u32; 4],
                    dist_sq: f32,
                }
                let mut visible = Vec::new();
                if img_vis_max_x > img_vis_min_x && img_vis_max_y > img_vis_min_y {
                    let gx0 = ((img_vis_min_x.floor() as u32) / tiled.tile_step).min(tiled.cols);
                    let gx1 =
                        ((img_vis_max_x.ceil() as u32).div_ceil(tiled.tile_step)).min(tiled.cols);
                    let gy0 = ((img_vis_min_y.floor() as u32) / tiled.tile_step).min(tiled.rows);
                    let gy1 =
                        ((img_vis_max_y.ceil() as u32).div_ceil(tiled.tile_step)).min(tiled.rows);
                    let vp_cx = vp_w * 0.5;
                    let vp_cy = vp_h * 0.5;

                    for gy in gy0..gy1 {
                        let ty = gy * tiled.tile_step;
                        let tile_h = (img_h - ty).min(tiled.tile_step);
                        let s_min_y = tl_y + ty as f32 * transform.zoom;
                        let s_max_y = tl_y + (ty + tile_h) as f32 * transform.zoom;
                        let sc_y0 = s_min_y.floor().max(0.0);
                        let sc_y1 = s_max_y.ceil().min(vp_h);
                        if sc_y1 <= sc_y0 {
                            continue;
                        }
                        let tile_cy = (s_min_y + s_max_y) * 0.5 - vp_cy;

                        for gx in gx0..gx1 {
                            let tx = gx * tiled.tile_step;
                            let tile_w = (img_w - tx).min(tiled.tile_step);
                            let s_min_x = tl_x + tx as f32 * transform.zoom;
                            let s_max_x = tl_x + (tx + tile_w) as f32 * transform.zoom;
                            let sc_x0 = s_min_x.floor().max(0.0);
                            let sc_x1 = s_max_x.ceil().min(vp_w);
                            if sc_x1 <= sc_x0 {
                                continue;
                            }
                            let tile_cx = (s_min_x + s_max_x) * 0.5 - vp_cx;
                            visible.push(VisibleTile {
                                gx,
                                gy,
                                scissor: [
                                    rect.x + sc_x0 as u32,
                                    rect.y + sc_y0 as u32,
                                    (sc_x1 as u32 - sc_x0 as u32).max(1),
                                    (sc_y1 as u32 - sc_y0 as u32).max(1),
                                ],
                                dist_sq: tile_cx * tile_cx + tile_cy * tile_cy,
                            });
                        }
                    }
                }
                visible.sort_by(|a, b| a.dist_sq.total_cmp(&b.dist_sq));

                // Nearest-neighbor mode always samples full-resolution LOD 1 tiles to avoid box-averaged pixels.
                let mut lod = if transform.smooth && tiled.apron >= 16 && tiled.tile_step >= 1024 {
                    if transform.zoom >= 0.5 {
                        1
                    } else if transform.zoom >= 0.25 {
                        2
                    } else {
                        4
                    }
                } else {
                    1
                };
                if transform.smooth
                    && tiled.apron >= 16
                    && tiled.tile_step >= 1024
                    && !visible.is_empty()
                {
                    while lod * 2 <= tiled.apron / 2 {
                        let visible_vram = visible
                            .iter()
                            .map(|v| {
                                compute_tile_upload_spec(tiled, img_w, img_h, v.gx, v.gy, lod)
                                    .est_vram
                            })
                            .fold(0usize, |acc, b| acc.saturating_add(b));
                        if visible_vram <= vram_budget {
                            break;
                        }
                        lod *= 2;
                    }
                }

                for v in &visible {
                    let key = (v.gx, v.gy, lod);
                    if let Some(tile) = tiled.loaded.get_mut(&key) {
                        tile.last_used_frame = current_frame;
                    }
                }

                for v in &visible {
                    let key = (v.gx, v.gy, lod);
                    if !tiled.loaded.contains_key(&key) {
                        let spec = compute_tile_upload_spec(tiled, img_w, img_h, v.gx, v.gy, lod);
                        if spec.est_vram > vram_budget {
                            continue;
                        }
                        if uploaded_count > 0
                            && uploaded_bytes.saturating_add(spec.est_vram)
                                > TILE_UPLOAD_BUDGET_PER_FRAME_BYTES
                        {
                            let pinned_bytes: usize = tiled
                                .loaded
                                .values()
                                .filter(|t| t.last_used_frame == current_frame)
                                .map(|t| t.vram_bytes)
                                .sum();
                            if pinned_bytes.saturating_add(spec.est_vram) <= vram_budget {
                                needs_more_tiles = true;
                            }
                            continue;
                        }

                        while tiled.loaded_bytes.saturating_add(spec.est_vram) > vram_budget {
                            let victim = tiled
                                .loaded
                                .iter()
                                .filter(|(_, tile)| tile.last_used_frame < current_frame)
                                .min_by_key(|(_, tile)| tile.last_used_frame)
                                .map(|(&k, _)| k);
                            let Some(victim_key) = victim else {
                                break;
                            };
                            if let Some(removed) = tiled.loaded.remove(&victim_key) {
                                tiled.loaded_bytes =
                                    tiled.loaded_bytes.saturating_sub(removed.vram_bytes);
                            }
                        }
                        if tiled.loaded_bytes.saturating_add(spec.est_vram) > vram_budget {
                            continue;
                        }

                        let (tex_w, tex_h, tile_rgba) = extract_tile_rgba(
                            img_w,
                            img_h,
                            &tiled.source.rgba,
                            spec.copy_x0,
                            spec.copy_y0,
                            spec.copy_w,
                            spec.copy_h,
                            lod,
                        );
                        let tile_tex = Self::alloc_rgba_texture(
                            device,
                            "viewport_tile_texture",
                            tex_w,
                            tex_h,
                            spec.mips,
                        );
                        Self::write_mip_level(queue, &tile_tex, 0, tex_w, tex_h, &tile_rgba);
                        if spec.mips > 1 {
                            Self::generate_mips(
                                &self.mipmap_pipeline,
                                &self.mipmap_bind_group_layout,
                                device,
                                encoder,
                                &tile_tex,
                                spec.mips,
                            );
                        }
                        let tile_view =
                            tile_tex.create_view(&wgpu::TextureViewDescriptor::default());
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

                        tiled.loaded.insert(
                            key,
                            CachedGpuTile {
                                origin: [spec.tx, spec.ty],
                                size: [spec.tile_w, spec.tile_h],
                                apron: [spec.apron_l, spec.apron_t],
                                lod,
                                vram_bytes: spec.est_vram,
                                last_used_frame: current_frame,
                                _texture: tile_tex,
                                uniform_buffer: tile_uniform,
                                bind_group: tile_bg,
                            },
                        );
                        tiled.loaded_bytes += spec.est_vram;
                        uploaded_bytes += spec.est_vram;
                        uploaded_count += 1;
                    }

                    if let Some(tile) = tiled.loaded.get_mut(&key) {
                        tile.last_used_frame = current_frame;
                        let tile_uniforms = ViewportUniforms {
                            viewport_size: [vp_w, vp_h],
                            image_size: [self.image_size[0] as f32, self.image_size[1] as f32],
                            pan_offset: transform.pan_offset,
                            zoom: transform.zoom,
                            flags: base_flags | 8u32,
                            tile_origin: [tile.origin[0] as f32, tile.origin[1] as f32],
                            tile_size: [tile.size[0] as f32, tile.size[1] as f32],
                            tile_apron: [tile.apron[0] as f32, tile.apron[1] as f32],
                            tile_lod: tile.lod as f32,
                            _pad: 0.0,
                            color_tone,
                            color_balance,
                            levels_in,
                            levels_out,
                        };
                        queue.write_buffer(
                            &tile.uniform_buffer,
                            0,
                            bytemuck::bytes_of(&tile_uniforms),
                        );
                        visible_tiles.push((key, v.scissor));
                    }
                }

                while tiled.loaded_bytes > vram_budget {
                    let victim = tiled
                        .loaded
                        .iter()
                        .filter(|(_, tile)| tile.last_used_frame < current_frame)
                        .min_by_key(|(_, tile)| tile.last_used_frame)
                        .map(|(&key, _)| key);
                    let Some(victim_key) = victim else {
                        break;
                    };
                    if let Some(removed) = tiled.loaded.remove(&victim_key) {
                        tiled.loaded_bytes = tiled.loaded_bytes.saturating_sub(removed.vram_bytes);
                    }
                }
            }

            if self.has_image
                && let Some(detail) = &self.vector_detail
            {
                let s_min_x = tl_x + detail.origin[0] * transform.zoom;
                let s_min_y = tl_y + detail.origin[1] * transform.zoom;
                let s_max_x = tl_x + (detail.origin[0] + detail.size[0]) * transform.zoom;
                let s_max_y = tl_y + (detail.origin[1] + detail.size[1]) * transform.zoom;

                let sc_x0 = s_min_x.floor().clamp(0.0, vp_w);
                let sc_y0 = s_min_y.floor().clamp(0.0, vp_h);
                let sc_x1 = s_max_x.ceil().clamp(0.0, vp_w);
                let sc_y1 = s_max_y.ceil().clamp(0.0, vp_h);
                if sc_x1 > sc_x0 && sc_y1 > sc_y0 {
                    let detail_uniforms = ViewportUniforms {
                        viewport_size: [vp_w, vp_h],
                        image_size: [self.image_size[0] as f32, self.image_size[1] as f32],
                        pan_offset: transform.pan_offset,
                        zoom: transform.zoom,
                        flags: base_flags | 64u32,
                        tile_origin: detail.origin,
                        tile_size: detail.size,
                        tile_apron: [0.0, 0.0],
                        tile_lod: 1.0,
                        _pad: 0.0,
                        color_tone,
                        color_balance,
                        levels_in,
                        levels_out,
                    };
                    queue.write_buffer(
                        &detail.uniform_buffer,
                        0,
                        bytemuck::bytes_of(&detail_uniforms),
                    );
                    vector_detail_scissor = Some([
                        rect.x + sc_x0 as u32,
                        rect.y + sc_y0 as u32,
                        (sc_x1 as u32 - sc_x0 as u32).max(1),
                        (sc_y1 as u32 - sc_y0 as u32).max(1),
                    ]);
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
                        tile_lod: 1.0,
                        _pad: 0.0,
                        color_tone,
                        color_balance,
                        levels_in,
                        levels_out,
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
        let main_bg = if use_filtered_preview && let Some(preview) = &self.filtered_preview {
            &preview.viewport_bind_group
        } else {
            &self.bind_group
        };
        pass.set_bind_group(0, main_bg, &[]);
        pass.draw(0..3, 0..1);

        if let Some(tiled) = &self.tiled {
            for (key, scissor) in visible_tiles {
                if let Some(tile) = tiled.loaded.get(&key) {
                    let [sx, sy, sw, sh] = scissor;
                    pass.set_scissor_rect(sx, sy, sw, sh);
                    pass.set_bind_group(0, &tile.bind_group, &[]);
                    pass.draw(0..3, 0..1);
                }
            }
        }

        if let (Some(detail), Some([sx, sy, sw, sh])) = (&self.vector_detail, vector_detail_scissor)
        {
            pass.set_scissor_rect(sx, sy, sw, sh);
            pass.set_bind_group(0, &detail.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        if let (Some(patch), Some([sx, sy, sw, sh])) = (&self.overlay_patch, overlay_scissor) {
            pass.set_scissor_rect(sx, sy, sw, sh);
            pass.set_bind_group(0, &patch.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        needs_more_tiles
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
        downscale_rgba_premultiplied, extract_tile_rgba, fit_texture_dimensions,
        prepare_texture_pixels, zoom_around_cursor,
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

    #[test]
    fn downscale_opaque_fast_path_and_extract_tile_lods_are_accurate() {
        // Multi-threaded opaque path: 2048x2048 solid gradient -> 256x256.
        let src_w = 2048u32;
        let src_h = 2048u32;
        let mut big = vec![0u8; (src_w * src_h * 4) as usize];
        for (i, px) in big.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = (i % src_w as usize) as u8;
            let y = (i / src_w as usize) as u8;
            *px = [x, y, 120, 255];
        }
        let down = downscale_rgba_premultiplied(src_w, src_h, &big, 256, 256);
        assert_eq!(down.len(), 256 * 256 * 4);
        assert!(down.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
        assert_eq!(down[2], 120);

        // Alpha path: 4x4 with transparent half -> 2x2.
        let mut alpha_src = vec![0u8; 4 * 4 * 4];
        for y in 0..4usize {
            for x in 0..4usize {
                let idx = (y * 4 + x) * 4;
                if x < 2 {
                    alpha_src[idx..idx + 4].copy_from_slice(&[200, 100, 50, 255]);
                } else {
                    alpha_src[idx..idx + 4].copy_from_slice(&[0, 255, 0, 0]);
                }
            }
        }
        let alpha_down = downscale_rgba_premultiplied(4, 4, &alpha_src, 2, 2);
        assert_eq!(&alpha_down[0..4], &[200, 100, 50, 255]);
        assert_eq!(&alpha_down[4..8], &[0, 0, 0, 0]);

        // extract_tile_rgba across lod = 1, 2, 4 on an 8x8 tile.
        let tile_src: Vec<u8> = [80u8, 160, 240, 255].repeat(8 * 8);
        let (w1, h1, b1) = extract_tile_rgba(8, 8, &tile_src, 0, 0, 8, 8, 1);
        assert_eq!((w1, h1, b1.len()), (8, 8, 8 * 8 * 4));
        let (w2, h2, b2) = extract_tile_rgba(8, 8, &tile_src, 0, 0, 8, 8, 2);
        assert_eq!((w2, h2), (4, 4));
        assert_eq!(&b2[0..4], &[80, 160, 240, 255]);
        let (w4, h4, b4) = extract_tile_rgba(8, 8, &tile_src, 0, 0, 7, 5, 4);
        assert_eq!((w4, h4), (2, 2));
        assert_eq!(&b4[0..4], &[80, 160, 240, 255]);
    }
}
