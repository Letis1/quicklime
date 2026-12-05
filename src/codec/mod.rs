pub mod anim_encode;
pub mod encode;
pub mod jpeg_lossless;
pub mod metadata;
pub mod stream;
#[cfg(windows)]
mod wic;

pub use anim_encode::{AnimatedFormat, transform_animation};
pub use encode::{DEFAULT_JPEG_QUALITY, SaveFormat, encode_rgba_to_format, write_file_atomic};

use std::io::{Cursor, Read, Seek};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use image::metadata::LoopCount as ImageLoopCount;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use jxl_oxide::image::ExtraChannelType;

pub use metadata::ImageMetadata;
#[cfg(test)]
pub use metadata::MetadataEntry;
use stream::{
    StreamFormat, StreamingAnimationSpec, count_apng_frames, count_gif_frames, count_tiff_pages,
    count_webp_frames,
};

/// Maximum decoded RGBA bytes allowed per single static image or animation frame (2 GiB).
pub const MAX_DECODED_IMAGE_BYTES: usize = 2 * 1024 * 1024 * 1024;

/// RAM threshold above which multi-frame animations switch to streaming playback (128 MiB).
pub const ANIMATION_IN_MEMORY_BUDGET_BYTES: usize = 128 * 1024 * 1024;

/// Byte limits controlling single-frame safety caps vs. eager animation buffering.
#[derive(Debug, Clone, Copy)]
pub struct DecodeBudgets {
    pub max_single_frame: usize,
    pub max_anim_eager: usize,
}

/// Repetition policy for animated images.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopCount {
    Infinite,
    Finite(u32),
}

/// Single decoded RGBA8 frame along with its presentation duration.
#[derive(Debug, Clone)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub delay: Duration,
}

/// Decoded static, in-memory animated, or stream-backed image ready for GPU upload.
#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub frames: Vec<DecodedFrame>,
    pub format_name: &'static str,
    pub loop_count: LoopCount,
    pub is_multi_page: bool,
    pub truncated_frames: bool,
    pub stream: Option<StreamingAnimationSpec>,
    pub metadata: ImageMetadata,
}

impl DecodedImage {
    /// Returns true if the image contains more than one frame or streams multiple frames.
    #[allow(dead_code)]
    pub fn is_animated(&self) -> bool {
        self.frame_count() > 1
    }

    /// Returns total frame or page count (accounting for stream-backed animations).
    pub fn frame_count(&self) -> usize {
        self.stream
            .as_ref()
            .map(|s| s.total_frames.max(self.frames.len()))
            .unwrap_or(self.frames.len())
            .max(1)
    }

    /// Returns the dimensions of the first frame.
    pub fn dimensions(&self) -> (u32, u32) {
        self.frames
            .first()
            .map(|f| (f.width, f.height))
            .unwrap_or((0, 0))
    }

    /// Returns the approximate heap memory occupied by decoded frames and any compressed stream buffer.
    pub fn approx_byte_size(&self) -> usize {
        let frames_bytes: usize = self.frames.iter().map(|f| f.rgba.len()).sum();
        let stream_bytes = self.stream.as_ref().map_or(0, |s| s.bytes.len());
        frames_bytes.saturating_add(stream_bytes)
    }
}

/// Decodes raw image bytes into RGBA8 frames, streaming large animations without truncation.
pub fn decode_bytes(bytes: &[u8], ext_hint: Option<&str>) -> Result<DecodedImage, String> {
    decode_bytes_with_budgets(
        bytes,
        ext_hint,
        DecodeBudgets {
            max_single_frame: MAX_DECODED_IMAGE_BYTES,
            max_anim_eager: ANIMATION_IN_MEMORY_BUDGET_BYTES,
        },
    )
}

/// Decodes raw image bytes into RGBA8 frames using `max_bytes` for both frame and eager-animation caps.
#[cfg_attr(not(test), allow(dead_code))]
pub fn decode_bytes_with_limit(
    bytes: &[u8],
    ext_hint: Option<&str>,
    max_bytes: usize,
) -> Result<DecodedImage, String> {
    decode_bytes_with_budgets(
        bytes,
        ext_hint,
        DecodeBudgets {
            max_single_frame: max_bytes,
            max_anim_eager: max_bytes,
        },
    )
}

fn decode_bytes_with_budgets(
    bytes: &[u8],
    ext_hint: Option<&str>,
    budgets: DecodeBudgets,
) -> Result<DecodedImage, String> {
    if bytes.is_empty() {
        return Err("File is empty (0 bytes)".to_owned());
    }

    let ext_lower = ext_hint.map(str::to_ascii_lowercase);
    let ext = ext_lower.as_deref();

    let mut decoded = decode_bytes_with_budgets_inner(bytes, ext, budgets)?;
    decoded.metadata = metadata::extract_image_metadata(bytes, ext);
    Ok(decoded)
}

fn decode_bytes_with_budgets_inner(
    bytes: &[u8],
    ext: Option<&str>,
    budgets: DecodeBudgets,
) -> Result<DecodedImage, String> {
    if is_jxl_magic(bytes) {
        return decode_jxl(bytes, budgets);
    }

    if is_avif_magic(bytes) {
        return decode_with_wic_fallback(bytes, ext, budgets, || decode_avif(bytes, budgets));
    }

    if is_svg_content(bytes) {
        return decode_svg(bytes, budgets.max_single_frame);
    }

    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return decode_with_wic_fallback(bytes, ext, budgets, || decode_gif(bytes, budgets));
    }

    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return decode_with_wic_fallback(bytes, ext, budgets, || decode_webp(bytes, budgets));
    }

    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return decode_with_wic_fallback(bytes, ext, budgets, || {
            decode_png_or_apng(bytes, budgets)
        });
    }

    if is_tiff_magic(bytes)
        && let Ok(decoded) = decode_tiff(bytes, budgets)
    {
        return Ok(decoded);
    }

    if let Some(specialty_res) = try_extension_specialty(bytes, ext, budgets) {
        match specialty_res {
            Ok(img) => return Ok(img),
            Err(specialty_err) => {
                // Misnamed files (e.g. a PNG saved with a .jxl or .svg extension) fall through to magic-byte / WIC decoding.
                if let Ok(img) = decode_generic_and_wic(bytes, ext, budgets) {
                    return Ok(img);
                }
                return Err(specialty_err);
            }
        }
    }

    decode_generic_and_wic(bytes, ext, budgets)
}

fn try_extension_specialty(
    bytes: &[u8],
    ext: Option<&str>,
    budgets: DecodeBudgets,
) -> Option<Result<DecodedImage, String>> {
    match ext {
        Some("jxl") => Some(decode_jxl(bytes, budgets)),
        Some("avif") => Some(decode_avif(bytes, budgets)),
        Some("svg" | "svgz") => Some(decode_svg(bytes, budgets.max_single_frame)),
        Some("pcx") => Some(decode_pcx(bytes, budgets.max_single_frame)),
        Some("tif" | "tiff") => Some(decode_tiff(bytes, budgets)),
        _ => None,
    }
}

fn decode_with_wic_fallback(
    bytes: &[u8],
    ext: Option<&str>,
    budgets: DecodeBudgets,
    primary: impl FnOnce() -> Result<DecodedImage, String>,
) -> Result<DecodedImage, String> {
    match primary() {
        Ok(img) => Ok(img),
        Err(primary_err) => {
            #[cfg(windows)]
            {
                wic::decode_with_wic(bytes, ext, budgets)
                    .map(|img| apply_exif_if_static(img, bytes))
                    .map_err(|_| primary_err)
            }
            #[cfg(not(windows))]
            {
                let _ = (ext, budgets);
                Err(primary_err)
            }
        }
    }
}

fn decode_generic_and_wic(
    bytes: &[u8],
    ext: Option<&str>,
    budgets: DecodeBudgets,
) -> Result<DecodedImage, String> {
    match decode_via_image_crate(bytes, ext, budgets.max_single_frame) {
        Ok(decoded) => Ok(decoded),
        Err(image_err) => {
            #[cfg(windows)]
            {
                wic::decode_with_wic(bytes, ext, budgets)
                    .map(|img| apply_exif_if_static(img, bytes))
                    .map_err(|wic_err| format!("{image_err} (WIC fallback: {wic_err})"))
            }
            #[cfg(not(windows))]
            {
                Err(image_err)
            }
        }
    }
}

