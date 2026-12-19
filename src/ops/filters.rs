use crate::codec::DecodedFrame;

/// One-shot quick preset filter applied as a single undoable pixel edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickFilter {
    Negative,
    Sepia,
    AutoContrast,
    AutoLevels,
}

/// Interactive spatial filter kind selectable in the Filters panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpatialFilterKind {
    GaussianBlur,
    UnsharpMask,
    EdgeDetect,
    Emboss,
}

impl SpatialFilterKind {
    /// Short display label for buttons and tabs.
    pub fn label(self) -> &'static str {
        match self {
            Self::GaussianBlur => "Blur",
            Self::UnsharpMask => "Sharpen",
            Self::EdgeDetect => "Edge",
            Self::Emboss => "Emboss",
        }
    }

    /// Returns a sensible default `SpatialFilter` configuration for this filter kind.
    pub fn default_filter(self) -> SpatialFilter {
        match self {
            Self::GaussianBlur => SpatialFilter::GaussianBlur { radius: 2.0 },
            Self::UnsharpMask => SpatialFilter::UnsharpMask {
                amount: 100.0,
                radius: 1.5,
                threshold: 0,
            },
            Self::EdgeDetect => SpatialFilter::EdgeDetect {
                strength: 1.0,
                blend: 100.0,
                color: false,
            },
            Self::Emboss => SpatialFilter::Emboss {
                strength: 1.0,
                angle_deg: 135.0,
                blend: 100.0,
            },
        }
    }
}

/// Interactive spatial convolution filter with live GPU preview and matching CPU bake.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SpatialFilter {
    GaussianBlur {
        radius: f32,
    },
    UnsharpMask {
        amount: f32,
        radius: f32,
        threshold: u8,
    },
    EdgeDetect {
        strength: f32,
        blend: f32,
        color: bool,
    },
    Emboss {
        strength: f32,
        angle_deg: f32,
        blend: f32,
    },
}

impl SpatialFilter {
    /// Returns the filter kind discriminant.
    pub fn kind(self) -> SpatialFilterKind {
        match self {
            Self::GaussianBlur { .. } => SpatialFilterKind::GaussianBlur,
            Self::UnsharpMask { .. } => SpatialFilterKind::UnsharpMask,
            Self::EdgeDetect { .. } => SpatialFilterKind::EdgeDetect,
            Self::Emboss { .. } => SpatialFilterKind::Emboss,
        }
    }

    /// Sanitizes non-finite inputs and clamps parameters to valid UI ranges.
    pub fn clamped(self) -> Self {
        let sanitize = |v: f32, min: f32, max: f32, fallback: f32| -> f32 {
            if v.is_finite() {
                v.clamp(min, max)
            } else {
                fallback
            }
        };
        match self {
            Self::GaussianBlur { radius } => Self::GaussianBlur {
                radius: sanitize(radius, 0.0, 20.0, 2.0),
            },
            Self::UnsharpMask {
                amount,
                radius,
                threshold,
            } => Self::UnsharpMask {
                amount: sanitize(amount, 0.0, 300.0, 100.0),
                radius: sanitize(radius, 0.5, 10.0, 1.5),
                threshold: threshold.min(64),
            },
            Self::EdgeDetect {
                strength,
                blend,
                color,
            } => Self::EdgeDetect {
                strength: sanitize(strength, 0.2, 4.0, 1.0),
                blend: sanitize(blend, 0.0, 100.0, 100.0),
                color,
            },
            Self::Emboss {
                strength,
                angle_deg,
                blend,
            } => Self::Emboss {
                strength: sanitize(strength, 0.2, 4.0, 1.0),
                angle_deg: sanitize(angle_deg, -180.0, 180.0, 135.0),
                blend: sanitize(blend, 0.0, 100.0, 100.0),
            },
        }
    }

    /// Returns true when applying this filter leaves the image unchanged.
    pub fn is_identity(self) -> bool {
        match self.clamped() {
            Self::GaussianBlur { radius } => radius < 0.05,
            Self::UnsharpMask { amount, radius, .. } => amount < 0.5 || radius < 0.05,
            Self::EdgeDetect { blend, .. } => blend < 0.5,
            Self::Emboss { blend, .. } => blend < 0.5,
        }
    }

    /// Scales the blur radius by `scale` for downscaled overview proxy previews.
    pub fn scaled_for_proxy(self, scale: f32) -> Self {
        let s = scale.clamp(0.05, 1.0);
        match self.clamped() {
            Self::GaussianBlur { radius } => Self::GaussianBlur {
                radius: (radius * s).max(0.0),
            },
            Self::UnsharpMask {
                amount,
                radius,
                threshold,
            } => Self::UnsharpMask {
                amount,
                radius: (radius * s).clamp(0.5, 10.0),
                threshold,
            },
            other => other,
        }
    }
}

