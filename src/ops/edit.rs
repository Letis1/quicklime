use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use image::RgbaImage;
use image::imageops::{self, FilterType};

use crate::codec::{DecodedFrame, MAX_DECODED_IMAGE_BYTES};

fn srgb_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        std::array::from_fn(|i| {
            let s = i as f32 / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        })
    })
}

fn linear_to_srgb_u8(v: f32) -> u8 {
    let clamped = v.clamp(0.0, 1.0);
    let s = if clamped <= 0.003_130_8 {
        clamped * 12.92
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

/// Converts an sRGB pixel to Rec. 709 monochrome luminance matching GPU sRGB rendering.
pub fn srgb_rgb_to_luma_u8(r: u8, g: u8, b: u8) -> u8 {
    if r == g && g == b {
        return r;
    }
    let lut = srgb_to_linear_lut();
    let luma_lin = 0.2126 * lut[r as usize] + 0.7152 * lut[g as usize] + 0.0722 * lut[b as usize];
    linear_to_srgb_u8(luma_lin)
}

/// Converts tightly packed RGBA8 pixels in-place to monochrome Rec. 709 while preserving alpha.
pub fn bake_monochrome_rgba(rgba: &mut [u8]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let y = srgb_rgb_to_luma_u8(px[0], px[1], px[2]);
        px[0] = y;
        px[1] = y;
        px[2] = y;
    }
}

/// Returns `true` when every pixel in tightly packed RGBA8 bytes already has equal RGB channels.
pub fn is_rgba_monochrome(rgba: &[u8]) -> bool {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .all(|px| px[0] == px[1] && px[1] == px[2])
}

/// Returns a monochrome Rec. 709 copy of `frame`, preserving dimensions, alpha, and frame delay.
pub fn apply_monochrome_rgba(frame: &DecodedFrame) -> DecodedFrame {
    let mut rgba = frame.rgba.clone();
    bake_monochrome_rgba(&mut rgba);
    DecodedFrame {
        width: frame.width,
        height: frame.height,
        rgba,
        delay: frame.delay,
    }
}

/// Real-time sRGB color, levels, tone, and RGB channel balance adjustments.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorAdjustments {
    pub brightness: f32,
    pub contrast: f32,
    pub gamma: f32,
    pub hue: f32,
    pub saturation: f32,
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    pub levels_in_black: f32,
    pub levels_midtone: f32,
    pub levels_in_white: f32,
    pub levels_out_black: f32,
    pub levels_out_white: f32,
}

impl ColorAdjustments {
    pub const IDENTITY: Self = Self {
        brightness: 0.0,
        contrast: 0.0,
        gamma: 1.0,
        hue: 0.0,
        saturation: 0.0,
        red: 0.0,
        green: 0.0,
        blue: 0.0,
        levels_in_black: 0.0,
        levels_midtone: 1.0,
        levels_in_white: 255.0,
        levels_out_black: 0.0,
        levels_out_white: 255.0,
    };

    /// Returns true when the Levels parameters are within tolerance of neutral.
    pub fn is_levels_identity(self) -> bool {
        let a = self.clamped();
        a.levels_in_black.abs() < 1e-4
            && (a.levels_midtone - 1.0).abs() < 1e-4
            && (a.levels_in_white - 255.0).abs() < 1e-4
            && a.levels_out_black.abs() < 1e-4
            && (a.levels_out_white - 255.0).abs() < 1e-4
    }

    /// Returns true when all adjustments are within floating-point tolerance of neutral.
    pub fn is_identity(self) -> bool {
        let a = self.clamped();
        a.brightness.abs() < 1e-4
            && a.contrast.abs() < 1e-4
            && (a.gamma - 1.0).abs() < 1e-4
            && a.hue.abs() < 1e-4
            && a.saturation.abs() < 1e-4
            && a.red.abs() < 1e-4
            && a.green.abs() < 1e-4
            && a.blue.abs() < 1e-4
            && a.levels_in_black.abs() < 1e-4
            && (a.levels_midtone - 1.0).abs() < 1e-4
            && (a.levels_in_white - 255.0).abs() < 1e-4
            && a.levels_out_black.abs() < 1e-4
            && (a.levels_out_white - 255.0).abs() < 1e-4
    }

    /// Clamps each parameter to its valid UI range and sanitizes non-finite inputs to neutral.
    pub fn clamped(self) -> Self {
        let sanitize = |v: f32, min: f32, max: f32, fallback: f32| -> f32 {
            if v.is_finite() {
                v.clamp(min, max)
            } else {
                fallback
            }
        };
        let levels_in_black = sanitize(self.levels_in_black, 0.0, 254.0, 0.0);
        let levels_in_white = sanitize(self.levels_in_white, 1.0, 255.0, 255.0)
            .max(levels_in_black + 1.0)
            .min(255.0);
        Self {
            brightness: sanitize(self.brightness, -100.0, 100.0, 0.0),
            contrast: sanitize(self.contrast, -100.0, 100.0, 0.0),
            gamma: sanitize(self.gamma, 0.20, 5.00, 1.0),
            hue: sanitize(self.hue, -180.0, 180.0, 0.0),
            saturation: sanitize(self.saturation, -100.0, 100.0, 0.0),
            red: sanitize(self.red, -100.0, 100.0, 0.0),
            green: sanitize(self.green, -100.0, 100.0, 0.0),
            blue: sanitize(self.blue, -100.0, 100.0, 0.0),
            levels_in_black,
            levels_midtone: sanitize(self.levels_midtone, 0.20, 5.00, 1.0),
            levels_in_white,
            levels_out_black: sanitize(self.levels_out_black, 0.0, 255.0, 0.0),
            levels_out_white: sanitize(self.levels_out_white, 0.0, 255.0, 255.0),
        }
    }

    /// Converts UI contrast `[-100, 100]` to a slope multiplier centered at `0.5`.
    pub fn contrast_factor(contrast: f32) -> f32 {
        let c = if contrast.is_finite() {
            (contrast / 100.0).clamp(-1.0, 0.96)
        } else {
            0.0
        };
        if c.abs() < 1e-6 {
            1.0
        } else {
            ((c + 1.0) * std::f32::consts::FRAC_PI_4).tan()
        }
    }

    /// Packs clamped adjustments into `(color_tone, color_balance, levels_in, levels_out)` uniforms for the GPU shader.
    pub fn to_shader_uniforms(self) -> ([f32; 4], [f32; 4], [f32; 4], [f32; 4]) {
        let a = self.clamped();
        let color_tone = [
            a.brightness / 100.0,
            Self::contrast_factor(a.contrast),
            1.0 / a.gamma,
            a.hue / 360.0,
        ];
        let color_balance = [
            1.0 + a.saturation / 100.0,
            a.red / 100.0,
            a.green / 100.0,
            a.blue / 100.0,
        ];
        let in_b = a.levels_in_black / 255.0;
        let in_w = a.levels_in_white / 255.0;
        let inv_in_span = 1.0 / (in_w - in_b).max(1.0 / 255.0);
        let inv_mid = 1.0 / a.levels_midtone;
        let out_b = a.levels_out_black / 255.0;
        let out_w = a.levels_out_white / 255.0;
        let levels_in = [in_b, inv_in_span, inv_mid, out_b];
        let levels_out = [out_w - out_b, 0.0, 0.0, 0.0];
        (color_tone, color_balance, levels_in, levels_out)
    }
}

impl Default for ColorAdjustments {
    fn default() -> Self {
        Self::IDENTITY
    }
}

