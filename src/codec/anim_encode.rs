use std::borrow::Cow;
use std::ffi::{CStr, c_int};
use std::io::Cursor;
use std::mem::MaybeUninit;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use image::AnimationDecoder;
use image::metadata::LoopCount as ImageLoopCount;

use super::encode::{PngCompressionLevel, SaveFormat};
use super::{DecodedFrame, DecodedImage};
use crate::ops::{AnimEditState, CropRect, Orientation, srgb_rgb_to_luma_u8};

/// Maximum canvas width or height supported by the WebP container specification.
pub const WEBP_MAX_DIMENSION: u32 = 16_383;

/// Animated container formats that support live orientation transforms and full re-encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnimatedFormat {
    Gif,
    Apng,
    WebP,
}

impl AnimatedFormat {
    /// Returns the editable animation format if `img` is a supported multi-frame animation.
    pub fn from_decoded(img: &DecodedImage) -> Option<Self> {
        if img.frame_count() <= 1 || img.is_multi_page {
            return None;
        }
        match img.format_name {
            "GIF" => Some(Self::Gif),
            "APNG" => Some(Self::Apng),
            "WebP" => Some(Self::WebP),
            _ => None,
        }
    }

    /// Canonical lowercase file extension without leading dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Gif => "gif",
            Self::Apng => "png",
            Self::WebP => "webp",
        }
    }

    /// Human-readable container label for UI dialogs and status messages.
    #[allow(dead_code)]
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Gif => "GIF",
            Self::Apng => "APNG",
            Self::WebP => "WebP",
        }
    }

    /// Returns true if `path` uses a file extension compatible with this animation format.
    pub fn matches_path(self, path: &Path) -> bool {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            return false;
        };
        match self {
            Self::Gif => ext.eq_ignore_ascii_case("gif"),
            Self::Apng => ext.eq_ignore_ascii_case("png") || ext.eq_ignore_ascii_case("apng"),
            Self::WebP => ext.eq_ignore_ascii_case("webp"),
        }
    }

    /// Corresponding container entry in `SaveFormat`.
    pub fn to_save_format(self) -> SaveFormat {
        match self {
            Self::Gif => SaveFormat::Gif,
            Self::Apng => SaveFormat::Png,
            Self::WebP => SaveFormat::WebP,
        }
    }
}

/// Optional encoding override for animated WebP exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WebpAnimOptions {
    pub lossless: bool,
    pub quality: u8,
    pub effort: u8,
}

/// Re-encodes an animated GIF, APNG, or WebP with `state` applied to every frame.
pub fn transform_animation(
    raw_bytes: &[u8],
    format: AnimatedFormat,
    state: &AnimEditState,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    transform_animation_with_options(raw_bytes, format, state, None, None, cancel)
}

/// Re-encodes an animation with `state` applied and optional format-specific compression overrides.
pub fn transform_animation_with_options(
    raw_bytes: &[u8],
    format: AnimatedFormat,
    state: &AnimEditState,
    webp_options: Option<WebpAnimOptions>,
    apng_compression: Option<PngCompressionLevel>,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let has_override = match format {
        AnimatedFormat::Gif => false,
        AnimatedFormat::Apng => apng_compression.is_some(),
        AnimatedFormat::WebP => webp_options.is_some(),
    };
    if state.is_identity() && !has_override {
        return Ok(raw_bytes.to_vec());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".to_owned());
    }

    match format {
        AnimatedFormat::Gif => {
            if let Some((crop, orientation)) = state.lossless_gif_plan() {
                transform_gif_lossless(raw_bytes, crop, orientation, state.monochrome, cancel)
            } else {
                transform_gif_rgba(raw_bytes, state, cancel)
            }
        }
        AnimatedFormat::Apng => transform_apng_lossless(
            raw_bytes,
            state,
            apng_compression.map_or(
                png::Compression::Fast,
                PngCompressionLevel::to_png_compression,
            ),
            cancel,
        ),
        AnimatedFormat::WebP => transform_webp_animated(raw_bytes, state, webp_options, cancel),
    }
}

fn bake_monochrome_palette(palette: &mut [u8]) {
    for rgb in palette.as_chunks_mut::<3>().0 {
        let y = srgb_rgb_to_luma_u8(rgb[0], rgb[1], rgb[2]);
        rgb[0] = y;
        rgb[1] = y;
        rgb[2] = y;
    }
}

fn check_cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("cancelled".to_owned())
    } else {
        Ok(())
    }
}

