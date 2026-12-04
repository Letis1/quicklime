#[cfg(windows)]
mod wic;

use std::io::Cursor;
use std::time::Duration;

use image::metadata::LoopCount as ImageLoopCount;
use image::{AnimationDecoder, DynamicImage, ImageFormat, ImageReader};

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

/// Decoded static or animated image ready for GPU upload.
#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub frames: Vec<DecodedFrame>,
    pub format_name: &'static str,
    pub loop_count: LoopCount,
}

impl DecodedImage {
    /// Returns true if the image contains more than one frame.
    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }

    /// Returns the dimensions of the first frame.
    pub fn dimensions(&self) -> (u32, u32) {
        self.frames
            .first()
            .map(|f| (f.width, f.height))
            .unwrap_or((0, 0))
    }

    /// Returns the approximate heap memory occupied by all decoded frames.
    pub fn approx_byte_size(&self) -> usize {
        self.frames.iter().map(|f| f.rgba.len()).sum()
    }
}

/// Decodes raw image bytes into RGBA8 frames, choosing specialized decoders before fallbacks.
pub fn decode_bytes(bytes: &[u8], ext_hint: Option<&str>) -> Result<DecodedImage, String> {
    let ext_lower = ext_hint.map(str::to_ascii_lowercase);
    let ext = ext_lower.as_deref();

    if is_jxl(bytes, ext) {
        return decode_jxl(bytes);
    }

    if is_svg(bytes, ext) {
        return decode_svg(bytes);
    }

    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return decode_gif(bytes);
    }

    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return decode_webp(bytes);
    }

    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return decode_png_or_apng(bytes);
    }

    if ext == Some("pcx") {
        return decode_pcx(bytes);
    }

    match decode_via_image_crate(bytes, ext) {
        Ok(decoded) => Ok(decoded),
        Err(image_err) => {
            #[cfg(windows)]
            {
                wic::decode_with_wic(bytes, ext)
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

fn is_jxl(bytes: &[u8], ext: Option<&str>) -> bool {
    bytes.starts_with(&[0xFF, 0x0A])
        || (bytes.len() >= 12 && &bytes[0..12] == b"\x00\x00\x00\x0cJXL \x0d\x0a\x87\x0a")
        || ext == Some("jxl")
}

fn is_svg(bytes: &[u8], ext: Option<&str>) -> bool {
    if matches!(ext, Some("svg" | "svgz")) {
        return true;
    }
    let prefix = std::str::from_utf8(&bytes[..bytes.len().min(256)])
        .unwrap_or("")
        .trim_start();
    prefix.starts_with("<svg") || (prefix.starts_with("<?xml") && prefix.contains("<svg"))
}

fn decode_jxl(bytes: &[u8]) -> Result<DecodedImage, String> {
    let mut image = jxl_oxide::JxlImage::builder()
        .read(Cursor::new(bytes))
        .map_err(|err| format!("JXL decode failed: {err}"))?;

    image.request_color_encoding(jxl_oxide::EnumColourEncoding::srgb(
        jxl_oxide::RenderingIntent::Relative,
    ));

    let header = image.image_header();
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
    let mut frames = Vec::with_capacity(keyframe_count.max(1));

    for idx in 0..keyframe_count {
        let render = image
            .render_frame(idx)
            .map_err(|err| format!("JXL frame {idx} render failed: {err}"))?;
        let fb = render.image_all_channels();
        let width = fb.width() as u32;
        let height = fb.height() as u32;
        let channels = fb.channels();
        let buf = fb.buf();

        let rgba = jxl_planar_to_rgba8(buf, width, height, channels);
        let ticks = render.duration();
        let ms = if keyframe_count > 1 {
            let raw_ms = (f64::from(ticks) * f64::from(tps_den) / f64::from(tps_num) * 1000.0)
                .round() as u64;
            raw_ms.max(16)
        } else {
            100
        };

        frames.push(DecodedFrame {
            width,
            height,
            rgba,
            delay: Duration::from_millis(ms),
        });
    }

    if frames.is_empty() {
        return Err("JXL image contains zero keyframes".to_owned());
    }

    Ok(DecodedImage {
        frames,
        format_name: "JXL",
        loop_count,
    })
}

fn jxl_planar_to_rgba8(buf: &[f32], width: u32, height: u32, channels: usize) -> Vec<u8> {
    let pixel_count = (width as usize) * (height as usize);
    let mut rgba = vec![0u8; pixel_count * 4];
    let to_u8 = |v: f32| -> u8 { (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8 };

    match channels {
        0 => {}
        1 => {
            for (i, dst) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let g = to_u8(buf[i]);
                *dst = [g, g, g, 255];
            }
        }
        2 => {
            for (i, dst) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let g = to_u8(buf[i * 2]);
                let a = to_u8(buf[i * 2 + 1]);
                *dst = [g, g, g, a];
            }
        }
        3 => {
            for (i, dst) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let base = i * 3;
                *dst = [
                    to_u8(buf[base]),
                    to_u8(buf[base + 1]),
                    to_u8(buf[base + 2]),
                    255,
                ];
            }
        }
        _ => {
            for (i, dst) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let base = i * channels;
                *dst = [
                    to_u8(buf[base]),
                    to_u8(buf[base + 1]),
                    to_u8(buf[base + 2]),
                    to_u8(buf[base + 3]),
                ];
            }
        }
    }

    rgba
}

