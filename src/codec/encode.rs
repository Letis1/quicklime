use std::ffi::{c_int, c_void};
use std::fs::OpenOptions;
use std::io::{Cursor, Write};
use std::mem::MaybeUninit;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use image::codecs::avif::AvifEncoder;
use image::codecs::jpeg::JpegEncoder;
use image::{ColorType, ImageEncoder, ImageFormat, RgbImage, RgbaImage};
use zune_core::bit_depth::BitDepth;
use zune_core::colorspace::ColorSpace;
use zune_core::options::EncoderOptions;
use zune_jpegxl::JxlSimpleEncoder;

use crate::platform;

/// Default JPEG quality (1..=100) used when encoding JPEG outputs.
pub const DEFAULT_JPEG_QUALITY: u8 = 92;
/// Default WebP lossy quality (1..=100).
pub const DEFAULT_WEBP_QUALITY: u8 = 85;
/// Default WebP lossless compression effort (0..=9).
pub const DEFAULT_WEBP_EFFORT: u8 = 6;
/// Default AVIF quality (1..=100).
pub const DEFAULT_AVIF_QUALITY: u8 = 80;
/// Default AVIF encoding speed (1 = smallest/slowest, 10 = fastest).
pub const DEFAULT_AVIF_SPEED: u8 = 6;
/// Default JPEG XL lossless compression effort (1..=9).
pub const DEFAULT_JXL_EFFORT: u8 = 4;
/// Default GIF NeuQuant quantization speed (1 = best quality, 30 = fastest).
pub const DEFAULT_GIF_SPEED: u8 = 10;

/// Compression level preset for PNG encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PngCompressionLevel {
    Fast,
    #[default]
    Balanced,
    High,
}

impl PngCompressionLevel {
    pub const ALL: [Self; 3] = [Self::Fast, Self::Balanced, Self::High];

    /// Short display label for UI controls.
    pub fn label(self) -> &'static str {
        match self {
            Self::Fast => "Fast",
            Self::Balanced => "Balanced",
            Self::High => "High",
        }
    }

    pub(crate) fn to_png_compression(self) -> png::Compression {
        match self {
            Self::Fast => png::Compression::Fast,
            Self::Balanced => png::Compression::Balanced,
            Self::High => png::Compression::High,
        }
    }
}

/// Lossless compression algorithm for TIFF encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TiffCompression {
    #[default]
    Deflate,
    Lzw,
    PackBits,
    Uncompressed,
}

impl TiffCompression {
    pub const ALL: [Self; 4] = [Self::Deflate, Self::Lzw, Self::PackBits, Self::Uncompressed];

    /// Short display label for UI controls.
    pub fn label(self) -> &'static str {
        match self {
            Self::Deflate => "Deflate",
            Self::Lzw => "LZW",
            Self::PackBits => "PackBits",
            Self::Uncompressed => "None",
        }
    }

    fn to_tiff_compression(self) -> tiff::encoder::Compression {
        match self {
            Self::Deflate => {
                tiff::encoder::Compression::Deflate(tiff::encoder::DeflateLevel::Balanced)
            }
            Self::Lzw => tiff::encoder::Compression::Lzw,
            Self::PackBits => tiff::encoder::Compression::Packbits,
            Self::Uncompressed => tiff::encoder::Compression::Uncompressed,
        }
    }
}

/// Per-format encoding parameters used by Save / Save As and live byte-size estimation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SaveOptions {
    pub jpeg_quality: u8,
    pub jpeg_lossless: bool,
    pub png_compression: PngCompressionLevel,
    pub webp_lossless: bool,
    pub webp_quality: u8,
    pub webp_effort: u8,
    pub avif_quality: u8,
    pub avif_speed: u8,
    pub jxl_effort: u8,
    pub gif_speed: u8,
    pub tiff_compression: TiffCompression,
}

impl Default for SaveOptions {
    fn default() -> Self {
        Self {
            jpeg_quality: DEFAULT_JPEG_QUALITY,
            jpeg_lossless: true,
            png_compression: PngCompressionLevel::Balanced,
            webp_lossless: true,
            webp_quality: DEFAULT_WEBP_QUALITY,
            webp_effort: DEFAULT_WEBP_EFFORT,
            avif_quality: DEFAULT_AVIF_QUALITY,
            avif_speed: DEFAULT_AVIF_SPEED,
            jxl_effort: DEFAULT_JXL_EFFORT,
            gif_speed: DEFAULT_GIF_SPEED,
            tiff_compression: TiffCompression::Deflate,
        }
    }
}