fn transform_gif_lossless(
    raw_bytes: &[u8],
    crop: Option<CropRect>,
    orientation: Orientation,
    monochrome: bool,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::Indexed);
    let mut decoder = opts
        .read_info(Cursor::new(raw_bytes))
        .map_err(|err| format!("GIF header read failed: {err}"))?;

    let screen_w = u32::from(decoder.width()).max(1);
    let screen_h = u32::from(decoder.height()).max(1);
    let crop_rect = crop.map(|r| r.clamped(screen_w, screen_h));
    let canvas_w = crop_rect.map_or(screen_w, |r| r.width);
    let canvas_h = crop_rect.map_or(screen_h, |r| r.height);
    let (out_w, out_h) = orientation.transformed_dimensions(canvas_w, canvas_h);
    let out_w_u16 = u16::try_from(out_w).map_err(|_| "GIF width exceeds 65535".to_owned())?;
    let out_h_u16 = u16::try_from(out_h).map_err(|_| "GIF height exceeds 65535".to_owned())?;

    let mut global_palette = decoder
        .global_palette()
        .map(<[u8]>::to_vec)
        .unwrap_or_default();
    if monochrome {
        bake_monochrome_palette(&mut global_palette);
    }
    let repeat = decoder.repeat();

    let mut out = Vec::new();
    let mut encoder = gif::Encoder::new(&mut out, out_w_u16, out_h_u16, &global_palette)
        .map_err(|err| format!("GIF encoder init failed: {err}"))?;
    encoder
        .set_repeat(repeat)
        .map_err(|err| format!("GIF repeat write failed: {err}"))?;

    let mut frame_count = 0usize;
    while let Some(src_frame) = decoder
        .read_next_frame()
        .map_err(|err| format!("GIF frame decode failed: {err}"))?
    {
        check_cancelled(cancel)?;

        let fw = u32::from(src_frame.width);
        let fh = u32::from(src_frame.height);
        if fw == 0 || fh == 0 {
            continue;
        }
        let expected_len = (fw as usize)
            .checked_mul(fh as usize)
            .ok_or_else(|| "GIF frame dimensions overflow".to_owned())?;
        if src_frame.buffer.len() < expected_len {
            return Err("GIF indexed frame buffer is truncated".to_owned());
        }

        let fl = u32::from(src_frame.left);
        let ft = u32::from(src_frame.top);
        // Clip any malformed frame whose declared rectangle spills past the logical screen.
        let (clip_w, clip_h, clipped_indices) =
            if fl < screen_w && ft < screen_h && fl + fw <= screen_w && ft + fh <= screen_h {
                (fw, fh, Cow::Borrowed(&src_frame.buffer[..expected_len]))
            } else if fl >= screen_w || ft >= screen_h {
                continue;
            } else {
                let cw = fw.min(screen_w - fl);
                let ch = fh.min(screen_h - ft);
                let mut buf = Vec::with_capacity((cw as usize) * (ch as usize));
                for row in 0..(ch as usize) {
                    let start = row * (fw as usize);
                    buf.extend_from_slice(&src_frame.buffer[start..start + (cw as usize)]);
                }
                (cw, ch, Cow::Owned(buf))
            };

        frame_count += 1;

        let (src_rect, sub_indices) = if let Some(cr) = crop_rect {
            let ix0 = fl.max(cr.x);
            let iy0 = ft.max(cr.y);
            let ix1 = (fl + clip_w).min(cr.x + cr.width);
            let iy1 = (ft + clip_h).min(cr.y + cr.height);
            if ix0 >= ix1 || iy0 >= iy1 {
                // Frame lies outside the crop region: emit a 1x1 transparent no-op frame to preserve timing.
                let fallback_pal = (global_palette.len() < 3).then(|| vec![0u8; 6]);
                let noop_frame = gif::Frame {
                    delay: src_frame.delay,
                    dispose: gif::DisposalMethod::Keep,
                    transparent: Some(0),
                    needs_user_input: src_frame.needs_user_input,
                    top: 0,
                    left: 0,
                    width: 1,
                    height: 1,
                    interlaced: false,
                    palette: fallback_pal,
                    buffer: Cow::Owned(vec![0]),
                };
                encoder
                    .write_frame(&noop_frame)
                    .map_err(|err| format!("GIF frame write failed: {err}"))?;
                continue;
            }
            let sw = ix1 - ix0;
            let sh = iy1 - iy0;
            let ox = (ix0 - fl) as usize;
            let oy = (iy0 - ft) as usize;
            let mut buf = Vec::with_capacity((sw as usize) * (sh as usize));
            for row in 0..(sh as usize) {
                let start = (oy + row) * (clip_w as usize) + ox;
                buf.extend_from_slice(&clipped_indices[start..start + (sw as usize)]);
            }
            (
                CropRect {
                    x: ix0 - cr.x,
                    y: iy0 - cr.y,
                    width: sw,
                    height: sh,
                },
                Cow::Owned(buf),
            )
        } else {
            (
                CropRect {
                    x: fl,
                    y: ft,
                    width: clip_w,
                    height: clip_h,
                },
                clipped_indices,
            )
        };

        let dst_rect = orientation.apply_to_crop_rect(src_rect, canvas_w, canvas_h);
        let (new_w, new_h, transformed_indices) =
            orientation.apply_to_indexed(src_rect.width, src_rect.height, &sub_indices);

        let local_palette = src_frame.palette.as_deref().map(|pal| {
            let mut v = pal.to_vec();
            if monochrome {
                bake_monochrome_palette(&mut v);
            }
            v
        });
        let out_frame = gif::Frame {
            delay: src_frame.delay,
            dispose: src_frame.dispose,
            transparent: src_frame.transparent,
            needs_user_input: src_frame.needs_user_input,
            top: dst_rect.y as u16,
            left: dst_rect.x as u16,
            width: new_w as u16,
            height: new_h as u16,
            // Decoder already de-interlaces frame.buffer; encoding must mark rows linear.
            interlaced: false,
            palette: local_palette,
            buffer: Cow::Owned(transformed_indices),
        };
        encoder
            .write_frame(&out_frame)
            .map_err(|err| format!("GIF frame write failed: {err}"))?;
    }

    if frame_count == 0 {
        return Err("GIF contains zero frames".to_owned());
    }

    encoder
        .into_inner()
        .map_err(|err| format!("GIF finalize failed: {err}"))?;
    Ok(out)
}

fn transform_gif_rgba(
    raw_bytes: &[u8],
    state: &AnimEditState,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let repeat = gif::DecodeOptions::new()
        .read_info(Cursor::new(raw_bytes))
        .map_err(|err| format!("GIF header read failed: {err}"))?
        .repeat();

    let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(raw_bytes))
        .map_err(|err| format!("GIF decode failed: {err}"))?;
    let frames = decoder.into_frames();

    let mut encoder: Option<gif::Encoder<Vec<u8>>> = None;
    let mut frame_count = 0usize;

    for (idx, frame_res) in frames.enumerate() {
        check_cancelled(cancel)?;
        let frame = frame_res.map_err(|err| format!("GIF frame {idx} decode failed: {err}"))?;
        let delay_ms = delay_ms_from_image_frame(&frame);
        let delay_cs = ((u64::from(delay_ms) + 5) / 10).min(u64::from(u16::MAX)) as u16;
        let rgba_buf = frame.into_buffer();
        let (width, height) = rgba_buf.dimensions();
        let mut transformed = state.apply_to_frame(&DecodedFrame {
            width,
            height,
            rgba: rgba_buf.into_raw(),
            delay: Duration::from_millis(u64::from(delay_ms)),
        })?;

        let out_w_u16 =
            u16::try_from(transformed.width).map_err(|_| "GIF width exceeds 65535".to_owned())?;
        let out_h_u16 =
            u16::try_from(transformed.height).map_err(|_| "GIF height exceeds 65535".to_owned())?;

        let enc = match encoder.as_mut() {
            Some(enc) => enc,
            None => {
                let mut created = gif::Encoder::new(Vec::new(), out_w_u16, out_h_u16, &[])
                    .map_err(|err| format!("GIF encoder init failed: {err}"))?;
                created
                    .set_repeat(repeat)
                    .map_err(|err| format!("GIF repeat write failed: {err}"))?;
                encoder = Some(created);
                encoder.as_mut().expect("just initialized")
            }
        };

        let mut any_opaque = false;
        for px in transformed.rgba.as_chunks_mut::<4>().0 {
            if px[3] < 128 {
                *px = [0, 0, 0, 0];
            } else {
                px[3] = 255;
                any_opaque = true;
            }
        }

        let gif_frame = if !any_opaque {
            gif::Frame {
                delay: delay_cs,
                dispose: gif::DisposalMethod::Background,
                transparent: Some(0),
                top: 0,
                left: 0,
                width: 1,
                height: 1,
                interlaced: false,
                palette: Some(vec![0u8; 6]),
                buffer: Cow::Owned(vec![0]),
                ..Default::default()
            }
        } else {
            let mut f =
                gif::Frame::from_rgba_speed(out_w_u16, out_h_u16, &mut transformed.rgba, 10);
            f.delay = delay_cs;
            f.dispose = gif::DisposalMethod::Background;
            f
        };

        enc.write_frame(&gif_frame)
            .map_err(|err| format!("GIF frame {idx} write failed: {err}"))?;
        frame_count += 1;
    }

    let Some(enc) = encoder else {
        return Err("GIF contains zero frames".to_owned());
    };
    if frame_count == 0 {
        return Err("GIF contains zero frames".to_owned());
    }

    enc.into_inner()
        .map_err(|err| format!("GIF finalize failed: {err}"))
}