fn decode_svg(bytes: &[u8]) -> Result<DecodedImage, String> {
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(bytes, &opt)
        .map_err(|err| format!("SVG parse failed: {err}"))?;

    let size = tree.size();
    let src_w = size.width().max(1.0);
    let src_h = size.height().max(1.0);
    let max_side = 4096.0f32;
    let scale = (max_side / src_w).min(max_side / src_h).min(1.0);

    let width = (src_w * scale).round().max(1.0) as u32;
    let height = (src_h * scale).round().max(1.0) as u32;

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
    })
}

fn decode_gif(bytes: &[u8]) -> Result<DecodedImage, String> {
    let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes))
        .map_err(|err| format!("GIF decode failed: {err}"))?;
    let loop_count = map_image_loop_count(decoder.loop_count());
    let frames = collect_image_frames(decoder.into_frames())?;
    Ok(DecodedImage {
        frames,
        format_name: "GIF",
        loop_count,
    })
}

fn decode_webp(bytes: &[u8]) -> Result<DecodedImage, String> {
    let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))
        .map_err(|err| format!("WebP decode failed: {err}"))?;

    if decoder.has_animation() {
        let loop_count = map_image_loop_count(decoder.loop_count());
        let frames = collect_image_frames(decoder.into_frames())?;
        Ok(DecodedImage {
            frames,
            format_name: "WebP",
            loop_count,
        })
    } else {
        let rgba_img = DynamicImage::from_decoder(decoder)
            .map_err(|err| format!("WebP decode failed: {err}"))?
            .into_rgba8();
        let (width, height) = rgba_img.dimensions();
        Ok(apply_exif_if_static(
            DecodedImage {
                frames: vec![DecodedFrame {
                    width,
                    height,
                    rgba: rgba_img.into_raw(),
                    delay: Duration::from_millis(100),
                }],
                format_name: "WebP",
                loop_count: LoopCount::Infinite,
            },
            bytes,
        ))
    }
}

fn decode_png_or_apng(bytes: &[u8]) -> Result<DecodedImage, String> {
    let decoder = image::codecs::png::PngDecoder::new(Cursor::new(bytes))
        .map_err(|err| format!("PNG decode failed: {err}"))?;

    let is_apng = decoder
        .is_apng()
        .map_err(|err| format!("APNG check failed: {err}"))?;

    if is_apng {
        let apng = decoder
            .apng()
            .map_err(|err| format!("APNG decode failed: {err}"))?;
        let loop_count = map_image_loop_count(apng.loop_count());
        let frames = collect_image_frames(apng.into_frames())?;
        Ok(DecodedImage {
            frames,
            format_name: "APNG",
            loop_count,
        })
    } else {
        let rgba_img = DynamicImage::from_decoder(decoder)
            .map_err(|err| format!("PNG decode failed: {err}"))?
            .into_rgba8();
        let (width, height) = rgba_img.dimensions();
        Ok(apply_exif_if_static(
            DecodedImage {
                frames: vec![DecodedFrame {
                    width,
                    height,
                    rgba: rgba_img.into_raw(),
                    delay: Duration::from_millis(100),
                }],
                format_name: "PNG",
                loop_count: LoopCount::Infinite,
            },
            bytes,
        ))
    }
}

fn decode_pcx(bytes: &[u8]) -> Result<DecodedImage, String> {
    let mut reader =
        pcx::Reader::new(Cursor::new(bytes)).map_err(|err| format!("PCX decode failed: {err}"))?;
    let width = u32::from(reader.width());
    let height = u32::from(reader.height());
    if width == 0 || height == 0 {
        return Err("PCX image has zero dimensions".to_owned());
    }

    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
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
    })
}

fn decode_via_image_crate(bytes: &[u8], ext: Option<&str>) -> Result<DecodedImage, String> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| format!("format detection failed: {err}"))?;

    if reader.format().is_none()
        && let Some(ext_str) = ext
        && let Some(fmt) = ImageFormat::from_extension(ext_str)
    {
        reader.set_format(fmt);
    }

    let fmt = reader.format();
    let decoded = reader
        .decode()
        .map_err(|err| format!("image decode failed: {err}"))?
        .into_rgba8();
    let (width, height) = decoded.dimensions();

    Ok(apply_exif_if_static(
        DecodedImage {
            frames: vec![DecodedFrame {
                width,
                height,
                rgba: decoded.into_raw(),
                delay: Duration::from_millis(100),
            }],
            format_name: image_format_label(fmt, ext),
            loop_count: LoopCount::Infinite,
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

fn map_image_loop_count(lc: ImageLoopCount) -> LoopCount {
    match lc {
        ImageLoopCount::Infinite => LoopCount::Infinite,
        ImageLoopCount::Finite(n) => LoopCount::Finite(n.get()),
    }
}

fn collect_image_frames<'a>(frames: image::Frames<'a>) -> Result<Vec<DecodedFrame>, String> {
    let raw_frames = frames
        .collect_frames()
        .map_err(|err| format!("animation frame decode failed: {err}"))?;
    if raw_frames.is_empty() {
        return Err("image contains zero frames".to_owned());
    }
    let multi = raw_frames.len() > 1;
    let out = raw_frames
        .into_iter()
        .map(|frame| {
            let (num, den) = frame.delay().numer_denom_ms();
            let ms = if den == 0 {
                100
            } else {
                u64::from(num) / u64::from(den)
            };
            let delay = if multi && ms < 10 {
                Duration::from_millis(100)
            } else {
                Duration::from_millis(ms.max(10))
            };
            let buf = frame.into_buffer();
            let (width, height) = buf.dimensions();
            DecodedFrame {
                width,
                height,
                rgba: buf.into_raw(),
                delay,
            }
        })
        .collect();
    Ok(out)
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
    use super::{apply_exif_orientation, decode_bytes};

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
}
