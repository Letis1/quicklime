use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

use rqrr::PreparedImage;
use rxing::common::{GlobalHistogramBinarizer, HybridBinarizer};
use rxing::multi::MultipleBarcodeReader;
use rxing::multi::qrcode::QRCodeMultiReader;
use rxing::qrcode::QRCodeReader;
use rxing::qrcode::cpp_port::QrReader;
use rxing::{
    BarcodeFormat, BinaryBitmap, DecodeHints, Luma8Source, RXingResult, RXingResultMetadataType,
    RXingResultMetadataValue, Reader,
};

use super::srgb_rgb_to_luma_u8;

const MAX_FAST_SCAN_DIM: u32 = 1600;
const MAX_NATIVE_FAST_DIM: u32 = 2048;
const MAX_FALLBACK_SCAN_DIM: u32 = 4096;
const MAX_STAGE3_DIM: u32 = 1024;
const MIN_UPSCALE_SIDE: u32 = 160;
const TARGET_UPSCALE_SIDE: u32 = 256;

/// QR error-correction capacity level reported by the decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrEccLevel {
    L,
    M,
    Q,
    H,
}

impl QrEccLevel {
    fn from_quirc_u16(raw: u16) -> Self {
        match raw {
            0 => Self::M,
            1 => Self::L,
            2 => Self::H,
            3 => Self::Q,
            _ => Self::M,
        }
    }

    fn from_label(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "L" => Some(Self::L),
            "M" => Some(Self::M),
            "Q" => Some(Self::Q),
            "H" => Some(Self::H),
            _ => None,
        }
    }

    /// Returns the standard single-letter ECC level (`L`, `M`, `Q`, or `H`).
    pub fn label(self) -> &'static str {
        match self {
            Self::L => "L",
            Self::M => "M",
            Self::Q => "Q",
            Self::H => "H",
        }
    }
}

/// Parsed Wi-Fi network credentials from a `WIFI:` QR payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiQr {
    pub ssid: String,
    pub security: String,
    pub password: Option<String>,
    pub hidden: bool,
}

/// Parsed contact summary from a vCard or `MECARD:` QR payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactQr {
    pub name: Option<String>,
    pub org: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub raw: String,
}

/// Classified payload decoded from a QR code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrPayload {
    Url(String),
    Wifi(WifiQr),
    Email {
        address: String,
        subject: Option<String>,
        body: Option<String>,
        mailto_url: String,
    },
    Phone(String),
    Sms {
        recipient: String,
        body: Option<String>,
    },
    Geo {
        latitude: String,
        longitude: String,
        query: Option<String>,
    },
    Contact(ContactQr),
    OtpAuth {
        kind: String,
        label: String,
        issuer: Option<String>,
        raw: String,
    },
    Text(String),
    Binary(Vec<u8>),
}

impl QrPayload {
    /// Returns a concise human-readable category label for UI badges.
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Url(_) => "Link",
            Self::Wifi(_) => "Wi-Fi",
            Self::Email { .. } => "Email",
            Self::Phone(_) => "Phone",
            Self::Sms { .. } => "SMS",
            Self::Geo { .. } => "Location",
            Self::Contact(_) => "Contact",
            Self::OtpAuth { .. } => "2FA Token",
            Self::Text(_) => "Text",
            Self::Binary(_) => "Binary",
        }
    }

    /// Returns the text copied when the user activates `Copy` or `Copy All`.
    pub fn copy_text(&self) -> String {
        match self {
            Self::Url(url) => url.clone(),
            Self::Wifi(wifi) => match &wifi.password {
                Some(password) => format!(
                    "Network: {}\nSecurity: {}\nPassword: {}",
                    wifi.ssid, wifi.security, password
                ),
                None => format!("Network: {}\nSecurity: {}", wifi.ssid, wifi.security),
            },
            Self::Email {
                address,
                subject,
                body,
                mailto_url,
            } => {
                if subject.is_none() && body.is_none() {
                    address.clone()
                } else {
                    mailto_url.clone()
                }
            }
            Self::Phone(num) => num.clone(),
            Self::Sms { recipient, body } => match body {
                Some(msg) if !msg.is_empty() => format!("{recipient}: {msg}"),
                _ => recipient.clone(),
            },
            Self::Geo {
                latitude,
                longitude,
                ..
            } => format!("{latitude}, {longitude}"),
            Self::Contact(contact) => contact.raw.clone(),
            Self::OtpAuth { raw, .. } => raw.clone(),
            Self::Text(text) => text.clone(),
            Self::Binary(bytes) => format_hex_bytes(bytes),
        }
    }

    /// Returns a safe external URL (`http://`, `https://`, or `mailto:`) when launchable.
    pub fn openable_url(&self) -> Option<&str> {
        match self {
            Self::Url(url) if crate::platform::is_safe_external_url(url) => Some(url.as_str()),
            Self::Email { mailto_url, .. } if crate::platform::is_safe_external_url(mailto_url) => {
                Some(mailto_url.as_str())
            }
            _ => None,
        }
    }
}

/// Decoded QR code detection with image-space bounding corners and parsed payload.
#[derive(Debug, Clone, PartialEq)]
pub struct QrCodeDetection {
    /// Four quadrilateral corners in original image pixel coordinates, ordered cyclically
    /// starting at the top-leftmost corner.
    pub corners: [[f32; 2]; 4],
    /// QR symbol version (`1..=40`) when reported by the decoder.
    pub version: Option<u8>,
    /// Error-correction level when reported by the decoder.
    pub ecc: Option<QrEccLevel>,
    /// Raw decoded payload bytes.
    pub raw_bytes: Vec<u8>,
    /// Classified payload suitable for UI presentation and actions.
    pub payload: QrPayload,
}

#[derive(Clone, Copy)]
struct ScanTransform {
    orig_w: f32,
    orig_h: f32,
    scale_x: f32,
    scale_y: f32,
    pad: usize,
    rotate_inv: Option<(f32, f32, f32, f32)>,
}

impl ScanTransform {
    fn map_point(self, sx: f32, sy: f32) -> [f32; 2] {
        let lx = sx - self.pad as f32;
        let ly = sy - self.pad as f32;
        let (ux, uy) = if let Some((cx, cy, rcx, rcy)) = self.rotate_inv {
            let cos45 = std::f32::consts::FRAC_1_SQRT_2;
            let dx = lx - rcx;
            let dy = ly - rcy;
            (cx + cos45 * dx + cos45 * dy, cy - cos45 * dx + cos45 * dy)
        } else {
            (lx, ly)
        };
        [
            (ux * self.scale_x).clamp(0.0, self.orig_w),
            (uy * self.scale_y).clamp(0.0, self.orig_h),
        ]
    }
}

struct DetectionRecord {
    det: QrCodeDetection,
    exact_corners: bool,
    exact_raw_bytes: bool,
}

fn is_cancelled(cancel: &AtomicBool) -> bool {
    cancel.load(AtomicOrdering::Relaxed)
}

/// Scans tightly packed `RGBA8` pixels for QR codes using a dual-engine (`rxing` + `rqrr`)
/// multi-scale, multi-binarizer, and contrast-enhanced escalation pipeline.
#[cfg_attr(not(test), allow(dead_code))]
pub fn scan_qr_codes_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<QrCodeDetection> {
    scan_qr_codes_rgba_cancelable(width, height, rgba, &AtomicBool::new(false))
}