fn delay_ms_from_image_frame(frame: &image::Frame) -> u32 {
    let (num, den) = frame.delay().numer_denom_ms();
    if den == 0 {
        100
    } else {
        u32::try_from(u64::from(num) / u64::from(den)).unwrap_or(u32::MAX)
    }
}

fn delay_fraction_for_apng(delay_ms: u32) -> (u16, u16) {
    if delay_ms <= u32::from(u16::MAX) {
        (delay_ms as u16, 1000)
    } else {
        let cs = (delay_ms / 10).min(u32::from(u16::MAX)) as u16;
        (cs, 100)
    }
}

fn transform_apng_lossless(
    raw_bytes: &[u8],
    state: &AnimEditState,
    compression: png::Compression,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let num_frames = crate::codec::stream::count_apng_frames(raw_bytes)
        .ok_or_else(|| "APNG acTL chunk is missing or has zero frames".to_owned())?;
    let num_frames_u32 =
        u32::try_from(num_frames).map_err(|_| "APNG frame count exceeds u32 range".to_owned())?;

    let decoder = image::codecs::png::PngDecoder::new(Cursor::new(raw_bytes))
        .map_err(|err| format!("PNG decode failed: {err}"))?;
    let apng = decoder
        .apng()
        .map_err(|err| format!("APNG decode failed: {err}"))?;
    let num_plays = match apng.loop_count() {
        ImageLoopCount::Infinite => 0,
        ImageLoopCount::Finite(n) => n.get(),
    };

    let mut frames = apng.into_frames();
    let Some(first_res) = frames.next() else {
        return Err("APNG contains zero frames".to_owned());
    };
    check_cancelled(cancel)?;
    let first_frame = first_res.map_err(|err| format!("APNG frame 0 decode failed: {err}"))?;
    let first_delay_ms = delay_ms_from_image_frame(&first_frame);
    let first_rgba_buf = first_frame.into_buffer();
    let (fw0, fh0) = first_rgba_buf.dimensions();
    let first_transformed = state.apply_to_frame(&DecodedFrame {
        width: fw0,
        height: fh0,
        rgba: first_rgba_buf.into_raw(),
        delay: Duration::from_millis(u64::from(first_delay_ms)),
    })?;

    let mut out = Vec::new();
    let mut written = 0usize;
    {
        let mut encoder =
            png::Encoder::new(&mut out, first_transformed.width, first_transformed.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(compression);
        encoder
            .set_animated(num_frames_u32, num_plays)
            .map_err(|err| format!("APNG animated setup failed: {err}"))?;
        encoder
            .set_dispose_op(png::DisposeOp::Background)
            .map_err(|err| format!("APNG dispose setup failed: {err}"))?;
        encoder
            .set_blend_op(png::BlendOp::Source)
            .map_err(|err| format!("APNG blend setup failed: {err}"))?;
        let mut writer = encoder
            .write_header()
            .map_err(|err| format!("APNG header write failed: {err}"))?;

        let (num0, den0) = delay_fraction_for_apng(first_delay_ms);
        writer
            .set_frame_delay(num0, den0)
            .map_err(|err| format!("APNG frame delay set failed: {err}"))?;
        writer
            .write_image_data(&first_transformed.rgba)
            .map_err(|err| format!("APNG frame write failed: {err}"))?;
        written += 1;

        while written < num_frames {
            let Some(frame_res) = frames.next() else {
                break;
            };
            check_cancelled(cancel)?;
            let frame =
                frame_res.map_err(|err| format!("APNG frame {written} decode failed: {err}"))?;
            let delay_ms = delay_ms_from_image_frame(&frame);
            let rgba_buf = frame.into_buffer();
            let (width, height) = rgba_buf.dimensions();
            let transformed = state.apply_to_frame(&DecodedFrame {
                width,
                height,
                rgba: rgba_buf.into_raw(),
                delay: Duration::from_millis(u64::from(delay_ms)),
            })?;

            let (delay_num, delay_den) = delay_fraction_for_apng(delay_ms);
            writer
                .set_frame_delay(delay_num, delay_den)
                .map_err(|err| format!("APNG frame delay set failed: {err}"))?;
            writer
                .write_image_data(&transformed.rgba)
                .map_err(|err| format!("APNG frame write failed: {err}"))?;
            written += 1;
        }

        if written != num_frames {
            return Err(format!(
                "APNG frame count mismatch: expected {num_frames}, decoded {written}"
            ));
        }
        writer
            .finish()
            .map_err(|err| format!("APNG finalize failed: {err}"))?;
    }

    Ok(out)
}

fn detect_webp_animation_lossless(raw_bytes: &[u8]) -> bool {
    if raw_bytes.len() < 12 || &raw_bytes[0..4] != b"RIFF" || &raw_bytes[8..12] != b"WEBP" {
        return false;
    }
    let mut saw_vp8l = false;
    let mut pos = 12usize;
    while pos + 8 <= raw_bytes.len() {
        let fourcc = &raw_bytes[pos..pos + 4];
        let size =
            u32::from_le_bytes(raw_bytes[pos + 4..pos + 8].try_into().unwrap_or([0; 4])) as usize;
        pos += 8;
        let Some(padded) = size.checked_add(size & 1) else {
            break;
        };
        let Some(end) = pos.checked_add(padded) else {
            break;
        };
        if end > raw_bytes.len() {
            break;
        }
        if fourcc == b"ANMF" && size >= 16 {
            let mut sub_pos = pos + 16;
            let frame_end = pos + size;
            while sub_pos + 8 <= frame_end {
                let sub_cc = &raw_bytes[sub_pos..sub_pos + 4];
                let sub_size = u32::from_le_bytes(
                    raw_bytes[sub_pos + 4..sub_pos + 8]
                        .try_into()
                        .unwrap_or([0; 4]),
                ) as usize;
                sub_pos += 8;
                let Some(sub_pad) = sub_size.checked_add(sub_size & 1) else {
                    break;
                };
                if sub_cc == b"VP8 " {
                    return false;
                }
                if sub_cc == b"VP8L" {
                    saw_vp8l = true;
                }
                let Some(next_sub) = sub_pos.checked_add(sub_pad) else {
                    break;
                };
                sub_pos = next_sub;
            }
        }
        pos = end;
    }
    saw_vp8l
}

struct WebpPictureGuard(libwebp_sys::WebPPicture);

impl WebpPictureGuard {
    fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Self, String> {
        let w = c_int::try_from(width).map_err(|_| "WebP frame width overflow".to_owned())?;
        let h = c_int::try_from(height).map_err(|_| "WebP frame height overflow".to_owned())?;
        let stride = width
            .checked_mul(4)
            .and_then(|s| c_int::try_from(s).ok())
            .ok_or_else(|| "WebP frame stride overflow".to_owned())?;
        let expected_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "WebP frame buffer overflow".to_owned())?;
        if rgba.len() < expected_len {
            return Err("WebP frame RGBA buffer truncated".to_owned());
        }

        let mut pic = MaybeUninit::<libwebp_sys::WebPPicture>::uninit();
        // SAFETY: `pic` is a valid uninitialized out-pointer for `WebPPictureInit`.
        if unsafe { libwebp_sys::WebPPictureInit(pic.as_mut_ptr()) } == 0 {
            return Err("WebPPictureInit failed (ABI version mismatch)".to_owned());
        }
        // SAFETY: `WebPPictureInit` succeeded and initialized all fields of `pic`.
        let mut guard = Self(unsafe { pic.assume_init() });
        guard.0.use_argb = 1;
        guard.0.width = w;
        guard.0.height = h;
        // SAFETY: `guard.0` is initialized and `rgba` contains at least `height * stride` bytes.
        if unsafe { libwebp_sys::WebPPictureImportRGBA(&mut guard.0, rgba.as_ptr(), stride) } == 0 {
            return Err("WebPPictureImportRGBA failed".to_owned());
        }
        Ok(guard)
    }
}