fn is_jxl_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0x0A])
        || (bytes.len() >= 12 && &bytes[0..12] == b"\x00\x00\x00\x0cJXL \x0d\x0a\x87\x0a")
}

fn is_avif_magic(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    let box_size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if box_size < 12 {
        return false;
    }
    let major = &bytes[8..12];
    if major == b"avif" || major == b"avis" {
        return true;
    }
    let end = box_size.min(bytes.len()).min(64);
    if end <= 16 {
        return false;
    }
    bytes[16..end]
        .as_chunks::<4>()
        .0
        .iter()
        .any(|brand| brand == b"avif" || brand == b"avis")
}

fn avif_pixel_buffer_to_rgba8(pixels: &zenavif::PixelBuffer) -> Result<Vec<u8>, String> {
    use zenpixels::{ChannelLayout, ChannelType};

    let desc = pixels.descriptor();
    let raw = pixels.copy_to_contiguous_bytes();
    let px_count = (pixels.width() as usize)
        .checked_mul(pixels.height() as usize)
        .ok_or_else(|| "AVIF dimensions overflow pixel count".to_owned())?;

    match (desc.channel_type(), desc.layout()) {
        (ChannelType::U8, ChannelLayout::Rgba) => {
            if raw.len() != px_count * 4 {
                return Err("AVIF RGBA8 buffer length mismatch".to_owned());
            }
            Ok(raw)
        }
        (ChannelType::U8, ChannelLayout::Bgra) => {
            if raw.len() != px_count * 4 {
                return Err("AVIF BGRA8 buffer length mismatch".to_owned());
            }
            let mut out = raw;
            for px in out.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
            Ok(out)
        }
        (ChannelType::U8, ChannelLayout::Rgb) => {
            if raw.len() != px_count * 3 {
                return Err("AVIF RGB8 buffer length mismatch".to_owned());
            }
            let mut out = Vec::with_capacity(px_count * 4);
            for px in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            Ok(out)
        }
        (ChannelType::U8, ChannelLayout::GrayAlpha) => {
            if raw.len() != px_count * 2 {
                return Err("AVIF GrayAlpha8 buffer length mismatch".to_owned());
            }
            let mut out = Vec::with_capacity(px_count * 4);
            for px in raw.as_chunks::<2>().0 {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            Ok(out)
        }
        (ChannelType::U8, ChannelLayout::Gray) => {
            if raw.len() != px_count {
                return Err("AVIF Gray8 buffer length mismatch".to_owned());
            }
            let mut out = Vec::with_capacity(px_count * 4);
            for &y in &raw {
                out.extend_from_slice(&[y, y, y, 255]);
            }
            Ok(out)
        }
        (ChannelType::U16, ChannelLayout::Rgba) => {
            if raw.len() != px_count * 8 {
                return Err("AVIF RGBA16 buffer length mismatch".to_owned());
            }
            let mut out = Vec::with_capacity(px_count * 4);
            for chunk in raw.as_chunks::<2>().0 {
                let v = u16::from_ne_bytes([chunk[0], chunk[1]]);
                out.push((v >> 8) as u8);
            }
            Ok(out)
        }
        (ChannelType::U16, ChannelLayout::Rgb) => {
            if raw.len() != px_count * 6 {
                return Err("AVIF RGB16 buffer length mismatch".to_owned());
            }
            let mut out = Vec::with_capacity(px_count * 4);
            for px in raw.as_chunks::<6>().0 {
                let r = (u16::from_ne_bytes([px[0], px[1]]) >> 8) as u8;
                let g = (u16::from_ne_bytes([px[2], px[3]]) >> 8) as u8;
                let b = (u16::from_ne_bytes([px[4], px[5]]) >> 8) as u8;
                out.extend_from_slice(&[r, g, b, 255]);
            }
            Ok(out)
        }
        (ty, layout) => Err(format!(
            "Unsupported decoded AVIF pixel format: {layout:?} {ty:?}"
        )),
    }
}

fn decode_avif(bytes: &[u8], budgets: DecodeBudgets) -> Result<DecodedImage, String> {
    let max_pixels = (budgets.max_single_frame / 4).min(u32::MAX as usize) as u32;
    let config = zenavif::DecoderConfig::new()
        .prefer_8bit(true)
        .frame_size_limit(max_pixels.max(1));
    let mut decoder = zenavif::ManagedAvifDecoder::new(bytes, &config)
        .map_err(|err| format!("AVIF decode failed: {err}"))?;
    let (pixels, info) = decoder
        .decode_full(&zenavif::Unstoppable)
        .map_err(|err| format!("AVIF decode failed: {err}"))?;

    let w = pixels.width();
    let h = pixels.height();
    check_frame_byte_limit(w, h, budgets.max_single_frame)?;

    let mut rgba = avif_pixel_buffer_to_rgba8(&pixels)?;
    if info.premultiplied_alpha && info.has_alpha {
        for px in rgba.as_chunks_mut::<4>().0 {
            let a = u16::from(px[3]);
            if a == 0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
            } else if a < 255 {
                let half = a / 2;
                px[0] = ((u16::from(px[0]) * 255 + half) / a).min(255) as u8;
                px[1] = ((u16::from(px[1]) * 255 + half) / a).min(255) as u8;
                px[2] = ((u16::from(px[2]) * 255 + half) / a).min(255) as u8;
            }
        }
    }

    let mut frame = DecodedFrame {
        width: w,
        height: h,
        rgba,
        delay: Duration::ZERO,
    };
    if let Some(rot) = info.rotation {
        frame = match rot.angle {
            90 => crate::ops::rotate_90_ccw(&frame),
            180 => crate::ops::rotate_180(&frame),
            270 => crate::ops::rotate_90_cw(&frame),
            _ => frame,
        };
    }
    if let Some(mir) = info.mirror {
        frame = match mir.axis {
            0 => crate::ops::flip_vertical(&frame),
            1 => crate::ops::flip_horizontal(&frame),
            _ => frame,
        };
    }

    Ok(DecodedImage {
        frames: vec![frame],
        format_name: "AVIF",
        loop_count: LoopCount::Finite(1),
        is_multi_page: false,
        truncated_frames: false,
        stream: None,
        metadata: ImageMetadata::default(),
    })
}

fn is_tiff_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(b"II\x2A\x00")
        || bytes.starts_with(b"MM\x00\x2A")
        || bytes.starts_with(b"II\x2B\x00")
        || bytes.starts_with(b"MM\x00\x2B")
}

fn is_svg_content(bytes: &[u8]) -> bool {
    let prefix = std::str::from_utf8(&bytes[..bytes.len().min(256)])
        .unwrap_or("")
        .trim_start();
    prefix.starts_with("<svg") || (prefix.starts_with("<?xml") && prefix.contains("<svg"))
}