/// Cancelable variant of [`scan_qr_codes_rgba`] checking `cancel` between stages and passes.
pub fn scan_qr_codes_rgba_cancelable(
    width: u32,
    height: u32,
    rgba: &[u8],
    cancel: &AtomicBool,
) -> Vec<QrCodeDetection> {
    if is_cancelled(cancel) {
        return Vec::new();
    }
    let Some(expected_len) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return Vec::new();
    };
    if width == 0 || height == 0 || rgba.len() != expected_len {
        return Vec::new();
    }

    let max_side = width.max(height);
    let min_side = width.min(height);
    let mut records: Vec<DetectionRecord> = Vec::new();

    // Stage 1: Fast primary pass (upscaled tiny images, native <=2048, or 1600px downscale).
    let (primary_w, primary_h, luma_white, luma_black, has_alpha) =
        if max_side <= MAX_NATIVE_FAST_DIM {
            if min_side < MIN_UPSCALE_SIDE {
                let scale = (TARGET_UPSCALE_SIDE / min_side)
                    .clamp(2, 8)
                    .min((MAX_FALLBACK_SCAN_DIM / max_side).max(1));
                let (lw, lb, alpha) = build_luma_upscaled(width, height, rgba, scale);
                (
                    (width * scale) as usize,
                    (height * scale) as usize,
                    lw,
                    lb,
                    alpha,
                )
            } else {
                let (lw, lb, alpha) = build_luma_native(width, height, rgba);
                (width as usize, height as usize, lw, lb, alpha)
            }
        } else {
            let (pw, ph) = fit_dimensions(width, height, MAX_FAST_SCAN_DIM);
            let (lw, lb, alpha) = build_luma_downscaled(width, height, rgba, pw, ph);
            (pw as usize, ph as usize, lw, lb, alpha)
        };

    run_luma_polarity_passes(
        primary_w,
        primary_h,
        &luma_white,
        has_alpha.then_some(luma_black.as_slice()),
        width as f32,
        height as f32,
        width as f32 / primary_w as f32,
        height as f32 / primary_h as f32,
        None,
        cancel,
        &mut records,
    );
    if is_cancelled(cancel) {
        return Vec::new();
    }

    // Complementary multi-scale passes so mixed-size QR codes (e.g. giant + tiny in 4K) both decode.
    let primary_max = primary_w.max(primary_h) as u32;
    if max_side > MAX_NATIVE_FAST_DIM {
        let (hw, hh, lw, lb, alpha) = if max_side <= MAX_FALLBACK_SCAN_DIM {
            let (lw, lb, alpha) = build_luma_native(width, height, rgba);
            (width as usize, height as usize, lw, lb, alpha)
        } else {
            let (fw, fh) = fit_dimensions(width, height, MAX_FALLBACK_SCAN_DIM);
            let (lw, lb, alpha) = build_luma_downscaled(width, height, rgba, fw, fh);
            (fw as usize, fh as usize, lw, lb, alpha)
        };
        run_luma_polarity_passes(
            hw,
            hh,
            &lw,
            alpha.then_some(lb.as_slice()),
            width as f32,
            height as f32,
            width as f32 / hw as f32,
            height as f32 / hh as f32,
            None,
            cancel,
            &mut records,
        );
        if is_cancelled(cancel) {
            return Vec::new();
        }
    } else if primary_max > 700 {
        let (dw, dh) = fit_dimensions(width, height, 512);
        let (lw, lb, alpha) = build_luma_downscaled(width, height, rgba, dw, dh);
        run_luma_polarity_passes(
            dw as usize,
            dh as usize,
            &lw,
            alpha.then_some(lb.as_slice()),
            width as f32,
            height as f32,
            width as f32 / dw as f32,
            height as f32 / dh as f32,
            None,
            cancel,
            &mut records,
        );
        if is_cancelled(cancel) {
            return Vec::new();
        }
    }

    if !records.is_empty() {
        return finalize_detections(records, height);
    }

    // Stage 2: Remaining pyramid scales when Stage 1 + complementary pass found nothing.
    let mut downscale_targets = Vec::new();
    if primary_max > 1024 + 96 {
        downscale_targets.push(1024u32);
    }
    if primary_max > 512 + 96 && max_side > MAX_NATIVE_FAST_DIM {
        downscale_targets.push(512u32);
    }
    if primary_max >= 320 {
        let half = (primary_max / 2).max(180);
        if half.abs_diff(512) > 64 && downscale_targets.iter().all(|&t| t.abs_diff(half) > 64) {
            downscale_targets.push(half);
        }
    }
    for target_dim in downscale_targets {
        if is_cancelled(cancel) {
            return Vec::new();
        }
        let (dw, dh) = fit_dimensions(width, height, target_dim);
        let (lw, lb, alpha) = build_luma_downscaled(width, height, rgba, dw, dh);
        run_luma_polarity_passes(
            dw as usize,
            dh as usize,
            &lw,
            alpha.then_some(lb.as_slice()),
            width as f32,
            height as f32,
            width as f32 / dw as f32,
            height as f32 / dh as f32,
            None,
            cancel,
            &mut records,
        );
        if !records.is_empty() {
            return finalize_detections(records, height);
        }
    }

    if max_side <= MAX_NATIVE_FAST_DIM && min_side >= MIN_UPSCALE_SIDE && max_side <= 1200 {
        if is_cancelled(cancel) {
            return Vec::new();
        }
        let (lw, lb, alpha) = build_luma_upscaled(width, height, rgba, 2);
        let uw = width as usize * 2;
        let uh = height as usize * 2;
        run_luma_polarity_passes(
            uw,
            uh,
            &lw,
            alpha.then_some(lb.as_slice()),
            width as f32,
            height as f32,
            0.5,
            0.5,
            None,
            cancel,
            &mut records,
        );
        if !records.is_empty() {
            return finalize_detections(records, height);
        }
    }

    if is_cancelled(cancel) {
        return Vec::new();
    }

    // Stage 3: Color-channel extraction, contrast stretch, sharpening, morphology, and 45-degree rotation.
    let (s3_w, s3_h) = if max_side <= MAX_STAGE3_DIM {
        (width as usize, height as usize)
    } else {
        let (fw, fh) = fit_dimensions(width, height, MAX_STAGE3_DIM);
        (fw as usize, fh as usize)
    };
    let s3_sx = width as f32 / s3_w as f32;
    let s3_sy = height as f32 / s3_h as f32;

    let (min_rgb, inv_max_rgb) = build_color_channel_lumas(width, height, rgba, s3_w, s3_h);
    run_engines_on_luma(
        s3_w,
        s3_h,
        &min_rgb,
        false,
        width as f32,
        height as f32,
        s3_sx,
        s3_sy,
        None,
        cancel,
        &mut records,
    );
    if is_cancelled(cancel) {
        return Vec::new();
    }
    if !records.is_empty() {
        return finalize_detections(records, height);
    }

    run_engines_on_luma(
        s3_w,
        s3_h,
        &inv_max_rgb,
        false,
        width as f32,
        height as f32,
        s3_sx,
        s3_sy,
        None,
        cancel,
        &mut records,
    );
    if is_cancelled(cancel) {
        return Vec::new();
    }
    if !records.is_empty() {
        return finalize_detections(records, height);
    }

    let base_s3_luma = if s3_w == primary_w && s3_h == primary_h {
        luma_white
    } else {
        build_luma_downscaled(width, height, rgba, s3_w as u32, s3_h as u32).0
    };

    if let Some(stretched) = stretch_luma_contrast(&base_s3_luma) {
        run_luma_polarity_passes(
            s3_w,
            s3_h,
            &stretched,
            None,
            width as f32,
            height as f32,
            s3_sx,
            s3_sy,
            None,
            cancel,
            &mut records,
        );
        if is_cancelled(cancel) {
            return Vec::new();
        }
        if !records.is_empty() {
            return finalize_detections(records, height);
        }
    }

    let sharpened = unsharp_mask_luma(s3_w, s3_h, &base_s3_luma);
    run_luma_polarity_passes(
        s3_w,
        s3_h,
        &sharpened,
        None,
        width as f32,
        height as f32,
        s3_sx,
        s3_sy,
        None,
        cancel,
        &mut records,
    );
    if is_cancelled(cancel) {
        return Vec::new();
    }
    if !records.is_empty() {
        return finalize_detections(records, height);
    }

    // Morphological dark dilation (3x3 min filter) connects spaced-dot / rounded QR modules.
    let (dot_w, dot_h, dot_luma) = if s3_w.max(s3_h) >= 320 {
        let (hw, hh) = fit_dimensions(width, height, (s3_w.max(s3_h) as u32 / 2).max(180));
        let (lw, _, _) = build_luma_downscaled(width, height, rgba, hw, hh);
        (hw as usize, hh as usize, lw)
    } else {
        (s3_w, s3_h, base_s3_luma.clone())
    };
    let dilated = erode_dark_3x3(dot_w, dot_h, &dot_luma);
    run_luma_polarity_passes(
        dot_w,
        dot_h,
        &dilated,
        None,
        width as f32,
        height as f32,
        width as f32 / dot_w as f32,
        height as f32 / dot_h as f32,
        None,
        cancel,
        &mut records,
    );
    if is_cancelled(cancel) {
        return Vec::new();
    }
    if !records.is_empty() {
        return finalize_detections(records, height);
    }

    let inv_dot: Vec<u8> = dot_luma.iter().map(|&v| 255 - v).collect();
    let dilated_inv = erode_dark_3x3(dot_w, dot_h, &inv_dot);
    run_engines_on_luma(
        dot_w,
        dot_h,
        &dilated_inv,
        false,
        width as f32,
        height as f32,
        width as f32 / dot_w as f32,
        height as f32 / dot_h as f32,
        None,
        cancel,
        &mut records,
    );
    if is_cancelled(cancel) {
        return Vec::new();
    }
    if !records.is_empty() {
        return finalize_detections(records, height);
    }

    let (rot_w, rot_h, rot_luma, rot_inv) = rotate_luma_45(s3_w, s3_h, &base_s3_luma);
    run_luma_polarity_passes(
        rot_w,
        rot_h,
        &rot_luma,
        None,
        width as f32,
        height as f32,
        s3_sx,
        s3_sy,
        Some(rot_inv),
        cancel,
        &mut records,
    );
    if is_cancelled(cancel) {
        return Vec::new();
    }

    finalize_detections(records, height)
}

fn finalize_detections(records: Vec<DetectionRecord>, image_height: u32) -> Vec<QrCodeDetection> {
    let mut detections: Vec<QrCodeDetection> = records.into_iter().map(|r| r.det).collect();
    sort_detections_reading_order(&mut detections, image_height);
    detections
}