/// Writable raster image container formats supported by Save / Save As.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SaveFormat {
    Png,
    Jpeg,
    WebP,
    Avif,
    Jxl,
    Gif,
    Bmp,
    Tiff,
    Tga,
    Qoi,
}

impl SaveFormat {
    pub const ALL: [Self; 10] = [
        Self::Png,
        Self::Jpeg,
        Self::WebP,
        Self::Avif,
        Self::Jxl,
        Self::Gif,
        Self::Tiff,
        Self::Bmp,
        Self::Tga,
        Self::Qoi,
    ];

    /// Infers a writable output format from `path`'s extension, if supported.
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        Self::from_extension(ext)
    }

    /// Maps a file extension (with or without leading dot) to a writable format.
    pub fn from_extension(ext: &str) -> Option<Self> {
        let cleaned = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        match cleaned.as_str() {
            "png" | "apng" => Some(Self::Png),
            "jpg" | "jpeg" | "jpe" | "jfif" => Some(Self::Jpeg),
            "webp" => Some(Self::WebP),
            "avif" => Some(Self::Avif),
            "jxl" => Some(Self::Jxl),
            "gif" => Some(Self::Gif),
            "bmp" | "dib" => Some(Self::Bmp),
            "tif" | "tiff" => Some(Self::Tiff),
            "tga" => Some(Self::Tga),
            "qoi" => Some(Self::Qoi),
            _ => None,
        }
    }

    /// Canonical lowercase extension without leading dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::WebP => "webp",
            Self::Avif => "avif",
            Self::Jxl => "jxl",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
            Self::Tga => "tga",
            Self::Qoi => "qoi",
        }
    }

    /// Display name shown in dialogs and toasts.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::WebP => "WebP",
            Self::Avif => "AVIF",
            Self::Jxl => "JPEG XL",
            Self::Gif => "GIF",
            Self::Bmp => "BMP",
            Self::Tiff => "TIFF",
            Self::Tga => "TGA",
            Self::Qoi => "QOI",
        }
    }

    /// Compact pill label shown in format selectors.
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Jxl => "JXL",
            _ => self.display_name(),
        }
    }

    /// Native file dialog filter label and extensions for this format.
    pub fn dialog_filter(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Png => ("PNG Image (*.png)", &["png"]),
            Self::Jpeg => ("JPEG Image (*.jpg;*.jpeg)", &["jpg", "jpeg"]),
            Self::WebP => ("WebP Image (*.webp)", &["webp"]),
            Self::Avif => ("AVIF Image (*.avif)", &["avif"]),
            Self::Jxl => ("JPEG XL Image (*.jxl)", &["jxl"]),
            Self::Gif => ("GIF Image (*.gif)", &["gif"]),
            Self::Tiff => ("TIFF Image (*.tif;*.tiff)", &["tif", "tiff"]),
            Self::Bmp => ("BMP Image (*.bmp)", &["bmp"]),
            Self::Tga => ("TGA Image (*.tga)", &["tga"]),
            Self::Qoi => ("QOI Image (*.qoi)", &["qoi"]),
        }
    }
}

/// Inspects a WebP container's RIFF chunks to determine whether its bitstream is lossless (`VP8L`).
pub fn detect_webp_is_lossless(raw_bytes: &[u8]) -> Option<bool> {
    if raw_bytes.len() < 12 || &raw_bytes[0..4] != b"RIFF" || &raw_bytes[8..12] != b"WEBP" {
        return None;
    }
    let mut saw_vp8l = false;
    let mut pos = 12usize;
    while pos + 8 <= raw_bytes.len() {
        let fourcc = &raw_bytes[pos..pos + 4];
        let size =
            u32::from_le_bytes(raw_bytes[pos + 4..pos + 8].try_into().unwrap_or([0; 4])) as usize;
        pos += 8;
        let padded = size.checked_add(size & 1)?;
        let end = pos.checked_add(padded)?;
        if end > raw_bytes.len() {
            break;
        }
        if fourcc == b"VP8 " {
            return Some(false);
        }
        if fourcc == b"VP8L" {
            saw_vp8l = true;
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
                let sub_pad = sub_size.checked_add(sub_size & 1)?;
                if sub_cc == b"VP8 " {
                    return Some(false);
                }
                if sub_cc == b"VP8L" {
                    saw_vp8l = true;
                }
                sub_pos = sub_pos.checked_add(sub_pad)?;
            }
        }
        pos = end;
    }
    saw_vp8l.then_some(true)
}