fn decode_jxl(bytes: &[u8], budgets: DecodeBudgets) -> Result<DecodedImage, String> {
    let mut image = jxl_oxide::JxlImage::builder()
        .read(Cursor::new(bytes))
        .map_err(|err| format!("JXL decode failed: {err}"))?;

    image.request_color_encoding(jxl_oxide::EnumColourEncoding::srgb(
        jxl_oxide::RenderingIntent::Relative,
    ));

    let header = image.image_header();
    let header_w = header.size.width;
    let header_h = header.size.height;
    let est_frame_bytes = check_frame_byte_limit(header_w, header_h, budgets.max_single_frame)?;

    let ec_alpha: Option<(usize, bool)> =
        header
            .metadata
            .ec_info
            .iter()
            .enumerate()
            .find_map(|(idx, ec)| match ec.ty {
                ExtraChannelType::Alpha { alpha_associated } => Some((idx, alpha_associated)),
                _ => None,
            });
    let ec_count = header.metadata.ec_info.len();
    // Allow 4 bytes per f32 channel against the single-frame RGBA8 limit.
    let max_working_bytes = budgets.max_single_frame.saturating_mul(4);
    let est_float_bytes = (header_w as usize)
        .checked_mul(header_h as usize)
        .and_then(|px| px.checked_mul(4usize.saturating_add(ec_count)))
        .and_then(|samples| samples.checked_mul(std::mem::size_of::<f32>()))
        .ok_or_else(|| "JXL image dimensions overflow float buffer size".to_owned())?;
    if est_float_bytes > max_working_bytes {
        return Err("JXL working buffer exceeds decoded memory limit".to_owned());
    }

    let (tps_num, tps_den, loop_count) = match &header.metadata.animation {
        Some(anim) => {
            let lc = if anim.num_loops == 0 {
                LoopCount::Infinite
            } else {
                LoopCount::Finite(anim.num_loops)
            };
            (anim.tps_numerator.max(1), anim.tps_denominator.max(1), lc)
        }
        None => (1000, 1, LoopCount::Infinite),
    };

    let keyframe_count = image.num_loaded_keyframes();
    if keyframe_count == 0 {
        return Err("JXL image contains zero keyframes".to_owned());
    }

    let should_stream_early = keyframe_count > 1
        && est_frame_bytes.saturating_mul(keyframe_count) > budgets.max_anim_eager;

    let decode_one_jxl_frame =
        |img_handle: &mut jxl_oxide::JxlImage, idx: usize| -> Result<DecodedFrame, String> {
            let render = img_handle
                .render_frame(idx)
                .map_err(|err| format!("JXL frame {idx} render failed: {err}"))?;
            let fb = render.image_all_channels();
            let width = fb.width() as u32;
            let height = fb.height() as u32;
            check_frame_byte_limit(width, height, budgets.max_single_frame)?;
            let channels = fb.channels();
            let color_channels = channels.saturating_sub(ec_count);
            let alpha_channel = ec_alpha.map(|(ec_idx, assoc)| (color_channels + ec_idx, assoc));
            let rgba = jxl_channels_to_rgba8(
                fb.buf(),
                width,
                height,
                channels,
                color_channels,
                alpha_channel,
            );
            let ticks = render.duration();
            let ms = if keyframe_count > 1 {
                let raw_ms = (f64::from(ticks) * f64::from(tps_den) / f64::from(tps_num) * 1000.0)
                    .round() as u64;
                raw_ms.max(16)
            } else {
                100
            };
            Ok(DecodedFrame {
                width,
                height,
                rgba,
                delay: Duration::from_millis(ms),
            })
        };

    if should_stream_early {
        let first = decode_one_jxl_frame(&mut image, 0)?;
        return Ok(DecodedImage {
            frames: vec![first],
            format_name: "JXL",
            loop_count,
            is_multi_page: false,
            truncated_frames: false,
            metadata: ImageMetadata::default(),
            stream: Some(StreamingAnimationSpec {
                bytes: Arc::from(bytes),
                format: StreamFormat::Jxl,
                total_frames: keyframe_count,
                is_multi_page: false,
                max_frame_bytes: budgets.max_single_frame,
            }),
        });
    }

    let mut frames = Vec::with_capacity(keyframe_count.clamp(1, 64));
    let mut decoded_bytes = 0usize;

    for idx in 0..keyframe_count {
        if idx > 0 && decoded_bytes.saturating_add(est_frame_bytes) > budgets.max_anim_eager {
            let first = frames.swap_remove(0);
            return Ok(DecodedImage {
                frames: vec![first],
                format_name: "JXL",
                loop_count,
                is_multi_page: false,
                truncated_frames: false,
                metadata: ImageMetadata::default(),
                stream: Some(StreamingAnimationSpec {
                    bytes: Arc::from(bytes),
                    format: StreamFormat::Jxl,
                    total_frames: keyframe_count,
                    is_multi_page: false,
                    max_frame_bytes: budgets.max_single_frame,
                }),
            });
        }

        let frame = decode_one_jxl_frame(&mut image, idx)?;
        if idx > 0 && decoded_bytes.saturating_add(frame.rgba.len()) > budgets.max_anim_eager {
            let first = frames.swap_remove(0);
            return Ok(DecodedImage {
                frames: vec![first],
                format_name: "JXL",
                loop_count,
                is_multi_page: false,
                truncated_frames: false,
                metadata: ImageMetadata::default(),
                stream: Some(StreamingAnimationSpec {
                    bytes: Arc::from(bytes),
                    format: StreamFormat::Jxl,
                    total_frames: keyframe_count,
                    is_multi_page: false,
                    max_frame_bytes: budgets.max_single_frame,
                }),
            });
        }
        decoded_bytes += frame.rgba.len();
        frames.push(frame);
    }

    Ok(DecodedImage {
        frames,
        format_name: "JXL",
        loop_count,
        is_multi_page: false,
        truncated_frames: false,
        metadata: ImageMetadata::default(),
        stream: None,
    })
}

pub(crate) fn jxl_channels_to_rgba8(
    buf: &[f32],
    width: u32,
    height: u32,
    total_channels: usize,
    color_channels: usize,
    alpha_channel: Option<(usize, bool)>,
) -> Vec<u8> {
    let pixel_count = (width as usize) * (height as usize);
    let mut rgba = vec![0u8; pixel_count * 4];
    let to_u8 = |v: f32| -> u8 { (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8 };

    if total_channels == 0 {
        return rgba;
    }

    for (i, dst) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let base = i * total_channels;
        let (mut r, mut g, mut b) = if color_channels >= 3 && total_channels >= 3 {
            (buf[base], buf[base + 1], buf[base + 2])
        } else {
            let gray = buf[base];
            (gray, gray, gray)
        };

        let a = match alpha_channel {
            Some((alpha_idx, associated)) if alpha_idx < total_channels => {
                let alpha = buf[base + alpha_idx].clamp(0.0, 1.0);
                if associated && alpha > 1e-6 {
                    r /= alpha;
                    g /= alpha;
                    b /= alpha;
                }
                alpha
            }
            _ => 1.0,
        };

        *dst = [to_u8(r), to_u8(g), to_u8(b), to_u8(a)];
    }

    rgba
}

pub(crate) fn check_frame_byte_limit(
    width: u32,
    height: u32,
    max_bytes: usize,
) -> Result<usize, String> {
    let bytes = checked_rgba_bytes(width, height)?;
    if bytes > max_bytes {
        return Err("image frame exceeds decoded memory limit".to_owned());
    }
    Ok(bytes)
}

fn checked_rgba_bytes(width: u32, height: u32) -> Result<usize, String> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "image dimensions overflow RGBA byte count".to_owned())
}

fn find_installed_family(
    db: &resvg::usvg::fontdb::Database,
    candidates: &[&str],
) -> Option<String> {
    for &candidate in candidates {
        if db.faces().any(|face| {
            face.families
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(candidate))
        }) {
            return Some(candidate.to_owned());
        }
    }
    None
}

fn svg_font_db() -> &'static (Arc<resvg::usvg::fontdb::Database>, String) {
    static DB: OnceLock<(Arc<resvg::usvg::fontdb::Database>, String)> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();

        let (sans_candidates, serif_candidates, mono_candidates): (&[&str], &[&str], &[&str]) =
            if cfg!(target_os = "windows") {
                (
                    &["Segoe UI", "Arial", "Calibri"],
                    &["Times New Roman", "Georgia"],
                    &["Consolas", "Courier New"],
                )
            } else {
                (
                    &[
                        "DejaVu Sans",
                        "Liberation Sans",
                        "Noto Sans",
                        "Ubuntu",
                        "Helvetica",
                        "Arial",
                    ],
                    &["DejaVu Serif", "Liberation Serif", "Noto Serif", "Times"],
                    &[
                        "DejaVu Sans Mono",
                        "Liberation Mono",
                        "Noto Sans Mono",
                        "Menlo",
                        "Courier",
                    ],
                )
            };

        let sans = find_installed_family(&db, sans_candidates);
        if let Some(family) = &sans {
            db.set_sans_serif_family(family);
        }
        if let Some(family) = find_installed_family(&db, serif_candidates) {
            db.set_serif_family(family);
        }
        if let Some(family) = find_installed_family(&db, mono_candidates) {
            db.set_monospace_family(family);
        }

        let default_family = sans
            .or_else(|| {
                db.faces()
                    .find_map(|face| face.families.first().map(|(name, _)| name.clone()))
            })
            .unwrap_or_else(|| "sans-serif".to_owned());

        (Arc::new(db), default_family)
    })
}