#[allow(clippy::too_many_arguments)]
fn run_luma_polarity_passes(
    scan_w: usize,
    scan_h: usize,
    luma_white: &[u8],
    luma_black: Option<&[u8]>,
    orig_w: f32,
    orig_h: f32,
    scale_x: f32,
    scale_y: f32,
    rotate_inv: Option<(f32, f32, f32, f32)>,
    cancel: &AtomicBool,
    out: &mut Vec<DetectionRecord>,
) {
    if is_cancelled(cancel) {
        return;
    }
    run_engines_on_luma(
        scan_w, scan_h, luma_white, false, orig_w, orig_h, scale_x, scale_y, rotate_inv, cancel,
        out,
    );
    if !is_cancelled(cancel)
        && let Some(black) = luma_black
    {
        run_engines_on_luma(
            scan_w, scan_h, black, true, orig_w, orig_h, scale_x, scale_y, rotate_inv, cancel, out,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn run_engines_on_luma(
    scan_w: usize,
    scan_h: usize,
    luma: &[u8],
    invert: bool,
    orig_w: f32,
    orig_h: f32,
    scale_x: f32,
    scale_y: f32,
    rotate_inv: Option<(f32, f32, f32, f32)>,
    cancel: &AtomicBool,
    out: &mut Vec<DetectionRecord>,
) {
    if is_cancelled(cancel) || scan_w == 0 || scan_h == 0 || luma.len() < scan_w * scan_h {
        return;
    }

    // Pad with synthetic white quiet-zone border so tightly cropped QR codes still decode.
    let pad = (scan_w.min(scan_h) / 16).clamp(16, 48);
    let pw = scan_w + pad * 2;
    let ph = scan_h + pad * 2;
    let xform = ScanTransform {
        orig_w,
        orig_h,
        scale_x,
        scale_y,
        pad,
        rotate_inv,
    };

    let mut padded = vec![255u8; pw * ph];
    for y in 0..scan_h {
        let src_row = &luma[y * scan_w..(y + 1) * scan_w];
        let dst_off = (y + pad) * pw + pad;
        if invert {
            for (dst, &v) in padded[dst_off..dst_off + scan_w].iter_mut().zip(src_row) {
                *dst = 255 - v;
            }
        } else {
            padded[dst_off..dst_off + scan_w].copy_from_slice(src_row);
        }
    }

    // Engine 1: rxing's zxing-cpp port (QrReader) with HybridBinarizer + TryHarder + AlsoInverted.
    let cpp_hints = DecodeHints {
        TryHarder: Some(true),
        AlsoInverted: Some(true),
        PossibleFormats: Some(HashSet::from([
            BarcodeFormat::QR_CODE,
            BarcodeFormat::MICRO_QR_CODE,
            BarcodeFormat::RECTANGULAR_MICRO_QR_CODE,
        ])),
        ..DecodeHints::default()
    };
    run_rxing_cpp_reader(&padded, pw as u32, ph as u32, &cpp_hints, true, xform, out);
    if is_cancelled(cancel) {
        return;
    }
    run_rxing_cpp_reader(&padded, pw as u32, ph as u32, &cpp_hints, false, xform, out);
    if is_cancelled(cancel) {
        return;
    }

    // Engine 2: rqrr (normal + inverted) — excels on clean/perspective-warped codes & exact metadata.
    run_rqrr_pass(pw, ph, &padded, false, xform, out);
    if is_cancelled(cancel) {
        return;
    }
    run_rqrr_pass(pw, ph, &padded, true, xform, out);
    if is_cancelled(cancel) {
        return;
    }

    // Engine 3: Classic ZXing QRCodeMultiReader + single QRCodeReader across both binarizers.
    let qr_hints = DecodeHints {
        TryHarder: Some(true),
        AlsoInverted: Some(true),
        PossibleFormats: Some(HashSet::from([BarcodeFormat::QR_CODE])),
        ..DecodeHints::default()
    };
    run_rxing_multi_reader(&padded, pw as u32, ph as u32, &qr_hints, true, xform, out);
    if is_cancelled(cancel) {
        return;
    }
    run_rxing_multi_reader(&padded, pw as u32, ph as u32, &qr_hints, false, xform, out);
    if is_cancelled(cancel) {
        return;
    }

    if out.is_empty() {
        run_rxing_single_reader(&padded, pw as u32, ph as u32, &qr_hints, true, xform, out);
        if is_cancelled(cancel) {
            return;
        }
        run_rxing_single_reader(&padded, pw as u32, ph as u32, &qr_hints, false, xform, out);
    }
}

fn run_rqrr_pass(
    pw: usize,
    ph: usize,
    padded: &[u8],
    invert: bool,
    xform: ScanTransform,
    out: &mut Vec<DetectionRecord>,
) {
    let pad = xform.pad;
    let mut prepared = PreparedImage::prepare_from_greyscale(pw, ph, |x, y| {
        if invert && (x < pad || y < pad || x >= pw - pad || y >= ph - pad) {
            255
        } else {
            let v = padded[y * pw + x];
            if invert { 255 - v } else { v }
        }
    });

    for grid in prepared.detect_grids() {
        let mut raw_bytes = Vec::new();
        let Ok(meta) = grid.decode_to(&mut raw_bytes) else {
            continue;
        };
        let corners = order_quad_corners([
            xform.map_point(grid.bounds[0].x as f32, grid.bounds[0].y as f32),
            xform.map_point(grid.bounds[1].x as f32, grid.bounds[1].y as f32),
            xform.map_point(grid.bounds[2].x as f32, grid.bounds[2].y as f32),
            xform.map_point(grid.bounds[3].x as f32, grid.bounds[3].y as f32),
        ]);
        let payload = decode_qr_payload(&raw_bytes);
        let version = u8::try_from(meta.version.0).ok();
        let ecc = Some(QrEccLevel::from_quirc_u16(meta.ecc_level));
        push_or_merge_detection(
            out,
            DetectionRecord {
                det: QrCodeDetection {
                    corners,
                    version,
                    ecc,
                    raw_bytes,
                    payload,
                },
                exact_corners: true,
                exact_raw_bytes: true,
            },
        );
    }
}

fn run_rxing_cpp_reader(
    padded: &[u8],
    pw: u32,
    ph: u32,
    hints: &DecodeHints,
    use_hybrid: bool,
    xform: ScanTransform,
    out: &mut Vec<DetectionRecord>,
) {
    let Ok(src) = Luma8Source::new_with_slice(padded, pw, ph) else {
        return;
    };
    let mut reader = QrReader;
    let results = if use_hybrid {
        let mut bitmap = BinaryBitmap::new(HybridBinarizer::new(src));
        reader.decode_multiple_with_hints(&mut bitmap, hints)
    } else {
        let mut bitmap = BinaryBitmap::new(GlobalHistogramBinarizer::new(src));
        reader.decode_multiple_with_hints(&mut bitmap, hints)
    };
    if let Ok(list) = results {
        for res in list {
            record_rxing_result(&res, true, xform, out);
        }
    }
}

fn run_rxing_multi_reader(
    padded: &[u8],
    pw: u32,
    ph: u32,
    hints: &DecodeHints,
    use_hybrid: bool,
    xform: ScanTransform,
    out: &mut Vec<DetectionRecord>,
) {
    let Ok(src) = Luma8Source::new_with_slice(padded, pw, ph) else {
        return;
    };
    let mut reader = QRCodeMultiReader::new();
    let results = if use_hybrid {
        let mut bitmap = BinaryBitmap::new(HybridBinarizer::new(src));
        reader.decode_multiple_with_hints(&mut bitmap, hints)
    } else {
        let mut bitmap = BinaryBitmap::new(GlobalHistogramBinarizer::new(src));
        reader.decode_multiple_with_hints(&mut bitmap, hints)
    };
    if let Ok(list) = results {
        for res in list {
            record_rxing_result(&res, false, xform, out);
        }
    }
}

fn run_rxing_single_reader(
    padded: &[u8],
    pw: u32,
    ph: u32,
    hints: &DecodeHints,
    use_hybrid: bool,
    xform: ScanTransform,
    out: &mut Vec<DetectionRecord>,
) {
    let Ok(src) = Luma8Source::new_with_slice(padded, pw, ph) else {
        return;
    };
    let mut reader = QRCodeReader::new();
    let result = if use_hybrid {
        let mut bitmap = BinaryBitmap::new(HybridBinarizer::new(src));
        reader.decode_with_hints(&mut bitmap, hints)
    } else {
        let mut bitmap = BinaryBitmap::new(GlobalHistogramBinarizer::new(src));
        reader.decode_with_hints(&mut bitmap, hints)
    };
    if let Ok(res) = result {
        record_rxing_result(&res, false, xform, out);
    }
}

fn record_rxing_result(
    res: &RXingResult,
    is_outer_quad: bool,
    xform: ScanTransform,
    out: &mut Vec<DetectionRecord>,
) {
    let text = res.getText();
    let meta = res.getRXingResultMetadata();
    let byte_segments = match meta.get(&RXingResultMetadataType::BYTE_SEGMENTS) {
        Some(RXingResultMetadataValue::ByteSegments(segs)) if !segs.is_empty() => {
            let total: usize = segs.iter().map(Vec::len).sum();
            let mut joined = Vec::with_capacity(total);
            for s in segs {
                joined.extend_from_slice(s);
            }
            Some(joined)
        }
        _ => None,
    };

    let (raw_bytes, exact_raw_bytes) = if is_outer_quad && !res.getRawBytes().is_empty() {
        (res.getRawBytes().to_vec(), true)
    } else if let Some(bytes) = byte_segments {
        (bytes, true)
    } else {
        (text.as_bytes().to_vec(), false)
    };

    let payload =
        if !text.is_empty() && !has_disallowed_control_chars(text) && !text.contains('\u{FFFD}') {
            parse_qr_payload(text)
        } else {
            decode_qr_payload(&raw_bytes)
        };

    let ecc = match meta.get(&RXingResultMetadataType::ERROR_CORRECTION_LEVEL) {
        Some(RXingResultMetadataValue::ErrorCorrectionLevel(lvl)) => QrEccLevel::from_label(lvl),
        _ => None,
    };

    let pts = res.getPoints();
    let (corners, exact_corners) = if is_outer_quad && pts.len() == 4 {
        (
            order_quad_corners([
                xform.map_point(pts[0].x, pts[0].y),
                xform.map_point(pts[1].x, pts[1].y),
                xform.map_point(pts[2].x, pts[2].y),
                xform.map_point(pts[3].x, pts[3].y),
            ]),
            true,
        )
    } else if pts.len() >= 3 {
        let mapped: Vec<[f32; 2]> = pts.iter().map(|p| xform.map_point(p.x, p.y)).collect();
        (
            reconstruct_outer_quad_from_finders(&mapped, raw_bytes.len()),
            false,
        )
    } else {
        return;
    };

    push_or_merge_detection(
        out,
        DetectionRecord {
            det: QrCodeDetection {
                corners,
                version: None,
                ecc,
                raw_bytes,
                payload,
            },
            exact_corners,
            exact_raw_bytes,
        },
    );
}

fn reconstruct_outer_quad_from_finders(pts: &[[f32; 2]], payload_len: usize) -> [[f32; 2]; 4] {
    let p0 = pts[0];
    let p1 = pts[1];
    let p2 = pts[2];
    let d01 = dist_sq(p0, p1);
    let d12 = dist_sq(p1, p2);
    let d20 = dist_sq(p2, p0);

    // TL is the finder pattern opposite the longest hypotenuse of the 3-finder triangle.
    let (tl, a, b) = if d12 >= d01 && d12 >= d20 {
        (p0, p1, p2)
    } else if d20 >= d01 && d20 >= d12 {
        (p1, p0, p2)
    } else {
        (p2, p0, p1)
    };

    let cross = (a[0] - tl[0]) * (b[1] - tl[1]) - (a[1] - tl[1]) * (b[0] - tl[0]);
    let (tr, bl) = if cross >= 0.0 { (a, b) } else { (b, a) };

    let u = [tr[0] - tl[0], tr[1] - tl[1]];
    let v = [bl[0] - tl[0], bl[1] - tl[1]];

    // Estimate module dimension N (finder centers sit at 3.5 and N - 3.5 modules).
    let n_est: f32 = if payload_len <= 18 {
        21.0
    } else if payload_len <= 42 {
        25.0
    } else if payload_len <= 76 {
        29.0
    } else if payload_len <= 125 {
        33.0
    } else if payload_len <= 190 {
        37.0
    } else {
        41.0
    };
    let span = (n_est - 7.0).max(14.0);
    let pad_frac = 3.5 / span;

    let outer_tl = [
        tl[0] - (u[0] + v[0]) * pad_frac,
        tl[1] - (u[1] + v[1]) * pad_frac,
    ];
    let outer_tr = [
        tr[0] + (u[0] - v[0]) * pad_frac,
        tr[1] + (u[1] - v[1]) * pad_frac,
    ];
    let outer_bl = [
        bl[0] + (v[0] - u[0]) * pad_frac,
        bl[1] + (v[1] - u[1]) * pad_frac,
    ];
    let br_center = [tl[0] + u[0] + v[0], tl[1] + u[1] + v[1]];
    let outer_br = [
        br_center[0] + (u[0] + v[0]) * pad_frac,
        br_center[1] + (u[1] + v[1]) * pad_frac,
    ];

    order_quad_corners([outer_tl, outer_tr, outer_br, outer_bl])
}

fn dist_sq(a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    dx * dx + dy * dy
}

fn fit_dimensions(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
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

fn composite_luma_on_white_and_black(r: u8, g: u8, b: u8, a: u8) -> (u8, u8) {
    let y = srgb_rgb_to_luma_u8(r, g, b) as u16;
    if a == 255 {
        return (y as u8, y as u8);
    }
    let alpha = a as u16;
    let on_white = ((y * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
    let on_black = ((y * alpha + 127) / 255) as u8;
    (on_white, on_black)
}

fn build_luma_native(width: u32, height: u32, rgba: &[u8]) -> (Vec<u8>, Vec<u8>, bool) {
    let px_count = width as usize * height as usize;
    let mut white = Vec::with_capacity(px_count);
    let mut black = Vec::with_capacity(px_count);
    let mut has_alpha = false;
    for px in rgba.as_chunks::<4>().0 {
        if px[3] < 255 {
            has_alpha = true;
        }
        let (lw, lb) = composite_luma_on_white_and_black(px[0], px[1], px[2], px[3]);
        white.push(lw);
        black.push(lb);
    }
    (white, black, has_alpha)
}

fn build_luma_upscaled(
    width: u32,
    height: u32,
    rgba: &[u8],
    scale: u32,
) -> (Vec<u8>, Vec<u8>, bool) {
    let src_w = width as usize;
    let src_h = height as usize;
    let s = scale as usize;
    let dst_w = src_w * s;
    let dst_h = src_h * s;
    let mut white = vec![255u8; dst_w * dst_h];
    let mut black = vec![0u8; dst_w * dst_h];
    let mut has_alpha = false;

    for sy in 0..src_h {
        let row = &rgba[sy * src_w * 4..(sy + 1) * src_w * 4];
        for sx in 0..src_w {
            let p = &row[sx * 4..sx * 4 + 4];
            if p[3] < 255 {
                has_alpha = true;
            }
            let (lw, lb) = composite_luma_on_white_and_black(p[0], p[1], p[2], p[3]);
            for dy in 0..s {
                let dst_row_off = (sy * s + dy) * dst_w + sx * s;
                white[dst_row_off..dst_row_off + s].fill(lw);
                black[dst_row_off..dst_row_off + s].fill(lb);
            }
        }
    }
    (white, black, has_alpha)
}

fn build_luma_downscaled(
    width: u32,
    height: u32,
    rgba: &[u8],
    dst_w: u32,
    dst_h: u32,
) -> (Vec<u8>, Vec<u8>, bool) {
    let src_w = width as usize;
    let src_h = height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut white = vec![255u8; dw * dh];
    let mut black = vec![0u8; dw * dh];
    let mut has_alpha = false;

    for dy in 0..dh {
        let sy0 = dy * src_h / dh;
        let sy1 = ((dy + 1) * src_h).div_ceil(dh).max(sy0 + 1).min(src_h);
        for dx in 0..dw {
            let sx0 = dx * src_w / dw;
            let sx1 = ((dx + 1) * src_w).div_ceil(dw).max(sx0 + 1).min(src_w);
            let mut sum_w = 0u64;
            let mut sum_b = 0u64;
            let mut count = 0u64;
            for sy in sy0..sy1 {
                let row = &rgba[sy * src_w * 4..(sy + 1) * src_w * 4];
                for sx in sx0..sx1 {
                    let p = &row[sx * 4..sx * 4 + 4];
                    if p[3] < 255 {
                        has_alpha = true;
                    }
                    let (lw, lb) = composite_luma_on_white_and_black(p[0], p[1], p[2], p[3]);
                    sum_w += u64::from(lw);
                    sum_b += u64::from(lb);
                    count += 1;
                }
            }
            let idx = dy * dw + dx;
            let count = count.max(1);
            white[idx] = ((sum_w + count / 2) / count) as u8;
            black[idx] = ((sum_b + count / 2) / count) as u8;
        }
    }

    (white, black, has_alpha)
}

fn build_color_channel_lumas(
    width: u32,
    height: u32,
    rgba: &[u8],
    dst_w: usize,
    dst_h: usize,
) -> (Vec<u8>, Vec<u8>) {
    let src_w = width as usize;
    let src_h = height as usize;
    let mut min_rgb = vec![255u8; dst_w * dst_h];
    let mut inv_max_rgb = vec![255u8; dst_w * dst_h];

    for dy in 0..dst_h {
        let sy0 = dy * src_h / dst_h;
        let sy1 = ((dy + 1) * src_h).div_ceil(dst_h).max(sy0 + 1).min(src_h);
        for dx in 0..dst_w {
            let sx0 = dx * src_w / dst_w;
            let sx1 = ((dx + 1) * src_w).div_ceil(dst_w).max(sx0 + 1).min(src_w);
            let mut sum_min = 0u64;
            let mut sum_inv_max = 0u64;
            let mut count = 0u64;
            for sy in sy0..sy1 {
                let row = &rgba[sy * src_w * 4..(sy + 1) * src_w * 4];
                for sx in sx0..sx1 {
                    let p = &row[sx * 4..sx * 4 + 4];
                    let a = p[3] as u16;
                    let c_min = p[0].min(p[1]).min(p[2]) as u16;
                    let c_max = p[0].max(p[1]).max(p[2]) as u16;
                    let min_on_white = (c_min * a + 255 * (255 - a) + 127) / 255;
                    let max_on_black = (c_max * a + 127) / 255;
                    sum_min += u64::from(min_on_white);
                    sum_inv_max += u64::from(255u16.saturating_sub(max_on_black));
                    count += 1;
                }
            }
            let idx = dy * dst_w + dx;
            let count = count.max(1);
            min_rgb[idx] = ((sum_min + count / 2) / count) as u8;
            inv_max_rgb[idx] = ((sum_inv_max + count / 2) / count) as u8;
        }
    }

    (min_rgb, inv_max_rgb)
}

fn stretch_luma_contrast(luma: &[u8]) -> Option<Vec<u8>> {
    if luma.is_empty() {
        return None;
    }
    let mut hist = [0usize; 256];
    for &v in luma {
        hist[v as usize] += 1;
    }
    let total = luma.len();
    let low_target = total / 50;
    let high_target = total.saturating_sub(total / 50);

    let mut acc = 0usize;
    let mut lo = 0u8;
    for (v, &c) in hist.iter().enumerate() {
        acc += c;
        if acc >= low_target {
            lo = v as u8;
            break;
        }
    }

    acc = 0;
    let mut hi = 255u8;
    for (v, &c) in hist.iter().enumerate() {
        acc += c;
        if acc >= high_target {
            hi = v as u8;
            break;
        }
    }

    let span = hi.saturating_sub(lo);
    if span < 8 || (lo <= 8 && hi >= 247) {
        return None;
    }

    let mut lut = [0u8; 256];
    for (v, out) in lut.iter_mut().enumerate() {
        let val = v as u8;
        *out = if val <= lo {
            0
        } else if val >= hi {
            255
        } else {
            (((val - lo) as u32 * 255 + (span as u32 / 2)) / span as u32) as u8
        };
    }

    Some(luma.iter().map(|&v| lut[v as usize]).collect())
}

fn unsharp_mask_luma(w: usize, h: usize, luma: &[u8]) -> Vec<u8> {
    if w < 3 || h < 3 {
        return luma.to_vec();
    }
    let mut out = luma.to_vec();
    for y in 1..h - 1 {
        let row_m1 = (y - 1) * w;
        let row = y * w;
        let row_p1 = (y + 1) * w;
        for x in 1..w - 1 {
            let sum = i32::from(luma[row_m1 + x - 1])
                + i32::from(luma[row_m1 + x])
                + i32::from(luma[row_m1 + x + 1])
                + i32::from(luma[row + x - 1])
                + i32::from(luma[row + x])
                + i32::from(luma[row + x + 1])
                + i32::from(luma[row_p1 + x - 1])
                + i32::from(luma[row_p1 + x])
                + i32::from(luma[row_p1 + x + 1]);
            let center = i32::from(luma[row + x]);
            let blur = (sum + 4) / 9;
            out[row + x] = (center * 2 - blur).clamp(0, 255) as u8;
        }
    }
    out
}

fn erode_dark_3x3(w: usize, h: usize, luma: &[u8]) -> Vec<u8> {
    if w < 3 || h < 3 {
        return luma.to_vec();
    }
    let mut out = luma.to_vec();
    for y in 1..h - 1 {
        let rm1 = (y - 1) * w;
        let r = y * w;
        let rp1 = (y + 1) * w;
        for x in 1..w - 1 {
            let m = luma[rm1 + x - 1]
                .min(luma[rm1 + x])
                .min(luma[rm1 + x + 1])
                .min(luma[r + x - 1])
                .min(luma[r + x])
                .min(luma[r + x + 1])
                .min(luma[rp1 + x - 1])
                .min(luma[rp1 + x])
                .min(luma[rp1 + x + 1]);
            out[r + x] = m;
        }
    }
    out
}

fn rotate_luma_45(
    w: usize,
    h: usize,
    luma: &[u8],
) -> (usize, usize, Vec<u8>, (f32, f32, f32, f32)) {
    let diag = ((w as f32).hypot(h as f32).ceil() as usize).max(1);
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let rcx = diag as f32 * 0.5;
    let rcy = diag as f32 * 0.5;
    let cos45 = std::f32::consts::FRAC_1_SQRT_2;

    let mut out = vec![255u8; diag * diag];
    for ry in 0..diag {
        let dy = ry as f32 - rcy;
        for rx in 0..diag {
            let dx = rx as f32 - rcx;
            let sx = cx + cos45 * dx + cos45 * dy;
            let sy = cy - cos45 * dx + cos45 * dy;
            if sx < 0.0 || sy < 0.0 || sx >= (w - 1) as f32 || sy >= (h - 1) as f32 {
                continue;
            }
            let x0 = sx.floor() as usize;
            let y0 = sy.floor() as usize;
            let fx = sx - x0 as f32;
            let fy = sy - y0 as f32;
            let i00 = luma[y0 * w + x0] as f32;
            let i10 = luma[y0 * w + x0 + 1] as f32;
            let i01 = luma[(y0 + 1) * w + x0] as f32;
            let i11 = luma[(y0 + 1) * w + x0 + 1] as f32;
            let top = i00 + (i10 - i00) * fx;
            let bot = i01 + (i11 - i01) * fx;
            out[ry * diag + rx] = (top + (bot - top) * fy).round().clamp(0.0, 255.0) as u8;
        }
    }
    (diag, diag, out, (cx, cy, rcx, rcy))
}

fn quad_centroid(corners: [[f32; 2]; 4]) -> [f32; 2] {
    let sx = corners.iter().map(|p| p[0]).sum::<f32>();
    let sy = corners.iter().map(|p| p[1]).sum::<f32>();
    [sx * 0.25, sy * 0.25]
}

fn quad_diag(corners: [[f32; 2]; 4]) -> f32 {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for [x, y] in corners {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    (max_x - min_x).hypot(max_y - min_y)
}

fn order_quad_corners(mut pts: [[f32; 2]; 4]) -> [[f32; 2]; 4] {
    let [cx, cy] = quad_centroid(pts);
    pts.sort_by(|a, b| {
        let ang_a = (a[1] - cy).atan2(a[0] - cx);
        let ang_b = (b[1] - cy).atan2(b[0] - cx);
        ang_a.total_cmp(&ang_b)
    });
    let start_idx = pts
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (a[0] + a[1]).total_cmp(&(b[0] + b[1])))
        .map_or(0, |(idx, _)| idx);
    pts.rotate_left(start_idx);
    pts
}

fn push_or_merge_detection(records: &mut Vec<DetectionRecord>, new: DetectionRecord) {
    let c = quad_centroid(new.det.corners);
    let d = quad_diag(new.det.corners);
    for prev in records.iter_mut() {
        let pc = quad_centroid(prev.det.corners);
        let pd = quad_diag(prev.det.corners);
        let dist = (c[0] - pc[0]).hypot(c[1] - pc[1]);
        let same_payload =
            prev.det.raw_bytes == new.det.raw_bytes && dist <= 0.45 * d.max(pd).max(16.0);
        let same_location = dist <= 0.25 * d.min(pd).max(12.0)
            && d > 0.0
            && pd > 0.0
            && (d / pd) >= 0.6
            && (d / pd) <= 1.67;
        if same_payload || same_location {
            if !prev.exact_corners && new.exact_corners {
                prev.det.corners = new.det.corners;
                prev.exact_corners = true;
            }
            if !prev.exact_raw_bytes && new.exact_raw_bytes {
                prev.det.raw_bytes = new.det.raw_bytes;
                prev.exact_raw_bytes = true;
            }
            if prev.det.version.is_none() {
                prev.det.version = new.det.version;
            }
            if prev.det.ecc.is_none() {
                prev.det.ecc = new.det.ecc;
            }
            return;
        }
    }
    records.push(new);
}

fn sort_detections_reading_order(detections: &mut [QrCodeDetection], image_height: u32) {
    let band_h = (image_height as f32 * 0.08).max(1.0);
    detections.sort_by(|a, b| {
        let ca = quad_centroid(a.corners);
        let cb = quad_centroid(b.corners);
        let band_a = (ca[1] / band_h).floor() as i64;
        let band_b = (cb[1] / band_h).floor() as i64;
        match band_a.cmp(&band_b) {
            Ordering::Equal => match ca[0].total_cmp(&cb[0]) {
                Ordering::Equal => ca[1].total_cmp(&cb[1]),
                ord => ord,
            },
            ord => ord,
        }
    });
}

fn decode_qr_payload(raw_bytes: &[u8]) -> QrPayload {
    if raw_bytes.is_empty() {
        return QrPayload::Text(String::new());
    }

    if let Ok(utf8) = std::str::from_utf8(raw_bytes) {
        if !has_disallowed_control_chars(utf8) {
            return parse_qr_payload(utf8);
        }
        return QrPayload::Binary(raw_bytes.to_vec());
    }

    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
    detector.feed(raw_bytes, true);
    let encoding = detector.guess(None, chardetng::Utf8Detection::Deny);
    if let Some(decoded) = encoding.decode_without_bom_handling_and_without_replacement(raw_bytes)
        && !has_disallowed_control_chars(&decoded)
    {
        return parse_qr_payload(&decoded);
    }

    QrPayload::Binary(raw_bytes.to_vec())
}

fn has_disallowed_control_chars(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
}

fn format_hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(3));
    for (idx, b) in bytes.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02X}");
    }
    out
}

/// Parses a decoded QR text string into a structured [`QrPayload`].
pub fn parse_qr_payload(text: &str) -> QrPayload {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return QrPayload::Text(text.to_owned());
    }

    if starts_with_ignore_ascii_case(trimmed, "http://")
        || starts_with_ignore_ascii_case(trimmed, "https://")
    {
        return QrPayload::Url(trimmed.to_owned());
    }

    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "WIFI:")
        && let Some(wifi) = parse_wifi_payload(rest)
    {
        return QrPayload::Wifi(wifi);
    }

    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "mailto:")
        && let Some(email) = parse_mailto_payload(rest)
    {
        return email;
    }

    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "MATMSG:")
        && let Some(email) = parse_matmsg_payload(rest)
    {
        return email;
    }

    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "tel:") {
        let num = rest.trim();
        if !num.is_empty() {
            return QrPayload::Phone(num.to_owned());
        }
    }

    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "smsto:")
        .or_else(|| strip_prefix_ignore_ascii_case(trimmed, "sms:"))
        && let Some(sms) = parse_sms_payload(rest)
    {
        return sms;
    }

    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "geo:")
        && let Some(geo) = parse_geo_payload(rest)
    {
        return geo;
    }

    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "otpauth://")
        && let Some(otp) = parse_otpauth_payload(trimmed, rest)
    {
        return otp;
    }

    if starts_with_ignore_ascii_case(trimmed, "BEGIN:VCARD") {
        return QrPayload::Contact(parse_vcard_payload(text));
    }

    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "MECARD:") {
        return QrPayload::Contact(parse_mecard_payload(text, rest));
    }

    QrPayload::Text(text.to_owned())
}

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if starts_with_ignore_ascii_case(s, prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn split_escaped_fields(input: &str, delim: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == delim {
            fields.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
    }
    if escaped {
        current.push('\\');
    }
    if !current.is_empty() {
        fields.push(current);
    }
    fields
}

fn split_first_unescaped_colon(field: &str) -> Option<(&str, &str)> {
    field.split_once(':')
}

fn parse_wifi_payload(rest: &str) -> Option<WifiQr> {
    let mut ssid: Option<String> = None;
    let mut security: Option<String> = None;
    let mut password: Option<String> = None;
    let mut hidden = false;

    for raw_field in split_escaped_fields(rest, ';') {
        let Some((key, val)) = split_first_unescaped_colon(&raw_field) else {
            continue;
        };
        match key.trim().to_ascii_uppercase().as_str() {
            "S" => ssid = Some(val.to_owned()),
            "T" => {
                let sec = val.trim();
                if sec.is_empty() || sec.eq_ignore_ascii_case("nopass") {
                    security = Some("Open".to_owned());
                } else {
                    security = Some(sec.to_owned());
                }
            }
            "P" => {
                if !val.is_empty() {
                    password = Some(val.to_owned());
                }
            }
            "H" => {
                hidden = val.trim().eq_ignore_ascii_case("true") || val.trim() == "1";
            }
            _ => {}
        }
    }

    let ssid = ssid?;
    let security = security.unwrap_or_else(|| {
        if password.is_some() {
            "WPA".to_owned()
        } else {
            "Open".to_owned()
        }
    });
    Some(WifiQr {
        ssid,
        security,
        password,
        hidden,
    })
}

fn parse_mailto_payload(rest: &str) -> Option<QrPayload> {
    let (raw_addr, query) = rest.split_once('?').unwrap_or((rest, ""));
    let address = percent_decode_str(raw_addr.trim());
    if address.is_empty() {
        return None;
    }
    let mut subject = None;
    let mut body = None;
    for (k, v) in parse_query_pairs(query) {
        if k.eq_ignore_ascii_case("subject") && !v.is_empty() {
            subject = Some(v);
        } else if k.eq_ignore_ascii_case("body") && !v.is_empty() {
            body = Some(v);
        }
    }
    let mailto_url = build_mailto_url(&address, subject.as_deref(), body.as_deref());
    Some(QrPayload::Email {
        address,
        subject,
        body,
        mailto_url,
    })
}

fn parse_matmsg_payload(rest: &str) -> Option<QrPayload> {
    let mut address = None;
    let mut subject = None;
    let mut body = None;
    for field in split_escaped_fields(rest, ';') {
        let Some((k, v)) = split_first_unescaped_colon(&field) else {
            continue;
        };
        match k.trim().to_ascii_uppercase().as_str() {
            "TO" if !v.trim().is_empty() => address = Some(v.trim().to_owned()),
            "SUB" if !v.is_empty() => subject = Some(v.to_owned()),
            "BODY" if !v.is_empty() => body = Some(v.to_owned()),
            _ => {}
        }
    }
    let address = address?;
    let mailto_url = build_mailto_url(&address, subject.as_deref(), body.as_deref());
    Some(QrPayload::Email {
        address,
        subject,
        body,
        mailto_url,
    })
}

fn build_mailto_url(address: &str, subject: Option<&str>, body: Option<&str>) -> String {
    let mut mailto_url = String::from("mailto:");
    for &b in address.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'@' | b'+' | b'.' | b'-' | b'_') {
            mailto_url.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut mailto_url, "%{b:02X}");
        }
    }
    let mut sep = '?';
    if let Some(sub) = subject {
        mailto_url.push(sep);
        mailto_url.push_str("subject=");
        mailto_url.push_str(&percent_encode_query(sub));
        sep = '&';
    }
    if let Some(b) = body {
        mailto_url.push(sep);
        mailto_url.push_str("body=");
        mailto_url.push_str(&percent_encode_query(b));
    }
    mailto_url
}