impl Drop for WebpPictureGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was initialized by `WebPPictureInit`.
        unsafe { libwebp_sys::WebPPictureFree(&mut self.0) };
    }
}

struct WebpDataGuard(libwebp_sys::WebPData);

impl WebpDataGuard {
    fn new() -> Self {
        let mut data = MaybeUninit::<libwebp_sys::WebPData>::uninit();
        // SAFETY: `data` is a valid out-pointer for `WebPDataInit`.
        unsafe { libwebp_sys::WebPDataInit(data.as_mut_ptr()) };
        // SAFETY: `WebPDataInit` zero-initializes the struct.
        Self(unsafe { data.assume_init() })
    }
}

impl Drop for WebpDataGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was initialized by `WebPDataInit`.
        unsafe { libwebp_sys::WebPDataClear(&mut self.0) };
    }
}

struct WebpAnimEncoder {
    ptr: *mut libwebp_sys::WebPAnimEncoder,
    width: u32,
    height: u32,
}

impl WebpAnimEncoder {
    fn new(
        width: u32,
        height: u32,
        loop_count: c_int,
        minimize_size: bool,
    ) -> Result<Self, String> {
        let w = c_int::try_from(width).map_err(|_| "WebP canvas width overflow".to_owned())?;
        let h = c_int::try_from(height).map_err(|_| "WebP canvas height overflow".to_owned())?;
        let mut opts = MaybeUninit::<libwebp_sys::WebPAnimEncoderOptions>::uninit();
        // SAFETY: `opts` is a valid out-pointer for `WebPAnimEncoderOptionsInit`.
        if unsafe { libwebp_sys::WebPAnimEncoderOptionsInit(opts.as_mut_ptr()) } == 0 {
            return Err("WebPAnimEncoderOptionsInit failed (ABI version mismatch)".to_owned());
        }
        // SAFETY: `WebPAnimEncoderOptionsInit` initialized all fields.
        let mut opts = unsafe { opts.assume_init() };
        opts.anim_params.loop_count = loop_count;
        opts.minimize_size = c_int::from(minimize_size);

        // SAFETY: `opts` is fully initialized.
        let ptr = unsafe { libwebp_sys::WebPAnimEncoderNew(w, h, &opts) };
        if ptr.is_null() {
            return Err("WebPAnimEncoderNew returned null".to_owned());
        }
        Ok(Self { ptr, width, height })
    }

    fn last_error(&self) -> String {
        // SAFETY: `self.ptr` is a live `WebPAnimEncoder` instance.
        let err_ptr = unsafe { libwebp_sys::WebPAnimEncoderGetError(self.ptr) };
        if err_ptr.is_null() {
            "unknown libwebp error".to_owned()
        } else {
            // SAFETY: `WebPAnimEncoderGetError` returns a null-terminated static/owned C string.
            unsafe { CStr::from_ptr(err_ptr) }
                .to_string_lossy()
                .into_owned()
        }
    }

    fn add_frame(
        &mut self,
        rgba: &[u8],
        timestamp_ms: u32,
        cfg: &libwebp_sys::WebPConfig,
    ) -> Result<(), String> {
        let ts = c_int::try_from(timestamp_ms)
            .map_err(|_| "WebP frame timestamp overflow".to_owned())?;
        let mut pic = WebpPictureGuard::from_rgba(self.width, self.height, rgba)?;
        // SAFETY: `self.ptr`, `pic.0`, and `cfg` are valid and initialized.
        if unsafe { libwebp_sys::WebPAnimEncoderAdd(self.ptr, &mut pic.0, ts, cfg) } == 0 {
            return Err(self.last_error());
        }
        Ok(())
    }