fn decode_svg(bytes: &[u8], max_bytes: usize) -> Result<DecodedImage, String> {
    let (fontdb, default_family) = svg_font_db();
    let mut opt = resvg::usvg::Options {
        fontdb: Arc::clone(fontdb),
        font_family: default_family.clone(),
        ..Default::default()
    };
    // Disallow relative filesystem image href resolution so untrusted/archive SVGs never probe CWD.
    opt.image_href_resolver.resolve_string = Box::new(|_, _| None);
    let tree = resvg::usvg::Tree::from_data(bytes, &opt)
        .map_err(|err| format!("SVG parse failed: {err}"))?;

    let size = tree.size();
    let src_w = size.width().max(1.0);
    let src_h = size.height().max(1.0);
    let max_side = 4096.0f32;
    let mut scale = (max_side / src_w).min(max_side / src_h).min(1.0);

    let mut width = (src_w * scale).round().max(1.0) as u32;
    let mut height = (src_h * scale).round().max(1.0) as u32;
    let needed = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if needed > max_bytes && needed > 0 {
        let shrink = (max_bytes as f32 / needed as f32).sqrt();
        scale *= shrink;
        width = (src_w * scale).round().max(1.0) as u32;
        height = (src_h * scale).round().max(1.0) as u32;
    }

    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| "failed to allocate SVG raster pixmap".to_owned())?;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let mut rgba = pixmap.take();
    // tiny_skia renders premultiplied RGBA; convert back to straight alpha for sRGB compositing.
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            let a16 = u16::from(a);
            px[0] = ((u16::from(px[0]) * 255 + a16 / 2) / a16).min(255) as u8;
            px[1] = ((u16::from(px[1]) * 255 + a16 / 2) / a16).min(255) as u8;
            px[2] = ((u16::from(px[2]) * 255 + a16 / 2) / a16).min(255) as u8;
        }
    }

    Ok(DecodedImage {
        frames: vec![DecodedFrame {
            width,
            height,
            rgba,
            delay: Duration::from_millis(100),
        }],
        format_name: "SVG",
        loop_count: LoopCount::Infinite,
        is_multi_page: false,
        truncated_frames: false,
        metadata: ImageMetadata::default(),
        stream: None,
    })
}

fn decode_gif(bytes: &[u8], budgets: DecodeBudgets) -> Result<DecodedImage, String> {
    let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes))
        .map_err(|err| format!("GIF decode failed: {err}"))?;
    let (width, height) = decoder.dimensions();
    let canvas_bytes = checked_rgba_bytes(width, height)?;
    let loop_count = parse_gif_loop_count(bytes);
    let est_frames = count_gif_frames(bytes);
    collect_animation_or_promote(
        decoder.into_frames(),
        bytes,
        StreamFormat::Gif,
        "GIF",
        loop_count,
        est_frames,
        canvas_bytes,
        budgets,
    )
}

fn decode_webp(bytes: &[u8], budgets: DecodeBudgets) -> Result<DecodedImage, String> {
    let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))
        .map_err(|err| format!("WebP decode failed: {err}"))?;
    let (width, height) = decoder.dimensions();
    let canvas_bytes = checked_rgba_bytes(width, height)?;

    if decoder.has_animation() {
        let loop_count = map_image_loop_count(decoder.loop_count());
        let est_frames = count_webp_frames(bytes);
        collect_animation_or_promote(
            decoder.into_frames(),
            bytes,
            StreamFormat::WebP,
            "WebP",
            loop_count,
            est_frames,
            canvas_bytes,
            budgets,
        )
    } else {
        if canvas_bytes > budgets.max_single_frame {
            return Err("WebP image exceeds decoded memory limit".to_owned());
        }
        let rgba_img = DynamicImage::from_decoder(decoder)
            .map_err(|err| format!("WebP decode failed: {err}"))?
            .into_rgba8();
        let (width, height) = rgba_img.dimensions();
        let raw = rgba_img.into_raw();
        if raw.len() > budgets.max_single_frame {
            return Err("WebP image exceeds decoded memory limit".to_owned());
        }
        Ok(apply_exif_if_static(
            DecodedImage {
                frames: vec![DecodedFrame {
                    width,
                    height,
                    rgba: raw,
                    delay: Duration::from_millis(100),
                }],
                format_name: "WebP",
                loop_count: LoopCount::Infinite,
                is_multi_page: false,
                truncated_frames: false,
                metadata: ImageMetadata::default(),
                stream: None,
            },
            bytes,
        ))
    }
}

fn decode_png_or_apng(bytes: &[u8], budgets: DecodeBudgets) -> Result<DecodedImage, String> {
    let decoder = image::codecs::png::PngDecoder::new(Cursor::new(bytes))
        .map_err(|err| format!("PNG decode failed: {err}"))?;
    let (width, height) = decoder.dimensions();
    let canvas_bytes = checked_rgba_bytes(width, height)?;

    let is_apng = decoder
        .is_apng()
        .map_err(|err| format!("APNG check failed: {err}"))?;

    if is_apng {
        let apng = decoder
            .apng()
            .map_err(|err| format!("APNG decode failed: {err}"))?;
        let loop_count = map_image_loop_count(apng.loop_count());
        let est_frames = count_apng_frames(bytes);
        collect_animation_or_promote(
            apng.into_frames(),
            bytes,
            StreamFormat::Apng,
            "APNG",
            loop_count,
            est_frames,
            canvas_bytes,
            budgets,
        )
    } else {
        if canvas_bytes > budgets.max_single_frame {
            return Err("PNG image exceeds decoded memory limit".to_owned());
        }
        let rgba_img = DynamicImage::from_decoder(decoder)
            .map_err(|err| format!("PNG decode failed: {err}"))?
            .into_rgba8();
        let (width, height) = rgba_img.dimensions();
        let raw = rgba_img.into_raw();
        if raw.len() > budgets.max_single_frame {
            return Err("PNG image exceeds decoded memory limit".to_owned());
        }
        Ok(apply_exif_if_static(
            DecodedImage {
                frames: vec![DecodedFrame {
                    width,
                    height,
                    rgba: raw,
                    delay: Duration::from_millis(100),
                }],
                format_name: "PNG",
                loop_count: LoopCount::Infinite,
                is_multi_page: false,
                truncated_frames: false,
                metadata: ImageMetadata::default(),
                stream: None,
            },
            bytes,
        ))
    }
}