/// Computes normalized symmetric 1D Gaussian kernel weights for offsets `0..=half_width`.
///
/// Both the GPU shader and CPU bake share this exact weight table so preview and apply match.
pub fn gaussian_kernel_weights(radius: f32) -> (usize, [f32; 32]) {
    let mut weights = [0.0f32; 32];
    let r = if radius.is_finite() {
        radius.clamp(0.0, 20.0)
    } else {
        0.0
    };
    if r < 0.05 {
        weights[0] = 1.0;
        return (0, weights);
    }

    let sigma = (r * 0.5).max(0.15);
    let half = (sigma * 2.5).ceil().clamp(1.0, 31.0) as usize;
    let inv_two_sigma_sq = 1.0 / (2.0 * sigma * sigma);
    let mut sum = 0.0f32;
    for (i, w) in weights.iter_mut().enumerate().take(half + 1) {
        let d = i as f32;
        let val = (-d * d * inv_two_sigma_sq).exp();
        *w = val;
        sum += if i == 0 { val } else { 2.0 * val };
    }
    if sum > 0.0 {
        for w in weights.iter_mut().take(half + 1) {
            *w /= sum;
        }
    } else {
        weights[0] = 1.0;
        return (0, weights);
    }
    (half, weights)
}

fn validate_rgba_frame(frame: &DecodedFrame) -> Result<(usize, usize), String> {
    if frame.width == 0 || frame.height == 0 {
        return Err("source image has zero dimensions".to_owned());
    }
    let expected = (frame.width as usize)
        .checked_mul(frame.height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "source RGBA dimensions overflow".to_owned())?;
    if frame.rgba.len() != expected {
        return Err("source RGBA buffer length mismatch".to_owned());
    }
    Ok((frame.width as usize, frame.height as usize))
}

fn histogram_clipped_bounds(hist: &[u64; 256], total: u64) -> Option<(u8, u8)> {
    if total == 0 {
        return None;
    }
    let clip = total / 200; // 0.5% tail clipping
    let mut accum = 0u64;
    let mut lo = 0u8;
    for (i, &count) in hist.iter().enumerate() {
        accum += count;
        if accum > clip {
            lo = i as u8;
            break;
        }
    }
    accum = 0;
    let mut hi = 255u8;
    for (i, &count) in hist.iter().enumerate().rev() {
        accum += count;
        if accum > clip {
            hi = i as u8;
            break;
        }
    }
    if hi > lo { Some((lo, hi)) } else { None }
}

fn build_stretch_lut(lo: u8, hi: u8) -> [u8; 256] {
    if hi <= lo || (lo == 0 && hi == 255) {
        return std::array::from_fn(|i| i as u8);
    }
    let lo_f = f32::from(lo);
    let span = f32::from(hi - lo);
    std::array::from_fn(|i| {
        let v = ((i as f32 - lo_f) / span * 255.0).round();
        v.clamp(0.0, 255.0) as u8
    })
}

/// Computes clipped 0.5%–99.5% Rec. 709 luminance bounds `(black, white)` over visible pixels.
pub fn compute_auto_contrast_bounds(rgba: &[u8]) -> Option<(u8, u8)> {
    let mut hist = [0u64; 256];
    let mut total = 0u64;
    for px in rgba.as_chunks::<4>().0 {
        if px[3] == 0 {
            continue;
        }
        let luma =
            (0.2126 * f32::from(px[0]) + 0.7152 * f32::from(px[1]) + 0.0722 * f32::from(px[2]))
                .round()
                .clamp(0.0, 255.0) as usize;
        hist[luma] += 1;
        total += 1;
    }
    histogram_clipped_bounds(&hist, total)
}

/// Computes independent per-channel clipped 0.5%–99.5% bounds over visible pixels.
pub fn compute_auto_levels_bounds(rgba: &[u8]) -> Option<[(u8, u8); 3]> {
    let mut hists = [[0u64; 256]; 3];
    let mut total = 0u64;
    for px in rgba.as_chunks::<4>().0 {
        if px[3] == 0 {
            continue;
        }
        hists[0][px[0] as usize] += 1;
        hists[1][px[1] as usize] += 1;
        hists[2][px[2] as usize] += 1;
        total += 1;
    }
    if total == 0 {
        return None;
    }
    let bounds = [
        histogram_clipped_bounds(&hists[0], total).unwrap_or((0, 255)),
        histogram_clipped_bounds(&hists[1], total).unwrap_or((0, 255)),
        histogram_clipped_bounds(&hists[2], total).unwrap_or((0, 255)),
    ];
    Some(bounds)
}