fn parse_sms_payload(rest: &str) -> Option<QrPayload> {
    let (target_part, query_part) = rest.split_once('?').unwrap_or((rest, ""));
    let (recipient_raw, inline_body) = target_part.split_once(':').unwrap_or((target_part, ""));
    let recipient = recipient_raw.trim().to_owned();
    if recipient.is_empty() {
        return None;
    }
    let mut body = (!inline_body.is_empty()).then(|| inline_body.to_owned());
    if body.is_none() {
        for (k, v) in parse_query_pairs(query_part) {
            if k.eq_ignore_ascii_case("body") && !v.is_empty() {
                body = Some(v);
                break;
            }
        }
    }
    Some(QrPayload::Sms { recipient, body })
}

fn parse_geo_payload(rest: &str) -> Option<QrPayload> {
    let (coord_part, query_part) = rest.split_once('?').unwrap_or((rest, ""));
    let mut coords = coord_part.split(',');
    let lat = coords.next()?.trim();
    let lon = coords.next()?.trim();
    if lat.is_empty() || lon.is_empty() {
        return None;
    }
    if lat.parse::<f64>().is_err() || lon.parse::<f64>().is_err() {
        return None;
    }
    let mut query = None;
    for (k, v) in parse_query_pairs(query_part) {
        if k.eq_ignore_ascii_case("q") && !v.is_empty() {
            query = Some(v);
            break;
        }
    }
    Some(QrPayload::Geo {
        latitude: lat.to_owned(),
        longitude: lon.to_owned(),
        query,
    })
}