/// Encodes tightly packed `RGBA8` pixels into the requested container format using default options.
pub fn encode_rgba_to_format(
    width: u32,
    height: u32,
    rgba: &[u8],
    format: SaveFormat,
    jpeg_quality: u8,
) -> Result<Vec<u8>, String> {
    let options = SaveOptions {
        jpeg_quality,
        ..SaveOptions::default()
    };
    encode_rgba_with_options(width, height, rgba, format, &options, None)
}

fn check_cancelled(cancel: Option<&AtomicBool>) -> Result<(), String> {
    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        Err("cancelled".to_owned())
    } else {
        Ok(())
    }
}

fn rgba_to_rgb(rgba: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((rgba.len() / 4) * 3);
    for px in rgba.as_chunks::<4>().0 {
        rgb.extend_from_slice(&px[..3]);
    }
    rgb
}

fn map_jxl_effort(level: u8) -> u8 {
    match level.clamp(1, 9) {
        1 => 1,
        2 => 2,
        3 => 4,
        4 => 8,
        5 => 16,
        6 => 32,
        7 => 48,
        8 => 80,
        _ => 127,
    }
}

struct StaticWebpPictureGuard(libwebp_sys::WebPPicture);

impl StaticWebpPictureGuard {
    fn from_rgba(
        width: u32,
        height: u32,
        rgba: &[u8],
        all_opaque: bool,
        lossless: bool,
    ) -> Result<Self, String> {
        if width > 16_383 || height > 16_383 {
            return Err("WebP dimensions exceed 16383 px limit".to_owned());
        }
        let w = c_int::try_from(width).map_err(|_| "WebP width overflow".to_owned())?;
        let h = c_int::try_from(height).map_err(|_| "WebP height overflow".to_owned())?;
        let stride = width
            .checked_mul(4)
            .and_then(|s| c_int::try_from(s).ok())
            .ok_or_else(|| "WebP stride overflow".to_owned())?;

        let mut pic = MaybeUninit::<libwebp_sys::WebPPicture>::uninit();
        // SAFETY: `pic` is a valid out-pointer for `WebPPictureInit`.
        if unsafe { libwebp_sys::WebPPictureInit(pic.as_mut_ptr()) } == 0 {
            return Err("WebPPictureInit failed".to_owned());
        }
        // SAFETY: `WebPPictureInit` succeeded and initialized all fields of `pic`.
        let mut guard = Self(unsafe { pic.assume_init() });
        guard.0.use_argb = c_int::from(lossless);
        guard.0.width = w;
        guard.0.height = h;
        // SAFETY: `guard.0` is initialized and `rgba` contains `height * stride` readable bytes.
        let imported = unsafe {
            if all_opaque && !lossless {
                libwebp_sys::WebPPictureImportRGBX(&mut guard.0, rgba.as_ptr(), stride)
            } else {
                libwebp_sys::WebPPictureImportRGBA(&mut guard.0, rgba.as_ptr(), stride)
            }
        };
        if imported == 0 {
            return Err("WebPPictureImportRGBA failed".to_owned());
        }
        Ok(guard)
    }
}

impl Drop for StaticWebpPictureGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was initialized by `WebPPictureInit`.
        unsafe { libwebp_sys::WebPPictureFree(&mut self.0) };
    }
}

struct WebpMemoryWriterGuard(libwebp_sys::WebPMemoryWriter);

impl WebpMemoryWriterGuard {
    fn new() -> Self {
        let mut writer = MaybeUninit::<libwebp_sys::WebPMemoryWriter>::uninit();
        // SAFETY: `writer` is a valid out-pointer for `WebPMemoryWriterInit`.
        unsafe { libwebp_sys::WebPMemoryWriterInit(writer.as_mut_ptr()) };
        // SAFETY: `WebPMemoryWriterInit` initialized all fields of `writer`.
        Self(unsafe { writer.assume_init() })
    }
}