fn rgb_to_hsl(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb;
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let l = 0.5 * (max_c + min_c);
    let d = max_c - min_c;
    if d <= 1e-6 {
        return [0.0, 0.0, l];
    }
    let s = if l > 0.5 {
        d / (2.0 - max_c - min_c).max(1e-6)
    } else {
        d / (max_c + min_c).max(1e-6)
    };
    let mut h = if (max_c - r).abs() <= 1e-7 {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if (max_c - g).abs() <= 1e-7 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h /= 6.0;
    [h.rem_euclid(1.0), s.clamp(0.0, 1.0), l.clamp(0.0, 1.0)]
}

fn hue_to_rgb(p: f32, q: f32, t: f32) -> f32 {
    let t = t.rem_euclid(1.0);
    if t < 1.0 / 6.0 {
        p + (q - p) * 6.0 * t
    } else if t < 0.5 {
        q
    } else if t < 2.0 / 3.0 {
        p + (q - p) * (2.0 / 3.0 - t) * 6.0
    } else {
        p
    }
}

fn hsl_to_rgb(hsl: [f32; 3]) -> [f32; 3] {
    let [h, s, l] = hsl;
    if s <= 1e-6 {
        return [l, l, l];
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    [
        hue_to_rgb(p, q, h + 1.0 / 3.0).clamp(0.0, 1.0),
        hue_to_rgb(p, q, h).clamp(0.0, 1.0),
        hue_to_rgb(p, q, h - 1.0 / 3.0).clamp(0.0, 1.0),
    ]
}

fn apply_tone_and_channel_shift(
    v: f32,
    levels_in: [f32; 4],
    levels_out: [f32; 4],
    brightness: f32,
    contrast_factor: f32,
    inv_gamma: f32,
    shift: f32,
) -> f32 {
    let mut c = ((v - levels_in[0]) * levels_in[1]).clamp(0.0, 1.0);
    if (levels_in[2] - 1.0).abs() > 1e-5 {
        c = if c <= 0.0 {
            0.0
        } else if c >= 1.0 {
            1.0
        } else {
            c.powf(levels_in[2])
        };
    }
    c = (levels_in[3] + c * levels_out[0]).clamp(0.0, 1.0);

    c = ((c - 0.5) * contrast_factor + 0.5 + brightness).clamp(0.0, 1.0);
    if (inv_gamma - 1.0).abs() > 1e-5 {
        c = if c <= 0.0 {
            0.0
        } else if c >= 1.0 {
            1.0
        } else {
            c.powf(inv_gamma)
        };
    }
    (c + shift).clamp(0.0, 1.0)
}

fn build_channel_luts(adj: ColorAdjustments) -> [[f32; 256]; 3] {
    let (tone, balance, levels_in, levels_out) = adj.to_shader_uniforms();
    let brightness = tone[0];
    let contrast_factor = tone[1];
    let inv_gamma = tone[2];
    let shifts = [balance[1], balance[2], balance[3]];
    std::array::from_fn(|ch| {
        let shift = shifts[ch];
        std::array::from_fn(|i| {
            apply_tone_and_channel_shift(
                i as f32 / 255.0,
                levels_in,
                levels_out,
                brightness,
                contrast_factor,
                inv_gamma,
                shift,
            )
        })
    })
}

fn apply_hue_and_sat(mut rgb: [f32; 3], hue_shift: f32, sat_factor: f32) -> [f32; 3] {
    if hue_shift.abs() > 1e-6 {
        let mut hsl = rgb_to_hsl(rgb);
        hsl[0] = (hsl[0] + hue_shift).rem_euclid(1.0);
        rgb = hsl_to_rgb(hsl);
    }
    if (sat_factor - 1.0).abs() > 1e-5 {
        let luma = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        for c in &mut rgb {
            *c = (luma + (*c - luma) * sat_factor).clamp(0.0, 1.0);
        }
    }
    rgb
}

/// Applies `adj` to a single straight sRGB pixel matching the GPU viewport shader.
#[cfg_attr(not(test), allow(dead_code))]
pub fn apply_color_adjustments_rgb(r: u8, g: u8, b: u8, adj: ColorAdjustments) -> [u8; 3] {
    if adj.is_identity() {
        return [r, g, b];
    }
    let (tone, balance, levels_in, levels_out) = adj.to_shader_uniforms();
    let rgb = [
        apply_tone_and_channel_shift(
            r as f32 / 255.0,
            levels_in,
            levels_out,
            tone[0],
            tone[1],
            tone[2],
            balance[1],
        ),
        apply_tone_and_channel_shift(
            g as f32 / 255.0,
            levels_in,
            levels_out,
            tone[0],
            tone[1],
            tone[2],
            balance[2],
        ),
        apply_tone_and_channel_shift(
            b as f32 / 255.0,
            levels_in,
            levels_out,
            tone[0],
            tone[1],
            tone[2],
            balance[3],
        ),
    ];
    let out = apply_hue_and_sat(rgb, tone[3], balance[0]);
    [
        (out[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
        (out[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
        (out[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
    ]
}

/// Bakes `adj` in-place into tightly packed RGBA8 pixels while preserving alpha.
pub fn bake_color_adjustments_rgba_in_place(rgba: &mut [u8], adj: ColorAdjustments) {
    if adj.is_identity() {
        return;
    }
    let luts = build_channel_luts(adj);
    let (tone, balance, _, _) = adj.to_shader_uniforms();
    let hue_shift = tone[3];
    let sat_factor = balance[0];

    if hue_shift.abs() <= 1e-6 && (sat_factor - 1.0).abs() <= 1e-5 {
        let lut_u8: [[u8; 256]; 3] = std::array::from_fn(|ch| {
            std::array::from_fn(|i| (luts[ch][i] * 255.0 + 0.5).clamp(0.0, 255.0) as u8)
        });
        for px in rgba.as_chunks_mut::<4>().0 {
            if px[3] == 0 {
                continue;
            }
            px[0] = lut_u8[0][px[0] as usize];
            px[1] = lut_u8[1][px[1] as usize];
            px[2] = lut_u8[2][px[2] as usize];
        }
        return;
    }

    for px in rgba.as_chunks_mut::<4>().0 {
        if px[3] == 0 {
            continue;
        }
        let rgb = [
            luts[0][px[0] as usize],
            luts[1][px[1] as usize],
            luts[2][px[2] as usize],
        ];
        let out = apply_hue_and_sat(rgb, hue_shift, sat_factor);
        px[0] = (out[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        px[1] = (out[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        px[2] = (out[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    }
}

/// Applies `adj` across `frame`, preserving dimensions, frame delay, and alpha.
pub fn apply_color_adjustments_rgba(
    frame: &DecodedFrame,
    adj: ColorAdjustments,
) -> Result<DecodedFrame, String> {
    validate_rgba_frame(frame)?;
    if adj.is_identity() {
        return Ok(frame.clone());
    }
    let mut out = frame.rgba.clone();
    bake_color_adjustments_rgba_in_place(&mut out, adj);
    Ok(DecodedFrame {
        width: frame.width,
        height: frame.height,
        rgba: out,
        delay: frame.delay,
    })
}

/// Maximum pixel dimension permitted for single-frame resize operations.
pub const MAX_EDIT_DIMENSION: u32 = 16_384;

const MAX_EDIT_UNDO_BYTES: usize = 256 * 1024 * 1024;
const MAX_EDIT_UNDO_STEPS: usize = 20;

/// Orientation edit whose pixel mapping also transforms an active crop selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CropTransform {
    RotateCw,
    RotateCcw,
    Rotate180,
    FlipHorizontal,
    FlipVertical,
}

impl CropTransform {
    /// Returns the inverse transform applied when undoing this step.
    pub fn inverse(self) -> Self {
        match self {
            Self::RotateCw => Self::RotateCcw,
            Self::RotateCcw => Self::RotateCw,
            Self::Rotate180 => Self::Rotate180,
            Self::FlipHorizontal => Self::FlipHorizontal,
            Self::FlipVertical => Self::FlipVertical,
        }
    }

    /// Returns true when width and height swap axes.
    pub fn swaps_axes(self) -> bool {
        matches!(self, Self::RotateCw | Self::RotateCcw)
    }
}

/// Net dihedral ($D_4$) orientation state: horizontal flip followed by `rot_cw * 90` degrees CW.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Orientation {
    pub flip_h: bool,
    pub rot_cw: u8,
}

impl Orientation {
    pub const IDENTITY: Self = Self {
        flip_h: false,
        rot_cw: 0,
    };

    /// Returns true when this orientation is the identity transform.
    pub fn is_identity(self) -> bool {
        !self.flip_h && self.rot_cw.is_multiple_of(4)
    }

    /// Returns true when image width and height swap axes.
    pub fn swaps_axes(self) -> bool {
        self.rot_cw % 2 == 1
    }

    /// Returns `(out_width, out_height)` for a source grid of size `(width, height)`.
    pub fn transformed_dimensions(self, width: u32, height: u32) -> (u32, u32) {
        if self.swaps_axes() {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// Returns the composed orientation obtained by applying `op` after `self`.
    pub fn compose(self, op: CropTransform) -> Self {
        let r = self.rot_cw % 4;
        match op {
            CropTransform::RotateCw => Self {
                flip_h: self.flip_h,
                rot_cw: (r + 1) % 4,
            },
            CropTransform::RotateCcw => Self {
                flip_h: self.flip_h,
                rot_cw: (r + 3) % 4,
            },
            CropTransform::Rotate180 => Self {
                flip_h: self.flip_h,
                rot_cw: (r + 2) % 4,
            },
            CropTransform::FlipHorizontal => Self {
                flip_h: !self.flip_h,
                rot_cw: (4 - r) % 4,
            },
            CropTransform::FlipVertical => Self {
                flip_h: !self.flip_h,
                rot_cw: (6 - r) % 4,
            },
        }
    }

    /// Returns the composed orientation obtained by applying `next` after `self`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn then(self, next: Self) -> Self {
        let mut out = self;
        if next.flip_h {
            out = out.compose(CropTransform::FlipHorizontal);
        }
        match next.rot_cw % 4 {
            0 => out,
            1 => out.compose(CropTransform::RotateCw),
            2 => out.compose(CropTransform::Rotate180),
            3 => out.compose(CropTransform::RotateCcw),
            _ => unreachable!(),
        }
    }

    /// Returns the inverse dihedral orientation satisfying `self.then(self.inverse()).is_identity()`.
    pub fn inverse(self) -> Self {
        let r = self.rot_cw % 4;
        if self.flip_h {
            Self {
                flip_h: true,
                rot_cw: r,
            }
        } else {
            Self {
                flip_h: false,
                rot_cw: (4 - r) % 4,
            }
        }
    }

    /// Applies this net orientation directly to an RGBA8 frame in a single pass.
    pub fn apply_to_frame(self, frame: &DecodedFrame) -> DecodedFrame {
        let (width, height, rgba) =
            transform_grid::<4>(frame.width, frame.height, &frame.rgba, self);
        DecodedFrame {
            width,
            height,
            rgba,
            delay: frame.delay,
        }
    }

    /// Applies this net orientation directly to a 1-byte-per-pixel indexed grid.
    pub fn apply_to_indexed(self, width: u32, height: u32, indices: &[u8]) -> (u32, u32, Vec<u8>) {
        transform_grid::<1>(width, height, indices, self)
    }

    /// Transforms a crop or sub-frame rectangle inside `(img_w, img_h)` by `self`.
    pub fn apply_to_crop_rect(self, rect: CropRect, img_w: u32, img_h: u32) -> CropRect {
        let w = img_w.max(1);
        let h = img_h.max(1);
        let mut out = rect.clamped(w, h);
        if self.flip_h {
            out = out.transformed(CropTransform::FlipHorizontal, w, h);
        }
        match self.rot_cw % 4 {
            0 => out,
            1 => out.transformed(CropTransform::RotateCw, w, h),
            2 => out.transformed(CropTransform::Rotate180, w, h),
            3 => out.transformed(CropTransform::RotateCcw, w, h),
            _ => unreachable!(),
        }
    }
}

fn transform_grid<const BPP: usize>(
    width: u32,
    height: u32,
    src: &[u8],
    orientation: Orientation,
) -> (u32, u32, Vec<u8>) {
    let rot = orientation.rot_cw % 4;
    let (out_w, out_h) = orientation.transformed_dimensions(width, height);
    let w = width as usize;
    let h = height as usize;
    let ow = out_w as usize;
    let expected = w.saturating_mul(h).saturating_mul(BPP);
    if src.len() != expected || (!orientation.flip_h && rot == 0) {
        return (out_w, out_h, src.to_vec());
    }

    let mut out = vec![0u8; expected];
    match (orientation.flip_h, rot) {
        (false, 0) => unreachable!(),
        (false, 1) => {
            for y in 0..h {
                for x in 0..w {
                    let s = (y * w + x) * BPP;
                    let d = (x * ow + (h - 1 - y)) * BPP;
                    out[d..d + BPP].copy_from_slice(&src[s..s + BPP]);
                }
            }
        }
        (false, 2) => {
            let total_px = w * h;
            for px in 0..total_px {
                let s = px * BPP;
                let d = (total_px - 1 - px) * BPP;
                out[d..d + BPP].copy_from_slice(&src[s..s + BPP]);
            }
        }
        (false, 3) => {
            for y in 0..h {
                for x in 0..w {
                    let s = (y * w + x) * BPP;
                    let d = ((w - 1 - x) * ow + y) * BPP;
                    out[d..d + BPP].copy_from_slice(&src[s..s + BPP]);
                }
            }
        }
        (true, 0) => {
            for y in 0..h {
                for x in 0..w {
                    let s = (y * w + x) * BPP;
                    let d = (y * ow + (w - 1 - x)) * BPP;
                    out[d..d + BPP].copy_from_slice(&src[s..s + BPP]);
                }
            }
        }
        (true, 1) => {
            for y in 0..h {
                for x in 0..w {
                    let s = (y * w + x) * BPP;
                    let d = ((w - 1 - x) * ow + (h - 1 - y)) * BPP;
                    out[d..d + BPP].copy_from_slice(&src[s..s + BPP]);
                }
            }
        }
        (true, 2) => {
            let row_bytes = w * BPP;
            for y in 0..h {
                let s = y * row_bytes;
                let d = (h - 1 - y) * row_bytes;
                out[d..d + row_bytes].copy_from_slice(&src[s..s + row_bytes]);
            }
        }
        (true, 3) => {
            for y in 0..h {
                for x in 0..w {
                    let s = (y * w + x) * BPP;
                    let d = (x * ow + y) * BPP;
                    out[d..d + BPP].copy_from_slice(&src[s..s + BPP]);
                }
            }
        }
        _ => unreachable!(),
    }

    (out_w, out_h, out)
}

/// Pixel-exact rectangle within image coordinates (`0..width`, `0..height`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl CropRect {
    /// Returns a crop rectangle covering the entire image.
    pub fn full(img_w: u32, img_h: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            width: img_w.max(1),
            height: img_h.max(1),
        }
    }

    /// Clamps the rectangle so it is at least 1x1 and lies strictly inside `(img_w, img_h)`.
    pub fn clamped(self, img_w: u32, img_h: u32) -> Self {
        let max_w = img_w.max(1);
        let max_h = img_h.max(1);
        let x = self.x.min(max_w - 1);
        let y = self.y.min(max_h - 1);
        let width = self.width.clamp(1, max_w - x);
        let height = self.height.clamp(1, max_h - y);
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Returns the matching crop rectangle after applying `op` to an `img_w x img_h` image.
    pub fn transformed(self, op: CropTransform, img_w: u32, img_h: u32) -> Self {
        let w = img_w.max(1);
        let h = img_h.max(1);
        let r = self.clamped(w, h);
        match op {
            CropTransform::RotateCw => Self {
                x: h - (r.y + r.height),
                y: r.x,
                width: r.height,
                height: r.width,
            }
            .clamped(h, w),
            CropTransform::RotateCcw => Self {
                x: r.y,
                y: w - (r.x + r.width),
                width: r.height,
                height: r.width,
            }
            .clamped(h, w),
            CropTransform::Rotate180 => Self {
                x: w - (r.x + r.width),
                y: h - (r.y + r.height),
                width: r.width,
                height: r.height,
            }
            .clamped(w, h),
            CropTransform::FlipHorizontal => Self {
                x: w - (r.x + r.width),
                y: r.y,
                width: r.width,
                height: r.height,
            }
            .clamped(w, h),
            CropTransform::FlipVertical => Self {
                x: r.x,
                y: h - (r.y + r.height),
                width: r.width,
                height: r.height,
            }
            .clamped(w, h),
        }
    }
}

/// Standard aspect ratio presets for interactive cropping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CropAspectPreset {
    #[default]
    Free,
    Original,
    Square,
    Ratio4x3,
    Ratio3x2,
    Ratio16x9,
}

impl CropAspectPreset {
    pub const ALL_BAR_PRESETS: [Self; 6] = [
        Self::Free,
        Self::Original,
        Self::Square,
        Self::Ratio4x3,
        Self::Ratio3x2,
        Self::Ratio16x9,
    ];

    /// Human-readable short label for buttons and tooltips.
    pub fn label(self) -> &'static str {
        match self {
            Self::Free => "Free",
            Self::Original => "Orig",
            Self::Square => "1:1",
            Self::Ratio4x3 => "4:3",
            Self::Ratio3x2 => "3:2",
            Self::Ratio16x9 => "16:9",
        }
    }

    /// Returns `(ratio_w, ratio_h)` when locked, optionally swapped between landscape and portrait.
    pub fn ratio(self, img_w: u32, img_h: u32, swapped: bool) -> Option<(f64, f64)> {
        let base = match self {
            Self::Free => return None,
            Self::Original => (f64::from(img_w.max(1)), f64::from(img_h.max(1))),
            Self::Square => (1.0, 1.0),
            Self::Ratio4x3 => (4.0, 3.0),
            Self::Ratio3x2 => (3.0, 2.0),
            Self::Ratio16x9 => (16.0, 9.0),
        };
        if swapped {
            Some((base.1, base.0))
        } else {
            Some(base)
        }
    }

    /// Returns true when rotating 90 degrees should swap `swapped` so visual selection keeps its orientation.
    pub fn is_fixed_non_square(self) -> bool {
        matches!(self, Self::Ratio4x3 | Self::Ratio3x2 | Self::Ratio16x9)
    }
}

/// Interactive handle or gesture mode for dragging a crop selection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CropHandle {
    NW,
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
    Move,
    NewSelection { anchor: [f32; 2] },
}

/// Fits `rect` inside `(img_w, img_h)` around its center while satisfying `ratio_w / ratio_h`.
pub fn fit_crop_to_aspect(
    rect: CropRect,
    img_w: u32,
    img_h: u32,
    ratio_w: f64,
    ratio_h: f64,
) -> CropRect {
    let img_w = img_w.max(1);
    let img_h = img_h.max(1);
    let rect = rect.clamped(img_w, img_h);
    let target = (ratio_w / ratio_h.max(f64::EPSILON)).max(f64::EPSILON);

    let cx = f64::from(rect.x) + f64::from(rect.width) * 0.5;
    let cy = f64::from(rect.y) + f64::from(rect.height) * 0.5;

    let mut w = f64::from(rect.width);
    let mut h = w / target;
    if h > f64::from(rect.height) {
        h = f64::from(rect.height);
        w = h * target;
    }

    if w > f64::from(img_w) {
        w = f64::from(img_w);
        h = w / target;
    }
    if h > f64::from(img_h) {
        h = f64::from(img_h);
        w = h * target;
    }

    let out_w = (w.round() as u32).clamp(1, img_w);
    let out_h = (h.round() as u32).clamp(1, img_h);
    let x = (cx - f64::from(out_w) * 0.5)
        .round()
        .clamp(0.0, f64::from(img_w - out_w)) as u32;
    let y = (cy - f64::from(out_h) * 0.5)
        .round()
        .clamp(0.0, f64::from(img_h - out_h)) as u32;

    CropRect {
        x,
        y,
        width: out_w,
        height: out_h,
    }
    .clamped(img_w, img_h)
}

/// Applies a pointer drag delta in image-pixel space to produce an updated clamped `CropRect`.
pub fn apply_crop_drag(
    start_rect: CropRect,
    handle: CropHandle,
    start_px: [f32; 2],
    current_px: [f32; 2],
    img_w: u32,
    img_h: u32,
    locked_ratio: Option<(f64, f64)>,
) -> CropRect {
    let img_w = img_w.max(1);
    let img_h = img_h.max(1);
    let start_rect = start_rect.clamped(img_w, img_h);
    let iw = f64::from(img_w);
    let ih = f64::from(img_h);

    match handle {
        CropHandle::Move => {
            let dx = (f64::from(current_px[0]) - f64::from(start_px[0])).round();
            let dy = (f64::from(current_px[1]) - f64::from(start_px[1])).round();
            let max_x = f64::from(img_w - start_rect.width);
            let max_y = f64::from(img_h - start_rect.height);
            let x = (f64::from(start_rect.x) + dx).clamp(0.0, max_x) as u32;
            let y = (f64::from(start_rect.y) + dy).clamp(0.0, max_y) as u32;
            CropRect {
                x,
                y,
                width: start_rect.width,
                height: start_rect.height,
            }
        }
        CropHandle::NewSelection { anchor } => {
            let ax = f64::from(anchor[0]).clamp(0.0, iw);
            let ay = f64::from(anchor[1]).clamp(0.0, ih);
            let cx = f64::from(current_px[0]).clamp(0.0, iw);
            let cy = f64::from(current_px[1]).clamp(0.0, ih);
            let sign_x = if cx >= ax { 1.0 } else { -1.0 };
            let sign_y = if cy >= ay { 1.0 } else { -1.0 };

            let mut w = (cx - ax).abs().max(1.0);
            let mut h = (cy - ay).abs().max(1.0);
            if let Some((rw, rh)) = locked_ratio {
                let target = (rw / rh.max(f64::EPSILON)).max(f64::EPSILON);
                let max_w = if sign_x > 0.0 { iw - ax } else { ax }.max(1.0);
                let max_h = if sign_y > 0.0 { ih - ay } else { ay }.max(1.0);
                if w / h > target {
                    w = h * target;
                } else {
                    h = w / target;
                }
                if w > max_w {
                    w = max_w;
                    h = w / target;
                }
                if h > max_h {
                    h = max_h;
                    w = h * target;
                }
            }

            let out_w = (w.round() as u32).clamp(1, img_w);
            let out_h = (h.round() as u32).clamp(1, img_h);
            let raw_x = if sign_x > 0.0 {
                ax
            } else {
                ax - f64::from(out_w)
            };
            let raw_y = if sign_y > 0.0 {
                ay
            } else {
                ay - f64::from(out_h)
            };
            CropRect {
                x: raw_x.round().clamp(0.0, f64::from(img_w - out_w)) as u32,
                y: raw_y.round().clamp(0.0, f64::from(img_h - out_h)) as u32,
                width: out_w,
                height: out_h,
            }
            .clamped(img_w, img_h)
        }
        edge_or_corner => {
            let sx0 = f64::from(start_rect.x);
            let sy0 = f64::from(start_rect.y);
            let sx1 = f64::from(start_rect.x + start_rect.width);
            let sy1 = f64::from(start_rect.y + start_rect.height);
            let dx = f64::from(current_px[0]) - f64::from(start_px[0]);
            let dy = f64::from(current_px[1]) - f64::from(start_px[1]);

            if let Some((rw, rh)) = locked_ratio {
                let (mut x0, mut y0, mut x1, mut y1) = (sx0, sy0, sx1, sy1);
                match edge_or_corner {
                    CropHandle::NW => {
                        x0 = (sx0 + dx).clamp(0.0, sx1 - 1.0);
                        y0 = (sy0 + dy).clamp(0.0, sy1 - 1.0);
                    }
                    CropHandle::N => {
                        y0 = (sy0 + dy).clamp(0.0, sy1 - 1.0);
                    }
                    CropHandle::NE => {
                        x1 = (sx1 + dx).clamp(sx0 + 1.0, iw);
                        y0 = (sy0 + dy).clamp(0.0, sy1 - 1.0);
                    }
                    CropHandle::E => {
                        x1 = (sx1 + dx).clamp(sx0 + 1.0, iw);
                    }
                    CropHandle::SE => {
                        x1 = (sx1 + dx).clamp(sx0 + 1.0, iw);
                        y1 = (sy1 + dy).clamp(sy0 + 1.0, ih);
                    }
                    CropHandle::S => {
                        y1 = (sy1 + dy).clamp(sy0 + 1.0, ih);
                    }
                    CropHandle::SW => {
                        x0 = (sx0 + dx).clamp(0.0, sx1 - 1.0);
                        y1 = (sy1 + dy).clamp(sy0 + 1.0, ih);
                    }
                    CropHandle::W => {
                        x0 = (sx0 + dx).clamp(0.0, sx1 - 1.0);
                    }
                    CropHandle::Move | CropHandle::NewSelection { .. } => unreachable!(),
                }

                let target = (rw / rh.max(f64::EPSILON)).max(f64::EPSILON);
                match edge_or_corner {
                    CropHandle::N | CropHandle::S => {
                        let h = (y1 - y0).max(1.0);
                        let cx = (sx0 + sx1) * 0.5;
                        let max_w = (cx.min(iw - cx) * 2.0).max(1.0);
                        let mut w = h * target;
                        if w > max_w {
                            w = max_w;
                            let clamped_h = (w / target).max(1.0);
                            if matches!(edge_or_corner, CropHandle::N) {
                                y0 = (y1 - clamped_h).max(0.0);
                            } else {
                                y1 = (y0 + clamped_h).min(ih);
                            }
                        }
                        x0 = (cx - w * 0.5).max(0.0);
                        x1 = (cx + w * 0.5).min(iw);
                    }
                    CropHandle::E | CropHandle::W => {
                        let w = (x1 - x0).max(1.0);
                        let cy = (sy0 + sy1) * 0.5;
                        let max_h = (cy.min(ih - cy) * 2.0).max(1.0);
                        let mut h = w / target;
                        if h > max_h {
                            h = max_h;
                            let clamped_w = (h * target).max(1.0);
                            if matches!(edge_or_corner, CropHandle::W) {
                                x0 = (x1 - clamped_w).max(0.0);
                            } else {
                                x1 = (x0 + clamped_w).min(iw);
                            }
                        }
                        y0 = (cy - h * 0.5).max(0.0);
                        y1 = (cy + h * 0.5).min(ih);
                    }
                    CropHandle::NW | CropHandle::NE | CropHandle::SE | CropHandle::SW => {
                        let anchor_left = matches!(edge_or_corner, CropHandle::NE | CropHandle::SE);
                        let anchor_top = matches!(edge_or_corner, CropHandle::SW | CropHandle::SE);
                        let max_w = if anchor_left { iw - x0 } else { x1 }.max(1.0);
                        let max_h = if anchor_top { ih - y0 } else { y1 }.max(1.0);
                        let mut w = (x1 - x0).max(1.0);
                        let mut h = (y1 - y0).max(1.0);
                        if (w - (sx1 - sx0)).abs() / max_w >= (h - (sy1 - sy0)).abs() / max_h {
                            h = w / target;
                        } else {
                            w = h * target;
                        }
                        if w > max_w {
                            w = max_w;
                            h = w / target;
                        }
                        if h > max_h {
                            h = max_h;
                            w = h * target;
                        }
                        if anchor_left {
                            x1 = x0 + w;
                        } else {
                            x0 = x1 - w;
                        }
                        if anchor_top {
                            y1 = y0 + h;
                        } else {
                            y0 = y1 - h;
                        }
                    }
                    CropHandle::Move | CropHandle::NewSelection { .. } => unreachable!(),
                }

                let out_x = x0.round().clamp(0.0, iw - 1.0) as u32;
                let out_y = y0.round().clamp(0.0, ih - 1.0) as u32;
                let out_w = (x1.round() as u32).saturating_sub(out_x).max(1);
                let out_h = (y1.round() as u32).saturating_sub(out_y).max(1);
                CropRect {
                    x: out_x,
                    y: out_y,
                    width: out_w,
                    height: out_h,
                }
                .clamped(img_w, img_h)
            } else {
                // Freeform handles anchor the opposite side and allow flipping smoothly across it.
                let (x0, x1) = match edge_or_corner {
                    CropHandle::NW | CropHandle::W | CropHandle::SW => {
                        let moved = (sx0 + dx).clamp(0.0, iw);
                        (moved.min(sx1), moved.max(sx1))
                    }
                    CropHandle::NE | CropHandle::E | CropHandle::SE => {
                        let moved = (sx1 + dx).clamp(0.0, iw);
                        (sx0.min(moved), sx0.max(moved))
                    }
                    CropHandle::N | CropHandle::S => (sx0, sx1),
                    CropHandle::Move | CropHandle::NewSelection { .. } => unreachable!(),
                };
                let (y0, y1) = match edge_or_corner {
                    CropHandle::NW | CropHandle::N | CropHandle::NE => {
                        let moved = (sy0 + dy).clamp(0.0, ih);
                        (moved.min(sy1), moved.max(sy1))
                    }
                    CropHandle::SW | CropHandle::S | CropHandle::SE => {
                        let moved = (sy1 + dy).clamp(0.0, ih);
                        (sy0.min(moved), sy0.max(moved))
                    }
                    CropHandle::E | CropHandle::W => (sy0, sy1),
                    CropHandle::Move | CropHandle::NewSelection { .. } => unreachable!(),
                };

                let mut out_x = x0.round().clamp(0.0, iw - 1.0) as u32;
                let mut out_x1 = x1.round().clamp(0.0, iw) as u32;
                if out_x1 <= out_x {
                    if out_x1 < img_w {
                        out_x1 = out_x + 1;
                    } else {
                        out_x = img_w.saturating_sub(1);
                        out_x1 = img_w;
                    }
                }
                let mut out_y = y0.round().clamp(0.0, ih - 1.0) as u32;
                let mut out_y1 = y1.round().clamp(0.0, ih) as u32;
                if out_y1 <= out_y {
                    if out_y1 < img_h {
                        out_y1 = out_y + 1;
                    } else {
                        out_y = img_h.saturating_sub(1);
                        out_y1 = img_h;
                    }
                }

                CropRect {
                    x: out_x,
                    y: out_y,
                    width: (out_x1 - out_x).max(1),
                    height: (out_y1 - out_y).max(1),
                }
                .clamped(img_w, img_h)
            }
        }
    }
}

/// Nudges a crop rectangle by `(dx, dy)` pixels or adjusts its bottom/right extent when `resize_edge` is true.
pub fn nudge_crop_rect(
    rect: CropRect,
    dx: i32,
    dy: i32,
    resize_edge: bool,
    img_w: u32,
    img_h: u32,
) -> CropRect {
    let img_w = img_w.max(1);
    let img_h = img_h.max(1);
    let rect = rect.clamped(img_w, img_h);
    if resize_edge {
        let new_w =
            (i64::from(rect.width) + i64::from(dx)).clamp(1, i64::from(img_w - rect.x)) as u32;
        let new_h =
            (i64::from(rect.height) + i64::from(dy)).clamp(1, i64::from(img_h - rect.y)) as u32;
        CropRect {
            width: new_w,
            height: new_h,
            ..rect
        }
    } else {
        let new_x =
            (i64::from(rect.x) + i64::from(dx)).clamp(0, i64::from(img_w - rect.width)) as u32;
        let new_y =
            (i64::from(rect.y) + i64::from(dy)).clamp(0, i64::from(img_h - rect.height)) as u32;
        CropRect {
            x: new_x,
            y: new_y,
            ..rect
        }
    }
}

/// Resampling kernel used for destructive resize operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ResizeFilter {
    #[default]
    Lanczos3,
    CatmullRom,
    Triangle,
    Nearest,
}

impl ResizeFilter {
    pub const ALL: [Self; 4] = [
        Self::Lanczos3,
        Self::CatmullRom,
        Self::Triangle,
        Self::Nearest,
    ];

    /// Human-readable filter label for the Resize dialog.
    pub fn label(self) -> &'static str {
        match self {
            Self::Lanczos3 => "Lanczos3 (Sharp)",
            Self::CatmullRom => "Catmull-Rom (Bicubic)",
            Self::Triangle => "Bilinear",
            Self::Nearest => "Nearest Neighbor",
        }
    }

    fn to_image_filter(self) -> FilterType {
        match self {
            Self::Lanczos3 => FilterType::Lanczos3,
            Self::CatmullRom => FilterType::CatmullRom,
            Self::Triangle => FilterType::Triangle,
            Self::Nearest => FilterType::Nearest,
        }
    }
}

/// Crops `frame` to `rect` in pixel coordinates.
pub fn crop_rgba(frame: &DecodedFrame, rect: CropRect) -> Result<DecodedFrame, String> {
    if frame.width == 0 || frame.height == 0 {
        return Err("cannot crop an empty image".to_owned());
    }
    let rect = rect.clamped(frame.width, frame.height);
    let src_stride = (frame.width as usize)
        .checked_mul(4)
        .ok_or_else(|| "source dimensions overflow RGBA stride".to_owned())?;
    let expected_len = src_stride
        .checked_mul(frame.height as usize)
        .ok_or_else(|| "source dimensions overflow RGBA byte count".to_owned())?;
    if frame.rgba.len() != expected_len {
        return Err("source RGBA buffer length mismatch".to_owned());
    }

    let dst_stride = (rect.width as usize) * 4;
    let dst_len = dst_stride
        .checked_mul(rect.height as usize)
        .ok_or_else(|| "crop dimensions overflow RGBA byte count".to_owned())?;
    let mut out = Vec::with_capacity(dst_len);
    let x_byte = (rect.x as usize) * 4;
    for row in rect.y..(rect.y + rect.height) {
        let start = (row as usize) * src_stride + x_byte;
        out.extend_from_slice(&frame.rgba[start..(start + dst_stride)]);
    }

    Ok(DecodedFrame {
        width: rect.width,
        height: rect.height,
        rgba: out,
        delay: frame.delay,
    })
}

/// Rotates `frame` 90 degrees clockwise.
pub fn rotate_90_cw(frame: &DecodedFrame) -> DecodedFrame {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let src = (y * w + x) * 4;
            let dst_x = h - 1 - y;
            let dst_y = x;
            let dst = (dst_y * h + dst_x) * 4;
            out[dst..dst + 4].copy_from_slice(&frame.rgba[src..src + 4]);
        }
    }
    DecodedFrame {
        width: frame.height,
        height: frame.width,
        rgba: out,
        delay: frame.delay,
    }
}

/// Rotates `frame` 90 degrees counter-clockwise.
pub fn rotate_90_ccw(frame: &DecodedFrame) -> DecodedFrame {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let src = (y * w + x) * 4;
            let dst_x = y;
            let dst_y = w - 1 - x;
            let dst = (dst_y * h + dst_x) * 4;
            out[dst..dst + 4].copy_from_slice(&frame.rgba[src..src + 4]);
        }
    }
    DecodedFrame {
        width: frame.height,
        height: frame.width,
        rgba: out,
        delay: frame.delay,
    }
}

/// Rotates `frame` 180 degrees.
pub fn rotate_180(frame: &DecodedFrame) -> DecodedFrame {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let total_px = w * h;
    let mut out = vec![0u8; total_px * 4];
    for px in 0..total_px {
        let src = px * 4;
        let dst = (total_px - 1 - px) * 4;
        out[dst..dst + 4].copy_from_slice(&frame.rgba[src..src + 4]);
    }
    DecodedFrame {
        width: frame.width,
        height: frame.height,
        rgba: out,
        delay: frame.delay,
    }
}

/// Mirrors `frame` left-to-right.
pub fn flip_horizontal(frame: &DecodedFrame) -> DecodedFrame {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let src = (y * w + x) * 4;
            let dst = (y * w + (w - 1 - x)) * 4;
            out[dst..dst + 4].copy_from_slice(&frame.rgba[src..src + 4]);
        }
    }
    DecodedFrame {
        width: frame.width,
        height: frame.height,
        rgba: out,
        delay: frame.delay,
    }
}

/// Mirrors `frame` top-to-bottom.
pub fn flip_vertical(frame: &DecodedFrame) -> DecodedFrame {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let row_bytes = w * 4;
    let mut out = vec![0u8; row_bytes * h];
    for y in 0..h {
        let src = y * row_bytes;
        let dst = (h - 1 - y) * row_bytes;
        out[dst..dst + row_bytes].copy_from_slice(&frame.rgba[src..src + row_bytes]);
    }
    DecodedFrame {
        width: frame.width,
        height: frame.height,
        rgba: out,
        delay: frame.delay,
    }
}

/// Redaction filter applied to a rectangular image region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CensorMode {
    Pixelate,
    Blur,
    Black,
}