    fn finalize(self, end_timestamp_ms: u32) -> Result<Vec<u8>, String> {
        let end_ts = c_int::try_from(end_timestamp_ms)
            .map_err(|_| "WebP animation total duration overflow".to_owned())?;
        // A trailing null frame tells libwebp the total duration so the final frame keeps its delay.
        // SAFETY: `self.ptr` is live; passing null frame + null config flushes the last frame.
        if unsafe {
            libwebp_sys::WebPAnimEncoderAdd(self.ptr, ptr::null_mut(), end_ts, ptr::null())
        } == 0
        {
            return Err(self.last_error());
        }
        let mut webp_data = WebpDataGuard::new();
        // SAFETY: `self.ptr` and `webp_data.0` are valid and initialized.
        if unsafe { libwebp_sys::WebPAnimEncoderAssemble(self.ptr, &mut webp_data.0) } == 0 {
            return Err(self.last_error());
        }
        if webp_data.0.bytes.is_null() || webp_data.0.size == 0 {
            return Err("libwebp assembled empty WebP buffer".to_owned());
        }
        // SAFETY: `WebPAnimEncoderAssemble` populated `bytes` with `size` readable bytes.
        let bytes = unsafe { std::slice::from_raw_parts(webp_data.0.bytes, webp_data.0.size) };
        Ok(bytes.to_vec())
    }
}