/// Inverts RGB channels (`255 - c`) while preserving alpha and leaving fully transparent pixels untouched.
pub fn apply_negative_rgba(frame: &DecodedFrame) -> Result<DecodedFrame, String> {
    validate_rgba_frame(frame)?;
    let mut out = frame.rgba.clone();
    for px in out.as_chunks_mut::<4>().0 {
        if px[3] == 0 {
            continue;
        }
        px[0] = 255 - px[0];
        px[1] = 255 - px[1];
        px[2] = 255 - px[2];
    }
    Ok(DecodedFrame {
        width: frame.width,
        height: frame.height,
        rgba: out,
        delay: frame.delay,
    })
}

/// Applies a warm photographic sepia tone matrix while preserving alpha.
pub fn apply_sepia_rgba(frame: &DecodedFrame) -> Result<DecodedFrame, String> {
    validate_rgba_frame(frame)?;
    let mut out = frame.rgba.clone();
    for px in out.as_chunks_mut::<4>().0 {
        if px[3] == 0 {
            continue;
        }
        let r = f32::from(px[0]);
        let g = f32::from(px[1]);
        let b = f32::from(px[2]);
        px[0] = (0.393 * r + 0.769 * g + 0.189 * b)
            .round()
            .clamp(0.0, 255.0) as u8;
        px[1] = (0.349 * r + 0.686 * g + 0.168 * b)
            .round()
            .clamp(0.0, 255.0) as u8;
        px[2] = (0.272 * r + 0.534 * g + 0.131 * b)
            .round()
            .clamp(0.0, 255.0) as u8;
    }
    Ok(DecodedFrame {
        width: frame.width,
        height: frame.height,
        rgba: out,
        delay: frame.delay,
    })
}

/// Stretches all RGB channels uniformly using clipped luminance bounds, preserving color balance.
pub fn apply_auto_contrast_rgba(frame: &DecodedFrame) -> Result<DecodedFrame, String> {
    validate_rgba_frame(frame)?;
    let Some((lo, hi)) = compute_auto_contrast_bounds(&frame.rgba) else {
        return Ok(frame.clone());
    };
    if lo == 0 && hi == 255 {
        return Ok(frame.clone());
    }
    let lut = build_stretch_lut(lo, hi);
    let mut out = frame.rgba.clone();
    for px in out.as_chunks_mut::<4>().0 {
        if px[3] == 0 {
            continue;
        }
        px[0] = lut[px[0] as usize];
        px[1] = lut[px[1] as usize];
        px[2] = lut[px[2] as usize];
    }
    Ok(DecodedFrame {
        width: frame.width,
        height: frame.height,
        rgba: out,
        delay: frame.delay,
    })
}

/// Stretches R, G, and B channels independently using clipped per-channel histograms.
pub fn apply_auto_levels_rgba(frame: &DecodedFrame) -> Result<DecodedFrame, String> {
    validate_rgba_frame(frame)?;
    let Some(bounds) = compute_auto_levels_bounds(&frame.rgba) else {
        return Ok(frame.clone());
    };
    if bounds.iter().all(|&(lo, hi)| lo == 0 && hi == 255) {
        return Ok(frame.clone());
    }
    let luts = [
        build_stretch_lut(bounds[0].0, bounds[0].1),
        build_stretch_lut(bounds[1].0, bounds[1].1),
        build_stretch_lut(bounds[2].0, bounds[2].1),
    ];
    let mut out = frame.rgba.clone();
    for px in out.as_chunks_mut::<4>().0 {
        if px[3] == 0 {
            continue;
        }
        px[0] = luts[0][px[0] as usize];
        px[1] = luts[1][px[1] as usize];
        px[2] = luts[2][px[2] as usize];
    }
    Ok(DecodedFrame {
        width: frame.width,
        height: frame.height,
        rgba: out,
        delay: frame.delay,
    })
}

/// Applies a one-shot [`QuickFilter`] preset across `frame`.
pub fn apply_quick_filter_rgba(
    frame: &DecodedFrame,
    filter: QuickFilter,
) -> Result<DecodedFrame, String> {
    match filter {
        QuickFilter::Negative => apply_negative_rgba(frame),
        QuickFilter::Sepia => apply_sepia_rgba(frame),
        QuickFilter::AutoContrast => apply_auto_contrast_rgba(frame),
        QuickFilter::AutoLevels => apply_auto_levels_rgba(frame),
    }
}

fn worker_thread_count(width: usize, height: usize) -> usize {
    if width.saturating_mul(height) >= 250_000 && height >= 32 {
        std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 8))
            .unwrap_or(1)
            .min(height)
    } else {
        1
    }
}