impl CensorMode {
    /// Human-readable short label shown in the Censor Bar and badge.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pixelate => "Pixelate",
            Self::Blur => "Blur",
            Self::Black => "Black",
        }
    }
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

/// Pixelates pixels inside `rect` into `block_size`-pixel mosaic tiles in premultiplied RGBA.
pub fn pixelate_rgba_region(
    frame: &DecodedFrame,
    rect: CropRect,
    block_size: u32,
) -> Result<DecodedFrame, String> {
    let (img_w, _) = validate_rgba_frame(frame)?;
    let rect = rect.clamped(frame.width, frame.height);
    let block = block_size.clamp(2, 128) as usize;
    let x0 = rect.x as usize;
    let y0 = rect.y as usize;
    let x1 = x0 + rect.width as usize;
    let y1 = y0 + rect.height as usize;

    let mut out = frame.rgba.clone();
    let mut by = y0;
    while by < y1 {
        let tile_y1 = (by + block).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let tile_x1 = (bx + block).min(x1);
            let mut sum_a = 0u64;
            let mut sum_r = 0u64;
            let mut sum_g = 0u64;
            let mut sum_b = 0u64;
            let mut count = 0u64;

            for y in by..tile_y1 {
                let row = y * img_w;
                for x in bx..tile_x1 {
                    let i = (row + x) * 4;
                    let a = u64::from(frame.rgba[i + 3]);
                    sum_a += a;
                    sum_r += u64::from(frame.rgba[i]) * a;
                    sum_g += u64::from(frame.rgba[i + 1]) * a;
                    sum_b += u64::from(frame.rgba[i + 2]) * a;
                    count += 1;
                }
            }

            let fill = if sum_a == 0 {
                [0, 0, 0, 0]
            } else {
                let avg_a = ((sum_a + count / 2) / count).min(255) as u8;
                let half = sum_a / 2;
                let avg_r = ((sum_r + half) / sum_a).min(255) as u8;
                let avg_g = ((sum_g + half) / sum_a).min(255) as u8;
                let avg_b = ((sum_b + half) / sum_a).min(255) as u8;
                [avg_r, avg_g, avg_b, avg_a]
            };

            for y in by..tile_y1 {
                let row = y * img_w;
                for x in bx..tile_x1 {
                    let i = (row + x) * 4;
                    out[i..i + 4].copy_from_slice(&fill);
                }
            }

            bx = tile_x1;
        }
        by = tile_y1;
    }

    Ok(DecodedFrame {
        width: frame.width,
        height: frame.height,
        rgba: out,
        delay: frame.delay,
    })
}