fn decode_pcx(bytes: &[u8], max_bytes: usize) -> Result<DecodedImage, String> {
    let mut reader =
        pcx::Reader::new(Cursor::new(bytes)).map_err(|err| format!("PCX decode failed: {err}"))?;
    let width = u32::from(reader.width());
    let height = u32::from(reader.height());
    if width == 0 || height == 0 {
        return Err("PCX image has zero dimensions".to_owned());
    }

    let total_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "PCX dimensions overflow RGBA byte count".to_owned())?;
    if total_bytes > max_bytes {
        return Err("PCX image exceeds decoded memory limit".to_owned());
    }

    let mut rgba = vec![0u8; total_bytes];
    if reader.is_paletted() {
        let mut indices = vec![0u8; width as usize];
        let mut rows = Vec::with_capacity(height as usize);
        for _ in 0..height {
            reader
                .next_row_paletted(&mut indices)
                .map_err(|err| format!("PCX row read failed: {err}"))?;
            rows.push(indices.clone());
        }
        let mut palette = [0u8; 256 * 3];
        let pal_len = reader
            .read_palette(&mut palette)
            .map_err(|err| format!("PCX palette read failed: {err}"))?;

        for (y, row) in rows.iter().enumerate() {
            for (x, &idx) in row.iter().enumerate() {
                let p = usize::from(idx);
                let dst = (y * width as usize + x) * 4;
                if p < pal_len {
                    rgba[dst] = palette[p * 3];
                    rgba[dst + 1] = palette[p * 3 + 1];
                    rgba[dst + 2] = palette[p * 3 + 2];
                }
                rgba[dst + 3] = 255;
            }
        }
    } else {
        let mut rgb = vec![0u8; width as usize * 3];
        for y in 0..height as usize {
            reader
                .next_row_rgb(&mut rgb)
                .map_err(|err| format!("PCX RGB row read failed: {err}"))?;
            for x in 0..width as usize {
                let src = x * 3;
                let dst = (y * width as usize + x) * 4;
                rgba[dst] = rgb[src];
                rgba[dst + 1] = rgb[src + 1];
                rgba[dst + 2] = rgb[src + 2];
                rgba[dst + 3] = 255;
            }
        }
    }

    Ok(DecodedImage {
        frames: vec![DecodedFrame {
            width,
            height,
            rgba,
            delay: Duration::from_millis(100),
        }],
        format_name: "PCX",
        loop_count: LoopCount::Infinite,
        is_multi_page: false,
        truncated_frames: false,
        metadata: ImageMetadata::default(),
        stream: None,
    })
}

pub(crate) fn decode_current_tiff_page<R: Read + Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
    max_frame_bytes: usize,
) -> Result<DecodedFrame, String> {
    use tiff::ColorType as TiffColorType;
    use tiff::decoder::DecodingResult;

    let (width, height) = decoder
        .dimensions()
        .map_err(|err| format!("TIFF dimensions failed: {err}"))?;
    let page_bytes = checked_rgba_bytes(width, height)?;
    if page_bytes > max_frame_bytes {
        return Err("TIFF page exceeds decoded memory limit".to_owned());
    }

    let colortype = decoder
        .colortype()
        .map_err(|err| format!("TIFF colortype failed: {err}"))?;
    let result = decoder
        .read_image()
        .map_err(|err| format!("TIFF read failed: {err}"))?;
    let px_count = (width as usize) * (height as usize);
    let rgba = match (colortype, result) {
        (TiffColorType::RGBA(8), DecodingResult::U8(v)) if v.len() >= px_count * 4 => {
            v[..px_count * 4].to_vec()
        }
        (TiffColorType::RGB(8), DecodingResult::U8(v)) if v.len() >= px_count * 3 => {
            let mut out = Vec::with_capacity(px_count * 4);
            for rgb in v[..px_count * 3].as_chunks::<3>().0 {
                out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
            out
        }
        (TiffColorType::Gray(8), DecodingResult::U8(v)) if v.len() >= px_count => {
            let mut out = Vec::with_capacity(px_count * 4);
            for &g in &v[..px_count] {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        (TiffColorType::GrayA(8), DecodingResult::U8(v)) if v.len() >= px_count * 2 => {
            let mut out = Vec::with_capacity(px_count * 4);
            for ga in v[..px_count * 2].as_chunks::<2>().0 {
                out.extend_from_slice(&[ga[0], ga[0], ga[0], ga[1]]);
            }
            out
        }
        (TiffColorType::RGBA(16), DecodingResult::U16(v)) if v.len() >= px_count * 4 => {
            let mut out = Vec::with_capacity(px_count * 4);
            for px in v[..px_count * 4].as_chunks::<4>().0 {
                out.extend_from_slice(&[
                    (px[0] >> 8) as u8,
                    (px[1] >> 8) as u8,
                    (px[2] >> 8) as u8,
                    (px[3] >> 8) as u8,
                ]);
            }
            out
        }
        (TiffColorType::RGB(16), DecodingResult::U16(v)) if v.len() >= px_count * 3 => {
            let mut out = Vec::with_capacity(px_count * 4);
            for rgb in v[..px_count * 3].as_chunks::<3>().0 {
                out.extend_from_slice(&[
                    (rgb[0] >> 8) as u8,
                    (rgb[1] >> 8) as u8,
                    (rgb[2] >> 8) as u8,
                    255,
                ]);
            }
            out
        }
        (TiffColorType::Gray(16), DecodingResult::U16(v)) if v.len() >= px_count => {
            let mut out = Vec::with_capacity(px_count * 4);
            for &g in &v[..px_count] {
                let g8 = (g >> 8) as u8;
                out.extend_from_slice(&[g8, g8, g8, 255]);
            }
            out
        }
        (other, _) => return Err(format!("unsupported TIFF pixel format {other:?}")),
    };

    Ok(DecodedFrame {
        width,
        height,
        rgba,
        delay: Duration::from_millis(100),
    })
}

fn decode_tiff(bytes: &[u8], budgets: DecodeBudgets) -> Result<DecodedImage, String> {
    use tiff::decoder::Decoder;

    let total_pages = count_tiff_pages(bytes).unwrap_or(1);
    let mut decoder =
        Decoder::new(Cursor::new(bytes)).map_err(|err| format!("TIFF decode failed: {err}"))?;
    let first_page = decode_current_tiff_page(&mut decoder, budgets.max_single_frame)?;
    let first_bytes = first_page.rgba.len();

    if total_pages > 1 && first_bytes.saturating_mul(total_pages) > budgets.max_anim_eager {
        return Ok(DecodedImage {
            frames: vec![first_page],
            format_name: "TIFF",
            loop_count: LoopCount::Finite(1),
            is_multi_page: true,
            truncated_frames: false,
            metadata: ImageMetadata::default(),
            stream: Some(StreamingAnimationSpec {
                bytes: Arc::from(bytes),
                format: StreamFormat::Tiff,
                total_frames: total_pages,
                is_multi_page: true,
                max_frame_bytes: budgets.max_single_frame,
            }),
        });
    }

    let mut frames = vec![first_page];
    let mut total_bytes = first_bytes;

    while decoder.more_images() {
        if decoder.next_image().is_err() {
            break;
        }
        let (width, height) = decoder
            .dimensions()
            .map_err(|err| format!("TIFF dimensions failed: {err}"))?;
        let page_bytes = check_frame_byte_limit(width, height, budgets.max_single_frame)?;
        if total_bytes.saturating_add(page_bytes) > budgets.max_anim_eager {
            let first = frames.swap_remove(0);
            return Ok(DecodedImage {
                frames: vec![first],
                format_name: "TIFF",
                loop_count: LoopCount::Finite(1),
                is_multi_page: true,
                truncated_frames: false,
                metadata: ImageMetadata::default(),
                stream: Some(StreamingAnimationSpec {
                    bytes: Arc::from(bytes),
                    format: StreamFormat::Tiff,
                    total_frames: total_pages.max(frames.len() + 2),
                    is_multi_page: true,
                    max_frame_bytes: budgets.max_single_frame,
                }),
            });
        }

        let page = decode_current_tiff_page(&mut decoder, budgets.max_single_frame)?;
        total_bytes += page.rgba.len();
        frames.push(page);
    }

    let is_multi_page = frames.len() > 1;
    let img = DecodedImage {
        frames,
        format_name: "TIFF",
        loop_count: LoopCount::Finite(1),
        is_multi_page,
        truncated_frames: false,
        metadata: ImageMetadata::default(),
        stream: None,
    };
    Ok(apply_exif_if_static(img, bytes))
}

fn decode_via_image_crate(
    bytes: &[u8],
    ext: Option<&str>,
    max_bytes: usize,
) -> Result<DecodedImage, String> {
    let mut dim_reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| format!("format detection failed: {err}"))?;
    if dim_reader.format().is_none()
        && let Some(ext_str) = ext
        && let Some(fmt) = ImageFormat::from_extension(ext_str)
    {
        dim_reader.set_format(fmt);
    }
    if let Ok((w, h)) = dim_reader.into_dimensions() {
        let canvas_bytes = checked_rgba_bytes(w, h)?;
        if canvas_bytes > max_bytes {
            return Err("image exceeds decoded memory limit".to_owned());
        }
    }

    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| format!("format detection failed: {err}"))?;

    if reader.format().is_none()
        && let Some(ext_str) = ext
        && let Some(fmt) = ImageFormat::from_extension(ext_str)
    {
        reader.set_format(fmt);
    }

    let mut limits = Limits::default();
    limits.max_alloc = Some(max_bytes as u64);
    reader.limits(limits);

    let fmt = reader.format();
    let decoded = reader
        .decode()
        .map_err(|err| format!("image decode failed: {err}"))?
        .into_rgba8();
    let (width, height) = decoded.dimensions();
    let raw = decoded.into_raw();
    if raw.len() > max_bytes {
        return Err("image exceeds decoded memory limit".to_owned());
    }

    Ok(apply_exif_if_static(
        DecodedImage {
            frames: vec![DecodedFrame {
                width,
                height,
                rgba: raw,
                delay: Duration::from_millis(100),
            }],
            format_name: image_format_label(fmt, ext),
            loop_count: LoopCount::Infinite,
            is_multi_page: false,
            truncated_frames: false,
            metadata: ImageMetadata::default(),
            stream: None,
        },
        bytes,
    ))
}

fn image_format_label(fmt: Option<ImageFormat>, ext: Option<&str>) -> &'static str {
    match fmt {
        Some(ImageFormat::Jpeg) => "JPEG",
        Some(ImageFormat::Png) => "PNG",
        Some(ImageFormat::Gif) => "GIF",
        Some(ImageFormat::WebP) => "WebP",
        Some(ImageFormat::Bmp) => "BMP",
        Some(ImageFormat::Tiff) => "TIFF",
        Some(ImageFormat::Ico) => {
            if ext == Some("cur") {
                "CUR"
            } else {
                "ICO"
            }
        }
        Some(ImageFormat::Tga) => "TGA",
        Some(ImageFormat::Pnm) => "PNM",
        Some(ImageFormat::Qoi) => "QOI",
        Some(ImageFormat::OpenExr) => "EXR",
        Some(ImageFormat::Hdr) => "HDR",
        Some(ImageFormat::Dds) => "DDS",
        Some(ImageFormat::Farbfeld) => "FF",
        _ => "Image",
    }
}