fn gaussian_blur_premul_srgb(
    width: usize,
    height: usize,
    rgba: &[u8],
    radius: f32,
) -> Vec<[f32; 4]> {
    let (half, weights) = gaussian_kernel_weights(radius);
    let len = width * height;
    let mut src = vec![[0.0f32; 4]; len];
    for (dst, px) in src.iter_mut().zip(rgba.as_chunks::<4>().0) {
        let a = f32::from(px[3]) / 255.0;
        *dst = [
            (f32::from(px[0]) / 255.0) * a,
            (f32::from(px[1]) / 255.0) * a,
            (f32::from(px[2]) / 255.0) * a,
            a,
        ];
    }
    if half == 0 {
        return src;
    }

    let mut temp = vec![[0.0f32; 4]; len];
    let mut out = vec![[0.0f32; 4]; len];
    let threads = worker_thread_count(width, height);
    let max_x = (width - 1) as isize;
    let max_y = (height - 1) as isize;

    let run_h_band = |y_start: usize, y_end: usize, dst_band: &mut [[f32; 4]]| {
        for (local_y, y) in (y_start..y_end).enumerate() {
            let src_row = &src[y * width..(y + 1) * width];
            let dst_row = &mut dst_band[local_y * width..(local_y + 1) * width];
            for (x, out_px) in dst_row.iter_mut().enumerate() {
                let c = src_row[x];
                let w0 = weights[0];
                let mut acc = [c[0] * w0, c[1] * w0, c[2] * w0, c[3] * w0];
                let xi = x as isize;
                for (k, &wk) in weights.iter().enumerate().take(half + 1).skip(1) {
                    let ki = k as isize;
                    let xl = (xi - ki).clamp(0, max_x) as usize;
                    let xr = (xi + ki).clamp(0, max_x) as usize;
                    let pl = src_row[xl];
                    let pr = src_row[xr];
                    acc[0] += (pl[0] + pr[0]) * wk;
                    acc[1] += (pl[1] + pr[1]) * wk;
                    acc[2] += (pl[2] + pr[2]) * wk;
                    acc[3] += (pl[3] + pr[3]) * wk;
                }
                *out_px = acc;
            }
        }
    };

    if threads <= 1 {
        run_h_band(0, height, &mut temp);
    } else {
        let rows_per = height.div_ceil(threads);
        std::thread::scope(|scope| {
            for (band_idx, band) in temp.chunks_mut(rows_per * width).enumerate() {
                let y_start = band_idx * rows_per;
                let y_end = y_start + band.len() / width;
                scope.spawn(move || run_h_band(y_start, y_end, band));
            }
        });
    }

    let run_v_band = |y_start: usize, y_end: usize, dst_band: &mut [[f32; 4]]| {
        for (local_y, y) in (y_start..y_end).enumerate() {
            let dst_row = &mut dst_band[local_y * width..(local_y + 1) * width];
            let yi = y as isize;
            let row_c = &temp[y * width..(y + 1) * width];
            let w0 = weights[0];
            for (out_px, c) in dst_row.iter_mut().zip(row_c.iter()) {
                *out_px = [c[0] * w0, c[1] * w0, c[2] * w0, c[3] * w0];
            }
            for (k, &wk) in weights.iter().enumerate().take(half + 1).skip(1) {
                let ki = k as isize;
                let yt = (yi - ki).clamp(0, max_y) as usize;
                let yb = (yi + ki).clamp(0, max_y) as usize;
                let row_t = &temp[yt * width..(yt + 1) * width];
                let row_b = &temp[yb * width..(yb + 1) * width];
                for ((out_px, pt), pb) in dst_row.iter_mut().zip(row_t.iter()).zip(row_b.iter()) {
                    out_px[0] += (pt[0] + pb[0]) * wk;
                    out_px[1] += (pt[1] + pb[1]) * wk;
                    out_px[2] += (pt[2] + pb[2]) * wk;
                    out_px[3] += (pt[3] + pb[3]) * wk;
                }
            }
        }
    };

    if threads <= 1 {
        run_v_band(0, height, &mut out);
    } else {
        let rows_per = height.div_ceil(threads);
        std::thread::scope(|scope| {
            for (band_idx, band) in out.chunks_mut(rows_per * width).enumerate() {
                let y_start = band_idx * rows_per;
                let y_end = y_start + band.len() / width;
                scope.spawn(move || run_v_band(y_start, y_end, band));
            }
        });
    }

    out
}

fn premul_srgb_at(rgba: &[u8], width: usize, x: usize, y: usize) -> [f32; 3] {
    let i = (y * width + x) * 4;
    let a = f32::from(rgba[i + 3]) / 255.0;
    [
        (f32::from(rgba[i]) / 255.0) * a,
        (f32::from(rgba[i + 1]) / 255.0) * a,
        (f32::from(rgba[i + 2]) / 255.0) * a,
    ]
}