fn box_blur_horizontal(
    src: &[[f64; 4]],
    dst: &mut [[f64; 4]],
    width: usize,
    height: usize,
    r: usize,
) {
    let win = (2 * r + 1) as f64;
    let max_x = (width - 1) as isize;
    let r_i = r as isize;
    for y in 0..height {
        let row = &src[y * width..(y + 1) * width];
        let out_row = &mut dst[y * width..(y + 1) * width];
        let mut sum = [0.0f64; 4];
        for dx in -r_i..=r_i {
            let sx = dx.clamp(0, max_x) as usize;
            let p = row[sx];
            sum[0] += p[0];
            sum[1] += p[1];
            sum[2] += p[2];
            sum[3] += p[3];
        }
        for (x, out_px) in out_row.iter_mut().enumerate() {
            *out_px = [sum[0] / win, sum[1] / win, sum[2] / win, sum[3] / win];
            let leave = (x as isize - r_i).clamp(0, max_x) as usize;
            let enter = (x as isize + r_i + 1).clamp(0, max_x) as usize;
            let p_leave = row[leave];
            let p_enter = row[enter];
            sum[0] += p_enter[0] - p_leave[0];
            sum[1] += p_enter[1] - p_leave[1];
            sum[2] += p_enter[2] - p_leave[2];
            sum[3] += p_enter[3] - p_leave[3];
        }
    }
}

fn box_blur_vertical(
    src: &[[f64; 4]],
    dst: &mut [[f64; 4]],
    width: usize,
    height: usize,
    r: usize,
) {
    let win = (2 * r + 1) as f64;
    let max_y = (height - 1) as isize;
    let r_i = r as isize;
    for x in 0..width {
        let mut sum = [0.0f64; 4];
        for dy in -r_i..=r_i {
            let sy = dy.clamp(0, max_y) as usize;
            let p = src[sy * width + x];
            sum[0] += p[0];
            sum[1] += p[1];
            sum[2] += p[2];
            sum[3] += p[3];
        }
        for y in 0..height {
            dst[y * width + x] = [sum[0] / win, sum[1] / win, sum[2] / win, sum[3] / win];
            let leave = (y as isize - r_i).clamp(0, max_y) as usize;
            let enter = (y as isize + r_i + 1).clamp(0, max_y) as usize;
            let p_leave = src[leave * width + x];
            let p_enter = src[enter * width + x];
            sum[0] += p_enter[0] - p_leave[0];
            sum[1] += p_enter[1] - p_leave[1];
            sum[2] += p_enter[2] - p_leave[2];
            sum[3] += p_enter[3] - p_leave[3];
        }
    }
}

