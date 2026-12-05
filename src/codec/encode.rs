use std::fs::OpenOptions;
use std::io::{Cursor, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use image::codecs::jpeg::JpegEncoder;
use image::codecs::webp::WebPEncoder;
use image::{ColorType, ImageEncoder, ImageFormat, RgbaImage};

use crate::platform;

/// Default JPEG quality (1..=100) used when encoding JPEG outputs.
pub const DEFAULT_JPEG_QUALITY: u8 = 92;

/// Writable raster image container formats supported by Save / Save As.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    #[cfg_attr(not(test), allow(dead_code))]
    pub const ALL: [Self; 10] = [
        Self::Png,
        Self::Jpeg,
        Self::WebP,
        Self::Avif,
        Self::Jxl,
        Self::Gif,
        Self::Bmp,
        Self::Tiff,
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
            "png" => Some(Self::Png),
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
}

/// Encodes tightly packed `RGBA8` pixels into the requested container format.
pub fn encode_rgba_to_format(
    width: u32,
    height: u32,
    rgba: &[u8],
    format: SaveFormat,
    jpeg_quality: u8,
) -> Result<Vec<u8>, String> {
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

    let mut out = Vec::new();
    match format {
        SaveFormat::Png => {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder
                .write_header()
                .map_err(|err| format!("failed to write PNG header: {err}"))?;
            writer
                .write_image_data(rgba)
                .map_err(|err| format!("failed to encode PNG data: {err}"))?;
        }
        SaveFormat::Jpeg => {
            // Composite transparent pixels over white before JPEG encoding since JPEG lacks alpha.
            let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
            for px in rgba.as_chunks::<4>().0 {
                let a = u16::from(px[3]);
                let inv_a = 255 - a;
                let r = ((u16::from(px[0]) * a + 255 * inv_a + 127) / 255) as u8;
                let g = ((u16::from(px[1]) * a + 255 * inv_a + 127) / 255) as u8;
                let b = ((u16::from(px[2]) * a + 255 * inv_a + 127) / 255) as u8;
                rgb.extend_from_slice(&[r, g, b]);
            }
            let quality = jpeg_quality.clamp(1, 100);
            let encoder = JpegEncoder::new_with_quality(&mut out, quality);
            encoder
                .write_image(&rgb, width, height, ColorType::Rgb8.into())
                .map_err(|err| format!("failed to encode JPEG: {err}"))?;
        }
        SaveFormat::WebP => {
            let encoder = WebPEncoder::new_lossless(&mut out);
            encoder
                .write_image(rgba, width, height, ColorType::Rgba8.into())
                .map_err(|err| format!("failed to encode WebP: {err}"))?;
        }
        SaveFormat::Avif => {
            let all_opaque = rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 255);
            let buf = if all_opaque {
                let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
                for px in rgba.as_chunks::<4>().0 {
                    rgb.extend_from_slice(&px[..3]);
                }
                zenavif::PixelBuffer::from_vec(
                    rgb,
                    width,
                    height,
                    zenpixels::PixelDescriptor::RGB8_SRGB,
                )
            } else {
                zenavif::PixelBuffer::from_vec(
                    rgba.to_vec(),
                    width,
                    height,
                    zenpixels::PixelDescriptor::RGBA8_SRGB,
                )
            }
            .map_err(|err| format!("failed to prepare AVIF pixel buffer: {err}"))?;
            let q = (f32::from(jpeg_quality.clamp(1, 100)) * 0.9).clamp(1.0, 100.0);
            let cfg = zenavif::EncoderConfig::new().quality(q).speed(6);
            let encoded = zenavif::encode_with(
                &buf,
                &cfg,
                almost_enough::StopToken::new(zenavif::Unstoppable),
            )
            .map_err(|err| format!("failed to encode AVIF: {err}"))?;
            out = encoded.avif_file;
        }
        SaveFormat::Jxl => {
            out = jxl_encoder::LosslessConfig::new()
                .encode(rgba, width, height, jxl_encoder::PixelLayout::Rgba8)
                .map_err(|err| format!("failed to encode JPEG XL: {err}"))?;
        }
        SaveFormat::Gif => {
            let w16 = u16::try_from(width)
                .map_err(|_| format!("GIF width {width} exceeds 65535 limit"))?;
            let h16 = u16::try_from(height)
                .map_err(|_| format!("GIF height {height} exceeds 65535 limit"))?;
            let mut pixels = rgba.to_vec();
            let frame = gif::Frame::from_rgba_speed(w16, h16, &mut pixels, 10);
            let mut encoder = gif::Encoder::new(&mut out, w16, h16, &[])
                .map_err(|err| format!("failed to initialize GIF encoder: {err}"))?;
            encoder
                .write_frame(&frame)
                .map_err(|err| format!("failed to encode GIF frame: {err}"))?;
        }
        SaveFormat::Bmp | SaveFormat::Tiff | SaveFormat::Tga | SaveFormat::Qoi => {
            let img = RgbaImage::from_raw(width, height, rgba.to_vec())
                .ok_or_else(|| "failed to wrap RGBA image buffer".to_owned())?;
            let img_fmt = match format {
                SaveFormat::Bmp => ImageFormat::Bmp,
                SaveFormat::Tiff => ImageFormat::Tiff,
                SaveFormat::Tga => ImageFormat::Tga,
                SaveFormat::Qoi => ImageFormat::Qoi,
                SaveFormat::Png
                | SaveFormat::Jpeg
                | SaveFormat::WebP
                | SaveFormat::Avif
                | SaveFormat::Jxl
                | SaveFormat::Gif => unreachable!(),
            };
            img.write_to(&mut Cursor::new(&mut out), img_fmt)
                .map_err(|err| format!("failed to encode {}: {err}", format.display_name()))?;
        }
    }

    Ok(out)
}

/// Writes `bytes` to `target` atomically via a sibling temp file, preserving the original on error.
pub fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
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

    if let Err(err) = platform::replace_file_atomic(&tmp_path, target) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{DEFAULT_JPEG_QUALITY, SaveFormat, encode_rgba_to_format, write_file_atomic};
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
        write_file_atomic(&target, b"new atomic bytes").expect("atomic write");
        assert_eq!(
            std::fs::read(&target).expect("read replaced target"),
            b"new atomic bytes"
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