impl Drop for WebpMemoryWriterGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was initialized by `WebPMemoryWriterInit`.
        unsafe { libwebp_sys::WebPMemoryWriterClear(&mut self.0) };
    }
}

extern "C" fn webp_memory_write_trampoline(
    data: *const u8,
    data_size: usize,
    picture: *const libwebp_sys::WebPPicture,
) -> c_int {
    // SAFETY: libwebp invokes this callback with valid `data` and `picture` pointers whose
    // `custom_ptr` points to our live `WebPMemoryWriter`.
    unsafe { libwebp_sys::WebPMemoryWrite(data, data_size, picture) }
}

extern "C" fn webp_cancel_progress_hook(
    _percent: c_int,
    picture: *const libwebp_sys::WebPPicture,
) -> c_int {
    if picture.is_null() {
        return 1;
    }
    // SAFETY: `picture` is a valid pointer passed by libwebp; `user_data` points to an `AtomicBool`
    // that outlives the `WebPEncode` call when non-null.
    let user_data = unsafe { (*picture).user_data };
    if user_data.is_null() {
        return 1;
    }
    let cancel = unsafe { &*(user_data as *const AtomicBool) };
    if cancel.load(Ordering::Relaxed) { 0 } else { 1 }
}

fn encode_static_webp(
    width: u32,
    height: u32,
    rgba: &[u8],
    all_opaque: bool,
    options: &SaveOptions,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, String> {
    let mut cfg = MaybeUninit::<libwebp_sys::WebPConfig>::uninit();
    // SAFETY: `cfg` is a valid out-pointer for `WebPConfigInit`.
    if unsafe { libwebp_sys::WebPConfigInit(cfg.as_mut_ptr()) } == 0 {
        return Err("WebPConfigInit failed".to_owned());
    }
    // SAFETY: `WebPConfigInit` initialized all fields.
    let mut cfg = unsafe { cfg.assume_init() };
    if options.webp_lossless {
        let level = c_int::from(options.webp_effort.min(9));
        // SAFETY: `cfg` is initialized and `level` is in 0..=9.
        if unsafe { libwebp_sys::WebPConfigLosslessPreset(&mut cfg, level) } == 0 {
            return Err("WebPConfigLosslessPreset failed".to_owned());
        }
        cfg.exact = 1;
    } else {
        cfg.lossless = 0;
        cfg.quality = f32::from(options.webp_quality.clamp(1, 100));
        cfg.method = 4;
    }
    // SAFETY: `cfg` is initialized.
    if unsafe { libwebp_sys::WebPValidateConfig(&cfg) } == 0 {
        return Err("WebPValidateConfig rejected encoder config".to_owned());
    }

    let mut pic =
        StaticWebpPictureGuard::from_rgba(width, height, rgba, all_opaque, options.webp_lossless)?;
    let mut writer = WebpMemoryWriterGuard::new();
    pic.0.writer = Some(webp_memory_write_trampoline);
    pic.0.custom_ptr = (&mut writer.0 as *mut libwebp_sys::WebPMemoryWriter).cast::<c_void>();
    if let Some(cancel_flag) = cancel {
        pic.0.progress_hook = Some(webp_cancel_progress_hook);
        pic.0.user_data = (cancel_flag as *const AtomicBool).cast::<c_void>() as *mut c_void;
    }

    // SAFETY: `cfg`, `pic.0`, `writer.0`, and optional `cancel_flag` remain valid for the duration of `WebPEncode`.
    let ok = unsafe { libwebp_sys::WebPEncode(&cfg, &mut pic.0) };
    if ok == 0 {
        if pic.0.error_code == libwebp_sys::VP8_ENC_ERROR_USER_ABORT
            || cancel.is_some_and(|c| c.load(Ordering::Relaxed))
        {
            return Err("cancelled".to_owned());
        }
        return Err(format!(
            "failed to encode WebP (error code {})",
            pic.0.error_code
        ));
    }
    if writer.0.mem.is_null() || writer.0.size == 0 {
        return Err("WebP encoder produced empty output".to_owned());
    }
    // SAFETY: `WebPEncode` succeeded and populated `writer.0.mem` with `writer.0.size` readable bytes.
    let slice = unsafe { std::slice::from_raw_parts(writer.0.mem, writer.0.size) };
    Ok(slice.to_vec())
}

/// Encodes tightly packed `RGBA8` pixels into `format` using `options`, checking `cancel` when supported.
pub fn encode_rgba_with_options(
    width: u32,
    height: u32,
    rgba: &[u8],
    format: SaveFormat,
    options: &SaveOptions,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, String> {
    check_cancelled(cancel)?;
    if width == 0 || height == 0 {
        return Err("cannot encode an empty image".to_owned());
    }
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

    let all_opaque = rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 255);
    let mut out = Vec::new();
    match format {
        SaveFormat::Png => {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(options.png_compression.to_png_compression());
            if all_opaque {
                encoder.set_color(png::ColorType::Rgb);
                let rgb = rgba_to_rgb(rgba);
                let mut writer = encoder
                    .write_header()
                    .map_err(|err| format!("failed to write PNG header: {err}"))?;
                writer
                    .write_image_data(&rgb)
                    .map_err(|err| format!("failed to encode PNG data: {err}"))?;
            } else {
                encoder.set_color(png::ColorType::Rgba);
                let mut writer = encoder
                    .write_header()
                    .map_err(|err| format!("failed to write PNG header: {err}"))?;
                writer
                    .write_image_data(rgba)
                    .map_err(|err| format!("failed to encode PNG data: {err}"))?;
            }
        }
        SaveFormat::Jpeg => {
            // Composite transparent pixels over white before JPEG encoding since JPEG lacks alpha.
            let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
            if all_opaque {
                for px in rgba.as_chunks::<4>().0 {
                    rgb.extend_from_slice(&px[..3]);
                }
            } else {
                for px in rgba.as_chunks::<4>().0 {
                    let a = u16::from(px[3]);
                    let inv_a = 255 - a;
                    let r = ((u16::from(px[0]) * a + 255 * inv_a + 127) / 255) as u8;
                    let g = ((u16::from(px[1]) * a + 255 * inv_a + 127) / 255) as u8;
                    let b = ((u16::from(px[2]) * a + 255 * inv_a + 127) / 255) as u8;
                    rgb.extend_from_slice(&[r, g, b]);
                }
            }
            let quality = options.jpeg_quality.clamp(1, 100);
            let encoder = JpegEncoder::new_with_quality(&mut out, quality);
            encoder
                .write_image(&rgb, width, height, ColorType::Rgb8.into())
                .map_err(|err| format!("failed to encode JPEG: {err}"))?;
        }
        SaveFormat::WebP => {
            out = encode_static_webp(width, height, rgba, all_opaque, options, cancel)?;
        }
        SaveFormat::Avif => {
            let quality = options.avif_quality.clamp(1, 100);
            let speed = options.avif_speed.clamp(1, 10);
            let encoder = AvifEncoder::new_with_speed_quality(&mut out, speed, quality);
            if all_opaque {
                let rgb = rgba_to_rgb(rgba);
                encoder
                    .write_image(&rgb, width, height, ColorType::Rgb8.into())
                    .map_err(|err| format!("failed to encode AVIF: {err}"))?;
            } else {
                encoder
                    .write_image(rgba, width, height, ColorType::Rgba8.into())
                    .map_err(|err| format!("failed to encode AVIF: {err}"))?;
            }
        }
        SaveFormat::Jxl => {
            let effort = map_jxl_effort(options.jxl_effort);
            if all_opaque {
                let rgb = rgba_to_rgb(rgba);
                let enc_opts = EncoderOptions::new(
                    width as usize,
                    height as usize,
                    ColorSpace::RGB,
                    BitDepth::Eight,
                )
                .set_effort(effort);
                JxlSimpleEncoder::new(&rgb, enc_opts)
                    .encode(&mut out)
                    .map_err(|err| format!("failed to encode JPEG XL: {err:?}"))?;
            } else {
                let enc_opts = EncoderOptions::new(
                    width as usize,
                    height as usize,
                    ColorSpace::RGBA,
                    BitDepth::Eight,
                )
                .set_effort(effort);
                JxlSimpleEncoder::new(rgba, enc_opts)
                    .encode(&mut out)
                    .map_err(|err| format!("failed to encode JPEG XL: {err:?}"))?;
            }
        }
        SaveFormat::Gif => {
            let w16 = u16::try_from(width)
                .map_err(|_| format!("GIF width {width} exceeds 65535 limit"))?;
            let h16 = u16::try_from(height)
                .map_err(|_| format!("GIF height {height} exceeds 65535 limit"))?;
            let mut pixels = rgba.to_vec();
            let speed = i32::from(options.gif_speed.clamp(1, 30));
            let frame = gif::Frame::from_rgba_speed(w16, h16, &mut pixels, speed);
            let mut encoder = gif::Encoder::new(&mut out, w16, h16, &[])
                .map_err(|err| format!("failed to initialize GIF encoder: {err}"))?;
            encoder
                .write_frame(&frame)
                .map_err(|err| format!("failed to encode GIF frame: {err}"))?;
        }
        SaveFormat::Tiff => {
            let mut cursor = Cursor::new(&mut out);
            let mut encoder = tiff::encoder::TiffEncoder::new(&mut cursor)
                .map_err(|err| format!("failed to initialize TIFF encoder: {err}"))?
                .with_compression(options.tiff_compression.to_tiff_compression());
            if all_opaque {
                let rgb = rgba_to_rgb(rgba);
                encoder
                    .write_image::<tiff::encoder::colortype::RGB8>(width, height, &rgb)
                    .map_err(|err| format!("failed to encode TIFF: {err}"))?;
            } else {
                encoder
                    .write_image::<tiff::encoder::colortype::RGBA8>(width, height, rgba)
                    .map_err(|err| format!("failed to encode TIFF: {err}"))?;
            }
        }
        SaveFormat::Bmp | SaveFormat::Tga | SaveFormat::Qoi => {
            let img_fmt = match format {
                SaveFormat::Bmp => ImageFormat::Bmp,
                SaveFormat::Tga => ImageFormat::Tga,
                SaveFormat::Qoi => ImageFormat::Qoi,
                SaveFormat::Png
                | SaveFormat::Jpeg
                | SaveFormat::WebP
                | SaveFormat::Avif
                | SaveFormat::Jxl
                | SaveFormat::Gif
                | SaveFormat::Tiff => unreachable!(),
            };
            if all_opaque && matches!(format, SaveFormat::Bmp | SaveFormat::Tga) {
                let rgb = rgba_to_rgb(rgba);
                let img = RgbImage::from_raw(width, height, rgb)
                    .ok_or_else(|| "failed to wrap RGB image buffer".to_owned())?;
                img.write_to(&mut Cursor::new(&mut out), img_fmt)
                    .map_err(|err| format!("failed to encode {}: {err}", format.display_name()))?;
            } else {
                let img = RgbaImage::from_raw(width, height, rgba.to_vec())
                    .ok_or_else(|| "failed to wrap RGBA image buffer".to_owned())?;
                img.write_to(&mut Cursor::new(&mut out), img_fmt)
                    .map_err(|err| format!("failed to encode {}: {err}", format.display_name()))?;
            }
        }
    }

    check_cancelled(cancel)?;
    Ok(out)
}

/// Writes `bytes` to `target` atomically via a sibling temp file, preserving the original on error.
pub fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    write_file_atomic_checked(target, bytes, None).map(|_| ())
}