fn luma_srgb_at(rgba: &[u8], width: usize, x: usize, y: usize) -> f32 {
    let p = premul_srgb_at(rgba, width, x, y);
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

fn run_edge_detect(
    width: usize,
    height: usize,
    rgba: &[u8],
    strength: f32,
    blend: f32,
    color: bool,
) -> Vec<u8> {
    let blend_f = (blend / 100.0).clamp(0.0, 1.0);
    let max_x = (width - 1) as isize;
    let max_y = (height - 1) as isize;
    let mut out = vec![0u8; width * height * 4];
    let threads = worker_thread_count(width, height);

    let run_band = |y_start: usize, y_end: usize, dst_band: &mut [u8]| {
        for (local_y, y) in (y_start..y_end).enumerate() {
            let yi = y as isize;
            let y0 = (yi - 1).clamp(0, max_y) as usize;
            let y1 = y;
            let y2 = (yi + 1).clamp(0, max_y) as usize;
            let dst_row = &mut dst_band[local_y * width * 4..(local_y + 1) * width * 4];
            for x in 0..width {
                let src_i = (y * width + x) * 4;
                let a = rgba[src_i + 3];
                let dst_i = x * 4;
                if a == 0 {
                    dst_row[dst_i..dst_i + 4].copy_from_slice(&[0, 0, 0, 0]);
                    continue;
                }
                let xi = x as isize;
                let x0 = (xi - 1).clamp(0, max_x) as usize;
                let x1 = x;
                let x2 = (xi + 1).clamp(0, max_x) as usize;

                let edge = if color {
                    let p00 = premul_srgb_at(rgba, width, x0, y0);
                    let p10 = premul_srgb_at(rgba, width, x1, y0);
                    let p20 = premul_srgb_at(rgba, width, x2, y0);
                    let p01 = premul_srgb_at(rgba, width, x0, y1);
                    let p21 = premul_srgb_at(rgba, width, x2, y1);
                    let p02 = premul_srgb_at(rgba, width, x0, y2);
                    let p12 = premul_srgb_at(rgba, width, x1, y2);
                    let p22 = premul_srgb_at(rgba, width, x2, y2);
                    std::array::from_fn(|ch| {
                        let gx = (-p00[ch] + p20[ch])
                            + 2.0 * (-p01[ch] + p21[ch])
                            + (-p02[ch] + p22[ch]);
                        let gy = (-p00[ch] - 2.0 * p10[ch] - p20[ch])
                            + (p02[ch] + 2.0 * p12[ch] + p22[ch]);
                        ((gx * gx + gy * gy).sqrt() * strength).clamp(0.0, 1.0)
                    })
                } else {
                    let p00 = luma_srgb_at(rgba, width, x0, y0);
                    let p10 = luma_srgb_at(rgba, width, x1, y0);
                    let p20 = luma_srgb_at(rgba, width, x2, y0);
                    let p01 = luma_srgb_at(rgba, width, x0, y1);
                    let p21 = luma_srgb_at(rgba, width, x2, y1);
                    let p02 = luma_srgb_at(rgba, width, x0, y2);
                    let p12 = luma_srgb_at(rgba, width, x1, y2);
                    let p22 = luma_srgb_at(rgba, width, x2, y2);
                    let gx = (-p00 + p20) + 2.0 * (-p01 + p21) + (-p02 + p22);
                    let gy = (-p00 - 2.0 * p10 - p20) + (p02 + 2.0 * p12 + p22);
                    let mag = ((gx * gx + gy * gy).sqrt() * strength).clamp(0.0, 1.0);
                    [mag, mag, mag]
                };

                let orig = [
                    f32::from(rgba[src_i]) / 255.0,
                    f32::from(rgba[src_i + 1]) / 255.0,
                    f32::from(rgba[src_i + 2]) / 255.0,
                ];
                for ch in 0..3 {
                    let v = orig[ch] + (edge[ch] - orig[ch]) * blend_f;
                    dst_row[dst_i + ch] = (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                }
                dst_row[dst_i + 3] = a;
            }
        }
    };

    if threads <= 1 {
        run_band(0, height, &mut out);
    } else {
        let rows_per = height.div_ceil(threads);
        let row_bytes = width * 4;
        std::thread::scope(|scope| {
            for (band_idx, band) in out.chunks_mut(rows_per * row_bytes).enumerate() {
                let y_start = band_idx * rows_per;
                let y_end = y_start + band.len() / row_bytes;
                scope.spawn(move || run_band(y_start, y_end, band));
            }
        });
    }

    out
}

fn run_emboss(
    width: usize,
    height: usize,
    rgba: &[u8],
    strength: f32,
    angle_deg: f32,
    blend: f32,
) -> Vec<u8> {
    let blend_f = (blend / 100.0).clamp(0.0, 1.0);
    let rad = angle_deg.to_radians();
    let cos_a = rad.cos();
    let sin_a = rad.sin();
    let max_x = (width - 1) as isize;
    let max_y = (height - 1) as isize;
    let mut out = vec![0u8; width * height * 4];
    let threads = worker_thread_count(width, height);

    let run_band = |y_start: usize, y_end: usize, dst_band: &mut [u8]| {
        for (local_y, y) in (y_start..y_end).enumerate() {
            let yi = y as isize;
            let y0 = (yi - 1).clamp(0, max_y) as usize;
            let y1 = y;
            let y2 = (yi + 1).clamp(0, max_y) as usize;
            let dst_row = &mut dst_band[local_y * width * 4..(local_y + 1) * width * 4];
            for x in 0..width {
                let src_i = (y * width + x) * 4;
                let a = rgba[src_i + 3];
                let dst_i = x * 4;
                if a == 0 {
                    dst_row[dst_i..dst_i + 4].copy_from_slice(&[0, 0, 0, 0]);
                    continue;
                }
                let xi = x as isize;
                let x0 = (xi - 1).clamp(0, max_x) as usize;
                let x1 = x;
                let x2 = (xi + 1).clamp(0, max_x) as usize;

                let p00 = luma_srgb_at(rgba, width, x0, y0);
                let p10 = luma_srgb_at(rgba, width, x1, y0);
                let p20 = luma_srgb_at(rgba, width, x2, y0);
                let p01 = luma_srgb_at(rgba, width, x0, y1);
                let p21 = luma_srgb_at(rgba, width, x2, y1);
                let p02 = luma_srgb_at(rgba, width, x0, y2);
                let p12 = luma_srgb_at(rgba, width, x1, y2);
                let p22 = luma_srgb_at(rgba, width, x2, y2);

                let gx = (-p00 + p20) + 2.0 * (-p01 + p21) + (-p02 + p22);
                let gy = (-p00 - 2.0 * p10 - p20) + (p02 + 2.0 * p12 + p22);
                let dir = -gx * cos_a + gy * sin_a;
                let relief = (0.5 + dir * 0.25 * strength).clamp(0.0, 1.0);

                let orig = [
                    f32::from(rgba[src_i]) / 255.0,
                    f32::from(rgba[src_i + 1]) / 255.0,
                    f32::from(rgba[src_i + 2]) / 255.0,
                ];
                for ch in 0..3 {
                    let v = orig[ch] + (relief - orig[ch]) * blend_f;
                    dst_row[dst_i + ch] = (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                }
                dst_row[dst_i + 3] = a;
            }
        }
    };

    if threads <= 1 {
        run_band(0, height, &mut out);
    } else {
        let rows_per = height.div_ceil(threads);
        let row_bytes = width * 4;
        std::thread::scope(|scope| {
            for (band_idx, band) in out.chunks_mut(rows_per * row_bytes).enumerate() {
                let y_start = band_idx * rows_per;
                let y_end = y_start + band.len() / row_bytes;
                scope.spawn(move || run_band(y_start, y_end, band));
            }
        });
    }

    out
}

/// Applies `filter` across `frame` on the CPU, matching the live GPU filter shader.
pub fn apply_spatial_filter_rgba(
    frame: &DecodedFrame,
    filter: SpatialFilter,
) -> Result<DecodedFrame, String> {
    let (width, height) = validate_rgba_frame(frame)?;
    let filter = filter.clamped();
    if filter.is_identity() {
        return Ok(frame.clone());
    }

    let out = match filter {
        SpatialFilter::GaussianBlur { radius } => {
            let blurred = gaussian_blur_premul_srgb(width, height, &frame.rgba, radius);
            let mut rgba = vec![0u8; width * height * 4];
            for (dst, p) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(blurred.iter()) {
                let a = p[3].clamp(0.0, 1.0);
                if a <= 1e-6 {
                    *dst = [0, 0, 0, 0];
                } else {
                    *dst = [
                        ((p[0] / a).clamp(0.0, 1.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
                        ((p[1] / a).clamp(0.0, 1.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
                        ((p[2] / a).clamp(0.0, 1.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
                        (a * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
                    ];
                }
            }
            rgba
        }
        SpatialFilter::UnsharpMask {
            amount,
            radius,
            threshold,
        } => {
            let blurred = gaussian_blur_premul_srgb(width, height, &frame.rgba, radius);
            let gain = amount / 100.0;
            let thresh = f32::from(threshold) / 255.0;
            let mut rgba = frame.rgba.clone();
            for (dst, blur) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(blurred.iter()) {
                let orig_a = dst[3];
                if orig_a == 0 {
                    continue;
                }
                let ba = blur[3].clamp(0.0, 1.0);
                let orig = [
                    f32::from(dst[0]) / 255.0,
                    f32::from(dst[1]) / 255.0,
                    f32::from(dst[2]) / 255.0,
                ];
                let blur_rgb = if ba <= 1e-6 {
                    orig
                } else {
                    [
                        (blur[0] / ba).clamp(0.0, 1.0),
                        (blur[1] / ba).clamp(0.0, 1.0),
                        (blur[2] / ba).clamp(0.0, 1.0),
                    ]
                };
                for ch in 0..3 {
                    let diff = orig[ch] - blur_rgb[ch];
                    let excess = (diff.abs() - thresh).max(0.0);
                    let val = (orig[ch] + diff.signum() * excess * gain).clamp(0.0, 1.0);
                    dst[ch] = (val * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                }
                dst[3] = orig_a;
            }
            rgba
        }
        SpatialFilter::EdgeDetect {
            strength,
            blend,
            color,
        } => run_edge_detect(width, height, &frame.rgba, strength, blend, color),
        SpatialFilter::Emboss {
            strength,
            angle_deg,
            blend,
        } => run_emboss(width, height, &frame.rgba, strength, angle_deg, blend),
    };

    Ok(DecodedFrame {
        width: frame.width,
        height: frame.height,
        rgba: out,
        delay: frame.delay,
    })
}

/// Bakes `filter` into tightly packed RGBA8 pixels in-place when dimensions are valid.
pub fn bake_spatial_filter_rgba_in_place(
    width: u32,
    height: u32,
    rgba: &mut [u8],
    filter: SpatialFilter,
) {
    if filter.is_identity() {
        return;
    }
    let frame = DecodedFrame {
        width,
        height,
        rgba: rgba.to_vec(),
        delay: std::time::Duration::ZERO,
    };
    if let Ok(baked) = apply_spatial_filter_rgba(&frame, filter) {
        rgba.copy_from_slice(&baked.rgba);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::codec::DecodedFrame;

    use super::{
        SpatialFilter, apply_auto_contrast_rgba, apply_auto_levels_rgba, apply_negative_rgba,
        apply_sepia_rgba, apply_spatial_filter_rgba, gaussian_kernel_weights,
    };

    fn make_frame(width: u32, height: u32, rgba: Vec<u8>) -> DecodedFrame {
        DecodedFrame {
            width,
            height,
            rgba,
            delay: Duration::from_millis(40),
        }
    }

    #[test]
    fn quick_presets_negative_and_sepia_preserve_alpha_and_invariants() {
        let frame = make_frame(
            3,
            1,
            vec![
                200, 100, 40, 255, // warm color
                50, 150, 220, 180, // semi-transparent cool color
                90, 80, 70, 0, // fully transparent
            ],
        );

        let inv = apply_negative_rgba(&frame).expect("negative");
        assert_eq!(&inv.rgba[0..4], &[55, 155, 215, 255]);
        assert_eq!(&inv.rgba[4..8], &[205, 105, 35, 180]);
        assert_eq!(&inv.rgba[8..12], &[90, 80, 70, 0]);
        let inv2 = apply_negative_rgba(&inv).expect("double negative");
        assert_eq!(inv2.rgba, frame.rgba);

        let sepia = apply_sepia_rgba(&frame).expect("sepia");
        // Sepia warms tones so R >= G >= B on visible pixels, while preserving alpha & transparent pixels.
        assert!(sepia.rgba[0] >= sepia.rgba[1] && sepia.rgba[1] >= sepia.rgba[2]);
        assert_eq!(sepia.rgba[3], 255);
        assert!(sepia.rgba[4] >= sepia.rgba[5] && sepia.rgba[5] >= sepia.rgba[6]);
        assert_eq!(sepia.rgba[7], 180);
        assert_eq!(&sepia.rgba[8..12], &[90, 80, 70, 0]);
    }

    #[test]
    fn auto_contrast_preserves_tint_while_auto_levels_neutralizes_color_cast() {
        // Low-contrast image with a strong blue tint: R in [60, 140], G in [60, 140], B in [110, 190].
        let mut rgba = Vec::new();
        for i in 0..100u8 {
            let t = i as f32 / 99.0;
            let r = (60.0 + t * 80.0).round() as u8;
            let g = (60.0 + t * 80.0).round() as u8;
            let b = (110.0 + t * 80.0).round() as u8;
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
        let frame = make_frame(10, 10, rgba);

        let ac = apply_auto_contrast_rgba(&frame).expect("auto contrast");
        let first_ac = &ac.rgba[0..4];
        let last_ac = &ac.rgba[99 * 4..100 * 4];
        // Auto-contrast expands dynamic range while keeping B > R (color cast preserved).
        assert!(last_ac[0] > 200);
        assert!(first_ac[2] > first_ac[0]);

        let al = apply_auto_levels_rgba(&frame).expect("auto levels");
        let first_al = &al.rgba[0..4];
        let last_al = &al.rgba[99 * 4..100 * 4];
        // Auto-levels stretches each channel to [0, 255], neutralizing the blue offset.
        assert_eq!(first_al[0], 0);
        assert_eq!(first_al[1], 0);
        assert_eq!(first_al[2], 0);
        assert_eq!(last_al[0], 255);
        assert_eq!(last_al[1], 255);
        assert_eq!(last_al[2], 255);

        // Solid-color and transparent images must be safe no-ops.
        let solid = make_frame(4, 4, [120, 120, 120, 255].repeat(16));
        assert_eq!(apply_auto_contrast_rgba(&solid).unwrap().rgba, solid.rgba);
        assert_eq!(apply_auto_levels_rgba(&solid).unwrap().rgba, solid.rgba);

        let empty = make_frame(4, 4, [50, 100, 150, 0].repeat(16));
        assert_eq!(apply_auto_contrast_rgba(&empty).unwrap().rgba, empty.rgba);
        assert_eq!(apply_auto_levels_rgba(&empty).unwrap().rgba, empty.rgba);
    }

    #[test]
    fn spatial_filters_verify_blur_sharpen_edge_and_emboss_invariants() {
        let (half, weights) = gaussian_kernel_weights(4.0);
        assert!((1..=31).contains(&half));
        let sum = weights[0] + 2.0 * weights[1..=half].iter().sum::<f32>();
        assert!((sum - 1.0).abs() < 1e-5);

        // 16x16 high-contrast vertical step edge: left dark (40), right bright (220).
        let w = 16u32;
        let h = 16u32;
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _y in 0..h {
            for x in 0..w {
                let v = if x < 8 { 40 } else { 220 };
                rgba.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let step_frame = make_frame(w, h, rgba);

        // Gaussian blur smooths across the edge (x=7 lifts > 40, x=8 drops < 220) while far interior stays constant.
        let blurred =
            apply_spatial_filter_rgba(&step_frame, SpatialFilter::GaussianBlur { radius: 3.0 })
                .expect("blur");
        let px_at = |f: &DecodedFrame, x: u32, y: u32| -> [u8; 4] {
            let i = ((y * f.width + x) * 4) as usize;
            [f.rgba[i], f.rgba[i + 1], f.rgba[i + 2], f.rgba[i + 3]]
        };
        assert!(px_at(&blurred, 7, 8)[0] > 40 && px_at(&blurred, 7, 8)[0] < 220);
        assert!(px_at(&blurred, 8, 8)[0] < 220 && px_at(&blurred, 8, 8)[0] > 40);
        assert_eq!(px_at(&blurred, 0, 8)[0], 40);
        assert_eq!(px_at(&blurred, 15, 8)[0], 220);

        // Unsharp mask boosts contrast at the edge (x=7 drops below 40, x=8 rises above 220).
        let sharp = apply_spatial_filter_rgba(
            &step_frame,
            SpatialFilter::UnsharpMask {
                amount: 150.0,
                radius: 2.0,
                threshold: 0,
            },
        )
        .expect("usm");
        assert!(px_at(&sharp, 7, 8)[0] < 40);
        assert!(px_at(&sharp, 8, 8)[0] > 220);

        // High threshold suppresses sharpening on subtle steps (e.g. 10-level edge with threshold 20).
        let mut subtle_rgba = Vec::with_capacity((w * h * 4) as usize);
        for _y in 0..h {
            for x in 0..w {
                let v = if x < 8 { 120 } else { 130 };
                subtle_rgba.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let subtle_frame = make_frame(w, h, subtle_rgba);
        let gated = apply_spatial_filter_rgba(
            &subtle_frame,
            SpatialFilter::UnsharpMask {
                amount: 200.0,
                radius: 2.0,
                threshold: 20,
            },
        )
        .expect("usm threshold");
        assert_eq!(gated.rgba, subtle_frame.rgba);

        // Edge detect produces near-zero in flat regions and bright lines along the step edge.
        let edges = apply_spatial_filter_rgba(
            &step_frame,
            SpatialFilter::EdgeDetect {
                strength: 1.0,
                blend: 100.0,
                color: false,
            },
        )
        .expect("edge");
        assert_eq!(px_at(&edges, 2, 8)[0], 0);
        assert_eq!(px_at(&edges, 13, 8)[0], 0);
        assert!(px_at(&edges, 7, 8)[0] > 200);
        assert!(px_at(&edges, 8, 8)[0] > 200);

        // Emboss outputs neutral mid-gray (128) in flat regions and bright relief along a left-lit rising edge (135°).
        let embossed = apply_spatial_filter_rgba(
            &step_frame,
            SpatialFilter::Emboss {
                strength: 1.0,
                angle_deg: 135.0,
                blend: 100.0,
            },
        )
        .expect("emboss");
        assert_eq!(px_at(&embossed, 2, 8)[0], 128);
        assert_eq!(px_at(&embossed, 13, 8)[0], 128);
        assert!(px_at(&embossed, 7, 8)[0] > 180);
    }
}