fn parse_otpauth_payload(full: &str, rest: &str) -> Option<QrPayload> {
    let (path_part, query_part) = rest.split_once('?').unwrap_or((rest, ""));
    let (kind_raw, label_raw) = path_part.split_once('/')?;
    let kind = kind_raw.trim().to_ascii_uppercase();
    if kind.is_empty() {
        return None;
    }
    let label = percent_decode_str(label_raw.trim());
    let mut issuer = None;
    for (k, v) in parse_query_pairs(query_part) {
        if k.eq_ignore_ascii_case("issuer") && !v.is_empty() {
            issuer = Some(v);
            break;
        }
    }
    Some(QrPayload::OtpAuth {
        kind,
        label,
        issuer,
        raw: full.to_owned(),
    })
}

fn parse_vcard_payload(raw_text: &str) -> ContactQr {
    let mut full_name = None;
    let mut n_name = None;
    let mut org = None;
    let mut phone = None;
    let mut email = None;

    for line in raw_text.lines() {
        let line = line.trim();
        let Some((key_raw, val_raw)) = line.split_once(':') else {
            continue;
        };
        let key = key_raw
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();
        let val = val_raw.trim();
        if val.is_empty() {
            continue;
        }
        match key.as_str() {
            "FN" if full_name.is_none() => full_name = Some(val.to_owned()),
            "N" if n_name.is_none() => {
                let parts: Vec<&str> = val
                    .split(';')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .collect();
                if !parts.is_empty() {
                    let formatted = if parts.len() >= 2 {
                        format!("{} {}", parts[1], parts[0])
                    } else {
                        parts[0].to_owned()
                    };
                    n_name = Some(formatted);
                }
            }
            "ORG" if org.is_none() => {
                org = Some(val.trim_end_matches(';').replace(';', " · "));
            }
            "TEL" if phone.is_none() => phone = Some(val.to_owned()),
            "EMAIL" if email.is_none() => email = Some(val.to_owned()),
            _ => {}
        }
    }

    ContactQr {
        name: full_name.or(n_name),
        org,
        phone,
        email,
        raw: raw_text.to_owned(),
    }
}