fn parse_gif_loop_count(bytes: &[u8]) -> LoopCount {
    // GIF Netscape/Animexts application extensions store the repeat count *after* the first showing.
    for window in bytes.windows(19) {
        if window[0..3] == [0x21, 0xFF, 0x0B]
            && (&window[3..14] == b"NETSCAPE2.0" || &window[3..14] == b"ANIMEXTS1.0")
            && window[14..16] == [0x03, 0x01]
        {
            let repeats = u16::from_le_bytes([window[16], window[17]]);
            return if repeats == 0 {
                LoopCount::Infinite
            } else {
                LoopCount::Finite(u32::from(repeats).saturating_add(1))
            };
        }
    }
    LoopCount::Finite(1)
}

fn map_image_loop_count(lc: ImageLoopCount) -> LoopCount {
    match lc {
        ImageLoopCount::Infinite => LoopCount::Infinite,
        ImageLoopCount::Finite(n) => LoopCount::Finite(n.get()),
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_animation_or_promote<'a>(
    mut frames: image::Frames<'a>,
    bytes: &[u8],
    format: StreamFormat,
    format_name: &'static str,
    loop_count: LoopCount,
    estimated_frames: Option<usize>,
    canvas_bytes: usize,
    budgets: DecodeBudgets,
) -> Result<DecodedImage, String> {
    if canvas_bytes > budgets.max_single_frame {
        return Err("image frame exceeds decoded memory limit".to_owned());
    }

    let decode_next =
        |stream_frames: &mut image::Frames<'a>| -> Result<Option<DecodedFrame>, String> {
            let Some(frame_res) = stream_frames.next() else {
                return Ok(None);
            };
            let frame = frame_res.map_err(|err| format!("animation frame decode failed: {err}"))?;
            let (num, den) = frame.delay().numer_denom_ms();
            let ms = if den == 0 {
                100
            } else {
                u64::from(num) / u64::from(den)
            };
            let buf = frame.into_buffer();
            let (width, height) = buf.dimensions();
            let raw = buf.into_raw();
            if raw.len() > budgets.max_single_frame {
                return Err("image frame exceeds decoded memory limit".to_owned());
            }
            Ok(Some(DecodedFrame {
                width,
                height,
                rgba: raw,
                delay: Duration::from_millis(ms),
            }))
        };

    if let Some(total_frames) = estimated_frames
        && total_frames > 1
        && canvas_bytes.saturating_mul(total_frames) > budgets.max_anim_eager
    {
        let mut first =
            decode_next(&mut frames)?.ok_or_else(|| "image contains zero frames".to_owned())?;
        if first.delay < Duration::from_millis(10) {
            first.delay = Duration::from_millis(100);
        }
        return Ok(DecodedImage {
            frames: vec![first],
            format_name,
            loop_count,
            is_multi_page: false,
            truncated_frames: false,
            metadata: ImageMetadata::default(),
            stream: Some(StreamingAnimationSpec {
                bytes: Arc::from(bytes),
                format,
                total_frames,
                is_multi_page: false,
                max_frame_bytes: budgets.max_single_frame,
            }),
        });
    }

    let mut out: Vec<DecodedFrame> = Vec::new();
    let mut total_bytes = 0usize;
    let mut truncated = false;

    loop {
        let frame = match decode_next(&mut frames) {
            Ok(Some(frame)) => frame,
            Ok(None) => break,
            Err(err) => {
                if !out.is_empty() {
                    truncated = true;
                    break;
                }
                return Err(err);
            }
        };

        if !out.is_empty() && total_bytes.saturating_add(frame.rgba.len()) > budgets.max_anim_eager
        {
            let mut remaining = 1usize;
            while frames.next().is_some() {
                remaining += 1;
            }
            let total_frames = estimated_frames.unwrap_or(out.len() + remaining);
            let mut first = out.swap_remove(0);
            if total_frames > 1 && first.delay < Duration::from_millis(10) {
                first.delay = Duration::from_millis(100);
            }
            return Ok(DecodedImage {
                frames: vec![first],
                format_name,
                loop_count,
                is_multi_page: false,
                truncated_frames: false,
                metadata: ImageMetadata::default(),
                stream: Some(StreamingAnimationSpec {
                    bytes: Arc::from(bytes),
                    format,
                    total_frames,
                    is_multi_page: false,
                    max_frame_bytes: budgets.max_single_frame,
                }),
            });
        }

        total_bytes += frame.rgba.len();
        out.push(frame);
    }

    if out.is_empty() {
        return Err("image contains zero frames".to_owned());
    }

    // Apply default 100ms delay for multi-frame animations that report < 10ms delays.
    if out.len() > 1 {
        for frame in &mut out {
            if frame.delay < Duration::from_millis(10) {
                frame.delay = Duration::from_millis(100);
            }
        }
    }

    Ok(DecodedImage {
        frames: out,
        format_name,
        loop_count,
        is_multi_page: false,
        truncated_frames: truncated,
        metadata: ImageMetadata::default(),
        stream: None,
    })
}

fn apply_exif_if_static(mut img: DecodedImage, bytes: &[u8]) -> DecodedImage {
    if img.frames.len() != 1 {
        return img;
    }
    if let Some(orientation) = read_exif_orientation(bytes)
        && orientation != 1
    {
        let frame = &mut img.frames[0];
        let raw = std::mem::take(&mut frame.rgba);
        let (w, h, rotated) = apply_exif_orientation(frame.width, frame.height, raw, orientation);
        frame.width = w;
        frame.height = h;
        frame.rgba = rotated;
    }
    img
}

fn read_exif_orientation(bytes: &[u8]) -> Option<u32> {
    let exif = exif::Reader::new()
        .read_from_container(&mut Cursor::new(bytes))
        .ok()?;
    let field = exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?;
    field.value.get_uint(0)
}