impl Drop for WebpAnimEncoder {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` was returned non-null by `WebPAnimEncoderNew`.
        unsafe { libwebp_sys::WebPAnimEncoderDelete(self.ptr) };
    }
}

fn webp_frame_config(
    lossless: bool,
    quality: f32,
    lossless_effort: Option<u8>,
) -> Result<libwebp_sys::WebPConfig, String> {
    let mut cfg = MaybeUninit::<libwebp_sys::WebPConfig>::uninit();
    // SAFETY: `cfg` is a valid out-pointer for `WebPConfigInit`.
    if unsafe { libwebp_sys::WebPConfigInit(cfg.as_mut_ptr()) } == 0 {
        return Err("WebPConfigInit failed (ABI version mismatch)".to_owned());
    }
    // SAFETY: `WebPConfigInit` initialized all fields of `cfg`.
    let mut cfg = unsafe { cfg.assume_init() };
    if lossless {
        if let Some(effort) = lossless_effort {
            let level = c_int::from(effort.min(9));
            // SAFETY: `cfg` is initialized and `level` is in 0..=9.
            if unsafe { libwebp_sys::WebPConfigLosslessPreset(&mut cfg, level) } == 0 {
                return Err("WebPConfigLosslessPreset failed".to_owned());
            }
        } else {
            cfg.method = 2;
            cfg.lossless = 1;
            cfg.quality = 75.0;
        }
        cfg.exact = 1;
    } else {
        cfg.method = 2;
        cfg.lossless = 0;
        cfg.quality = quality.clamp(1.0, 100.0);
    }
    // SAFETY: `cfg` is initialized.
    if unsafe { libwebp_sys::WebPValidateConfig(&cfg) } == 0 {
        return Err("WebPValidateConfig rejected encoder config".to_owned());
    }
    Ok(cfg)
}

fn transform_webp_animated(
    raw_bytes: &[u8],
    state: &AnimEditState,
    webp_options: Option<WebpAnimOptions>,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(raw_bytes))
        .map_err(|err| format!("WebP decode failed: {err}"))?;
    if !decoder.has_animation() {
        return Err("WebP image is not animated".to_owned());
    }

    let loop_count = match decoder.loop_count() {
        ImageLoopCount::Infinite => 0,
        ImageLoopCount::Finite(n) => n.get().min(u32::from(u16::MAX)) as c_int,
    };
    let frame_cfg = match webp_options {
        Some(opts) => webp_frame_config(opts.lossless, f32::from(opts.quality), Some(opts.effort))?,
        None => {
            let is_lossless = detect_webp_animation_lossless(raw_bytes);
            webp_frame_config(is_lossless, 88.0, None)?
        }
    };

    let frames = decoder.into_frames();
    let mut encoder: Option<(WebpAnimEncoder, u32)> = None;

    for (idx, frame_res) in frames.enumerate() {
        check_cancelled(cancel)?;
        let frame = frame_res.map_err(|err| format!("WebP frame {idx} decode failed: {err}"))?;
        let delay_ms = delay_ms_from_image_frame(&frame);
        let rgba_buf = frame.into_buffer();
        let (width, height) = rgba_buf.dimensions();
        let src_frame = DecodedFrame {
            width,
            height,
            rgba: rgba_buf.into_raw(),
            delay: Duration::from_millis(u64::from(delay_ms)),
        };
        let transformed = state.apply_to_frame(&src_frame)?;
        if transformed.width > WEBP_MAX_DIMENSION || transformed.height > WEBP_MAX_DIMENSION {
            return Err(format!(
                "Animated WebP dimensions cannot exceed {WEBP_MAX_DIMENSION} pixels."
            ));
        }

        match encoder.as_mut() {
            None => {
                let mut enc =
                    WebpAnimEncoder::new(transformed.width, transformed.height, loop_count, true)
                        .map_err(|err| format!("WebP anim encoder init failed: {err}"))?;
                enc.add_frame(&transformed.rgba, 0, &frame_cfg)
                    .map_err(|err| format!("WebP frame {idx} encode failed: {err}"))?;
                encoder = Some((enc, delay_ms));
            }
            Some((enc, timestamp_ms)) => {
                enc.add_frame(&transformed.rgba, *timestamp_ms, &frame_cfg)
                    .map_err(|err| format!("WebP frame {idx} encode failed: {err}"))?;
                *timestamp_ms = timestamp_ms.saturating_add(delay_ms);
            }
        }
    }

    let Some((enc, total_ms)) = encoder else {
        return Err("WebP animation contains zero frames".to_owned());
    };
    enc.finalize(total_ms)
        .map_err(|err| format!("WebP anim finalize failed: {err}"))
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    use super::{AnimatedFormat, WEBP_MAX_DIMENSION, transform_animation};
    use crate::codec::decode_bytes;
    use crate::ops::{
        AnimEditState, AnimGeometricOp, AnimResize, CropRect, CropTransform, Orientation,
        ResizeFilter,
    };

    fn state_with_orientation(ori: Orientation, monochrome: bool) -> AnimEditState {
        let mut ops = Vec::new();
        if !ori.is_identity() {
            ops.push(AnimGeometricOp::Orient(ori));
        }
        AnimEditState { ops, monochrome }
    }

    fn sample_gif_with_subrect() -> Vec<u8> {
        let global_palette = [
            10, 20, 30, // 0: bg / dark
            200, 40, 40, // 1: red
            40, 200, 40, // 2: green
            40, 40, 220, // 3: blue
        ];
        let local_palette = [
            0, 0, 0, // 0: transparent
            250, 220, 30, // 1: yellow
        ];
        let mut out = Vec::new();
        {
            let mut enc = gif::Encoder::new(&mut out, 4, 3, &global_palette).expect("gif enc");
            enc.set_repeat(gif::Repeat::Infinite).expect("repeat");

            // Frame 0: full 4x3 with distinct corner colors
            let mut f0 = gif::Frame {
                width: 4,
                height: 3,
                delay: 6, // 60 ms
                dispose: gif::DisposalMethod::Keep,
                buffer: Cow::Owned(vec![
                    1, 2, 3, 0, // row 0
                    0, 1, 2, 3, // row 1
                    3, 2, 1, 0, // row 2
                ]),
                ..Default::default()
            };
            f0.interlaced = false;
            enc.write_frame(&f0).expect("write f0");

            // Frame 1: 2x1 sub-rect at (2, 1) with local palette + transparency
            let f1 = gif::Frame {
                left: 2,
                top: 1,
                width: 2,
                height: 1,
                delay: 14, // 140 ms
                dispose: gif::DisposalMethod::Keep,
                transparent: Some(0),
                palette: Some(local_palette.to_vec()),
                buffer: Cow::Owned(vec![0, 1]),
                ..Default::default()
            };
            enc.write_frame(&f1).expect("write f1");
        }
        out
    }

    fn sample_apng_bytes() -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, 3, 2);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_animated(2, 0).expect("animated");
            enc.set_dispose_op(png::DisposeOp::Background)
                .expect("dispose");
            enc.set_blend_op(png::BlendOp::Source).expect("blend");
            let mut w = enc.write_header().expect("header");

            let frame0: Vec<u8> = vec![
                255, 0, 0, 255, 0, 255, 0, 200, 0, 0, 255, 255, 50, 50, 50, 255, 100, 150, 200,
                128, 250, 240, 230, 255,
            ];
            let frame1: Vec<u8> = vec![
                10, 20, 30, 255, 40, 50, 60, 0, 70, 80, 90, 255, 110, 120, 130, 255, 140, 150, 160,
                255, 170, 180, 190, 255,
            ];

            w.set_frame_delay(45, 1000).expect("delay 0");
            w.write_image_data(&frame0).expect("f0");
            w.set_frame_delay(120, 1000).expect("delay 1");
            w.write_image_data(&frame1).expect("f1");
            w.finish().expect("finish");
        }
        out
    }

    fn sample_webp_anim_bytes(lossless: bool) -> Vec<u8> {
        use super::{WebpAnimEncoder, webp_frame_config};

        let frame_cfg = webp_frame_config(lossless, 95.0, None).expect("webp cfg");
        let mut enc = WebpAnimEncoder::new(4, 3, 0, false).expect("webp anim");
        let f0: Vec<u8> = (0..(4 * 3))
            .flat_map(|i| {
                let v = (i * 20) as u8;
                [v, 255 - v, (v / 2).wrapping_add(30), 255]
            })
            .collect();
        let mut f1 = f0.clone();
        f1[0] = 250;
        f1[1] = 10;
        f1[2] = 10;
        f1[3] = 180;

        enc.add_frame(&f0, 0, &frame_cfg).expect("f0");
        enc.add_frame(&f1, 70, &frame_cfg).expect("f1");
        enc.finalize(200).expect("finalize")
    }

    #[test]
    fn gif_lossless_transform_round_trips_subrects_palettes_and_delays() {
        let raw = sample_gif_with_subrect();
        let orig = decode_bytes(&raw, Some("gif")).expect("orig gif");
        assert_eq!(orig.frame_count(), 2);

        let cancel = AtomicBool::new(false);
        let composite = Orientation::IDENTITY
            .compose(CropTransform::RotateCw)
            .compose(CropTransform::FlipHorizontal);
        for ori in [
            Orientation::IDENTITY.compose(CropTransform::RotateCw),
            Orientation::IDENTITY.compose(CropTransform::FlipHorizontal),
            composite,
        ] {
            let state = state_with_orientation(ori, false);
            let transformed_bytes = transform_animation(&raw, AnimatedFormat::Gif, &state, &cancel)
                .expect("gif transform");
            let decoded = decode_bytes(&transformed_bytes, Some("gif")).expect("re-decode gif");
            assert_eq!(decoded.frame_count(), orig.frame_count());
            for (i, (orig_f, new_f)) in orig.frames.iter().zip(decoded.frames.iter()).enumerate() {
                let expected = ori.apply_to_frame(orig_f);
                assert_eq!(
                    (new_f.width, new_f.height),
                    (expected.width, expected.height),
                    "GIF dims mismatch frame {i} for {ori:?}"
                );
                assert_eq!(new_f.delay, orig_f.delay, "GIF delay mismatch frame {i}");
                assert_eq!(
                    new_f.rgba, expected.rgba,
                    "GIF pixel mismatch frame {i} for {ori:?}"
                );
            }
        }
    }

    #[test]
    fn apng_lossless_transform_round_trips_pixels_alpha_and_delays() {
        let raw = sample_apng_bytes();
        let orig = decode_bytes(&raw, Some("png")).expect("orig apng");
        assert_eq!(orig.format_name, "APNG");
        assert_eq!(orig.frame_count(), 2);

        let cancel = AtomicBool::new(false);
        for ori in [
            Orientation::IDENTITY.compose(CropTransform::RotateCw),
            Orientation::IDENTITY.compose(CropTransform::FlipVertical),
        ] {
            let state = state_with_orientation(ori, false);
            let transformed_bytes =
                transform_animation(&raw, AnimatedFormat::Apng, &state, &cancel)
                    .expect("apng transform");
            let decoded = decode_bytes(&transformed_bytes, Some("png")).expect("re-decode apng");
            assert_eq!(decoded.format_name, "APNG");
            assert_eq!(decoded.frame_count(), orig.frame_count());
            for (i, (orig_f, new_f)) in orig.frames.iter().zip(decoded.frames.iter()).enumerate() {
                let expected = ori.apply_to_frame(orig_f);
                assert_eq!(
                    (new_f.width, new_f.height),
                    (expected.width, expected.height),
                    "APNG dims mismatch frame {i}"
                );
                assert_eq!(new_f.delay, orig_f.delay, "APNG delay mismatch frame {i}");
                assert_eq!(
                    new_f.rgba, expected.rgba,
                    "APNG pixel mismatch frame {i} for {ori:?}"
                );
            }
        }
    }

    #[test]
    fn webp_animated_transform_round_trips_lossless_and_lossy() {
        let cancel = AtomicBool::new(false);
        let raw_lossless = sample_webp_anim_bytes(true);
        let orig_ll = decode_bytes(&raw_lossless, Some("webp")).expect("orig lossless webp");
        assert_eq!(orig_ll.frame_count(), 2);

        for ori in [
            Orientation::IDENTITY.compose(CropTransform::RotateCw),
            Orientation::IDENTITY.compose(CropTransform::FlipHorizontal),
        ] {
            let state = state_with_orientation(ori, false);
            let encoded = transform_animation(&raw_lossless, AnimatedFormat::WebP, &state, &cancel)
                .expect("webp lossless transform");
            let decoded = decode_bytes(&encoded, Some("webp")).expect("re-decode lossless webp");
            assert_eq!(decoded.format_name, "WebP");
            assert_eq!(decoded.frame_count(), 2);
            for (i, (orig_f, new_f)) in orig_ll.frames.iter().zip(decoded.frames.iter()).enumerate()
            {
                let expected = ori.apply_to_frame(orig_f);
                assert_eq!(
                    (new_f.width, new_f.height),
                    (expected.width, expected.height)
                );
                assert_eq!(new_f.delay, orig_f.delay);
                assert_eq!(
                    new_f.rgba, expected.rgba,
                    "WebP lossless pixel mismatch frame {i} for {ori:?}"
                );
            }
        }

        let raw_lossy = sample_webp_anim_bytes(false);
        let ori = Orientation::IDENTITY.compose(CropTransform::RotateCcw);
        let lossy_state = state_with_orientation(ori, false);
        let encoded_lossy =
            transform_animation(&raw_lossy, AnimatedFormat::WebP, &lossy_state, &cancel)
                .expect("webp lossy transform");
        let decoded_lossy =
            decode_bytes(&encoded_lossy, Some("webp")).expect("re-decode lossy webp");
        assert_eq!(decoded_lossy.dimensions(), (3, 4));
        assert_eq!(decoded_lossy.frame_count(), 2);
        assert_eq!(decoded_lossy.frames[0].delay, Duration::from_millis(70));
        assert_eq!(decoded_lossy.frames[1].delay, Duration::from_millis(130));
    }

    #[test]
    fn animated_format_extension_matching_handles_apng_and_aliases() {
        assert!(AnimatedFormat::Gif.matches_path(Path::new("loop.GIF")));
        assert!(!AnimatedFormat::Gif.matches_path(Path::new("loop.png")));
        assert!(AnimatedFormat::Apng.matches_path(Path::new("anim.png")));
        assert!(AnimatedFormat::Apng.matches_path(Path::new("anim.apng")));
        assert!(AnimatedFormat::WebP.matches_path(Path::new("clip.WEBP")));
    }

    #[test]
    fn monochrome_animation_desaturates_gif_and_apng_palettes_and_frames() {
        let cancel = AtomicBool::new(false);
        let gif_raw = sample_gif_with_subrect();
        let mono_state = state_with_orientation(Orientation::IDENTITY, true);
        let gif_mono = transform_animation(&gif_raw, AnimatedFormat::Gif, &mono_state, &cancel)
            .expect("gif mono");
        let gif_dec = decode_bytes(&gif_mono, Some("gif")).expect("decode gif mono");
        for frame in &gif_dec.frames {
            for px in frame.rgba.as_chunks::<4>().0 {
                if px[3] > 0 {
                    assert_eq!(px[0], px[1]);
                    assert_eq!(px[1], px[2]);
                }
            }
        }

        let apng_raw = sample_apng_bytes();
        let apng_mono = transform_animation(&apng_raw, AnimatedFormat::Apng, &mono_state, &cancel)
            .expect("apng mono");
        let apng_dec = decode_bytes(&apng_mono, Some("png")).expect("decode apng mono");
        for frame in &apng_dec.frames {
            for px in frame.rgba.as_chunks::<4>().0 {
                assert_eq!(px[0], px[1]);
                assert_eq!(px[1], px[2]);
            }
        }
    }

    #[test]
    fn gif_lossless_crop_and_orientation_round_trip_subrects_and_outside_frames() {
        let raw = sample_gif_with_subrect();
        let orig = decode_bytes(&raw, Some("gif")).expect("orig gif");
        let cancel = AtomicBool::new(false);

        // Case 1: Crop overlapping frame 1's (2,1)-(4,2) subrect, combined with RotateCw.
        let mut state_overlap = AnimEditState::default();
        state_overlap.push_orientation(CropTransform::RotateCw);
        assert!(state_overlap.push_crop(
            CropRect {
                x: 0,
                y: 1,
                width: 2,
                height: 3,
            },
            3,
            4
        ));
        assert!(state_overlap.lossless_gif_plan().is_some());
        let encoded = transform_animation(&raw, AnimatedFormat::Gif, &state_overlap, &cancel)
            .expect("gif overlap crop");
        let decoded = decode_bytes(&encoded, Some("gif")).expect("decode gif overlap crop");
        assert_eq!(decoded.frame_count(), orig.frame_count());
        assert_eq!(decoded.dimensions(), (2, 3));
        for (i, (orig_f, new_f)) in orig.frames.iter().zip(decoded.frames.iter()).enumerate() {
            let expected = state_overlap.apply_to_frame(orig_f).expect("expected");
            assert_eq!(new_f.delay, orig_f.delay, "delay mismatch frame {i}");
            assert_eq!(new_f.rgba, expected.rgba, "pixel mismatch frame {i}");
        }

        // Case 2: Crop strictly to left half (0,0)-(2,3), completely excluding frame 1's subrect.
        // Frame count, timing, and pixels must remain exact via a 1x1 transparent no-op frame.
        let mut state_outside = AnimEditState::default();
        assert!(state_outside.push_crop(
            CropRect {
                x: 0,
                y: 0,
                width: 2,
                height: 3,
            },
            4,
            3
        ));
        let encoded_out = transform_animation(&raw, AnimatedFormat::Gif, &state_outside, &cancel)
            .expect("gif outside crop");
        let decoded_out = decode_bytes(&encoded_out, Some("gif")).expect("decode gif outside crop");
        assert_eq!(decoded_out.frame_count(), 2);
        assert_eq!(decoded_out.dimensions(), (2, 3));
        for (i, (orig_f, new_f)) in orig
            .frames
            .iter()
            .zip(decoded_out.frames.iter())
            .enumerate()
        {
            let expected = state_outside.apply_to_frame(orig_f).expect("expected");
            assert_eq!(new_f.delay, orig_f.delay, "delay mismatch frame {i}");
            assert_eq!(new_f.rgba, expected.rgba, "pixel mismatch frame {i}");
        }
    }

    #[test]
    fn gif_resize_and_composed_edits_preserve_frame_count_delays_and_dimensions() {
        let raw = sample_gif_with_subrect();
        let orig = decode_bytes(&raw, Some("gif")).expect("orig gif");
        let cancel = AtomicBool::new(false);

        let mut state = AnimEditState::default();
        assert!(state.push_crop(
            CropRect {
                x: 1,
                y: 0,
                width: 3,
                height: 3,
            },
            4,
            3
        ));
        assert_eq!(
            state.push_resize(6, 4, ResizeFilter::Nearest, 3, 3),
            Ok(true)
        );
        state.monochrome = true;
        assert!(state.lossless_gif_plan().is_none());

        let encoded = transform_animation(&raw, AnimatedFormat::Gif, &state, &cancel)
            .expect("gif resize transform");
        let decoded = decode_bytes(&encoded, Some("gif")).expect("decode resized gif");
        assert_eq!(decoded.frame_count(), orig.frame_count());
        assert_eq!(decoded.dimensions(), (6, 4));
        for (i, (orig_f, new_f)) in orig.frames.iter().zip(decoded.frames.iter()).enumerate() {
            assert_eq!(new_f.delay, orig_f.delay, "GIF delay mismatch frame {i}");
            for px in new_f.rgba.as_chunks::<4>().0 {
                if px[3] > 0 {
                    assert_eq!(px[0], px[1]);
                    assert_eq!(px[1], px[2]);
                }
            }
        }
    }

    #[test]
    fn apng_crop_and_resize_round_trip_preserves_frames_alpha_and_delays() {
        let raw = sample_apng_bytes();
        let orig = decode_bytes(&raw, Some("png")).expect("orig apng");
        let cancel = AtomicBool::new(false);

        let mut state = AnimEditState::default();
        assert!(state.push_crop(
            CropRect {
                x: 1,
                y: 0,
                width: 2,
                height: 2,
            },
            3,
            2
        ));
        assert_eq!(
            state.push_resize(4, 6, ResizeFilter::Nearest, 2, 2),
            Ok(true)
        );
        state.push_orientation(CropTransform::RotateCw);

        let encoded = transform_animation(&raw, AnimatedFormat::Apng, &state, &cancel)
            .expect("apng crop+resize");
        let decoded = decode_bytes(&encoded, Some("png")).expect("decode apng crop+resize");
        assert_eq!(decoded.format_name, "APNG");
        assert_eq!(decoded.frame_count(), orig.frame_count());
        assert_eq!(decoded.dimensions(), (6, 4));
        for (i, (orig_f, new_f)) in orig.frames.iter().zip(decoded.frames.iter()).enumerate() {
            let expected = state.apply_to_frame(orig_f).expect("expected apng frame");
            assert_eq!(new_f.delay, orig_f.delay, "APNG delay mismatch frame {i}");
            assert_eq!(new_f.rgba, expected.rgba, "APNG pixel mismatch frame {i}");
        }
    }

    #[test]
    fn webp_crop_and_resize_round_trip_preserves_frames_delays_and_enforces_limit() {
        let cancel = AtomicBool::new(false);
        let raw_lossless = sample_webp_anim_bytes(true);
        let orig = decode_bytes(&raw_lossless, Some("webp")).expect("orig webp");

        let mut state = AnimEditState::default();
        assert!(state.push_crop(
            CropRect {
                x: 0,
                y: 0,
                width: 3,
                height: 2,
            },
            4,
            3
        ));
        assert_eq!(
            state.push_resize(6, 4, ResizeFilter::Nearest, 3, 2),
            Ok(true)
        );

        let encoded = transform_animation(&raw_lossless, AnimatedFormat::WebP, &state, &cancel)
            .expect("webp crop+resize");
        let decoded = decode_bytes(&encoded, Some("webp")).expect("decode webp crop+resize");
        assert_eq!(decoded.format_name, "WebP");
        assert_eq!(decoded.frame_count(), orig.frame_count());
        assert_eq!(decoded.dimensions(), (6, 4));
        for (i, (orig_f, new_f)) in orig.frames.iter().zip(decoded.frames.iter()).enumerate() {
            let expected = state.apply_to_frame(orig_f).expect("expected webp frame");
            assert_eq!(new_f.delay, orig_f.delay, "WebP delay mismatch frame {i}");
            assert_eq!(new_f.rgba, expected.rgba, "WebP pixel mismatch frame {i}");
        }

        // Lossy WebP resize preserves frame count, delays, and target dims.
        let raw_lossy = sample_webp_anim_bytes(false);
        let mut lossy_state = AnimEditState::default();
        assert_eq!(
            lossy_state.push_resize(8, 6, ResizeFilter::Lanczos3, 4, 3),
            Ok(true)
        );
        let encoded_lossy =
            transform_animation(&raw_lossy, AnimatedFormat::WebP, &lossy_state, &cancel)
                .expect("lossy webp resize");
        let decoded_lossy =
            decode_bytes(&encoded_lossy, Some("webp")).expect("decode lossy webp resize");
        assert_eq!(decoded_lossy.dimensions(), (8, 6));
        assert_eq!(decoded_lossy.frame_count(), 2);
        assert_eq!(decoded_lossy.frames[0].delay, Duration::from_millis(70));
        assert_eq!(decoded_lossy.frames[1].delay, Duration::from_millis(130));

        // Exceeding WebP canvas dimension cap returns a clear error.
        let over_limit = AnimEditState {
            ops: vec![AnimGeometricOp::Resize(AnimResize {
                width: WEBP_MAX_DIMENSION + 1,
                height: 4,
                filter: ResizeFilter::Nearest,
            })],
            monochrome: false,
        };
        assert!(
            transform_animation(&raw_lossless, AnimatedFormat::WebP, &over_limit, &cancel).is_err()
        );
    }
}