/// Checks the backing revision immediately before replacement and returns the staged revision.
pub fn write_file_atomic_checked(
    target: &Path,
    bytes: &[u8],
    expected: Option<crate::source::EntryRevision>,
) -> Result<crate::source::EntryRevision, String> {
    use crate::source::EntryRevision;
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    let base_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();

    let mut tmp_path = None;
    let mut tmp_file = None;
    for attempt in 0..16u128 {
        let candidate = parent.join(format!(
            ".quicklime_save_{pid}_{}.tmp",
            base_nanos + attempt
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                tmp_path = Some(candidate);
                tmp_file = Some(file);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "failed to create temp save file near {}: {err}",
                    target.display()
                ));
            }
        }
    }

    let tmp_path = tmp_path.ok_or_else(|| "failed to allocate unique temp save file".to_owned())?;
    let mut file = tmp_file.expect("temp file opened alongside path");

    let write_res = (|| -> Result<(), String> {
        file.write_all(bytes)
            .map_err(|err| format!("failed to write temp save file: {err}"))?;
        file.flush()
            .map_err(|err| format!("failed to flush temp save file: {err}"))?;
        let _ = file.sync_all();
        Ok(())
    })();
    drop(file);

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    let Some(revision) = EntryRevision::from_path(&tmp_path) else {
        let _ = std::fs::remove_file(&tmp_path);
        return Err("Cannot verify temporary save file".to_owned());
    };
    if expected.is_some() && EntryRevision::from_path(target) != expected {
        let _ = std::fs::remove_file(&tmp_path);
        return Err("Original file changed or is no longer available".to_owned());
    }
    if let Err(err) = platform::replace_file_atomic(&tmp_path, target) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(revision)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{
        DEFAULT_JPEG_QUALITY, PngCompressionLevel, SaveFormat, SaveOptions, TiffCompression,
        detect_webp_is_lossless, encode_rgba_to_format, encode_rgba_with_options,
        write_file_atomic,
    };
    use crate::codec::decode_bytes;

    fn sample_rgba(width: u32, height: u32) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let r = ((x * 37 + y * 13) % 256) as u8;
                let g = ((x * 19 + y * 53) % 256) as u8;
                let b = ((x * 7 + y * 29) % 256) as u8;
                let a = if (x + y) % 5 == 0 { 160 } else { 255 };
                rgba.extend_from_slice(&[r, g, b, a]);
            }
        }
        rgba
    }

    fn sample_opaque_rgba(width: u32, height: u32) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let r = ((x * 11 + y * 7 + ((x ^ y) * 3)) % 256) as u8;
                let g = ((x * 5 + y * 17 + ((x & y) * 5)) % 256) as u8;
                let b = ((x * 23 + y * 3 + ((x | y) * 2)) % 256) as u8;
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        rgba
    }

    #[test]
    fn encode_rgba_round_trips_across_all_save_formats() {
        let (w, h) = (16, 12);
        let rgba = sample_rgba(w, h);

        for fmt in SaveFormat::ALL {
            let encoded = encode_rgba_to_format(w, h, &rgba, fmt, DEFAULT_JPEG_QUALITY)
                .unwrap_or_else(|err| panic!("encode {:?} failed: {err}", fmt));
            let decoded = decode_bytes(&encoded, Some(fmt.extension()))
                .unwrap_or_else(|err| panic!("decode {:?} failed: {err}", fmt));
            assert_eq!(
                decoded.dimensions(),
                (w, h),
                "dimensions mismatch for {fmt:?}"
            );

            if matches!(
                fmt,
                SaveFormat::Png
                    | SaveFormat::WebP
                    | SaveFormat::Jxl
                    | SaveFormat::Tiff
                    | SaveFormat::Qoi
            ) {
                assert_eq!(
                    decoded.frames[0].rgba, rgba,
                    "lossless pixel mismatch for {fmt:?}"
                );
            }
        }
    }

    #[test]
    fn encode_options_vary_output_size_and_round_trip() {
        let (w, h) = (64, 48);
        let opaque = sample_opaque_rgba(w, h);

        // JPEG quality controls byte size monotonically.
        let jpg_low = encode_rgba_with_options(
            w,
            h,
            &opaque,
            SaveFormat::Jpeg,
            &SaveOptions {
                jpeg_quality: 25,
                ..SaveOptions::default()
            },
            None,
        )
        .expect("jpeg low");
        let jpg_high = encode_rgba_with_options(
            w,
            h,
            &opaque,
            SaveFormat::Jpeg,
            &SaveOptions {
                jpeg_quality: 96,
                ..SaveOptions::default()
            },
            None,
        )
        .expect("jpeg high");
        assert!(
            jpg_low.len() < jpg_high.len(),
            "expected Q25 ({}) < Q96 ({})",
            jpg_low.len(),
            jpg_high.len()
        );

        // WebP supports both lossy quality and exact lossless encoding.
        let webp_lossy = encode_rgba_with_options(
            w,
            h,
            &opaque,
            SaveFormat::WebP,
            &SaveOptions {
                webp_lossless: false,
                webp_quality: 45,
                ..SaveOptions::default()
            },
            None,
        )
        .expect("webp lossy");
        assert_eq!(detect_webp_is_lossless(&webp_lossy), Some(false));
        let webp_lossless = encode_rgba_with_options(
            w,
            h,
            &opaque,
            SaveFormat::WebP,
            &SaveOptions {
                webp_lossless: true,
                webp_effort: 6,
                ..SaveOptions::default()
            },
            None,
        )
        .expect("webp lossless");
        assert_eq!(detect_webp_is_lossless(&webp_lossless), Some(true));
        let dec_ll = decode_bytes(&webp_lossless, Some("webp")).expect("decode webp lossless");
        assert_eq!(dec_ll.frames[0].rgba, opaque);

        // PNG Fast/Balanced/High all round-trip losslessly on opaque RGB.
        for level in PngCompressionLevel::ALL {
            let bytes = encode_rgba_with_options(
                w,
                h,
                &opaque,
                SaveFormat::Png,
                &SaveOptions {
                    png_compression: level,
                    ..SaveOptions::default()
                },
                None,
            )
            .expect("png encode");
            let dec = decode_bytes(&bytes, Some("png")).expect("png decode");
            assert_eq!(dec.frames[0].rgba, opaque);
        }

        // TIFF compression modes all round-trip losslessly.
        for comp in TiffCompression::ALL {
            let bytes = encode_rgba_with_options(
                w,
                h,
                &opaque,
                SaveFormat::Tiff,
                &SaveOptions {
                    tiff_compression: comp,
                    ..SaveOptions::default()
                },
                None,
            )
            .expect("tiff encode");
            let dec = decode_bytes(&bytes, Some("tiff")).expect("tiff decode");
            assert_eq!(dec.frames[0].rgba, opaque);
        }

        // JXL opaque RGB round-trips losslessly across effort levels.
        let jxl = encode_rgba_with_options(
            w,
            h,
            &opaque,
            SaveFormat::Jxl,
            &SaveOptions {
                jxl_effort: 6,
                ..SaveOptions::default()
            },
            None,
        )
        .expect("jxl encode");
        let dec_jxl = decode_bytes(&jxl, Some("jxl")).expect("jxl decode");
        assert_eq!(dec_jxl.frames[0].rgba, opaque);

        // Cancellation short-circuits cleanly.
        let cancelled = AtomicBool::new(true);
        let res = encode_rgba_with_options(
            w,
            h,
            &opaque,
            SaveFormat::WebP,
            &SaveOptions::default(),
            Some(&cancelled),
        );
        assert!(res.is_err());
    }

    #[test]
    fn save_format_lookup_handles_aliases() {
        assert_eq!(SaveFormat::from_extension(".JPG"), Some(SaveFormat::Jpeg));
        assert_eq!(SaveFormat::from_extension("tif"), Some(SaveFormat::Tiff));
        assert_eq!(SaveFormat::from_extension("avif"), Some(SaveFormat::Avif));
        assert_eq!(SaveFormat::from_extension("jxl"), Some(SaveFormat::Jxl));
        assert_eq!(SaveFormat::from_extension("gif"), Some(SaveFormat::Gif));
        assert_eq!(
            SaveFormat::from_path(PathBuf::from("photo.webp").as_path()),
            Some(SaveFormat::WebP)
        );
        assert_eq!(
            SaveFormat::from_path(PathBuf::from("layered.psd").as_path()),
            None
        );
    }

    #[test]
    fn write_file_atomic_overwrites_cleanly_and_leaves_no_temp_files() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "quicklime_atomic_save_test_{}_{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let target = dir.join("edited.png");

        std::fs::write(&target, b"old bytes").expect("seed target");
        let original = crate::source::EntryRevision::from_path(&target).unwrap();
        write_file_atomic(&target, b"new atomic bytes").expect("atomic write");
        assert!(super::write_file_atomic_checked(&target, b"stale edit", Some(original)).is_err());
        assert_eq!(
            std::fs::read(&target).expect("read replaced target"),
            b"new atomic bytes"
        );
        let current = crate::source::EntryRevision::from_path(&target).unwrap();
        let written =
            super::write_file_atomic_checked(&target, b"another save", Some(current)).unwrap();
        assert_eq!(
            crate::source::EntryRevision::from_path(&target),
            Some(written)
        );

        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files leaked: {leftovers:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