fn parse_mecard_payload(raw_text: &str, rest: &str) -> ContactQr {
    let mut name = None;
    let mut org = None;
    let mut phone = None;
    let mut email = None;

    for field in split_escaped_fields(rest, ';') {
        let Some((k, v)) = split_first_unescaped_colon(&field) else {
            continue;
        };
        let val = v.trim();
        if val.is_empty() {
            continue;
        }
        match k.trim().to_ascii_uppercase().as_str() {
            "N" if name.is_none() => name = Some(val.replace(',', " ")),
            "ORG" if org.is_none() => org = Some(val.to_owned()),
            "TEL" if phone.is_none() => phone = Some(val.to_owned()),
            "EMAIL" if email.is_none() => email = Some(val.to_owned()),
            _ => {}
        }
    }

    ContactQr {
        name,
        org,
        phone,
        email,
        raw: raw_text.to_owned(),
    }
}

fn parse_query_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            (percent_decode_str(k), percent_decode_str(v))
        })
        .collect()
}

fn percent_decode_str(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use qrcode::{Color, EcLevel, QrCode};

    use super::{
        ContactQr, QrEccLevel, QrPayload, WifiQr, parse_qr_payload,
        reconstruct_outer_quad_from_finders, scan_qr_codes_rgba,
    };

    fn render_qr_rgba(
        data: &[u8],
        ecc: EcLevel,
        module_px: u32,
        quiet_modules: u32,
        dark: [u8; 4],
        light: [u8; 4],
    ) -> (u32, u32, Vec<u8>) {
        let code = QrCode::with_error_correction_level(data, ecc).expect("qr encode");
        let n = code.width() as u32;
        let total_mods = n + quiet_modules * 2;
        let side = total_mods * module_px;
        let mut rgba = vec![0u8; (side * side * 4) as usize];
        let colors = code.to_colors();

        for py in 0..side {
            for px in 0..side {
                let mx = px / module_px;
                let my = py / module_px;
                let is_dark = if mx >= quiet_modules
                    && my >= quiet_modules
                    && mx < quiet_modules + n
                    && my < quiet_modules + n
                {
                    let qx = (mx - quiet_modules) as usize;
                    let qy = (my - quiet_modules) as usize;
                    colors[qy * n as usize + qx] == Color::Dark
                } else {
                    false
                };
                let c = if is_dark { dark } else { light };
                let idx = ((py * side + px) * 4) as usize;
                rgba[idx..idx + 4].copy_from_slice(&c);
            }
        }
        (side, side, rgba)
    }

    fn blit_rgba(
        dst_size: (u32, u32),
        dst: &mut [u8],
        src_size: (u32, u32),
        src: &[u8],
        origin: (u32, u32),
    ) {
        let (dst_w, dst_h) = dst_size;
        let (src_w, src_h) = src_size;
        let (ox, oy) = origin;
        for y in 0..src_h {
            if oy + y >= dst_h {
                continue;
            }
            for x in 0..src_w {
                if ox + x >= dst_w {
                    continue;
                }
                let si = ((y * src_w + x) * 4) as usize;
                let di = (((oy + y) * dst_w + (ox + x)) * 4) as usize;
                dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
            }
        }
    }

    #[test]
    fn detects_standard_inverted_zero_margin_transparent_and_tiny_qr_codes() {
        // 1. Standard QR
        let (w, h, rgba) = render_qr_rgba(
            b"https://quicklime.example/docs",
            EcLevel::M,
            8,
            4,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );
        let det = scan_qr_codes_rgba(w, h, &rgba);
        assert_eq!(det.len(), 1);
        assert_eq!(
            det[0].payload,
            QrPayload::Url("https://quicklime.example/docs".to_owned())
        );

        // 2. Inverted dark-mode QR (white modules on dark slate background)
        let (w, h, rgba) = render_qr_rgba(
            b"DarkModeQR",
            EcLevel::Q,
            8,
            2,
            [240, 244, 250, 255],
            [20, 22, 27, 255],
        );
        let det = scan_qr_codes_rgba(w, h, &rgba);
        assert_eq!(det.len(), 1);
        assert_eq!(det[0].payload, QrPayload::Text("DarkModeQR".to_owned()));

        // 3. Tightly cropped QR with zero quiet-zone border
        let (w, h, rgba) = render_qr_rgba(
            b"ZeroMargin",
            EcLevel::M,
            8,
            0,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );
        let det = scan_qr_codes_rgba(w, h, &rgba);
        assert_eq!(det.len(), 1);
        assert_eq!(det[0].payload, QrPayload::Text("ZeroMargin".to_owned()));

        // 4. Black-on-transparent PNG QR
        let (w, h, rgba) = render_qr_rgba(
            b"BlackOnAlpha",
            EcLevel::M,
            8,
            2,
            [0, 0, 0, 255],
            [0, 0, 0, 0],
        );
        let det = scan_qr_codes_rgba(w, h, &rgba);
        assert_eq!(det.len(), 1);
        assert_eq!(det[0].payload, QrPayload::Text("BlackOnAlpha".to_owned()));

        // 5. White-on-transparent PNG QR
        let (w, h, rgba) = render_qr_rgba(
            b"WhiteOnAlpha",
            EcLevel::M,
            8,
            2,
            [255, 255, 255, 255],
            [0, 0, 0, 0],
        );
        let det = scan_qr_codes_rgba(w, h, &rgba);
        assert_eq!(det.len(), 1);
        assert_eq!(det[0].payload, QrPayload::Text("WhiteOnAlpha".to_owned()));

        // 6. Tiny 1px-per-module QR image
        let (w, h, rgba) = render_qr_rgba(
            b"Tiny1px",
            EcLevel::L,
            1,
            2,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );
        assert!(w < 64 && h < 64);
        let det = scan_qr_codes_rgba(w, h, &rgba);
        assert_eq!(det.len(), 1);
        assert_eq!(det[0].payload, QrPayload::Text("Tiny1px".to_owned()));
        for [cx, cy] in det[0].corners {
            assert!(cx >= 0.0 && cx <= w as f32);
            assert!(cy >= 0.0 && cy <= h as f32);
        }
    }

    #[test]
    fn detects_stylized_dotted_logo_colored_faded_blurred_shadowed_and_45deg_qr_codes() {
        // 1. Rounded / spaced-dot stylized QR code
        let code =
            QrCode::with_error_correction_level(b"https://stylized-dots.example", EcLevel::M)
                .expect("qr");
        let n = code.width() as u32;
        let mod_px = 14u32;
        let quiet = 4u32;
        let side = (n + quiet * 2) * mod_px;
        let colors = code.to_colors();
        let mut dots_rgba = vec![255u8; (side * side * 4) as usize];
        let r_lim = (mod_px as f32 * 0.42).powi(2);
        for my in 0..n {
            for mx in 0..n {
                if colors[(my * n + mx) as usize] != Color::Dark {
                    continue;
                }
                let cx = ((mx + quiet) as f32 + 0.5) * mod_px as f32;
                let cy = ((my + quiet) as f32 + 0.5) * mod_px as f32;
                for py in (my + quiet) * mod_px..(my + quiet + 1) * mod_px {
                    for px in (mx + quiet) * mod_px..(mx + quiet + 1) * mod_px {
                        let d2 = (px as f32 + 0.5 - cx).powi(2) + (py as f32 + 0.5 - cy).powi(2);
                        if d2 <= r_lim {
                            let idx = ((py * side + px) * 4) as usize;
                            dots_rgba[idx..idx + 4].copy_from_slice(&[18, 22, 28, 255]);
                        }
                    }
                }
            }
        }
        let det = scan_qr_codes_rgba(side, side, &dots_rgba);
        assert_eq!(det.len(), 1, "expected rounded-dot QR to decode");
        assert_eq!(
            det[0].payload,
            QrPayload::Url("https://stylized-dots.example".to_owned())
        );

        // 2. Logo-occluded QR code (~18% center covered, EcLevel::H)
        let (lw, lh, mut logo_rgba) = render_qr_rgba(
            b"https://logo-occluded.example/id=42",
            EcLevel::H,
            10,
            4,
            [15, 20, 28, 255],
            [255, 255, 255, 255],
        );
        let box_s = lw / 5;
        let b0 = (lw - box_s) / 2;
        for y in b0..b0 + box_s {
            for x in b0..b0 + box_s {
                let idx = ((y * lw + x) * 4) as usize;
                logo_rgba[idx..idx + 4].copy_from_slice(&[225, 92, 68, 255]);
            }
        }
        let det = scan_qr_codes_rgba(lw, lh, &logo_rgba);
        assert_eq!(det.len(), 1, "expected logo-occluded QR to decode");
        assert_eq!(
            det[0].payload,
            QrPayload::Url("https://logo-occluded.example/id=42".to_owned())
        );

        // 3. Bright cyan colored QR on white (standard luma is very light, min-RGB rescues it)
        let (cw, ch, cyan_rgba) = render_qr_rgba(
            b"https://cyan-qr.example",
            EcLevel::M,
            8,
            4,
            [64, 215, 255, 255],
            [255, 255, 255, 255],
        );
        let det = scan_qr_codes_rgba(cw, ch, &cyan_rgba);
        assert_eq!(det.len(), 1, "expected bright cyan QR to decode");
        assert_eq!(
            det[0].payload,
            QrPayload::Url("https://cyan-qr.example".to_owned())
        );

        // 4. Low-contrast faded grey-on-grey QR
        let (fw, fh, faded_rgba) = render_qr_rgba(
            b"FadedGreyQR",
            EcLevel::M,
            8,
            4,
            [172, 172, 172, 255],
            [216, 216, 216, 255],
        );
        let det = scan_qr_codes_rgba(fw, fh, &faded_rgba);
        assert_eq!(det.len(), 1, "expected faded low-contrast QR to decode");
        assert_eq!(det[0].payload, QrPayload::Text("FadedGreyQR".to_owned()));

        // 5. Blurred / out-of-focus QR (box blur radius 2 on 10px modules)
        let (bw, bh, sharp_rgba) = render_qr_rgba(
            b"BlurredFocusQR",
            EcLevel::M,
            10,
            4,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );
        let mut blurred = sharp_rgba.clone();
        for y in 2..bh - 2 {
            for x in 2..bw - 2 {
                let mut sum = 0u32;
                for dy in -2i32..=2 {
                    for dx in -2i32..=2 {
                        let idx =
                            (((y as i32 + dy) as u32 * bw + (x as i32 + dx) as u32) * 4) as usize;
                        sum += u32::from(sharp_rgba[idx]);
                    }
                }
                let v = (sum / 25) as u8;
                let idx = ((y * bw + x) * 4) as usize;
                blurred[idx..idx + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let det = scan_qr_codes_rgba(bw, bh, &blurred);
        assert_eq!(det.len(), 1, "expected blurred QR to decode");
        assert_eq!(det[0].payload, QrPayload::Text("BlurredFocusQR".to_owned()));

        // 6. Uneven lighting gradient / shadow across QR
        let (sw, sh, mut shadow_rgba) = render_qr_rgba(
            b"ShadowGradientQR",
            EcLevel::M,
            8,
            4,
            [20, 20, 20, 255],
            [245, 245, 245, 255],
        );
        for y in 0..sh {
            for x in 0..sw {
                let factor = 0.28 + 0.72 * ((x + y) as f32 / (sw + sh) as f32);
                let idx = ((y * sw + x) * 4) as usize;
                for ch_v in &mut shadow_rgba[idx..idx + 3] {
                    *ch_v = (*ch_v as f32 * factor).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        let det = scan_qr_codes_rgba(sw, sh, &shadow_rgba);
        assert_eq!(det.len(), 1, "expected shadowed gradient QR to decode");
        assert_eq!(
            det[0].payload,
            QrPayload::Text("ShadowGradientQR".to_owned())
        );

        // 7. 45-degree rotated QR code
        let (rw, rh, base_rot) = render_qr_rgba(
            b"Rotated45QR",
            EcLevel::M,
            8,
            4,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );
        let r_side = ((rw as f32).hypot(rh as f32).ceil() as u32) + 40;
        let mut rot_rgba = vec![255u8; (r_side * r_side * 4) as usize];
        let rc = r_side as f32 * 0.5;
        let sc = rw as f32 * 0.5;
        let cos45 = std::f32::consts::FRAC_1_SQRT_2;
        for py in 0..r_side {
            for px in 0..r_side {
                let dx = px as f32 - rc;
                let dy = py as f32 - rc;
                let sx = (sc + cos45 * dx + cos45 * dy).round() as i32;
                let sy = (sc - cos45 * dx + cos45 * dy).round() as i32;
                if sx >= 0 && sy >= 0 && (sx as u32) < rw && (sy as u32) < rh {
                    let si = ((sy as u32 * rw + sx as u32) * 4) as usize;
                    let di = ((py * r_side + px) * 4) as usize;
                    rot_rgba[di..di + 4].copy_from_slice(&base_rot[si..si + 4]);
                }
            }
        }
        let det = scan_qr_codes_rgba(r_side, r_side, &rot_rgba);
        assert_eq!(det.len(), 1, "expected 45-degree rotated QR to decode");
        assert_eq!(det[0].payload, QrPayload::Text("Rotated45QR".to_owned()));

        // 8. Tiny QR embedded inside a mixed dark+light screenshot (1000x700)
        let (tw, th, tiny_qr) = render_qr_rgba(
            b"ScreenshotTinyQR",
            EcLevel::M,
            2,
            2,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );
        let sw_full = 1000u32;
        let sh_full = 700u32;
        let mut screenshot = vec![28u8; (sw_full * sh_full * 4) as usize];
        for y in 0..sh_full {
            for x in 0..sw_full {
                let idx = ((y * sw_full + x) * 4) as usize;
                if x < sw_full / 2 {
                    screenshot[idx..idx + 4].copy_from_slice(&[24, 28, 34, 255]);
                } else {
                    screenshot[idx..idx + 4].copy_from_slice(&[232, 236, 240, 255]);
                }
            }
        }
        blit_rgba(
            (sw_full, sh_full),
            &mut screenshot,
            (tw, th),
            &tiny_qr,
            (720, 460),
        );
        let det = scan_qr_codes_rgba(sw_full, sh_full, &screenshot);
        assert_eq!(det.len(), 1, "expected tiny QR inside screenshot to decode");
        assert_eq!(
            det[0].payload,
            QrPayload::Text("ScreenshotTinyQR".to_owned())
        );
    }

    #[test]
    fn reconstructs_outer_quad_beyond_finder_pattern_centers() {
        // Version 1 (21x21) QR at 10px/module located at origin (100, 100)..(310, 310):
        // Finder centers are at +3.5 modules = 135 and +(21-3.5) modules = 275.
        let tl = [135.0, 135.0];
        let tr = [275.0, 135.0];
        let bl = [135.0, 275.0];
        let quad = reconstruct_outer_quad_from_finders(&[bl, tl, tr], 10);
        assert!((quad[0][0] - 100.0).abs() < 1.0);
        assert!((quad[0][1] - 100.0).abs() < 1.0);
        assert!((quad[2][0] - 310.0).abs() < 1.0);
        assert!((quad[2][1] - 310.0).abs() < 1.0);
    }

    #[test]
    fn maps_all_four_ecc_levels_accurately() {
        let cases = [
            (EcLevel::L, QrEccLevel::L),
            (EcLevel::M, QrEccLevel::M),
            (EcLevel::Q, QrEccLevel::Q),
            (EcLevel::H, QrEccLevel::H),
        ];
        for (src_ecc, expected_ecc) in cases {
            let (w, h, rgba) = render_qr_rgba(
                b"ECC-Check-1234",
                src_ecc,
                8,
                4,
                [0, 0, 0, 255],
                [255, 255, 255, 255],
            );
            let det = scan_qr_codes_rgba(w, h, &rgba);
            assert_eq!(det.len(), 1);
            assert_eq!(det[0].ecc, Some(expected_ecc), "mismatch for {src_ecc:?}");
        }
    }

    #[test]
    fn detects_multiple_qr_codes_in_reading_order_without_duplicates() {
        let (w1, h1, q1) = render_qr_rgba(
            b"https://first.example",
            EcLevel::M,
            6,
            2,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );
        let (w2, h2, q2) = render_qr_rgba(
            b"https://second.example",
            EcLevel::M,
            6,
            2,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );
        let (w3, h3, q3) = render_qr_rgba(
            b"https://third.example",
            EcLevel::M,
            6,
            2,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );

        let canvas_w = 800;
        let canvas_h = 700;
        let mut canvas = vec![240u8; canvas_w as usize * canvas_h as usize * 4];
        for px in canvas.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        blit_rgba((canvas_w, canvas_h), &mut canvas, (w1, h1), &q1, (60, 50));
        blit_rgba((canvas_w, canvas_h), &mut canvas, (w2, h2), &q2, (460, 65));
        blit_rgba((canvas_w, canvas_h), &mut canvas, (w3, h3), &q3, (250, 380));

        let det = scan_qr_codes_rgba(canvas_w, canvas_h, &canvas);
        assert_eq!(det.len(), 3);
        assert_eq!(
            det[0].payload,
            QrPayload::Url("https://first.example".to_owned())
        );
        assert_eq!(
            det[1].payload,
            QrPayload::Url("https://second.example".to_owned())
        );
        assert_eq!(
            det[2].payload,
            QrPayload::Url("https://third.example".to_owned())
        );
    }

    #[test]
    fn detects_and_scales_coordinates_on_oversized_image() {
        let (qw, qh, qr) = render_qr_rgba(
            b"https://large-image.example",
            EcLevel::M,
            8,
            4,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );
        let cw = 2600u32;
        let ch = 1600u32;
        let mut canvas = vec![255u8; cw as usize * ch as usize * 4];
        let ox = 1800;
        let oy = 1000;
        blit_rgba((cw, ch), &mut canvas, (qw, qh), &qr, (ox, oy));

        let det = scan_qr_codes_rgba(cw, ch, &canvas);
        assert_eq!(det.len(), 1);
        assert_eq!(
            det[0].payload,
            QrPayload::Url("https://large-image.example".to_owned())
        );
        let cx = det[0].corners.iter().map(|p| p[0]).sum::<f32>() * 0.25;
        let cy = det[0].corners.iter().map(|p| p[1]).sum::<f32>() * 0.25;
        assert!(cx > ox as f32 && cx < (ox + qw) as f32);
        assert!(cy > oy as f32 && cy < (oy + qh) as f32);
    }

    #[test]
    fn parses_structured_qr_payload_variants() {
        assert_eq!(
            parse_qr_payload("https://example.org/a?b=1"),
            QrPayload::Url("https://example.org/a?b=1".to_owned())
        );
        assert_eq!(
            parse_qr_payload("WIFI:T:WPA;S:Cafe\\;Net\\\\1;P:p\\:ass\\;1;H:true;;"),
            QrPayload::Wifi(WifiQr {
                ssid: "Cafe;Net\\1".to_owned(),
                security: "WPA".to_owned(),
                password: Some("p:ass;1".to_owned()),
                hidden: true,
            })
        );
        assert_eq!(
            parse_qr_payload("mailto:hi@example.com?subject=Hello%20World&body=Line%201"),
            QrPayload::Email {
                address: "hi@example.com".to_owned(),
                subject: Some("Hello World".to_owned()),
                body: Some("Line 1".to_owned()),
                mailto_url: "mailto:hi@example.com?subject=Hello%20World&body=Line%201".to_owned(),
            }
        );
        assert_eq!(
            parse_qr_payload("MATMSG:TO:team@example.com;SUB:Status;BODY:Ready;;"),
            QrPayload::Email {
                address: "team@example.com".to_owned(),
                subject: Some("Status".to_owned()),
                body: Some("Ready".to_owned()),
                mailto_url: "mailto:team@example.com?subject=Status&body=Ready".to_owned(),
            }
        );
        assert_eq!(
            parse_qr_payload("tel:+1-555-0100"),
            QrPayload::Phone("+1-555-0100".to_owned())
        );
        assert_eq!(
            parse_qr_payload("SMSTO:+15550199:On my way"),
            QrPayload::Sms {
                recipient: "+15550199".to_owned(),
                body: Some("On my way".to_owned()),
            }
        );
        assert_eq!(
            parse_qr_payload("geo:37.7749,-122.4194?q=SF"),
            QrPayload::Geo {
                latitude: "37.7749".to_owned(),
                longitude: "-122.4194".to_owned(),
                query: Some("SF".to_owned()),
            }
        );
        assert_eq!(
            parse_qr_payload("otpauth://totp/Quicklime:alice%40example.com?secret=JBSWY3DPEHPK3PXP&issuer=Quicklime"),
            QrPayload::OtpAuth {
                kind: "TOTP".to_owned(),
                label: "Quicklime:alice@example.com".to_owned(),
                issuer: Some("Quicklime".to_owned()),
                raw: "otpauth://totp/Quicklime:alice%40example.com?secret=JBSWY3DPEHPK3PXP&issuer=Quicklime".to_owned(),
            }
        );
        assert_eq!(
            parse_qr_payload("BEGIN:VCARD\nVERSION:3.0\nFN:Ada Lovelace\nORG:Analytical Engine\nTEL:+441234\nEMAIL:ada@example.org\nEND:VCARD"),
            QrPayload::Contact(ContactQr {
                name: Some("Ada Lovelace".to_owned()),
                org: Some("Analytical Engine".to_owned()),
                phone: Some("+441234".to_owned()),
                email: Some("ada@example.org".to_owned()),
                raw: "BEGIN:VCARD\nVERSION:3.0\nFN:Ada Lovelace\nORG:Analytical Engine\nTEL:+441234\nEMAIL:ada@example.org\nEND:VCARD".to_owned(),
            })
        );
        assert_eq!(
            parse_qr_payload(
                "MECARD:N:Turing,Alan;ORG:Bletchley;TEL:12345;EMAIL:alan@example.org;;"
            ),
            QrPayload::Contact(ContactQr {
                name: Some("Turing Alan".to_owned()),
                org: Some("Bletchley".to_owned()),
                phone: Some("12345".to_owned()),
                email: Some("alan@example.org".to_owned()),
                raw: "MECARD:N:Turing,Alan;ORG:Bletchley;TEL:12345;EMAIL:alan@example.org;;"
                    .to_owned(),
            })
        );
        assert_eq!(
            parse_qr_payload("日本語テスト"),
            QrPayload::Text("日本語テスト".to_owned())
        );

        let bin_raw = [0x00, 0x01, 0xFE, 0xFF, 0x7F];
        let (bw, bh, bin_rgba) = render_qr_rgba(
            &bin_raw,
            EcLevel::M,
            8,
            4,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );
        let det = scan_qr_codes_rgba(bw, bh, &bin_rgba);
        assert_eq!(det.len(), 1);
        assert_eq!(det[0].payload, QrPayload::Binary(bin_raw.to_vec()));
    }

    #[test]
    fn detects_mixed_large_and_tiny_qr_codes_and_mixed_transparent_polarities() {
        // 1. Large 3200x2000 canvas with both a huge QR (module=20px) and a tiny QR (module=3px).
        let (lw, lh, large_qr) = render_qr_rgba(
            b"https://huge.example",
            EcLevel::M,
            20,
            4,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );
        let (tw, th, tiny_qr) = render_qr_rgba(
            b"https://tiny.example",
            EcLevel::M,
            3,
            3,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );
        let cw = 3200u32;
        let ch = 2000u32;
        let mut canvas = vec![248u8; cw as usize * ch as usize * 4];
        blit_rgba((cw, ch), &mut canvas, (lw, lh), &large_qr, (120, 140));
        blit_rgba((cw, ch), &mut canvas, (tw, th), &tiny_qr, (2750, 1650));

        let det = scan_qr_codes_rgba(cw, ch, &canvas);
        assert_eq!(det.len(), 2, "expected both large and tiny QR codes");
        assert_eq!(
            det[0].payload,
            QrPayload::Url("https://huge.example".to_owned())
        );
        assert_eq!(
            det[1].payload,
            QrPayload::Url("https://tiny.example".to_owned())
        );

        // 2. Single transparent PNG containing both black-on-transparent and white-on-transparent QRs.
        let (w1, h1, black_alpha) = render_qr_rgba(
            b"BlackAlpha",
            EcLevel::M,
            6,
            3,
            [0, 0, 0, 255],
            [0, 0, 0, 0],
        );
        let (w2, h2, white_alpha) = render_qr_rgba(
            b"WhiteAlpha",
            EcLevel::M,
            6,
            3,
            [255, 255, 255, 255],
            [0, 0, 0, 0],
        );
        let mw = 720u32;
        let mh = 360u32;
        let mut mixed = vec![0u8; mw as usize * mh as usize * 4];
        blit_rgba((mw, mh), &mut mixed, (w1, h1), &black_alpha, (40, 60));
        blit_rgba((mw, mh), &mut mixed, (w2, h2), &white_alpha, (380, 60));

        let det_alpha = scan_qr_codes_rgba(mw, mh, &mixed);
        assert_eq!(
            det_alpha.len(),
            2,
            "expected both black-on-alpha and white-on-alpha QRs"
        );
        assert_eq!(
            det_alpha[0].payload,
            QrPayload::Text("BlackAlpha".to_owned())
        );
        assert_eq!(
            det_alpha[1].payload,
            QrPayload::Text("WhiteAlpha".to_owned())
        );
    }

    #[test]
    fn mailto_preserves_plus_and_strips_undisplayed_headers_and_preserves_raw_bytes_and_cancels() {
        use std::sync::atomic::AtomicBool;

        use super::scan_qr_codes_rgba_cancelable;

        // 1. Plus sign preserved & hidden cc/bcc stripped from launchable mailto URL.
        assert_eq!(
            parse_qr_payload(
                "mailto:alice+photos@example.com?subject=Hi%2Bthere&cc=secret@evil.com&bcc=b@evil.com&body=See%20this"
            ),
            QrPayload::Email {
                address: "alice+photos@example.com".to_owned(),
                subject: Some("Hi+there".to_owned()),
                body: Some("See this".to_owned()),
                mailto_url: "mailto:alice+photos@example.com?subject=Hi%2Bthere&body=See%20this"
                    .to_owned(),
            }
        );

        // 2. Non-UTF-8 (Shift-JIS) QR preserves exact encoded Shift-JIS bytes while decoding text.
        let sjis_bytes = [0x93u8, 0xFA, 0x96, 0x7B, 0x8C, 0xEA]; // "日本語" in Shift-JIS
        let (sw, sh, sjis_rgba) = render_qr_rgba(
            &sjis_bytes,
            EcLevel::M,
            8,
            4,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );
        let det_sjis = scan_qr_codes_rgba(sw, sh, &sjis_rgba);
        assert_eq!(det_sjis.len(), 1);
        assert_eq!(det_sjis[0].raw_bytes, sjis_bytes);
        assert_eq!(det_sjis[0].payload, QrPayload::Text("日本語".to_owned()));

        // 3. Cooperative cancellation immediately aborts without returning detections.
        let (w, h, rgba) = render_qr_rgba(
            b"https://cancel.example",
            EcLevel::M,
            8,
            4,
            [0, 0, 0, 255],
            [255, 255, 255, 255],
        );
        let cancel = AtomicBool::new(true);
        assert!(scan_qr_codes_rgba_cancelable(w, h, &rgba, &cancel).is_empty());
    }
}