/// Applies EXIF orientation (values 1..=8) to an RGBA8 pixel buffer.
pub fn apply_exif_orientation(
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    orientation: u32,
) -> (u32, u32, Vec<u8>) {
    if width == 0 || height == 0 || !(2..=8).contains(&orientation) {
        return (width, height, rgba);
    }

    let w = width as usize;
    let h = height as usize;
    let (out_w, out_h) = if orientation >= 5 { (h, w) } else { (w, h) };
    let mut out = vec![0u8; out_w * out_h * 4];

    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (h - 1 - y, x),
                7 => (h - 1 - y, w - 1 - x),
                8 => (y, w - 1 - x),
                _ => (x, y),
            };
            let src_idx = (y * w + x) * 4;
            let dst_idx = (dy * out_w + dx) * 4;
            out[dst_idx..dst_idx + 4].copy_from_slice(&rgba[src_idx..src_idx + 4]);
        }
    }

    (out_w as u32, out_h as u32, out)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        DecodeBudgets, LoopCount, apply_exif_orientation, decode_bytes, decode_bytes_with_limit,
        jxl_channels_to_rgba8, parse_gif_loop_count,
    };

    #[test]
    fn exif_orientation_rotates_90_cw_and_flips() {
        // 2x1 image: left=red, right=blue
        let src = vec![255, 0, 0, 255, 0, 0, 255, 255];
        let (w, h, rot) = apply_exif_orientation(2, 1, src.clone(), 6);
        assert_eq!((w, h), (1, 2));
        assert_eq!(rot, vec![255, 0, 0, 255, 0, 0, 255, 255]);

        let (fw, fh, flipped) = apply_exif_orientation(2, 1, src, 2);
        assert_eq!((fw, fh), (2, 1));
        assert_eq!(flipped, vec![0, 0, 255, 255, 255, 0, 0, 255]);
    }

    #[test]
    fn decode_svg_unpremultiplies_alpha() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="rgb(200,100,50)" fill-opacity="0.5"/></svg>"#;
        let img = decode_bytes(svg, Some("svg")).expect("SVG decode should succeed");
        assert_eq!(img.format_name, "SVG");
        assert_eq!(img.dimensions(), (8, 8));
        let px = &img.frames[0].rgba[0..4];
        assert!((i16::from(px[0]) - 200).abs() <= 3, "unexpected R: {px:?}");
        assert!((i16::from(px[1]) - 100).abs() <= 3, "unexpected G: {px:?}");
        assert!((i16::from(px[2]) - 50).abs() <= 3, "unexpected B: {px:?}");
        assert!((i16::from(px[3]) - 128).abs() <= 3, "unexpected A: {px:?}");
    }

    #[test]
    fn decode_svg_renders_text_visibly() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="40">
            <text x="8" y="30" font-family="Arial, sans-serif" font-size="24" fill="rgb(255,255,255)">Hi</text>
        </svg>"#;
        let img = decode_bytes(svg, Some("svg")).expect("SVG text decode should succeed");
        let has_visible_text = img.frames[0]
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[3] > 200 && px[0] > 200);
        assert!(
            has_visible_text,
            "expected SVG text to render visible glyphs"
        );
    }

    #[test]
    fn decode_png_roundtrip() {
        let mut png_bytes = Vec::new();
        let img_buf = image::RgbaImage::from_pixel(4, 3, image::Rgba([10, 20, 30, 255]));
        image::DynamicImage::ImageRgba8(img_buf)
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .expect("PNG encode should succeed");

        let decoded = decode_bytes(&png_bytes, Some("png")).expect("PNG decode should succeed");
        assert_eq!(decoded.format_name, "PNG");
        assert_eq!(decoded.dimensions(), (4, 3));
        assert!(!decoded.is_animated());
        assert_eq!(&decoded.frames[0].rgba[0..4], &[10, 20, 30, 255]);
    }

    #[test]
    fn animation_decode_promotes_to_streaming_when_budget_exceeded() {
        let mut gif_bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            for i in 0..4u8 {
                let frame_img =
                    image::RgbaImage::from_pixel(10, 10, image::Rgba([i * 50, 100, 150, 255]));
                let frame = image::Frame::from_parts(
                    frame_img,
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(100, 1),
                );
                encoder.encode_frame(frame).expect("encode gif frame");
            }
        }

        // Each 10x10 RGBA frame is 400 bytes; a 900-byte eager budget triggers streaming instead of truncating.
        let decoded = decode_bytes_with_limit(&gif_bytes, Some("gif"), 900)
            .expect("GIF decode should succeed via streaming");
        assert!(!decoded.truncated_frames);
        assert_eq!(decoded.frames.len(), 1);
        assert_eq!(decoded.frame_count(), 4);
        assert_eq!(decoded.frames[0].delay, Duration::from_millis(100));

        let spec = decoded.stream.expect("large animation should stream");
        assert_eq!(spec.total_frames, 4);

        let notify = std::sync::Arc::new(|| {});
        let player = super::stream::AnimationStreamPlayer::with_window_budget(
            spec,
            decoded.frames[0].clone(),
            1600, // 4 frames
            notify,
        );
        for target in 0..4usize {
            player.set_cursor(target, true);
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            let frame = loop {
                if let Some(f) = player.get_frame(target) {
                    break f;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for streamed frame {target}"
                );
                std::thread::sleep(Duration::from_millis(5));
            };
            assert_eq!(frame.rgba[0], (target as u8) * 50);
        }

        // Verify backward step to frame 0 hits cleanly.
        player.set_cursor(0, false);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let f0 = loop {
            if let Some(f) = player.get_frame(0) {
                break f;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(f0.rgba[0], 0);
    }

    #[test]
    fn streaming_animation_loops_and_seeks_backward_beyond_sliding_window() {
        let mut gif_bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            for i in 0..10u8 {
                let frame_img =
                    image::RgbaImage::from_pixel(10, 10, image::Rgba([i * 25, 90, 160, 255]));
                encoder
                    .encode_frame(image::Frame::from_parts(
                        frame_img,
                        0,
                        0,
                        image::Delay::from_numer_denom_ms(100, 1),
                    ))
                    .expect("encode gif frame");
            }
        }

        // 10 frames * 400 bytes = 4000 bytes; 900-byte budget triggers streaming with a 4-frame window.
        let decoded = decode_bytes_with_limit(&gif_bytes, Some("gif"), 900)
            .expect("GIF decode should stream");
        assert_eq!(decoded.frame_count(), 10);
        let spec = decoded.stream.expect("10-frame GIF should stream");

        let player = super::stream::AnimationStreamPlayer::with_window_budget(
            spec,
            decoded.frames[0].clone(),
            1600, // 4 frames max in RAM
            std::sync::Arc::new(|| {}),
        );

        let wait_for = |target: usize| -> std::sync::Arc<super::DecodedFrame> {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                if let Some(f) = player.get_frame(target) {
                    return f;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for frame {target}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        // Play through all 10 frames and wrap smoothly back to frame 0.
        for target in (0..10usize).chain(std::iter::once(0)) {
            player.set_cursor(target, true);
            let frame = wait_for(target);
            assert_eq!(frame.rgba[0], (target as u8) * 25);
        }

        // Advance to frame 9, pause, then seek backward past the 4-frame window to frame 2.
        player.set_cursor(9, true);
        assert_eq!(wait_for(9).rgba[0], 9 * 25);

        player.set_cursor(2, false);
        assert_eq!(wait_for(2).rgba[0], 2 * 25);
        // Trailing frames before 2 should remain resident in RAM for immediate step-back.
        assert_eq!(
            player
                .get_frame(1)
                .expect("preceding frame 1 should remain cached after backward seek")
                .rgba[0],
            25
        );
    }

    #[test]
    fn fast_header_counters_match_animation_frames_and_tiff_pages() {
        let mut gif_bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            for i in 0..5u8 {
                let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([i * 40, 20, 30, 255]));
                encoder
                    .encode_frame(image::Frame::from_parts(
                        img,
                        0,
                        0,
                        image::Delay::from_numer_denom_ms(100, 1),
                    ))
                    .expect("encode gif");
            }
        }
        assert_eq!(super::stream::count_gif_frames(&gif_bytes), Some(5));

        let mut tiff_bytes = Vec::new();
        {
            use tiff::encoder::TiffEncoder;
            use tiff::encoder::colortype::RGB8;
            let mut enc =
                TiffEncoder::new(std::io::Cursor::new(&mut tiff_bytes)).expect("create tiff");
            for _ in 0..3 {
                enc.write_image::<RGB8>(2, 2, &[1, 2, 3].repeat(4))
                    .expect("write tiff page");
            }
        }
        assert_eq!(super::stream::count_tiff_pages(&tiff_bytes), Some(3));
    }

    #[test]
    fn animation_decode_exact_budget_is_not_marked_truncated() {
        let mut gif_bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            for i in 0..2u8 {
                let frame_img =
                    image::RgbaImage::from_pixel(3, 3, image::Rgba([i * 80, 120, 200, 255]));
                let frame = image::Frame::from_parts(
                    frame_img,
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(100, 1),
                );
                encoder.encode_frame(frame).expect("encode gif frame");
            }
        }

        // Two 3x3 RGBA frames require exactly 2 * 36 = 72 bytes.
        let decoded = decode_bytes_with_limit(&gif_bytes, Some("gif"), 72)
            .expect("exact-budget GIF decode should succeed");
        assert_eq!(decoded.frames.len(), 2);
        assert!(
            !decoded.truncated_frames,
            "complete animation within exact byte budget must not report truncation"
        );
    }

    #[test]
    fn jxl_auxiliary_channel_is_not_treated_as_alpha() {
        // 3 color channels + 1 non-alpha depth channel (value 0.1).
        let buf = vec![0.8, 0.4, 0.2, 0.1];
        let rgba = jxl_channels_to_rgba8(&buf, 1, 1, 4, 3, None);
        assert_eq!(rgba[3], 255, "depth channel must not affect alpha");

        // Associated alpha (0.5) with premultiplied RGB (0.4, 0.2, 0.1) un-premultiplies cleanly.
        let buf_assoc = vec![0.4, 0.2, 0.1, 0.5];
        let rgba_assoc = jxl_channels_to_rgba8(&buf_assoc, 1, 1, 4, 3, Some((3, true)));
        assert!((i16::from(rgba_assoc[0]) - 204).abs() <= 2);
        assert!((i16::from(rgba_assoc[3]) - 128).abs() <= 2);
    }

    #[test]
    fn gif_loop_count_handles_oneshot_infinite_and_finite_repeats() {
        assert_eq!(parse_gif_loop_count(b"GIF89a..."), LoopCount::Finite(1));

        let mut inf_ext = vec![0x21, 0xFF, 0x0B];
        inf_ext.extend_from_slice(b"NETSCAPE2.0");
        inf_ext.extend_from_slice(&[0x03, 0x01, 0x00, 0x00, 0x00]);
        assert_eq!(parse_gif_loop_count(&inf_ext), LoopCount::Infinite);

        let mut fin_ext = vec![0x21, 0xFF, 0x0B];
        fin_ext.extend_from_slice(b"NETSCAPE2.0");
        fin_ext.extend_from_slice(&[0x03, 0x01, 0x02, 0x00, 0x00]);
        assert_eq!(parse_gif_loop_count(&fin_ext), LoopCount::Finite(3));
    }

    #[test]
    fn decode_multipage_tiff_preserves_all_pages_and_dimensions() {
        use tiff::encoder::TiffEncoder;
        use tiff::encoder::colortype::{RGB8, RGBA8};

        let mut tiff_bytes = Vec::new();
        {
            let mut enc =
                TiffEncoder::new(std::io::Cursor::new(&mut tiff_bytes)).expect("create tiff");
            let page1: Vec<u8> = [200u8, 40, 20].repeat(3 * 3);
            enc.write_image::<RGB8>(3, 3, &page1)
                .expect("write tiff page 1");
            let page2: Vec<u8> = [10u8, 180, 220, 255].repeat(5 * 2);
            enc.write_image::<RGBA8>(5, 2, &page2)
                .expect("write tiff page 2");
        }

        let decoded = decode_bytes(&tiff_bytes, Some("tiff")).expect("decode multi-page TIFF");
        assert!(decoded.is_multi_page);
        assert_eq!(decoded.frames.len(), 2);
        assert_eq!((decoded.frames[0].width, decoded.frames[0].height), (3, 3));
        assert_eq!((decoded.frames[1].width, decoded.frames[1].height), (5, 2));
        assert_eq!(&decoded.frames[0].rgba[0..4], &[200, 40, 20, 255]);
        assert_eq!(&decoded.frames[1].rgba[0..4], &[10, 180, 220, 255]);
    }

    #[test]
    fn empty_file_and_misnamed_extensions_decode_or_error_cleanly() {
        let empty_err = decode_bytes(b"", Some("png")).expect_err("empty file must error");
        assert!(empty_err.contains("empty"), "got {empty_err}");

        let mut png_bytes = Vec::new();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([40, 120, 200, 255]))
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .expect("encode png");

        for wrong_ext in ["jxl", "svg", "pcx", "tif"] {
            let decoded = decode_bytes(&png_bytes, Some(wrong_ext))
                .expect("PNG magic bytes should override mismatched extension");
            assert_eq!(decoded.format_name, "PNG");
            assert_eq!(decoded.dimensions(), (2, 2));
        }

        let mut jpeg_bytes = Vec::new();
        image::RgbImage::from_pixel(2, 2, image::Rgb([180, 60, 30]))
            .write_to(
                &mut std::io::Cursor::new(&mut jpeg_bytes),
                image::ImageFormat::Jpeg,
            )
            .expect("encode jpeg");

        for wrong_ext in ["jxl", "pcx"] {
            let decoded = decode_bytes(&jpeg_bytes, Some(wrong_ext))
                .expect("JPEG magic bytes should override mismatched specialty extension");
            assert_eq!(decoded.format_name, "JPEG");
            assert_eq!(decoded.dimensions(), (2, 2));
        }
    }

    #[test]
    fn avif_magic_and_pure_rust_decode_distinguish_avif_from_heic_and_apply_transforms() {
        let mut heic_ftyp = vec![0, 0, 0, 24];
        heic_ftyp.extend_from_slice(b"ftypheic");
        heic_ftyp.extend_from_slice(&[0, 0, 0, 0]);
        heic_ftyp.extend_from_slice(b"mif1heic");
        assert!(!super::is_avif_magic(&heic_ftyp));

        let mut avif_ftyp = vec![0, 0, 0, 24];
        avif_ftyp.extend_from_slice(b"ftypmif1");
        avif_ftyp.extend_from_slice(&[0, 0, 0, 0]);
        avif_ftyp.extend_from_slice(b"avifmif1");
        assert!(super::is_avif_magic(&avif_ftyp));

        let w = 8u32;
        let h = 6u32;
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let a = if x < 4 { 140 } else { 255 };
                rgba.extend_from_slice(&[((x * 30) % 255) as u8, ((y * 40) % 255) as u8, 180, a]);
            }
        }
        let buf =
            zenavif::PixelBuffer::from_vec(rgba, w, h, zenpixels::PixelDescriptor::RGBA8_SRGB)
                .expect("build RGBA8 PixelBuffer");
        let cfg = zenavif::EncoderConfig::new()
            .quality(90.0)
            .speed(8)
            .rotation(1);
        let encoded = zenavif::encode_with(
            &buf,
            &cfg,
            almost_enough::StopToken::new(zenavif::Unstoppable),
        )
        .expect("encode rotated AVIF");

        assert!(super::is_avif_magic(&encoded.avif_file));
        let decoded = super::decode_avif(
            &encoded.avif_file,
            DecodeBudgets {
                max_single_frame: 1024 * 1024,
                max_anim_eager: 1024 * 1024,
            },
        )
        .expect("pure-Rust decode_avif");
        assert_eq!(decoded.format_name, "AVIF");
        // 90-degree CCW container rotation swaps 8x6 to 6x8.
        assert_eq!(decoded.dimensions(), (h, w));
        assert!(
            decoded.frames[0].rgba[3] < 255
                || decoded.frames[0].rgba[4 * (h as usize - 1) * (h as usize) + 3] < 255
        );
    }
}