/// Applies a fast 3-pass separable premultiplied-alpha Gaussian approximation strictly inside `rect`.
pub fn blur_rgba_region(
    frame: &DecodedFrame,
    rect: CropRect,
    radius: u32,
) -> Result<DecodedFrame, String> {
    let (img_w, _) = validate_rgba_frame(frame)?;
    let rect = rect.clamped(frame.width, frame.height);
    let r = radius.clamp(1, 128) as usize;
    let x0 = rect.x as usize;
    let y0 = rect.y as usize;
    let rw = rect.width as usize;
    let rh = rect.height as usize;

    let mut buf_a = vec![[0.0f64; 4]; rw * rh];
    let mut buf_b = vec![[0.0f64; 4]; rw * rh];
    for ry in 0..rh {
        let src_row = (y0 + ry) * img_w + x0;
        let dst_row = ry * rw;
        for rx in 0..rw {
            let i = (src_row + rx) * 4;
            let a = f64::from(frame.rgba[i + 3]) / 255.0;
            buf_a[dst_row + rx] = [
                f64::from(frame.rgba[i]) * a,
                f64::from(frame.rgba[i + 1]) * a,
                f64::from(frame.rgba[i + 2]) * a,
                a,
            ];
        }
    }

    for _ in 0..3 {
        box_blur_horizontal(&buf_a, &mut buf_b, rw, rh, r);
        box_blur_vertical(&buf_b, &mut buf_a, rw, rh, r);
    }

    let mut out = frame.rgba.clone();
    for ry in 0..rh {
        let dst_row = (y0 + ry) * img_w + x0;
        let src_row = ry * rw;
        for rx in 0..rw {
            let p = buf_a[src_row + rx];
            let a = p[3].clamp(0.0, 1.0);
            let i = (dst_row + rx) * 4;
            if a <= 1e-6 {
                out[i..i + 4].copy_from_slice(&[0, 0, 0, 0]);
            } else {
                out[i] = (p[0] / a).round().clamp(0.0, 255.0) as u8;
                out[i + 1] = (p[1] / a).round().clamp(0.0, 255.0) as u8;
                out[i + 2] = (p[2] / a).round().clamp(0.0, 255.0) as u8;
                out[i + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    Ok(DecodedFrame {
        width: frame.width,
        height: frame.height,
        rgba: out,
        delay: frame.delay,
    })
}

/// Fills `rect` with solid opaque black (`#000000`, alpha 255) strictly inside `rect`.
pub fn blackout_rgba_region(frame: &DecodedFrame, rect: CropRect) -> Result<DecodedFrame, String> {
    let (img_w, _) = validate_rgba_frame(frame)?;
    let rect = rect.clamped(frame.width, frame.height);
    let x0 = rect.x as usize;
    let y0 = rect.y as usize;
    let rw = rect.width as usize;
    let rh = rect.height as usize;

    let mut out = frame.rgba.clone();
    for ry in 0..rh {
        let row_start = ((y0 + ry) * img_w + x0) * 4;
        for rx in 0..rw {
            let i = row_start + rx * 4;
            out[i..i + 4].copy_from_slice(&[0, 0, 0, 255]);
        }
    }

    Ok(DecodedFrame {
        width: frame.width,
        height: frame.height,
        rgba: out,
        delay: frame.delay,
    })
}

/// Applies the selected `mode` and `strength` strictly inside `rect`.
pub fn censor_rgba_region(
    frame: &DecodedFrame,
    rect: CropRect,
    mode: CensorMode,
    strength: u32,
) -> Result<DecodedFrame, String> {
    match mode {
        CensorMode::Pixelate => pixelate_rgba_region(frame, rect, strength),
        CensorMode::Blur => blur_rgba_region(frame, rect, strength),
        CensorMode::Black => blackout_rgba_region(frame, rect),
    }
}

fn downscale_subregion_box(
    frame: &DecodedFrame,
    rect: CropRect,
    dst_w: u32,
    dst_h: u32,
) -> DecodedFrame {
    let src_w = frame.width as usize;
    let rw = rect.width as usize;
    let rh = rect.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut out = vec![0u8; dw * dh * 4];

    for dy in 0..dh {
        let sy0 = (dy * rh) / dh;
        let sy1 = ((dy + 1) * rh).div_ceil(dh).clamp(sy0 + 1, rh);
        for dx in 0..dw {
            let sx0 = (dx * rw) / dw;
            let sx1 = ((dx + 1) * rw).div_ceil(dw).clamp(sx0 + 1, rw);

            let mut sum_rgb = [0.0f64; 3];
            let mut sum_a = 0.0f64;
            let mut count = 0u64;

            for sy in sy0..sy1 {
                let row = (rect.y as usize + sy) * src_w + rect.x as usize;
                for sx in sx0..sx1 {
                    let i = (row + sx) * 4;
                    let a = f64::from(frame.rgba[i + 3]) / 255.0;
                    sum_rgb[0] += f64::from(frame.rgba[i]) * a;
                    sum_rgb[1] += f64::from(frame.rgba[i + 1]) * a;
                    sum_rgb[2] += f64::from(frame.rgba[i + 2]) * a;
                    sum_a += a;
                    count += 1;
                }
            }

            let dst_i = (dy * dw + dx) * 4;
            let n = count.max(1) as f64;
            let avg_a = (sum_a / n).clamp(0.0, 1.0);
            if sum_a <= 1e-6 {
                out[dst_i..dst_i + 4].copy_from_slice(&[0, 0, 0, 0]);
            } else {
                out[dst_i] = (sum_rgb[0] / sum_a).round().clamp(0.0, 255.0) as u8;
                out[dst_i + 1] = (sum_rgb[1] / sum_a).round().clamp(0.0, 255.0) as u8;
                out[dst_i + 2] = (sum_rgb[2] / sum_a).round().clamp(0.0, 255.0) as u8;
                out[dst_i + 3] = (avg_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    DecodedFrame {
        width: dst_w,
        height: dst_h,
        rgba: out,
        delay: frame.delay,
    }
}

/// Renders an RGBA preview sub-image matching [`censor_rgba_region`] for `rect`.
///
/// Bounding `max_dim` keeps live slider/drag updates fast on large images while matching
/// full-resolution output at smaller selections. Monochrome and checkerboard compositing run on
/// the GPU in the viewport shader.
pub fn render_censor_preview_rgba(
    frame: &DecodedFrame,
    rect: CropRect,
    mode: CensorMode,
    strength: u32,
    max_dim: u32,
) -> Result<(u32, u32, Vec<u8>), String> {
    let (img_w, _) = validate_rgba_frame(frame)?;
    let rect = rect.clamped(frame.width, frame.height);
    let max_dim = max_dim.max(1);

    let (sub_frame, scaled_strength) = if rect.width <= max_dim && rect.height <= max_dim {
        let rw = rect.width as usize;
        let rh = rect.height as usize;
        let mut sub_rgba = vec![0u8; rw * rh * 4];
        for ry in 0..rh {
            let src_start = ((rect.y as usize + ry) * img_w + rect.x as usize) * 4;
            let dst_start = ry * rw * 4;
            sub_rgba[dst_start..dst_start + rw * 4]
                .copy_from_slice(&frame.rgba[src_start..src_start + rw * 4]);
        }
        (
            DecodedFrame {
                width: rect.width,
                height: rect.height,
                rgba: sub_rgba,
                delay: frame.delay,
            },
            strength.clamp(1, 128),
        )
    } else {
        let scale = f64::from(max_dim) / f64::from(rect.width.max(rect.height));
        let dst_w = ((f64::from(rect.width) * scale).round() as u32).clamp(1, max_dim);
        let dst_h = ((f64::from(rect.height) * scale).round() as u32).clamp(1, max_dim);
        let scaled = ((f64::from(strength) * (f64::from(dst_w) / f64::from(rect.width))).round()
            as u32)
            .clamp(1, 128);
        (downscale_subregion_box(frame, rect, dst_w, dst_h), scaled)
    };

    let sub_rect = CropRect {
        x: 0,
        y: 0,
        width: sub_frame.width,
        height: sub_frame.height,
    };
    let censored = censor_rgba_region(&sub_frame, sub_rect, mode, scaled_strength)?;
    Ok((censored.width, censored.height, censored.rgba))
}

/// Validates target resize dimensions against dimension caps and the 2 GiB RGBA8 limit.
pub fn validate_resize_dimensions(new_w: u32, new_h: u32) -> Result<usize, String> {
    if new_w == 0 || new_h == 0 || new_w > MAX_EDIT_DIMENSION || new_h > MAX_EDIT_DIMENSION {
        return Err(format!(
            "Target dimensions must be between 1 and {MAX_EDIT_DIMENSION} pixels."
        ));
    }
    let out_bytes = (new_w as usize)
        .checked_mul(new_h as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "target dimensions overflow RGBA byte count".to_owned())?;
    if out_bytes > MAX_DECODED_IMAGE_BYTES {
        return Err("Target image exceeds 2 GiB decoded memory limit.".to_owned());
    }
    Ok(out_bytes)
}

/// Resizes `frame` to `new_w × new_h` using `filter`.
pub fn resize_rgba(
    frame: &DecodedFrame,
    new_w: u32,
    new_h: u32,
    filter: ResizeFilter,
) -> Result<DecodedFrame, String> {
    validate_resize_dimensions(new_w, new_h)?;
    let img = RgbaImage::from_raw(frame.width, frame.height, frame.rgba.clone())
        .ok_or_else(|| "source RGBA buffer length mismatch".to_owned())?;
    let resized = imageops::resize(&img, new_w, new_h, filter.to_image_filter());
    Ok(DecodedFrame {
        width: new_w,
        height: new_h,
        rgba: resized.into_raw(),
        delay: frame.delay,
    })
}

/// Bounded in-memory undo/redo session for non-file-destructive pixel edits on the active image.
#[derive(Debug, Clone)]
pub struct EditSession {
    current: Arc<DecodedFrame>,
    current_rev: u64,
    saved_rev: u64,
    next_rev: u64,
    undo_stack: Vec<(u64, Arc<DecodedFrame>, Option<CropTransform>)>,
    redo_stack: Vec<(u64, Arc<DecodedFrame>, Option<CropTransform>)>,
    pub source_was_multiframe: bool,
}

impl EditSession {
    /// Starts an edit session anchored at `initial` (`is_dirty()` is initially false).
    pub fn new(initial: Arc<DecodedFrame>, source_was_multiframe: bool) -> Self {
        Self {
            current: initial,
            current_rev: 0,
            saved_rev: 0,
            next_rev: 1,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            source_was_multiframe,
        }
    }

    /// Returns the currently displayed edited frame.
    pub fn current(&self) -> &Arc<DecodedFrame> {
        &self.current
    }

    /// Returns true if the active frame differs from the last saved/original revision.
    pub fn is_dirty(&self) -> bool {
        self.current_rev != self.saved_rev
    }

    /// Returns true when the active frame matches the original unedited frame.
    pub fn is_at_initial(&self) -> bool {
        self.current_rev == 0
    }

    /// Returns true when at least one edit step can be undone.
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Returns true when at least one undone edit step can be redone.
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Records `next` as the new active frame, clearing redo history and enforcing memory caps.
    pub fn push_edit(&mut self, next: Arc<DecodedFrame>, crop_op: Option<CropTransform>) {
        self.undo_stack
            .push((self.current_rev, Arc::clone(&self.current), crop_op));
        self.redo_stack.clear();
        self.current = next;
        self.current_rev = self.next_rev;
        self.next_rev += 1;
        self.trim_history();
    }

    /// Undoes the most recent edit and returns the restored frame and inverse crop transform.
    pub fn undo(&mut self) -> Option<(Arc<DecodedFrame>, Option<CropTransform>)> {
        let (prev_rev, prev_frame, crop_op) = self.undo_stack.pop()?;
        self.redo_stack
            .push((self.current_rev, Arc::clone(&self.current), crop_op));
        self.current = prev_frame;
        self.current_rev = prev_rev;
        Some((
            Arc::clone(&self.current),
            crop_op.map(CropTransform::inverse),
        ))
    }

    /// Redoes the most recently undone edit and returns the restored frame and crop transform.
    pub fn redo(&mut self) -> Option<(Arc<DecodedFrame>, Option<CropTransform>)> {
        let (next_rev, next_frame, crop_op) = self.redo_stack.pop()?;
        self.undo_stack
            .push((self.current_rev, Arc::clone(&self.current), crop_op));
        self.current = next_frame;
        self.current_rev = next_rev;
        self.trim_history();
        Some((Arc::clone(&self.current), crop_op))
    }

    /// Marks the active frame revision as saved to disk.
    pub fn mark_saved(&mut self) {
        self.saved_rev = self.current_rev;
    }

    fn trim_history(&mut self) {
        while self.undo_stack.len() > MAX_EDIT_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        let mut total_bytes: usize = self
            .undo_stack
            .iter()
            .chain(self.redo_stack.iter())
            .map(|(_, f, _)| f.rgba.len())
            .sum();
        while total_bytes > MAX_EDIT_UNDO_BYTES {
            // Preserve at least the most recent undo entry whenever undo history is non-empty.
            if !self.redo_stack.is_empty() {
                let (_, removed, _) = self.redo_stack.remove(0);
                total_bytes = total_bytes.saturating_sub(removed.rgba.len());
            } else if self.undo_stack.len() > 1 {
                let (_, removed, _) = self.undo_stack.remove(0);
                total_bytes = total_bytes.saturating_sub(removed.rgba.len());
            } else {
                break;
            }
        }
    }
}

const MAX_ANIM_EDIT_UNDO_STEPS: usize = 64;

/// Target dimensions and resampling kernel for an animation resize step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AnimResize {
    pub width: u32,
    pub height: u32,
    pub filter: ResizeFilter,
}

/// Canonical geometric transform step applied to every frame of an animation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnimGeometricOp {
    Orient(Orientation),
    Crop(CropRect),
    Resize(AnimResize),
}

/// Non-destructive geometric and monochrome edit pipeline for an active animation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct AnimEditState {
    pub ops: Vec<AnimGeometricOp>,
    pub monochrome: bool,
}

impl AnimEditState {
    /// Returns true when neither geometric edits nor monochrome differ from the source animation.
    pub fn is_identity(&self) -> bool {
        self.ops.is_empty() && !self.monochrome
    }

    /// Returns true when at least one geometric edit (orientation, crop, or resize) is active.
    pub fn has_geometric_ops(&self) -> bool {
        !self.ops.is_empty()
    }

    /// Returns the canonical `(optional_crop, orientation)` plan when no resize step is present.
    ///
    /// Crops always commute before orientations and merge canonically, so any resize-free
    /// pipeline reduces to at most one source-space crop followed by one net orientation.
    pub fn lossless_gif_plan(&self) -> Option<(Option<CropRect>, Orientation)> {
        match self.ops.as_slice() {
            [] => Some((None, Orientation::IDENTITY)),
            [AnimGeometricOp::Orient(ori)] => Some((None, *ori)),
            [AnimGeometricOp::Crop(rect)] => Some((Some(*rect), Orientation::IDENTITY)),
            [AnimGeometricOp::Crop(rect), AnimGeometricOp::Orient(ori)] => {
                Some((Some(*rect), *ori))
            }
            _ => None,
        }
    }

    /// Computes output frame dimensions for a source animation of size `(src_w, src_h)`.
    pub fn output_dimensions(&self, src_w: u32, src_h: u32) -> (u32, u32) {
        let mut w = src_w.max(1);
        let mut h = src_h.max(1);
        for op in &self.ops {
            match *op {
                AnimGeometricOp::Orient(ori) => (w, h) = ori.transformed_dimensions(w, h),
                AnimGeometricOp::Crop(rect) => {
                    let r = rect.clamped(w, h);
                    w = r.width;
                    h = r.height;
                }
                AnimGeometricOp::Resize(resize) => {
                    w = resize.width.max(1);
                    h = resize.height.max(1);
                }
            }
        }
        (w, h)
    }

    /// Composes `op` onto the end of the pipeline, folding consecutive orientations.
    pub fn push_orientation(&mut self, op: CropTransform) {
        if let Some(AnimGeometricOp::Orient(last)) = self.ops.last_mut() {
            let next = last.compose(op);
            if next.is_identity() {
                self.ops.pop();
            } else {
                *last = next;
            }
        } else {
            let ori = Orientation::IDENTITY.compose(op);
            if !ori.is_identity() {
                self.ops.push(AnimGeometricOp::Orient(ori));
            }
        }
    }

    /// Composes `rect` in the current `(cur_w, cur_h)` space, returning `false` on a full-frame no-op.
    pub fn push_crop(&mut self, rect: CropRect, cur_w: u32, cur_h: u32) -> bool {
        let cur_w = cur_w.max(1);
        let cur_h = cur_h.max(1);
        let clamped = rect.clamped(cur_w, cur_h);
        if clamped == CropRect::full(cur_w, cur_h) {
            return false;
        }

        let trailing_ori = match self.ops.last() {
            Some(AnimGeometricOp::Orient(ori)) => {
                let ori = *ori;
                self.ops.pop();
                Some(ori)
            }
            _ => None,
        };

        let effective = match trailing_ori {
            Some(ori) => ori.inverse().apply_to_crop_rect(clamped, cur_w, cur_h),
            None => clamped,
        };

        if let Some(AnimGeometricOp::Crop(prev)) = self.ops.last_mut() {
            let sub = effective.clamped(prev.width, prev.height);
            *prev = CropRect {
                x: prev.x.saturating_add(sub.x),
                y: prev.y.saturating_add(sub.y),
                width: sub.width,
                height: sub.height,
            };
        } else {
            self.ops.push(AnimGeometricOp::Crop(effective));
        }

        if let Some(ori) = trailing_ori {
            self.ops.push(AnimGeometricOp::Orient(ori));
        }
        true
    }

    /// Appends a resize step to `(width, height)` using `filter`, returning `Ok(false)` on a no-op.
    pub fn push_resize(
        &mut self,
        width: u32,
        height: u32,
        filter: ResizeFilter,
        cur_w: u32,
        cur_h: u32,
    ) -> Result<bool, String> {
        validate_resize_dimensions(width, height)?;
        if width == cur_w.max(1) && height == cur_h.max(1) {
            return Ok(false);
        }
        self.ops.push(AnimGeometricOp::Resize(AnimResize {
            width,
            height,
            filter,
        }));
        Ok(true)
    }

    /// Applies only geometric steps (orientation, crop, resize) to `frame`.
    pub fn apply_geometry_to_frame(&self, frame: &DecodedFrame) -> Result<DecodedFrame, String> {
        if self.ops.is_empty() {
            return Ok(frame.clone());
        }
        let mut current = Cow::Borrowed(frame);
        for op in &self.ops {
            let next = match *op {
                AnimGeometricOp::Orient(ori) => ori.apply_to_frame(current.as_ref()),
                AnimGeometricOp::Crop(rect) => crop_rgba(current.as_ref(), rect)?,
                AnimGeometricOp::Resize(r) => {
                    resize_rgba(current.as_ref(), r.width, r.height, r.filter)?
                }
            };
            current = Cow::Owned(next);
        }
        Ok(current.into_owned())
    }

    /// Applies all geometric steps and optional monochrome conversion to `frame`.
    pub fn apply_to_frame(&self, frame: &DecodedFrame) -> Result<DecodedFrame, String> {
        let mut out = self.apply_geometry_to_frame(frame)?;
        if self.monochrome {
            bake_monochrome_rgba(&mut out.rgba);
        }
        Ok(out)
    }
}

/// Non-destructive geometric and monochrome edit history for an active animation.
#[derive(Debug, Clone)]
pub struct AnimEditSession {
    source_dims: (u32, u32),
    current: AnimEditState,
    saved: AnimEditState,
    undo_stack: Vec<(AnimEditState, Option<CropTransform>)>,
    redo_stack: Vec<(AnimEditState, Option<CropTransform>)>,
}

impl AnimEditSession {
    /// Starts an unmodified animation edit session anchored at `source_dims` identity state.
    pub fn new(source_w: u32, source_h: u32) -> Self {
        Self {
            source_dims: (source_w.max(1), source_h.max(1)),
            current: AnimEditState::default(),
            saved: AnimEditState::default(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    /// Returns the active non-destructive edit state.
    pub fn current(&self) -> &AnimEditState {
        &self.current
    }

    /// Returns the current output frame dimensions after all active geometric edits.
    pub fn current_dimensions(&self) -> (u32, u32) {
        self.current
            .output_dimensions(self.source_dims.0, self.source_dims.1)
    }

    /// Returns whether monochrome conversion is active in the current edit state.
    pub fn is_monochrome(&self) -> bool {
        self.current.monochrome
    }

    /// Returns true when the current state differs from the last saved state.
    pub fn is_dirty(&self) -> bool {
        self.current != self.saved
    }

    /// Returns true when at least one edit step can be undone.
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Returns true when at least one undone edit step can be redone.
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Composes `op` onto the active pipeline, clears redo history, and returns the new state.
    pub fn push(&mut self, op: CropTransform) -> AnimEditState {
        self.undo_stack.push((self.current.clone(), Some(op)));
        if self.undo_stack.len() > MAX_ANIM_EDIT_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.current.push_orientation(op);
        self.current.clone()
    }

    /// Records a crop in the active coordinate space, returning `false` when it is a full-frame no-op.
    pub fn push_crop(&mut self, rect: CropRect) -> bool {
        let (cur_w, cur_h) = self.current_dimensions();
        let mut next = self.current.clone();
        if !next.push_crop(rect, cur_w, cur_h) {
            return false;
        }
        self.undo_stack.push((self.current.clone(), None));
        if self.undo_stack.len() > MAX_ANIM_EDIT_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.current = next;
        true
    }

    /// Records a resize to `(width, height)` using `filter`, returning `Ok(false)` when unchanged.
    pub fn push_resize(
        &mut self,
        width: u32,
        height: u32,
        filter: ResizeFilter,
    ) -> Result<bool, String> {
        let (cur_w, cur_h) = self.current_dimensions();
        let mut next = self.current.clone();
        if !next.push_resize(width, height, filter, cur_w, cur_h)? {
            return Ok(false);
        }
        self.undo_stack.push((self.current.clone(), None));
        if self.undo_stack.len() > MAX_ANIM_EDIT_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.current = next;
        Ok(true)
    }

    /// Records a one-shot monochrome conversion, returning `false` if already monochrome.
    pub fn push_monochrome(&mut self) -> bool {
        if self.current.monochrome {
            return false;
        }
        self.undo_stack.push((self.current.clone(), None));
        if self.undo_stack.len() > MAX_ANIM_EDIT_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.current.monochrome = true;
        true
    }

    /// Undoes the most recent edit, returning `(new_state, inverse_crop_op)`.
    pub fn undo(&mut self) -> Option<(AnimEditState, Option<CropTransform>)> {
        let (prev, op) = self.undo_stack.pop()?;
        self.redo_stack.push((self.current.clone(), op));
        if self.redo_stack.len() > MAX_ANIM_EDIT_UNDO_STEPS {
            self.redo_stack.remove(0);
        }
        self.current = prev;
        Some((self.current.clone(), op.map(CropTransform::inverse)))
    }

    /// Redoes the most recently undone edit, returning `(new_state, crop_op)`.
    pub fn redo(&mut self) -> Option<(AnimEditState, Option<CropTransform>)> {
        let (next, op) = self.redo_stack.pop()?;
        self.undo_stack.push((self.current.clone(), op));
        if self.undo_stack.len() > MAX_ANIM_EDIT_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        self.current = next;
        Some((self.current.clone(), op))
    }

    /// Records the active state as saved to disk.
    pub fn mark_saved(&mut self) {
        self.saved = self.current.clone();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::{
        AnimEditSession, AnimEditState, AnimGeometricOp, CensorMode, ColorAdjustments, CropHandle,
        CropRect, CropTransform, EditSession, Orientation, ResizeFilter,
        apply_color_adjustments_rgb, apply_color_adjustments_rgba, apply_crop_drag,
        apply_monochrome_rgba, bake_monochrome_rgba, blur_rgba_region, censor_rgba_region,
        crop_rgba, fit_crop_to_aspect, flip_horizontal, flip_vertical, is_rgba_monochrome,
        nudge_crop_rect, pixelate_rgba_region, render_censor_preview_rgba, resize_rgba,
        rotate_90_ccw, rotate_90_cw, rotate_180, srgb_rgb_to_luma_u8,
    };
    use crate::codec::DecodedFrame;

    fn sample_3x2_frame() -> DecodedFrame {
        // Row 0: A, B, C ; Row 1: D, E, F encoded in R channel (10..=60).
        let mut rgba = Vec::with_capacity(3 * 2 * 4);
        for id in [10u8, 20, 30, 40, 50, 60] {
            rgba.extend_from_slice(&[id, id + 1, id + 2, 255]);
        }
        DecodedFrame {
            width: 3,
            height: 2,
            rgba,
            delay: Duration::from_millis(40),
        }
    }

    fn pixel_ids(frame: &DecodedFrame) -> Vec<u8> {
        frame.rgba.as_chunks::<4>().0.iter().map(|p| p[0]).collect()
    }

    #[test]
    fn crop_and_orientation_transforms_preserve_exact_pixels() {
        let src = sample_3x2_frame();

        let cropped = crop_rgba(
            &src,
            CropRect {
                x: 1,
                y: 0,
                width: 2,
                height: 2,
            },
        )
        .expect("crop");
        assert_eq!((cropped.width, cropped.height), (2, 2));
        assert_eq!(pixel_ids(&cropped), vec![20, 30, 50, 60]);

        let cw = rotate_90_cw(&src);
        assert_eq!((cw.width, cw.height), (2, 3));
        assert_eq!(pixel_ids(&cw), vec![40, 10, 50, 20, 60, 30]);
        assert_eq!(pixel_ids(&rotate_90_ccw(&cw)), pixel_ids(&src));

        let ccw = rotate_90_ccw(&src);
        assert_eq!((ccw.width, ccw.height), (2, 3));
        assert_eq!(pixel_ids(&ccw), vec![30, 60, 20, 50, 10, 40]);

        let r180 = rotate_180(&src);
        assert_eq!(pixel_ids(&r180), vec![60, 50, 40, 30, 20, 10]);
        assert_eq!(pixel_ids(&rotate_90_cw(&cw)), pixel_ids(&r180));

        let fh = flip_horizontal(&src);
        assert_eq!(pixel_ids(&fh), vec![30, 20, 10, 60, 50, 40]);
        assert_eq!(pixel_ids(&flip_horizontal(&fh)), pixel_ids(&src));

        let fv = flip_vertical(&src);
        assert_eq!(pixel_ids(&fv), vec![40, 50, 60, 10, 20, 30]);
        assert_eq!(pixel_ids(&flip_vertical(&fv)), pixel_ids(&src));
    }

    #[test]
    fn resize_rgba_outputs_requested_dimensions_and_validates_bounds() {
        let src = sample_3x2_frame();
        let resized = resize_rgba(&src, 6, 4, ResizeFilter::Nearest).expect("resize");
        assert_eq!((resized.width, resized.height), (6, 4));
        assert_eq!(resized.rgba.len(), 6 * 4 * 4);

        assert!(resize_rgba(&src, 0, 10, ResizeFilter::Lanczos3).is_err());
        assert!(resize_rgba(&src, 20_000, 10, ResizeFilter::Lanczos3).is_err());
    }

    #[test]
    fn crop_drag_and_aspect_helpers_clamp_and_respect_ratio() {
        let fitted = fit_crop_to_aspect(
            CropRect {
                x: 0,
                y: 0,
                width: 800,
                height: 600,
            },
            800,
            600,
            16.0,
            9.0,
        );
        assert_eq!((fitted.width, fitted.height), (800, 450));
        assert_eq!(fitted.y, 75);

        let moved = apply_crop_drag(
            CropRect {
                x: 100,
                y: 100,
                width: 200,
                height: 150,
            },
            CropHandle::Move,
            [150.0, 150.0],
            [1000.0, 1000.0],
            800,
            600,
            None,
        );
        assert_eq!(
            moved,
            CropRect {
                x: 600,
                y: 450,
                width: 200,
                height: 150
            }
        );

        let scaled_se = apply_crop_drag(
            CropRect {
                x: 100,
                y: 100,
                width: 200,
                height: 200,
            },
            CropHandle::SE,
            [300.0, 300.0],
            [400.0, 350.0],
            800,
            600,
            Some((1.0, 1.0)),
        );
        assert_eq!(scaled_se.width, scaled_se.height);
        assert_eq!((scaled_se.x, scaled_se.y), (100, 100));

        let nudged = nudge_crop_rect(
            CropRect {
                x: 0,
                y: 0,
                width: 200,
                height: 200,
            },
            -20,
            15,
            false,
            800,
            600,
        );
        assert_eq!((nudged.x, nudged.y), (0, 15));

        // Dragging SE past NW flips cleanly into the top-left quadrant in freeform mode.
        let flipped = apply_crop_drag(
            CropRect {
                x: 200,
                y: 200,
                width: 100,
                height: 80,
            },
            CropHandle::SE,
            [300.0, 280.0],
            [120.0, 140.0],
            800,
            600,
            None,
        );
        assert_eq!(
            flipped,
            CropRect {
                x: 120,
                y: 140,
                width: 80,
                height: 60
            }
        );

        // NewSelection in negative quadrant with 1:1 lock clamps neatly inside image bounds.
        let drawn_neg = apply_crop_drag(
            CropRect::full(800, 600),
            CropHandle::NewSelection {
                anchor: [100.0, 120.0],
            },
            [100.0, 120.0],
            [20.0, 60.0],
            800,
            600,
            Some((1.0, 1.0)),
        );
        assert_eq!(drawn_neg.width, drawn_neg.height);
        assert_eq!(drawn_neg.x + drawn_neg.width, 100);
        assert_eq!(drawn_neg.y + drawn_neg.height, 120);
    }

    #[test]
    fn edit_session_tracks_dirty_undo_redo_and_capacity() {
        let f0 = Arc::new(sample_3x2_frame());
        let f1 = Arc::new(rotate_90_cw(&f0));
        let f2 = Arc::new(flip_horizontal(&f1));

        let mut session = EditSession::new(Arc::clone(&f0), false);
        assert!(!session.is_dirty());
        assert!(!session.can_undo());
        assert!(!session.can_redo());

        session.push_edit(Arc::clone(&f1), Some(CropTransform::RotateCw));
        assert!(session.is_dirty());
        assert!(session.can_undo());

        session.push_edit(Arc::clone(&f2), Some(CropTransform::FlipHorizontal));
        let (u1, u1_op) = session.undo().expect("undo 1");
        assert_eq!((u1.width, u1.height), (f1.width, f1.height));
        assert_eq!(u1_op, Some(CropTransform::FlipHorizontal));
        assert!(session.is_dirty());
        assert!(session.can_redo());

        // Undoing all the way back to saved_rev clears the dirty flag and inverts RotateCw -> RotateCcw.
        let (u0, u0_op) = session.undo().expect("undo 2");
        assert_eq!((u0.width, u0.height), (f0.width, f0.height));
        assert_eq!(u0_op, Some(CropTransform::RotateCcw));
        assert!(!session.is_dirty());
        assert!(!session.can_undo());
        assert!(session.can_redo());

        let (r1, r1_op) = session.redo().expect("redo 1");
        assert_eq!((r1.width, r1.height), (f1.width, f1.height));
        assert_eq!(r1_op, Some(CropTransform::RotateCw));
        session.mark_saved();
        assert!(!session.is_dirty());

        // New edit clears redo stack.
        session.push_edit(Arc::clone(&f2), None);
        assert!(!session.can_redo());
        assert!(session.is_dirty());
    }

    #[test]
    fn crop_rect_transform_commutes_byte_for_byte_with_all_orientations() {
        let (w, h) = (5u32, 4u32);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for idx in 0..(w * h) {
            let v = (idx * 11 + 5) as u8;
            rgba.extend_from_slice(&[v, v.wrapping_add(1), v.wrapping_add(2), 255]);
        }
        let frame = DecodedFrame {
            width: w,
            height: h,
            rgba,
            delay: Duration::from_millis(40),
        };
        let rect = CropRect {
            x: 1,
            y: 1,
            width: 3,
            height: 2,
        };
        let cropped = crop_rgba(&frame, rect).expect("base crop");

        let cases = [
            (
                CropTransform::RotateCw,
                rotate_90_cw(&frame),
                rotate_90_cw(&cropped),
            ),
            (
                CropTransform::RotateCcw,
                rotate_90_ccw(&frame),
                rotate_90_ccw(&cropped),
            ),
            (
                CropTransform::Rotate180,
                rotate_180(&frame),
                rotate_180(&cropped),
            ),
            (
                CropTransform::FlipHorizontal,
                flip_horizontal(&frame),
                flip_horizontal(&cropped),
            ),
            (
                CropTransform::FlipVertical,
                flip_vertical(&frame),
                flip_vertical(&cropped),
            ),
        ];

        for (op, transformed_frame, expected_cropped) in cases {
            let new_rect = rect.transformed(op, w, h);
            let actual_cropped = crop_rgba(&transformed_frame, new_rect).expect("commuted crop");
            assert_eq!(
                (actual_cropped.width, actual_cropped.height),
                (expected_cropped.width, expected_cropped.height),
                "dimension mismatch for {op:?}"
            );
            assert_eq!(
                actual_cropped.rgba, expected_cropped.rgba,
                "pixel mismatch for {op:?}"
            );
        }
    }

    #[test]
    fn orientation_d4_composition_matches_sequential_pixel_and_rect_transforms() {
        let src = sample_3x2_frame();
        let rect = CropRect {
            x: 1,
            y: 0,
            width: 2,
            height: 1,
        };
        let all_ops = [
            CropTransform::RotateCw,
            CropTransform::RotateCcw,
            CropTransform::Rotate180,
            CropTransform::FlipHorizontal,
            CropTransform::FlipVertical,
        ];

        // Generate all 8 D4 states and compare composed op against step-by-step transforms.
        let mut queue = vec![(
            Orientation::IDENTITY,
            src.clone(),
            rect,
            src.width,
            src.height,
        )];
        let mut seen = Vec::new();
        while let Some((ori, frame, cur_rect, cw, ch)) = queue.pop() {
            if seen.contains(&ori) {
                continue;
            }
            seen.push(ori);

            let direct = ori.apply_to_frame(&src);
            assert_eq!(
                (direct.width, direct.height),
                (frame.width, frame.height),
                "dimension mismatch for {ori:?}"
            );
            assert_eq!(direct.rgba, frame.rgba, "RGBA mismatch for {ori:?}");

            let (iw, ih, idx_out) = ori.apply_to_indexed(src.width, src.height, &pixel_ids(&src));
            assert_eq!((iw, ih), (frame.width, frame.height));
            assert_eq!(idx_out, pixel_ids(&frame), "indexed mismatch for {ori:?}");

            let mapped_rect = ori.apply_to_crop_rect(rect, src.width, src.height);
            assert_eq!(mapped_rect, cur_rect, "rect mismatch for {ori:?}");
            let direct_crop = crop_rgba(&direct, mapped_rect).expect("crop after ori");
            let ori_cropped = ori.apply_to_frame(&crop_rgba(&src, rect).expect("base crop"));
            assert_eq!(direct_crop.rgba, ori_cropped.rgba);

            for op in all_ops {
                let next_ori = ori.compose(op);
                let next_frame = match op {
                    CropTransform::RotateCw => rotate_90_cw(&frame),
                    CropTransform::RotateCcw => rotate_90_ccw(&frame),
                    CropTransform::Rotate180 => rotate_180(&frame),
                    CropTransform::FlipHorizontal => flip_horizontal(&frame),
                    CropTransform::FlipVertical => flip_vertical(&frame),
                };
                let next_rect = cur_rect.transformed(op, cw, ch);
                let (next_w, next_h) = (next_frame.width, next_frame.height);
                queue.push((next_ori, next_frame, next_rect, next_w, next_h));
            }
        }
        assert_eq!(seen.len(), 8);
        for &a in &seen {
            assert!(a.then(a.inverse()).is_identity());
            assert!(a.inverse().then(a).is_identity());
            for &b in &seen {
                let composed = a.then(b).apply_to_frame(&src);
                let step = b.apply_to_frame(&a.apply_to_frame(&src));
                assert_eq!((composed.width, composed.height), (step.width, step.height));
                assert_eq!(composed.rgba, step.rgba);
            }
        }
    }

    #[test]
    fn anim_edit_session_tracks_dirty_undo_redo_and_full_rotation() {
        let mut session = AnimEditSession::new(4, 3);
        assert!(!session.is_dirty());
        assert!(!session.can_undo());
        assert!(!session.can_redo());

        for _ in 0..3 {
            session.push(CropTransform::RotateCw);
            assert!(session.is_dirty());
        }
        // Completing a 360-degree rotation returns cleanly to identity (not dirty) while staying undoable.
        let net = session.push(CropTransform::RotateCw);
        assert!(net.is_identity());
        assert!(!session.is_dirty());
        assert!(session.can_undo());

        let (prev, inv_op) = session.undo().expect("undo 4th rotate");
        assert_eq!(inv_op, Some(CropTransform::RotateCcw));
        assert_eq!(
            prev.lossless_gif_plan(),
            Some((
                None,
                Orientation {
                    flip_h: false,
                    rot_cw: 3
                }
            ))
        );
        assert!(session.is_dirty());
        assert!(session.can_redo());

        let (redone, redo_op) = session.redo().expect("redo 4th rotate");
        assert_eq!(redo_op, Some(CropTransform::RotateCw));
        assert!(redone.is_identity());

        session.push(CropTransform::FlipHorizontal);
        session.mark_saved();
        assert!(!session.is_dirty());

        let (undone_to_id, _) = session.undo().expect("undo back from saved");
        assert!(undone_to_id.is_identity());
        assert!(session.is_dirty());
    }

    #[test]
    fn anim_edit_session_interleaves_monochrome_with_orientation_and_rejects_duplicate() {
        let mut session = AnimEditSession::new(4, 3);
        session.push(CropTransform::RotateCw);
        assert!(session.push_monochrome());
        assert!(session.is_monochrome());
        assert!(session.is_dirty());

        // Undoing once restores color while keeping rotation, then redo restores monochrome.
        let (after_undo_mono, op1) = session.undo().expect("undo monochrome");
        assert_eq!(op1, None);
        assert!(!after_undo_mono.monochrome);
        assert_eq!(
            after_undo_mono.lossless_gif_plan(),
            Some((
                None,
                Orientation {
                    flip_h: false,
                    rot_cw: 1
                }
            ))
        );

        let (after_redo_mono, redo_op1) = session.redo().expect("redo monochrome");
        assert_eq!(redo_op1, None);
        assert!(after_redo_mono.monochrome);
        assert_eq!(
            after_redo_mono.lossless_gif_plan(),
            Some((
                None,
                Orientation {
                    flip_h: false,
                    rot_cw: 1
                }
            ))
        );

        // Duplicate monochrome push must not alter undo/redo or dirty state.
        session.undo().expect("undo monochrome to populate redo");
        assert!(session.can_redo());
        session.redo().expect("redo monochrome");
        session.push(CropTransform::FlipHorizontal);
        session.undo().expect("undo flip to populate redo");
        assert!(session.can_redo());
        assert!(!session.push_monochrome());
        assert!(session.can_redo());

        session.mark_saved();
        assert!(!session.is_dirty());
        let (undone_to_rotated_color, op2) = session.undo().expect("undo monochrome from saved");
        assert_eq!(op2, None);
        assert!(!undone_to_rotated_color.monochrome);
        assert!(session.is_dirty());
    }

    #[test]
    fn anim_edit_session_composes_orientation_crop_resize_and_undo_redo() {
        let mut rgba = Vec::with_capacity(6 * 4 * 4);
        for y in 0..4u8 {
            for x in 0..6u8 {
                rgba.extend_from_slice(&[x * 40, y * 60, (x + y) * 20, 255]);
            }
        }
        let src = DecodedFrame {
            width: 6,
            height: 4,
            rgba,
            delay: Duration::from_millis(50),
        };

        let mut session = AnimEditSession::new(src.width, src.height);
        assert_eq!(session.current_dimensions(), (6, 4));
        // Full-frame crop and same-dimension resize are no-ops.
        assert!(!session.push_crop(CropRect::full(6, 4)));
        assert_eq!(session.push_resize(6, 4, ResizeFilter::Lanczos3), Ok(false));
        assert!(!session.is_dirty());

        // Step 1: Rotate CW -> 4x6.
        session.push(CropTransform::RotateCw);
        let step1_expected = rotate_90_cw(&src);
        assert_eq!(session.current_dimensions(), (4, 6));

        // Step 2: Crop in rotated 4x6 space -> 3x4; commutes before orientation so GIF stays lossless.
        let r1 = CropRect {
            x: 1,
            y: 1,
            width: 3,
            height: 4,
        };
        assert!(session.push_crop(r1));
        assert_eq!(session.current_dimensions(), (3, 4));
        assert!(session.current().lossless_gif_plan().is_some());
        let step2_expected = crop_rgba(&step1_expected, r1).expect("step2");
        let step2_actual = session.current().apply_to_frame(&src).expect("apply step2");
        assert_eq!(step2_actual.rgba, step2_expected.rgba);

        // Step 3: Flip horizontal + second crop -> merges into a single source crop + net orientation.
        session.push(CropTransform::FlipHorizontal);
        let step3_flip = flip_horizontal(&step2_expected);
        let r2 = CropRect {
            x: 1,
            y: 0,
            width: 2,
            height: 3,
        };
        assert!(session.push_crop(r2));
        assert_eq!(session.current_dimensions(), (2, 3));
        assert!(session.current().lossless_gif_plan().is_some());
        let step3_expected = crop_rgba(&step3_flip, r2).expect("step3");
        let step3_actual = session.current().apply_to_frame(&src).expect("apply step3");
        assert_eq!((step3_actual.width, step3_actual.height), (2, 3));
        assert_eq!(step3_actual.rgba, step3_expected.rgba);

        // Step 4: Resize to 4x6 (Nearest), then crop again in resized space, then monochrome.
        assert_eq!(session.push_resize(4, 6, ResizeFilter::Nearest), Ok(true));
        assert!(session.current().lossless_gif_plan().is_none());
        let step4_resized =
            resize_rgba(&step3_expected, 4, 6, ResizeFilter::Nearest).expect("step4 resize");
        let r3 = CropRect {
            x: 1,
            y: 2,
            width: 2,
            height: 3,
        };
        assert!(session.push_crop(r3));
        let step5_cropped = crop_rgba(&step4_resized, r3).expect("step5 crop");
        assert!(session.push_monochrome());
        let step6_expected = apply_monochrome_rgba(&step5_cropped);

        assert_eq!(session.current_dimensions(), (2, 3));
        let step6_actual = session.current().apply_to_frame(&src).expect("apply step6");
        assert_eq!((step6_actual.width, step6_actual.height), (2, 3));
        assert_eq!(step6_actual.rgba, step6_expected.rgba);

        session.mark_saved();
        assert!(!session.is_dirty());

        // Undo through every step back to identity, verifying dimensions and pixels match.
        let mut undo_count = 0;
        while session.undo().is_some() {
            undo_count += 1;
        }
        assert_eq!(undo_count, 7);
        assert!(session.current().is_identity());
        assert_eq!(session.current_dimensions(), (6, 4));
        assert!(session.is_dirty());

        // Redo all the way back to the saved state clears dirty and reproduces exact pixels.
        let mut redo_count = 0;
        while session.redo().is_some() {
            redo_count += 1;
        }
        assert_eq!(redo_count, 7);
        assert!(!session.is_dirty());
        let redone = session
            .current()
            .apply_to_frame(&src)
            .expect("apply redone");
        assert_eq!(redone.rgba, step6_expected.rgba);

        // Invalid resize dimensions are rejected without mutating state.
        assert!(session.push_resize(0, 10, ResizeFilter::Lanczos3).is_err());
        assert_eq!(session.current_dimensions(), (2, 3));

        // Direct AnimEditState canonicalization check for non-commuting resize + orient.
        let mut s = AnimEditState::default();
        assert_eq!(s.push_resize(8, 6, ResizeFilter::Triangle, 6, 4), Ok(true));
        s.push_orientation(CropTransform::RotateCw);
        assert!(matches!(
            s.ops.as_slice(),
            [AnimGeometricOp::Resize(_), AnimGeometricOp::Orient(_)]
        ));
    }

    #[test]
    fn monochrome_bake_preserves_grays_alpha_and_rec709_ordering() {
        for v in 0..=255u8 {
            assert_eq!(srgb_rgb_to_luma_u8(v, v, v), v);
        }
        let lr = srgb_rgb_to_luma_u8(255, 0, 0);
        let lg = srgb_rgb_to_luma_u8(0, 255, 0);
        let lb = srgb_rgb_to_luma_u8(0, 0, 255);
        assert!(lg > lr && lr > lb);

        let mut rgba = vec![255, 0, 0, 128, 40, 200, 10, 255];
        assert!(!is_rgba_monochrome(&rgba));
        bake_monochrome_rgba(&mut rgba);
        assert!(is_rgba_monochrome(&rgba));
        assert_eq!(rgba[0], rgba[1]);
        assert_eq!(rgba[1], rgba[2]);
        assert_eq!(rgba[3], 128);
        assert_eq!(rgba[4], rgba[5]);
        assert_eq!(rgba[5], rgba[6]);
        assert_eq!(rgba[7], 255);

        let frame = DecodedFrame {
            width: 2,
            height: 1,
            rgba: vec![255, 0, 0, 128, 40, 200, 10, 255],
            delay: Duration::from_millis(75),
        };
        let baked = apply_monochrome_rgba(&frame);
        assert_eq!(
            (baked.width, baked.height, baked.delay),
            (2, 1, frame.delay)
        );
        assert!(is_rgba_monochrome(&baked.rgba));
        assert_eq!(baked.rgba, rgba);
    }

    #[test]
    fn pixelate_and_blur_censor_preserve_outside_pixels_and_premultiplied_alpha() {
        let w = 12u32;
        let h = 10u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                rgba[i] = ((x * 23) % 255) as u8;
                rgba[i + 1] = ((y * 29) % 255) as u8;
                rgba[i + 2] = (((x + y) * 19) % 255) as u8;
                rgba[i + 3] = 255;
            }
        }
        // Place transparent zero-RGB pixels adjacent to bright opaque pixels inside the target region.
        let rect = CropRect {
            x: 2,
            y: 2,
            width: 6,
            height: 6,
        };
        for y in rect.y..(rect.y + rect.height) {
            for x in rect.x..(rect.x + rect.width) {
                let i = ((y * w + x) * 4) as usize;
                if x < rect.x + rect.width / 2 {
                    rgba[i..i + 4].copy_from_slice(&[250, 240, 230, 255]);
                } else {
                    rgba[i..i + 4].copy_from_slice(&[0, 0, 0, 0]);
                }
            }
        }
        let frame = DecodedFrame {
            width: w,
            height: h,
            rgba: rgba.clone(),
            delay: Duration::ZERO,
        };

        let pix = pixelate_rgba_region(&frame, rect, 4).expect("pixelate");
        let blurred = blur_rgba_region(&frame, rect, 3).expect("blur");

        // Outside pixels must remain bit-for-bit identical.
        for y in 0..h {
            for x in 0..w {
                if x < rect.x || x >= rect.x + rect.width || y < rect.y || y >= rect.y + rect.height
                {
                    let i = ((y * w + x) * 4) as usize;
                    assert_eq!(&pix.rgba[i..i + 4], &rgba[i..i + 4]);
                    assert_eq!(&blurred.rgba[i..i + 4], &rgba[i..i + 4]);
                }
            }
        }

        // First 4x4 block inside `rect` spans columns 2..6 (3 bright opaque, 1 transparent),
        // so premultiplied averaging must keep bright RGB rather than dark-fringing.
        let sample_pix = ((2 * w + 2) * 4) as usize;
        assert!(pix.rgba[sample_pix] >= 245);
        assert!(pix.rgba[sample_pix + 3] > 180 && pix.rgba[sample_pix + 3] < 200);
        // Every pixel inside that 4x4 block shares the exact same mosaic color.
        for by in 2..6 {
            for bx in 2..6 {
                let idx = ((by * w + bx) * 4) as usize;
                assert_eq!(
                    &pix.rgba[idx..idx + 4],
                    &pix.rgba[sample_pix..sample_pix + 4]
                );
            }
        }

        // Premultiplied blur must never bleed dark RGB=0 from transparent neighbor into bright RGB.
        for by in rect.y..(rect.y + rect.height) {
            for bx in rect.x..(rect.x + rect.width) {
                let idx = ((by * w + bx) * 4) as usize;
                if blurred.rgba[idx + 3] > 2 {
                    assert!(
                        blurred.rgba[idx] >= 240,
                        "expected bright unpremultiplied R at ({bx},{by}), got {:?}",
                        &blurred.rgba[idx..idx + 4]
                    );
                }
            }
        }

        // Boundary edge cases: 1x1 selection and radius larger than selection.
        let tiny_rect = CropRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        let tiny_pix = pixelate_rgba_region(&frame, tiny_rect, 16).expect("1x1 pixelate");
        let tiny_blur = blur_rgba_region(&frame, tiny_rect, 32).expect("1x1 blur");
        assert_eq!(&tiny_pix.rgba[0..4], &rgba[0..4]);
        assert_eq!(&tiny_blur.rgba[0..4], &rgba[0..4]);
    }

    #[test]
    fn blackout_and_censor_preview_match_full_res_apply_and_downscale() {
        let w = 24u32;
        let h = 16u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                rgba[i] = ((x * 17 + 10) % 256) as u8;
                rgba[i + 1] = ((y * 31 + 20) % 256) as u8;
                rgba[i + 2] = (((x + y) * 13) % 256) as u8;
                rgba[i + 3] = 255;
            }
        }
        let frame = DecodedFrame {
            width: w,
            height: h,
            rgba: rgba.clone(),
            delay: Duration::ZERO,
        };
        let rect = CropRect {
            x: 4,
            y: 3,
            width: 12,
            height: 8,
        };

        // Black censor sets interior pixels to opaque #000000 and leaves exterior untouched.
        let black = censor_rgba_region(&frame, rect, CensorMode::Black, 24).expect("black censor");
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let inside = (rect.x..rect.x + rect.width).contains(&x)
                    && (rect.y..rect.y + rect.height).contains(&y);
                if inside {
                    assert_eq!(&black.rgba[i..i + 4], &[0, 0, 0, 255]);
                } else {
                    assert_eq!(&black.rgba[i..i + 4], &rgba[i..i + 4]);
                }
            }
        }

        // Uncapped preview matches full-resolution Apply sub-region bit-for-bit.
        for mode in [CensorMode::Pixelate, CensorMode::Blur, CensorMode::Black] {
            let applied = censor_rgba_region(&frame, rect, mode, 5).expect("apply");
            let (pw, ph, preview_rgba) =
                render_censor_preview_rgba(&frame, rect, mode, 5, 1024).expect("preview");
            assert_eq!((pw, ph), (rect.width, rect.height));
            for ry in 0..rect.height {
                let src_row = (((rect.y + ry) * w + rect.x) * 4) as usize;
                let dst_row = (ry * rect.width * 4) as usize;
                let len = (rect.width * 4) as usize;
                assert_eq!(
                    &preview_rgba[dst_row..dst_row + len],
                    &applied.rgba[src_row..src_row + len],
                    "preview mismatch for {mode:?} row {ry}"
                );
            }
        }

        // Large-selection preview downscales within `max_dim` while preserving aspect ratio.
        let (dw, dh, down_rgba) =
            render_censor_preview_rgba(&frame, rect, CensorMode::Pixelate, 8, 6)
                .expect("downscaled preview");
        assert_eq!(dw, 6);
        assert_eq!(dh, 4);
        assert_eq!(down_rgba.len(), (dw * dh * 4) as usize);
        assert!(down_rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
    }

    #[test]
    fn color_adjustments_cover_tone_hue_sat_rgb_and_alpha_invariants() {
        let frame = DecodedFrame {
            width: 3,
            height: 2,
            rgba: vec![
                200, 40, 20, 255, // red-dominant
                128, 128, 128, 200, // neutral gray with partial alpha
                40, 180, 90, 255, // green-dominant
                0, 0, 0, 255, // pure black
                255, 255, 255, 255, // pure white
                220, 110, 55, 0, // fully transparent (must stay untouched)
            ],
            delay: Duration::from_millis(50),
        };

        // Identity preserves all pixels bit-for-bit.
        assert!(ColorAdjustments::IDENTITY.is_identity());
        let id = apply_color_adjustments_rgba(&frame, ColorAdjustments::IDENTITY).expect("id");
        assert_eq!(id.rgba, frame.rgba);

        // Brightness shifts channels uniformly and matches R=G=B equal shifts.
        let bright = apply_color_adjustments_rgb(
            100,
            120,
            140,
            ColorAdjustments {
                brightness: 20.0,
                ..ColorAdjustments::IDENTITY
            },
        );
        let rgb_equal = apply_color_adjustments_rgb(
            100,
            120,
            140,
            ColorAdjustments {
                red: 20.0,
                green: 20.0,
                blue: 20.0,
                ..ColorAdjustments::IDENTITY
            },
        );
        assert_eq!(bright, rgb_equal);
        assert!(bright[0] > 100 && bright[1] > 120 && bright[2] > 140);

        // Contrast -100 collapses everything to mid-gray 128; +50 expands away from 128.
        let flat = apply_color_adjustments_rgb(
            20,
            128,
            230,
            ColorAdjustments {
                contrast: -100.0,
                ..ColorAdjustments::IDENTITY
            },
        );
        assert_eq!(flat, [128, 128, 128]);
        let punchy = apply_color_adjustments_rgb(
            80,
            128,
            180,
            ColorAdjustments {
                contrast: 50.0,
                ..ColorAdjustments::IDENTITY
            },
        );
        assert!(punchy[0] < 80);
        // 128/255 (~0.502) sits just above 0.5, so positive contrast nudges it to 129.
        assert!((i16::from(punchy[1]) - 128).abs() <= 1);
        assert!(punchy[2] > 180);

        // Gamma preserves 0 and 255 endpoints while lifting (>1) or darkening (<1) midtones.
        let g_high = ColorAdjustments {
            gamma: 2.0,
            ..ColorAdjustments::IDENTITY
        };
        let g_low = ColorAdjustments {
            gamma: 0.5,
            ..ColorAdjustments::IDENTITY
        };
        assert_eq!(apply_color_adjustments_rgb(0, 255, 0, g_high), [0, 255, 0]);
        assert!(apply_color_adjustments_rgb(128, 128, 128, g_high)[0] > 128);
        assert!(apply_color_adjustments_rgb(128, 128, 128, g_low)[0] < 128);

        // Hue +120 rotates pure red to pure green; -120 rotates red to pure blue; gray is invariant.
        assert_eq!(
            apply_color_adjustments_rgb(
                255,
                0,
                0,
                ColorAdjustments {
                    hue: 120.0,
                    ..ColorAdjustments::IDENTITY
                }
            ),
            [0, 255, 0]
        );
        assert_eq!(
            apply_color_adjustments_rgb(
                255,
                0,
                0,
                ColorAdjustments {
                    hue: -120.0,
                    ..ColorAdjustments::IDENTITY
                }
            ),
            [0, 0, 255]
        );
        assert_eq!(
            apply_color_adjustments_rgb(
                140,
                140,
                140,
                ColorAdjustments {
                    hue: 95.0,
                    saturation: 80.0,
                    ..ColorAdjustments::IDENTITY
                }
            ),
            [140, 140, 140]
        );

        // Saturation -100 desaturates to Rec.709 luma; +100 boosts saturation.
        let desat = apply_color_adjustments_rgb(
            200,
            50,
            50,
            ColorAdjustments {
                saturation: -100.0,
                ..ColorAdjustments::IDENTITY
            },
        );
        assert_eq!(desat[0], desat[1]);
        assert_eq!(desat[1], desat[2]);
        let sat = apply_color_adjustments_rgb(
            200,
            100,
            100,
            ColorAdjustments {
                saturation: 100.0,
                ..ColorAdjustments::IDENTITY
            },
        );
        assert!(sat[0] > 200 && sat[1] < 100 && sat[2] < 100);

        // R/G/B isolation and alpha preservation across full frame.
        let red_only = apply_color_adjustments_rgb(
            100,
            100,
            100,
            ColorAdjustments {
                red: 25.0,
                ..ColorAdjustments::IDENTITY
            },
        );
        assert!(red_only[0] > 150 && red_only[1] == 100 && red_only[2] == 100);

        let full_adj = apply_color_adjustments_rgba(
            &frame,
            ColorAdjustments {
                brightness: 10.0,
                contrast: 15.0,
                gamma: 1.2,
                hue: 30.0,
                saturation: 20.0,
                red: 5.0,
                green: -5.0,
                blue: 10.0,
                ..ColorAdjustments::IDENTITY
            },
        )
        .expect("full color adjust");
        assert_eq!(full_adj.delay, Duration::from_millis(50));
        // Partial alpha at pixel 1 preserved, transparent pixel 5 completely untouched.
        assert_eq!(full_adj.rgba[7], 200);
        assert_eq!(&full_adj.rgba[20..24], &[220, 110, 55, 0]);

        // Levels input/midtone/output mapping and clamping invariants.
        let levels_in = ColorAdjustments {
            levels_in_black: 50.0,
            levels_in_white: 200.0,
            ..ColorAdjustments::IDENTITY
        };
        assert!(!levels_in.is_identity());
        assert!(!levels_in.is_levels_identity());
        let mapped_in = apply_color_adjustments_rgb(50, 125, 200, levels_in);
        assert_eq!(mapped_in[0], 0);
        assert!((i16::from(mapped_in[1]) - 128).abs() <= 1);
        assert_eq!(mapped_in[2], 255);
        assert_eq!(
            apply_color_adjustments_rgb(10, 250, 0, levels_in),
            [0, 255, 0]
        );

        let levels_mid = ColorAdjustments {
            levels_midtone: 2.0,
            ..ColorAdjustments::IDENTITY
        };
        assert_eq!(
            apply_color_adjustments_rgb(0, 255, 0, levels_mid),
            [0, 255, 0]
        );
        assert!(apply_color_adjustments_rgb(128, 128, 128, levels_mid)[0] > 170);

        let levels_out = ColorAdjustments {
            levels_out_black: 40.0,
            levels_out_white: 210.0,
            ..ColorAdjustments::IDENTITY
        };
        assert_eq!(
            apply_color_adjustments_rgb(0, 255, 128, levels_out),
            [40, 210, 125]
        );

        // Inverted output levels invert the tonal range cleanly.
        let levels_inv = ColorAdjustments {
            levels_out_black: 255.0,
            levels_out_white: 0.0,
            ..ColorAdjustments::IDENTITY
        };
        assert_eq!(
            apply_color_adjustments_rgb(0, 255, 100, levels_inv),
            [255, 0, 155]
        );

        // Degenerate / inverted input bounds clamp safely so in_white >= in_black + 1.
        let clamped_bad = ColorAdjustments {
            levels_in_black: 200.0,
            levels_in_white: 100.0,
            levels_midtone: f32::NAN,
            ..ColorAdjustments::IDENTITY
        }
        .clamped();
        assert_eq!(clamped_bad.levels_in_black, 200.0);
        assert_eq!(clamped_bad.levels_in_white, 201.0);
        assert_eq!(clamped_bad.levels_midtone, 1.0);
    }
}
